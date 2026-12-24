//! `termada update`: install the latest release over this binary.
//!
//! The release feed is fetched with its signature, and nothing in it is
//! read before the signature checks against the release key. The archive
//! for this platform must match the signed SHA-256, and the binary in it
//! must run and name the feed's version. Only then does it replace this
//! file, by a rename in the same folder, so an update that is refused or
//! fails leaves the installed binary as it was. The running daemon keeps
//! its binary until `termada upgrade`.

pub(crate) mod fleet;

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, bail};
use flate2::read::GzDecoder;
use termada_core::fetch::fetch;
use termada_support::sign::release::{Asset, Version, archive_name, suffix, this_target};

/// The largest archive fetched, and how long it may take.
const ARCHIVE_BYTES: usize = 512 * 1024 * 1024;
const ARCHIVE_LIMIT: Duration = Duration::from_secs(600);

/// Runs `termada update`.
pub fn run() -> anyhow::Result<()> {
    let config = termada_config::update_settings()?;
    let target = this_target()
        .context("releases are not built for this platform; build Termada from source")?;
    let release = termada_core::release::latest(&config).map_err(anyhow::Error::msg)?;
    let current = current()?;
    if release.version <= current {
        println!(
            "Termada {current} is up to date; the latest release is {}",
            release.version
        );
        return Ok(());
    }
    let asset = release
        .asset(target)
        .with_context(|| format!("release {} has no archive for {target}", release.version))?;
    let exe = own_file()?;
    install(&exe, asset, target, release.version)?;
    println!(
        "Termada {current} → {} installed at {}; the previous binary is {}",
        release.version,
        exe.display(),
        previous(&exe).display()
    );
    println!("Run `termada upgrade` to restart the daemon on it; every pane keeps running");
    Ok(())
}

/// The version this binary is.
fn current() -> anyhow::Result<Version> {
    env!("CARGO_PKG_VERSION")
        .parse()
        .map_err(anyhow::Error::msg)
}

/// This binary's file, unless a package manager is the one to replace it.
fn own_file() -> anyhow::Result<PathBuf> {
    let exe = std::env::current_exe()
        .and_then(termada_support::fs::canonical)
        .context("cannot find this binary")?;
    if is_homebrew_managed(&exe) {
        bail!(
            "Termada at {} is managed by Homebrew; run `brew upgrade termada` instead",
            exe.display()
        );
    }
    Ok(exe)
}

/// Fetches `asset`'s archive and checks it against the signed SHA-256.
fn download(asset: &Asset) -> anyhow::Result<Vec<u8>> {
    let archive = fetch(&asset.url, ARCHIVE_BYTES, ARCHIVE_LIMIT).map_err(anyhow::Error::msg)?;
    if termada_support::sign::sha256_hex(&archive) != asset.sha256 {
        bail!("the download does not match the release's signed SHA-256");
    }
    Ok(archive)
}

/// Fetches `asset`, checks it, and puts its binary at `exe`. Until the
/// final rename nothing at `exe` changes.
fn install(exe: &Path, asset: &Asset, target: &str, version: Version) -> anyhow::Result<()> {
    let refuse = |e: anyhow::Error| anyhow::anyhow!("{e:#}; {} was not changed", exe.display());
    let archive = download(asset).map_err(refuse)?;
    let folder = exe.parent().context("this binary has no folder")?;
    let staging = folder.join(format!(".termada-update-{}", std::process::id()));
    std::fs::create_dir(&staging)
        .with_context(|| format!("cannot write to {}", folder.display()))
        .map_err(refuse)?;
    let placed = unpack(&staging, &archive, target)
        .and_then(|new| check(&new, version).map(|_| new))
        .and_then(|new| {
            std::fs::copy(exe, previous(exe))
                .with_context(|| format!("cannot keep a copy at {}", previous(exe).display()))?;
            termada_support::fs::replace_running(&new, exe)
                .with_context(|| format!("cannot replace {}", exe.display()))
        })
        .map_err(refuse);
    if let Err(e) = std::fs::remove_dir_all(&staging) {
        eprintln!("warning: cannot remove {}: {e}", staging.display());
    }
    placed
}

/// Extracts the release binary from the `.tar.gz` `archive` into `staging`
/// in-process (avoiding external `tar` portability issues on Windows/minimal
/// Linux) and marks it executable.
fn unpack(staging: &Path, archive: &[u8], target: &str) -> anyhow::Result<PathBuf> {
    let name = archive_name(target);
    let folder = name.trim_end_matches(".tar.gz");
    let binary_name = format!("termada{}", suffix(target));
    let member = format!("{folder}/{binary_name}");
    let mut tar = tar::Archive::new(GzDecoder::new(Cursor::new(archive)));
    let entries = tar.entries().context("cannot read the release archive")?;
    for entry in entries {
        let mut entry = entry.context("cannot read an entry from the release archive")?;
        let path = entry
            .path()
            .context("invalid path inside the release archive")?;
        let normalized = path.to_string_lossy().replace('\\', "/");
        if normalized.trim_start_matches("./") == member {
            let new = staging.join(&binary_name);
            let mut out = std::fs::File::create(&new)
                .with_context(|| format!("cannot create {}", new.display()))?;
            std::io::copy(&mut entry, &mut out)
                .with_context(|| format!("cannot extract {member}"))?;
            drop(out);
            termada_support::fs::set_executable(&new)
                .with_context(|| format!("cannot make {} executable", new.display()))?;
            return Ok(new);
        }
    }
    bail!("the archive has no {member}")
}

/// True when `exe` lives inside a Homebrew Cellar directory, where overwriting
/// the binary in place would desynchronize Homebrew's package metadata.
fn is_homebrew_managed(exe: &Path) -> bool {
    let text = exe.to_string_lossy();
    text.contains("/Cellar/termada/") || text.contains("\\Cellar\\termada\\")
}

/// What the binary at `new` prints for `--version`.
fn version(new: &Path) -> anyhow::Result<String> {
    let out = Command::new(new)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .with_context(|| format!("{} does not run on this machine", new.display()))?;
    if !out.status.success() {
        bail!("{} --version failed ({})", new.display(), out.status);
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Checks that the binary at `new` runs here and is `version`, and returns
/// what it prints for `--version`.
fn check(new: &Path, version: Version) -> anyhow::Result<String> {
    let says = self::version(new)?;
    if !says.starts_with(&format!("termada {version} ")) {
        bail!(
            "the new binary is not Termada {version}; it says {:?}",
            says.trim()
        );
    }
    Ok(says)
}

/// Where the binary that `exe` replaced is kept.
fn previous(exe: &Path) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_owned();
    name.push(".previous");
    exe.with_file_name(name)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use flate2::Compression;
    use flate2::write::GzEncoder;

    use super::*;

    fn make_archive(member: &str, contents: &[u8]) -> Vec<u8> {
        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        {
            let mut builder = tar::Builder::new(&mut gz);
            let mut header = tar::Header::new_gnu();
            header.set_size(contents.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder.append_data(&mut header, member, contents).unwrap();
            builder.finish().unwrap();
        }
        gz.finish().unwrap()
    }

    #[test]
    fn unpack_extracts_the_binary_of_any_platform() {
        for (target, binary) in [
            ("x86_64-unknown-linux-musl", "termada"),
            ("x86_64-pc-windows-msvc", "termada.exe"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let archive = make_archive(&format!("termada-{target}/{binary}"), b"the binary");
            let extracted = unpack(dir.path(), &archive, target).unwrap();
            assert_eq!(extracted, dir.path().join(binary));
            assert_eq!(std::fs::read(&extracted).unwrap(), b"the binary");
        }
    }

    #[test]
    fn unpack_rejects_archive_missing_expected_member() {
        let dir = tempfile::tempdir().unwrap();
        let archive = make_archive("termada-other/termada", b"wrong");
        let err = unpack(dir.path(), &archive, "x86_64-unknown-linux-musl").unwrap_err();
        assert!(
            err.to_string()
                .contains("has no termada-x86_64-unknown-linux-musl/")
        );
    }

    #[test]
    fn detects_homebrew_cellar_paths() {
        assert!(is_homebrew_managed(Path::new(
            "/opt/homebrew/Cellar/termada/0.1.0/bin/termada"
        )));
        assert!(is_homebrew_managed(Path::new(
            "/home/linuxbrew/.linuxbrew/Cellar/termada/0.1.0/bin/termada"
        )));
        assert!(!is_homebrew_managed(Path::new(
            "/home/me/.local/bin/termada"
        )));
    }
}
