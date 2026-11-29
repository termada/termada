//! Whether the running program was replaced on disk by a new install, so
//! a long-running window or server can start again from the new build.

use std::path::{Path, PathBuf};

use termada_support::fs::{FileId, file_id, is_executable};

/// The binary a program started from: its path and what the file was then.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binary {
    path: PathBuf,
    file: FileId,
}

impl Binary {
    /// The running binary, when its path and file can be read.
    pub fn current() -> Option<Self> {
        let path = std::env::current_exe().ok()?;
        let file = file_id(&path)?;
        Some(Self { path, file })
    }

    /// Where it was.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// True when another executable file now sits at the path.
    pub fn replaced(&self) -> bool {
        is_executable(&self.path) && file_id(&self.path).is_some_and(|now| now != self.file)
    }
}
