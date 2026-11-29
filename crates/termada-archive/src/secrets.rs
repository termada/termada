//! Where secrets live: the operating system's secret store through
//! `keyring`, or a private TOML file where there is none. A
//! `TERMADA_HOME` instance keeps its own file, so tests and scratch
//! daemons never touch the user's keychain.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::ArchiveError;
use crate::keys::IDENTITY_SECRET;

/// The keychain service Termada's secrets are filed under.
const SERVICE: &str = "termada";

/// A place that keeps named secrets.
pub trait SecretStore: std::fmt::Debug {
    /// The secret called `name`, if one is kept.
    fn get(&self, name: &str) -> Result<Option<String>, ArchiveError>;
    /// Keeps `value` as `name`, replacing any earlier one.
    fn set(&self, name: &str, value: &str) -> Result<(), ArchiveError>;
    /// Forgets `name`; one never kept is fine.
    fn remove(&self, name: &str) -> Result<(), ArchiveError>;
    /// Which store this is, in words for the reader.
    fn describe(&self) -> String;
}

/// Whose secrets to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretHome {
    /// A `TERMADA_HOME` instance: always its own file.
    Termada(PathBuf),
    /// The user's real install; `config` is Termada's config folder,
    /// where the file goes when there is no secret store.
    User {
        /// `~/.config/termada`.
        config: PathBuf,
    },
}

/// Whose secrets this process uses: a `TERMADA_HOME` instance's own, else
/// the user's, with Termada's config folder for the fallback file.
pub fn secret_home() -> Option<SecretHome> {
    if let Some(home) = std::env::var_os("TERMADA_HOME").filter(|v| !v.is_empty()) {
        return Some(SecretHome::Termada(PathBuf::from(home)));
    }
    let config = termada_config::config_path()?.parent()?.to_path_buf();
    Some(SecretHome::User { config })
}

/// The secret store for `home`: the operating system's for the user's own
/// install when it answers, else a private file.
pub fn open(home: SecretHome) -> Box<dyn SecretStore> {
    match home {
        SecretHome::Termada(dir) => Box::new(FileStore::new(dir.join("secrets.toml"))),
        SecretHome::User { config } => {
            let file = FileStore::new(config.join("secrets.toml"));
            let in_file = matches!(file.get(IDENTITY_SECRET), Ok(Some(_)));
            // Not asking the keychain then also spares a keychain prompt.
            if in_file {
                return Box::new(file);
            }
            let marker = config.join(IN_KEYCHAIN);
            let keychain = KeyringStore.get(IDENTITY_SECRET).map(|key| key.is_some());
            let in_keychain = matches!(keychain, Ok(true));
            if in_keychain && !marker.exists() {
                // Without the mark, a keychain failing later falls back to
                // the file, as before; nothing else depends on it.
                let _ = std::fs::write(&marker, "");
            }
            match pick(in_file, in_keychain, keychain.is_ok(), marker.exists()) {
                Pick::File => Box::new(file),
                Pick::Keychain => Box::new(KeyringStore),
            }
        }
    }
}

/// Marks that the archive key has been seen in the system keychain.
const IN_KEYCHAIN: &str = "secrets.in-keychain";

/// Which store keeps the archive key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pick {
    File,
    Keychain,
}

/// The store that holds the key keeps it, so the key is never split
/// across two stores: the file once it holds the key, the keychain once
/// the key was seen there (`marked`), even while it fails, so its errors
/// are reported rather than a second key made. With no key yet, the
/// keychain when it answers, else the file.
fn pick(in_file: bool, in_keychain: bool, keychain_answers: bool, marked: bool) -> Pick {
    if in_file {
        Pick::File
    } else if in_keychain || marked || keychain_answers {
        Pick::Keychain
    } else {
        Pick::File
    }
}

/// Secrets in the operating system's store: the Keychain on macOS, the
/// Secret Service on Linux.
#[derive(Debug, Clone, Copy)]
pub struct KeyringStore;

impl KeyringStore {
    fn failed(e: &keyring::Error) -> ArchiveError {
        ArchiveError::Secrets {
            store: "the system keychain".into(),
            message: e.to_string(),
        }
    }
}

impl SecretStore for KeyringStore {
    fn get(&self, name: &str) -> Result<Option<String>, ArchiveError> {
        let entry = keyring::Entry::new(SERVICE, name).map_err(|e| Self::failed(&e))?;
        match entry.get_password() {
            Ok(value) => Ok(Some(value)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(Self::failed(&e)),
        }
    }

    fn set(&self, name: &str, value: &str) -> Result<(), ArchiveError> {
        keyring::Entry::new(SERVICE, name)
            .and_then(|entry| entry.set_password(value))
            .map_err(|e| Self::failed(&e))
    }

    fn remove(&self, name: &str) -> Result<(), ArchiveError> {
        let entry = keyring::Entry::new(SERVICE, name).map_err(|e| Self::failed(&e))?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(Self::failed(&e)),
        }
    }

    fn describe(&self) -> String {
        "the system keychain".into()
    }
}

/// Secrets in a TOML file only its owner can read (mode 0600).
#[derive(Debug, Clone)]
pub struct FileStore {
    path: PathBuf,
}

impl FileStore {
    /// The store kept in `path`.
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn failed(&self, message: impl std::fmt::Display) -> ArchiveError {
        ArchiveError::Secrets {
            store: self.describe(),
            message: message.to_string(),
        }
    }

    fn read(&self) -> Result<BTreeMap<String, String>, ArchiveError> {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => toml::from_str(&text).map_err(|e| self.failed(e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(ArchiveError::io(&self.path)(e)),
        }
    }
}

impl SecretStore for FileStore {
    fn get(&self, name: &str) -> Result<Option<String>, ArchiveError> {
        Ok(self.read()?.remove(name))
    }

    fn set(&self, name: &str, value: &str) -> Result<(), ArchiveError> {
        let mut all = self.read()?;
        all.insert(name.to_owned(), value.to_owned());
        self.write(&all)
    }

    fn remove(&self, name: &str) -> Result<(), ArchiveError> {
        let mut all = self.read()?;
        if all.remove(name).is_none() {
            return Ok(());
        }
        self.write(&all)
    }

    fn describe(&self) -> String {
        format!("the file {}", self.path.display())
    }
}

impl FileStore {
    fn write(&self, all: &BTreeMap<String, String>) -> Result<(), ArchiveError> {
        let text = toml::to_string(&all).map_err(|e| self.failed(e))?;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(ArchiveError::io(dir))?;
        }
        termada_support::fs::write_private(&self.path, text.as_bytes())
            .map_err(ArchiveError::io(&self.path))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[cfg(unix)]
    #[test]
    fn file_store_keeps_secrets_private() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secrets.toml");
        let store = FileStore::new(path.clone());
        assert_eq!(store.get("archive-identity").unwrap(), None);
        store.set("archive-identity", "one").unwrap();
        store.set("other", "two").unwrap();
        assert_eq!(
            store.get("archive-identity").unwrap().as_deref(),
            Some("one")
        );
        assert_eq!(store.get("other").unwrap().as_deref(), Some("two"));
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    /// Regression: whichever store answered first got the key, so a
    /// keychain that failed once left a second key in the file, and the
    /// archives made with either key stopped opening under the other.
    #[test]
    fn the_store_holding_the_key_keeps_it() {
        // The key is in the file: the keychain answering later changes nothing.
        assert_eq!(pick(true, false, true, false), Pick::File);
        // The key was seen in the keychain: a failing keychain is waited for.
        assert_eq!(pick(false, false, false, true), Pick::Keychain);
        // No key anywhere: the keychain when it answers, else the file.
        assert_eq!(pick(false, false, true, false), Pick::Keychain);
        assert_eq!(pick(false, false, false, false), Pick::File);
        assert_eq!(pick(false, true, true, true), Pick::Keychain);
    }

    #[test]
    fn termada_home_uses_its_own_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(SecretHome::Termada(dir.path().to_path_buf()));
        let file = dir.path().join("secrets.toml");
        assert!(
            store.describe().contains(&file.display().to_string()),
            "{}",
            store.describe()
        );
        store.set("archive-identity", "x").unwrap();
        assert!(file.exists());
    }
}
