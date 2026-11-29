//! Adding, testing, and removing archive stores: the work behind `termada
//! storage` and the client's Archive storage screen. A store is saved only
//! after its probe passes; its key goes in the secret store, or stays in a
//! named AWS profile. This runs in the process the user typed the key
//! into, so a key never crosses the daemon's socket.

use std::path::Path;

use termada_config::{ConfigError, StoreConfig};

use crate::ArchiveError;
use crate::secrets::{self, SecretStore};
use termada_config::StoreKind;

use crate::store::{self, Access, AwsFiles, Credentials, Opened, StoreError};

/// Why a store could not be added, tested, or removed.
#[derive(Debug, thiserror::Error)]
pub enum SetupError {
    /// A request Termada will not carry out, with the reason.
    #[error("{0}")]
    Refused(String),
    /// The config file could not be read or changed.
    #[error("{}", plain(.0))]
    Config(#[from] ConfigError),
    /// The store failed or could not be reached.
    #[error("{store}: {source}")]
    Store {
        /// The store's name.
        store: String,
        /// What failed.
        source: StoreError,
    },
    /// The secret store failed.
    #[error(transparent)]
    Secrets(#[from] ArchiveError),
    /// The config file could not be written.
    #[error("cannot write {}: {source}", path.display())]
    Write {
        /// The file.
        path: std::path::PathBuf,
        /// Why.
        source: std::io::Error,
    },
}

/// Refuses `store` before a key is asked for: its name is taken, or the
/// config would not load with it.
pub fn check_new(config: &Path, store: &StoreConfig) -> Result<(), SetupError> {
    with_store(config, store).map(drop)
}

/// The config file's text with `store` added, after [`check_new`]'s checks.
fn with_store(config: &Path, store: &StoreConfig) -> Result<String, SetupError> {
    let text = read_text(config)?;
    if termada_config::parse(&text, config)?
        .config
        .archive
        .store(&store.name)
        .is_some()
    {
        return Err(SetupError::Refused(format!(
            "a store named {0} exists already: remove it first with `termada storage remove {0}`",
            store.name
        )));
    }
    Ok(termada_config::add_store(&text, store, config)?)
}

/// Adds `store` with `key`, or with its AWS profile's key when `key` is
/// `None`, or, for a paired machine, with no key: probes it, keeps the key
/// in the secret store, then writes the config file. Nothing is kept when
/// any step fails; a key given with a profile or for a machine is
/// refused before anything runs.
pub fn add(config: &Path, store: &StoreConfig, key: Option<Credentials>) -> Result<(), SetupError> {
    if key.is_some() && store.profile.is_some() {
        return Err(SetupError::Refused(
            "give an AWS profile or an access key, not both".into(),
        ));
    }
    if key.is_some() && store.kind == StoreKind::Machine {
        return Err(SetupError::Refused(
            "a paired machine takes no access key: its pairing is the key".into(),
        ));
    }
    let out = with_store(config, store)?;
    let secrets = secret_store()?;
    let access = match key {
        Some(key) => Access::Key(key),
        None if store.profile.is_some() || store.kind == StoreKind::Machine => {
            access(store, secrets.as_ref())?
        }
        None => {
            return Err(SetupError::Refused(
                "an access key ID and its secret, or an AWS profile, are needed".into(),
            ));
        }
    };
    let kept = match &access {
        Access::Key(creds) if store.profile.is_none() => Some(creds.to_secret()),
        _ => None,
    };
    probe_with(store, access)?;
    let secret = store::secret_name(&store.name);
    if let Some(text) = &kept {
        secrets.set(&secret, text)?;
    }
    if let Err(e) = termada_config::save(config, &out) {
        if kept.is_some() {
            let _ = secrets.remove(&secret);
        }
        return Err(SetupError::Write {
            path: config.to_path_buf(),
            source: e,
        });
    }
    Ok(())
}

/// Tests the store called `name` again with its kept key or its machine.
pub fn probe(config: &Path, name: &str) -> Result<(), SetupError> {
    let store = load(config)?
        .archive
        .store(name)
        .cloned()
        .ok_or_else(|| no_store(name))?;
    let access = access(&store, secret_store()?.as_ref())?;
    probe_with(&store, access)
}

/// Writes, reads back, lists, and deletes a small object in `store`
/// through `access`, waiting for the answer.
pub fn probe_with(store: &StoreConfig, access: Access) -> Result<(), SetupError> {
    let failed = |source| SetupError::Store {
        store: store.name.clone(),
        source,
    };
    let aws = AwsFiles::from_env();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| SetupError::Refused(format!("cannot start the probe: {e}")))?
        .block_on(async { Opened::open(store, access, &aws).await?.probe().await })
        .map_err(failed)
}

/// Removes the store called `name` from the config file and its key from
/// the secret store; refused while a rule sends to it.
pub fn remove(config: &Path, name: &str) -> Result<(), SetupError> {
    let text = read_text(config)?;
    let out = termada_config::remove_store(&text, name, config)?;
    termada_config::save(config, &out).map_err(|source| SetupError::Write {
        path: config.to_path_buf(),
        source,
    })?;
    secret_store()?.remove(&store::secret_name(name))?;
    Ok(())
}

fn access(store: &StoreConfig, secrets: &dyn SecretStore) -> Result<Access, SetupError> {
    store::access(store, secrets, &AwsFiles::from_env()).map_err(|source| SetupError::Store {
        store: store.name.clone(),
        source,
    })
}

fn read_text(path: &Path) -> Result<String, SetupError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(source) => Err(ConfigError::Read {
            path: path.to_path_buf(),
            source,
        }
        .into()),
    }
}

fn load(path: &Path) -> Result<termada_config::Config, SetupError> {
    Ok(termada_config::load(path)?.config)
}

fn secret_store() -> Result<Box<dyn SecretStore>, SetupError> {
    secrets::secret_home().map(secrets::open).ok_or_else(|| {
        SetupError::Refused("cannot find the config folder: set HOME or TERMADA_HOME".into())
    })
}

fn no_store(name: &str) -> SetupError {
    SetupError::Refused(format!(
        "no store is named {name}; list them with `termada storage list`"
    ))
}

/// A config refusal in words for a command, without the file advice.
fn plain(e: &ConfigError) -> String {
    match e {
        ConfigError::Value { message, .. } => message.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use termada_config::StoreKind;

    use super::*;

    #[test]
    fn a_key_and_a_profile_together_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        let store = StoreConfig {
            name: "aws".into(),
            kind: StoreKind::S3,
            bucket: "b".into(),
            machine: None,
            region: Some("eu-west-1".into()),
            endpoint: None,
            account: None,
            prefix: "termada/".into(),
            profile: Some("work".into()),
        };
        let key = Credentials {
            access_key_id: "K".into(),
            secret_access_key: "S".into(),
            session_token: None,
        };
        let err = add(&config, &store, Some(key)).unwrap_err().to_string();
        assert!(err.contains("not both"), "{err}");
        assert!(!config.exists());
    }
}
