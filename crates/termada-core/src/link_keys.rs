//! The ssh side of a pairing: the paired device's link key in
//! `~/.ssh/authorized_keys`, restricted to `termada gate --link <fp>`, and
//! this machine's host keys for the device to pin.

use std::fs;
use std::path::{Path, PathBuf};

/// Marks the lines Termada adds, with the machine ID of the daemon that
/// added them, so a daemon only ever removes its own.
const TAG: &str = "termada-link";

/// `~/.ssh/authorized_keys` under `home`.
pub fn authorized_keys(home: &Path) -> PathBuf {
    home.join(".ssh/authorized_keys")
}

/// The key as `type base64`, if it is one plain Ed25519 public key: no
/// options, quotes, or line breaks can ride in with it.
pub fn plain_key(key: &str) -> Option<String> {
    let mut parts = key.split_ascii_whitespace();
    let (kind, body) = (parts.next()?, parts.next()?);
    let base64 = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=');
    (kind == "ssh-ed25519" && !body.is_empty() && body.bytes().all(base64))
        .then(|| format!("{kind} {body}"))
}

/// The line that lets `key` run only the gate for `fingerprint`, marked as
/// added by the daemon of machine `owner`.
fn line(
    bin: &Path,
    owner: &str,
    fingerprint: &str,
    key: &str,
    name: &str,
) -> Result<String, String> {
    let bin = bin.to_string_lossy();
    if bin.contains(['"', '\\', '\n']) {
        return Err(format!(
            "the termada path {bin} cannot go in authorized_keys"
        ));
    }
    let name: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
        .collect();
    Ok(format!(
        "restrict,command=\"{bin} gate --link {fingerprint}\" {key} {TAG}:{owner}:{name}"
    ))
}

/// Adds the device's key, replacing any line Termada added for the same
/// device before.
pub fn add(
    file: &Path,
    bin: &Path,
    owner: &str,
    fingerprint: &str,
    key: &str,
    name: &str,
) -> Result<(), String> {
    let key = plain_key(key).ok_or("the device sent an ssh key that is not a plain ed25519 key")?;
    let new = line(bin, owner, fingerprint, &key, name)?;
    edit(file, |text| {
        let kept: String = text
            .lines()
            .filter(|l| line_device(l, owner) != Some(fingerprint))
            .flat_map(|l| [l, "\n"])
            .collect();
        Some(format!("{kept}{new}\n"))
    })
}

/// Removes the lines machine `owner` added for devices not in `paired`.
pub fn retain(file: &Path, owner: &str, paired: &[String]) -> Result<(), String> {
    edit(file, |text| {
        let kept: String = text
            .lines()
            .filter(|l| line_device(l, owner).is_none_or(|fp| paired.iter().any(|p| p == fp)))
            .flat_map(|l| [l, "\n"])
            .collect();
        (kept.trim_end() != text.trim_end()).then_some(kept)
    })
}

/// The device a line machine `owner` added is for.
fn line_device<'l>(line: &'l str, owner: &str) -> Option<&'l str> {
    let mark = line.split_ascii_whitespace().last()?;
    if !mark.starts_with(&format!("{TAG}:{owner}:")) {
        return None;
    }
    let rest = &line[line.find(" gate --link ")? + " gate --link ".len()..];
    rest.split('"').next()
}

/// How many times a change is made again when something else rewrote the
/// file meanwhile.
const TRIES: usize = 3;

/// Applies `change` to the file's text, empty when there is no file, and
/// writes the result only while the file still holds the text it was
/// made on. `None` leaves the file as it is. The file keeps its
/// permissions and, if it is a link, stays one.
fn edit(file: &Path, change: impl Fn(&str) -> Option<String>) -> Result<(), String> {
    for _ in 0..TRIES {
        let before = match fs::read_to_string(file) {
            Ok(t) => Some(t),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("cannot read {}: {e}", file.display())),
        };
        let Some(after) = change(before.as_deref().unwrap_or("")) else {
            return Ok(());
        };
        let dir = file.parent().ok_or("authorized_keys has no folder")?;
        termada_support::fs::create_private_dir(dir, true)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        let was = before.as_deref().map(str::as_bytes);
        if termada_support::fs::write_if_unchanged(file, was, after.as_bytes(), 0o600)
            .map_err(|e| format!("cannot write {}: {e}", file.display()))?
        {
            return Ok(());
        }
    }
    Err(format!("{} kept changing; try again", file.display()))
}

/// This machine's ssh host keys as `type base64` lines.
pub fn host_keys() -> Vec<String> {
    let Ok(entries) = fs::read_dir("/etc/ssh") else {
        return Vec::new();
    };
    let mut keys: Vec<String> = entries
        .flatten()
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name.starts_with("ssh_host_") && name.ends_with("_key.pub")
        })
        .filter_map(|e| fs::read_to_string(e.path()).ok())
        .filter_map(|text| {
            let mut parts = text.split_ascii_whitespace();
            Some(format!("{} {}", parts.next()?, parts.next()?))
        })
        .collect();
    keys.sort();
    keys
}
