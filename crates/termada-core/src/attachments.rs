//! Attachments: files a device sends for a pane, such as an image pasted on
//! a laptop for an agent on this machine. Each session keeps its own
//! folder, `<data>/attachments/<session>/`, removed once the session is
//! archived or its archived record deleted.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use termada_proto::SessionId;

/// Free space a file kept here must leave behind.
const KEEP_FREE: u64 = 64 * 1024 * 1024;
/// The longest kept file name, before the unique part.
const MAX_NAME: usize = 64;

/// The session's attachments folder.
pub fn folder(data: &Path, session: SessionId) -> PathBuf {
    data.join("attachments").join(session.to_string())
}

/// Keeps `bytes` as `name` in `session`'s folder, only this user able to
/// read it, and returns where.
pub fn put(data: &Path, session: SessionId, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let dir = folder(data, session);
    termada_support::fs::create_private_dir(&dir, true)
        .map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
    room(
        &dir,
        u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        "the attachment",
    )?;
    let id = ulid::Ulid::new().to_string().to_lowercase();
    let path = dir.join(format!("{id}-{}", safe_name(name)));
    write_new(&path, bytes).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(path)
}

/// Removes `session`'s attachments, if it has any.
pub fn remove(data: &Path, session: SessionId) -> io::Result<()> {
    match fs::remove_dir_all(folder(data, session)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// `name` with only letters, digits, `.`, `_`, and `-`, never starting
/// with `.`, at most 64 characters; `attachment` when nothing is left.
fn safe_name(name: &str) -> String {
    let kept: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        .collect();
    let kept = kept.trim_start_matches('.');
    let tail: String = kept
        .chars()
        .skip(kept.chars().count().saturating_sub(MAX_NAME))
        .collect();
    if tail.is_empty() {
        "attachment".into()
    } else {
        tail
    }
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file =
        termada_support::fs::private_file(OpenOptions::new().write(true).create_new(true))
            .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Refuses `needed` more bytes in `dir` (`what` names them) unless 64 MB
/// stay free after them.
pub(crate) fn room(dir: &Path, needed: u64, what: &str) -> Result<(), String> {
    let free =
        termada_support::fs::free_bytes(dir).map_err(|e| format!("cannot read free space: {e}"))?;
    if free < needed.saturating_add(KEEP_FREE) {
        return Err(format!(
            "{} has {} MB free; {what} needs {} MB and 64 MB left over",
            dir.display(),
            free / 1_048_576,
            needed.div_ceil(1_048_576)
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_keep_safe_characters_and_their_end() {
        assert_eq!(safe_name("../../x.png"), "x.png");
        assert_eq!(safe_name("my shot (1).png"), "myshot1.png");
        assert_eq!(safe_name("///"), "attachment");
        let long = format!("{}.png", "a".repeat(100));
        assert_eq!(safe_name(&long).len(), MAX_NAME);
        assert!(safe_name(&long).ends_with(".png"));
    }
}
