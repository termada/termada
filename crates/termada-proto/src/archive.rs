//! Archived sessions: what the model keeps of a session once its records
//! and transcript are in a bundle and its pane is closed.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::ids::SessionId;
use crate::model::Session;

/// Where an archived session's bundle is and what it holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveEntry {
    /// The bundle file.
    pub bundle: PathBuf,
    /// Its size in bytes.
    pub size: u64,
    /// Its SHA-256, lowercase hex.
    pub sha256: String,
    /// When it was written (Unix milliseconds).
    pub created_ms: i64,
}

/// A session in the archive: enough to list, search, and bring it back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchivedSession {
    /// The session as it was when archived.
    pub session: Session,
    /// The folder it worked in.
    pub project: PathBuf,
    /// Its title.
    pub title: Option<String>,
    /// When its first turn started (Unix milliseconds).
    pub first_ms: Option<i64>,
    /// When its last turn ended (Unix milliseconds).
    pub last_ms: Option<i64>,
    /// The agent's last summary.
    pub summary: Option<String>,
    /// How many turns it had.
    pub turns: u32,
    /// The agent session it was forked from, when that must come back
    /// first.
    pub base: Option<String>,
    /// The bundle.
    pub entry: ArchiveEntry,
    /// Its copy in each store the project's rule sent it to, by store
    /// name.
    #[serde(default)]
    pub uploads: BTreeMap<String, Upload>,
    /// When the local bundle was removed because the rule's days were up
    /// and every store had it (Unix milliseconds); unarchive downloads it.
    #[serde(default)]
    pub bundle_removed_ms: Option<i64>,
    /// The agent's own files the bundle holds, at their original paths.
    pub files: Vec<AgentFile>,
    /// When the agent's files were removed from this machine to free
    /// space (Unix milliseconds); unarchive puts them back.
    #[serde(default)]
    pub freed_ms: Option<i64>,
    /// The linked git worktree it worked in, so unarchive can check its
    /// branch out there again once the worktree is removed.
    #[serde(default)]
    pub worktree: Option<ArchivedWorktree>,
}

/// A linked git worktree, as an archived session's records keep it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchivedWorktree {
    /// The repository's main checkout.
    pub main: PathBuf,
    /// The worktree's top folder.
    pub top: PathBuf,
    /// The branch it had checked out.
    pub branch: String,
}

/// One of the agent's own files in a bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentFile {
    /// Where the agent keeps it.
    pub path: PathBuf,
    /// Its length in bytes when archived.
    pub size: u64,
    /// Its SHA-256 when archived, lowercase hex.
    pub sha256: String,
}

/// What freeing local transcripts would do: the dry run the user
/// confirms.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreePlan {
    /// The sessions whose files would be removed, newest first.
    pub sessions: Vec<FreeSession>,
    /// The sessions their rule would free that stay, and why.
    pub refused: Vec<FreeRefusal>,
}

/// One session's files a free would remove.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreeSession {
    pub session: SessionId,
    /// Its title.
    pub title: Option<String>,
    /// The files, each checked against the bundle.
    pub files: Vec<PathBuf>,
    /// Their size in bytes.
    pub bytes: u64,
}

/// A session whose files stay, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreeRefusal {
    pub session: SessionId,
    /// Its title.
    pub title: Option<String>,
    /// Why its files stay.
    pub reason: String,
}

/// A bundle's copy in one store: waiting, part-way, failed, or read back
/// and checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Upload {
    /// The object's name in the bucket.
    pub key: String,
    /// The multipart upload in progress, so a later attempt resumes it.
    pub upload_id: Option<String>,
    /// The IDs of its parts 1 to n, in order.
    pub parts: Vec<String>,
    /// When the copy was read back and matched (Unix milliseconds).
    pub verified_ms: Option<i64>,
    /// Why the last attempt failed.
    pub error: Option<String>,
}

impl Upload {
    /// A copy not started yet, to go to `key`.
    pub fn waiting(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            upload_id: None,
            parts: Vec::new(),
            verified_ms: None,
            error: None,
        }
    }
}
