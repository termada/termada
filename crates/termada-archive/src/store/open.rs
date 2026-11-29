//! A store ready to use, whichever kind it is: an S3-compatible service
//! or a paired machine over Termada Link. Uploads, the read-back check,
//! unarchive downloads, and the probe go through here.

use std::io::Cursor;
use std::path::Path;

use termada_config::{StoreConfig, StoreKind};
use termada_link::store::{MachineStore, Reach};
use termada_proto::SessionId;

use super::remote::{download_begin, download_end};
use super::{AwsFiles, Credentials, Progress, Remote, StoreError, UploadStep, credentials, region};
use crate::secrets::SecretStore;

/// What reaches a store: a cloud key, or a paired machine.
#[derive(Debug, Clone)]
pub enum Access {
    /// An S3-compatible service's key.
    Key(Credentials),
    /// The paired machine.
    Machine(Reach),
}

/// What reaches `config`: its key, or how to reach the paired machine it
/// names.
pub fn access(
    config: &StoreConfig,
    secrets: &dyn SecretStore,
    aws: &AwsFiles,
) -> Result<Access, StoreError> {
    if config.kind != StoreKind::Machine {
        return credentials(config, secrets, aws).map(Access::Key);
    }
    let setup = |message: String| StoreError::Setup {
        store: config.name.clone(),
        message,
    };
    let machine = config
        .machine
        .as_deref()
        .ok_or_else(|| setup("it names no machine".into()))?;
    let dirs = termada_config::dirs()
        .ok_or_else(|| setup("cannot find Termada's folders: set HOME or TERMADA_HOME".into()))?;
    termada_link::paired::reach(&dirs.data, &dirs.state, machine)
        .map(Access::Machine)
        .map_err(setup)
}

/// An open store.
#[derive(Debug)]
pub enum Opened {
    /// An S3-compatible service.
    Cloud(Remote),
    /// A paired machine.
    Machine {
        /// The store's name.
        store: String,
        /// The connection to the machine.
        machine: MachineStore,
    },
}

impl Opened {
    /// Opens `config` with `access`; a paired machine is dialed now.
    pub async fn open(
        config: &StoreConfig,
        access: Access,
        aws: &AwsFiles,
    ) -> Result<Self, StoreError> {
        match access {
            Access::Key(creds) => {
                Remote::open(config, &creds, &region(config, aws)).map(Self::Cloud)
            }
            Access::Machine(reach) => MachineStore::connect(&reach)
                .await
                .map(|machine| Self::Machine {
                    store: config.name.clone(),
                    machine,
                })
                .map_err(|cause| StoreError::Unreachable {
                    endpoint: reach.name.clone(),
                    cause,
                }),
        }
    }

    /// Writes, reads back, lists, and deletes a 1 KB object.
    pub async fn probe(&self) -> Result<(), StoreError> {
        let machine = match self {
            Self::Cloud(remote) => return remote.probe().await,
            Self::Machine { machine, .. } => machine,
        };
        let failed = |message| self.failed(message);
        let key = format!("termada-probe-{}", SessionId::new());
        let bytes: Vec<u8> = (0..1024_u32).map(|i| (i % 251) as u8).collect();
        machine
            .put_from(Cursor::new(&bytes), 1024, &key)
            .await
            .map_err(failed)?;
        let mut back = Vec::new();
        let read = machine.get_into(&key, &mut back).await.map_err(failed);
        let listed = machine.list().await.map_err(failed);
        let deleted = machine.delete(&key).await.map_err(failed);
        read?;
        if back != bytes {
            return Err(self.mismatch());
        }
        if !listed?.contains(&key) {
            return Err(failed("the probe file was written but not listed".into()));
        }
        deleted
    }

    /// Uploads `file` to `key`, going on from where an earlier attempt
    /// stopped: the recorded parts for a cloud store, what the machine
    /// holds for a paired machine.
    pub async fn upload(
        &self,
        file: &Path,
        key: &str,
        resume: Progress,
        on: &mut (dyn FnMut(UploadStep) + Send),
    ) -> Result<(), StoreError> {
        match self {
            Self::Cloud(remote) => remote.upload(file, key, resume, on).await,
            Self::Machine { machine, .. } => {
                on(UploadStep::Started { upload_id: None });
                machine.put(file, key).await.map_err(|m| self.failed(m))
            }
        }
    }

    /// Checks the store's copy of `key` against `sha256`: read back here
    /// from a cloud store, hashed by the machine from its disk.
    pub async fn verify(&self, key: &str, sha256: &str) -> Result<(), StoreError> {
        match self {
            Self::Cloud(remote) => remote.verify(key, sha256).await,
            Self::Machine { machine, .. } => {
                let (got, _) = machine.check(key).await.map_err(|m| self.failed(m))?;
                if got == sha256 {
                    Ok(())
                } else {
                    Err(self.mismatch())
                }
            }
        }
    }

    /// Downloads `key` to `to`: written beside it, checked against
    /// `sha256`, then renamed into place.
    pub async fn download(&self, key: &str, to: &Path, sha256: &str) -> Result<(), StoreError> {
        match self {
            Self::Cloud(remote) => remote.download(key, to, sha256).await,
            Self::Machine { machine, .. } => {
                let (temp, mut file) = download_begin(to)?;
                let got = machine
                    .get_into(key, &mut file)
                    .await
                    .map_err(|m| self.failed(m));
                download_end(got, sha256, (temp, file), to, || self.mismatch())
            }
        }
    }

    fn name(&self) -> &str {
        match self {
            Self::Cloud(remote) => &remote.name,
            Self::Machine { store, .. } => store,
        }
    }

    fn failed(&self, message: String) -> StoreError {
        StoreError::Other {
            store: self.name().to_owned(),
            message,
        }
    }

    fn mismatch(&self) -> StoreError {
        StoreError::Mismatch {
            store: self.name().to_owned(),
        }
    }
}
