//! The archive key: an age X25519 identity that every bundle is encrypted
//! to, and its recovery key, the same identity in age's text form split
//! into groups for writing down.

use age::secrecy::ExposeSecret;
use age::x25519::Identity;

use crate::ArchiveError;
use crate::secrets::SecretStore;

/// The secret store name the archive identity is kept under.
pub const IDENTITY_SECRET: &str = "archive-identity";

/// Characters per group of a written recovery key.
const GROUP: usize = 8;
/// Groups per line of a written recovery key.
const GROUPS_PER_LINE: usize = 4;

/// A new archive identity.
pub fn generate() -> Identity {
    Identity::generate()
}

/// This machine's archive key, if `store` keeps one.
pub fn stored(store: &dyn SecretStore) -> Result<Option<Identity>, ArchiveError> {
    store
        .get(IDENTITY_SECRET)?
        .map(|text| parse_recovery_key(&text))
        .transpose()
}

/// The archive key `store` keeps, or a new one, kept there now.
pub fn stored_or_new(store: &dyn SecretStore) -> Result<Identity, ArchiveError> {
    if let Some(id) = stored(store)? {
        return Ok(id);
    }
    let id = generate();
    store.set(IDENTITY_SECRET, id.to_string().expose_secret())?;
    Ok(id)
}

/// Keeps `id`, read from a saved recovery key, as this machine's archive
/// key. The same key kept already is fine; a different one is never
/// replaced, since the sessions archived with it would no longer open.
pub fn restore(store: &dyn SecretStore, id: &Identity) -> Result<(), ArchiveError> {
    match stored(store)? {
        None => store.set(IDENTITY_SECRET, id.to_string().expose_secret()),
        Some(kept) if kept.to_string().expose_secret() == id.to_string().expose_secret() => Ok(()),
        Some(_) => Err(ArchiveError::Refused(format!(
            "{} keeps a different archive key; that recovery key was not put in its place",
            store.describe()
        ))),
    }
}

/// `id` written for a person to copy: its age text form in groups of
/// eight characters, four groups to a line.
pub fn recovery_key(id: &Identity) -> String {
    let text = id.to_string();
    let chars: Vec<char> = text.expose_secret().chars().collect();
    let groups: Vec<String> = chars.chunks(GROUP).map(|c| c.iter().collect()).collect();
    groups
        .chunks(GROUPS_PER_LINE)
        .map(|line| line.join(" "))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A recovery key as typed: spaces and line breaks are ignored, and case
/// does not matter.
pub fn parse_recovery_key(text: &str) -> Result<Identity, ArchiveError> {
    let joined: String = text
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_uppercase();
    joined
        .parse::<Identity>()
        .map_err(|e| ArchiveError::RecoveryKey(e.to_string()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn recovery_key_round_trips() {
        let id = generate();
        let text = recovery_key(&id);
        let back = parse_recovery_key(&text).unwrap();
        assert_eq!(
            back.to_string().expose_secret(),
            id.to_string().expose_secret()
        );
        let first = text.lines().next().unwrap();
        assert_eq!(first.split(' ').count(), 4, "{text}");
        assert!(first.split(' ').all(|g| g.len() == 8), "{text}");
    }

    #[test]
    fn recovery_key_reads_back_however_typed() {
        let id = generate();
        let typed = format!(
            "  {}\n",
            recovery_key(&id).to_lowercase().replace(' ', "  \n ")
        );
        let back = parse_recovery_key(&typed).unwrap();
        assert_eq!(
            back.to_string().expose_secret(),
            id.to_string().expose_secret()
        );
    }

    #[test]
    fn a_new_key_is_kept_and_found_again() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::secrets::FileStore::new(dir.path().join("secrets.toml"));
        assert!(stored(&store).unwrap().is_none());
        let made = stored_or_new(&store).unwrap();
        let again = stored_or_new(&store).unwrap();
        assert_eq!(
            again.to_string().expose_secret(),
            made.to_string().expose_secret()
        );
        assert!(stored(&store).unwrap().is_some());
    }

    #[test]
    fn bad_recovery_key_is_named() {
        let Err(err) = parse_recovery_key("AGE-SECRET-KEY-1XYZ") else {
            panic!("a short key read as an identity");
        };
        assert!(err.to_string().contains("recovery key"), "{err}");
    }
}
