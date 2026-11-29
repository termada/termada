//! Termada's archive: one session as one encrypted, checksummed bundle
//! file, the archive key that opens it, and the secret store that keeps
//! the key.

pub mod bundle;
pub mod keys;
pub mod records;
pub mod secrets;
pub mod setup;
pub mod store;

use std::path::PathBuf;

/// Why an archive step failed, in words for the reader.
#[derive(Debug, thiserror::Error)]
pub enum ArchiveError {
    /// A recovery key that does not read as an archive key.
    #[error("that recovery key does not read as a Termada archive key: {0}")]
    RecoveryKey(String),
    /// The secret store failed.
    #[error("the secret store ({store}) failed: {message}")]
    Secrets {
        /// Which store.
        store: String,
        /// What it said.
        message: String,
    },
    /// The bundle was encrypted to a key this machine does not hold.
    #[error(
        "the bundle {} was encrypted to another archive key: use the recovery key of the machine that made it",
        .0.display()
    )]
    WrongKey(PathBuf),
    /// The bundle does not read back whole.
    #[error("the bundle {} is damaged ({why}): use another copy of it", bundle.display())]
    Damaged {
        bundle: PathBuf,
        /// What failed.
        why: String,
    },
    /// A request Termada will not carry out, with the reason.
    #[error("{0}")]
    Refused(String),
    /// A file could not be read or written.
    #[error("cannot use {}: {source}", path.display())]
    Io {
        /// The file.
        path: PathBuf,
        /// The cause.
        source: std::io::Error,
    },
}

impl ArchiveError {
    /// An I/O failure on `path`.
    pub(crate) fn io(path: impl Into<PathBuf>) -> impl FnOnce(std::io::Error) -> Self {
        let path = path.into();
        move |source| Self::Io { path, source }
    }
}
