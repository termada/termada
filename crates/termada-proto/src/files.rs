//! The review panel's Files tab: the repository's files at the worktree, a
//! turn, or a commit, one file's text, and the history to pick from.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::diff::ToneSpan;
use crate::ids::TurnId;

/// The most files a listing carries; a larger repository is cut short.
pub const FILES_LIMIT: usize = 20_000;

/// Where the files are read from.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum FilesAt {
    /// The worktree as it is now.
    #[default]
    Worktree,
    /// A turn's end checkpoint, or the worktree while the turn runs.
    Turn(TurnId),
    /// A commit or branch, by any name git resolves.
    Commit(String),
}

/// The files at a place.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilesReply {
    /// The worktree's top folder; `None` outside a repository.
    pub top: Option<PathBuf>,
    /// Where they were read.
    pub at: FilesAt,
    /// That place in words: `worktree`, `turn 3`, `abc1234 Fix the store`.
    pub label: String,
    /// Paths relative to `top`, sorted.
    pub files: Vec<PathBuf>,
    /// The repository had more than [`FILES_LIMIT`] files.
    pub truncated: bool,
    /// Files changed there: in the worktree against `HEAD`, in a commit
    /// against its parent, in a turn by the turn. Sorted, so clients can
    /// look a file up without scanning.
    pub changed: Vec<PathBuf>,
    /// Why there are no files, in words for the reader.
    pub problem: Option<String>,
}

/// One file's text, line by line, with its syntax tones.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileText {
    /// The lines, without line endings.
    pub lines: Vec<String>,
    /// Tones per line; empty when the file is not coloured.
    pub tones: Vec<Vec<ToneSpan>>,
    /// Why no text is shown: a binary file, a large one, or a missing one.
    pub note: Option<String>,
}

/// One commit in the history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitInfo {
    /// Its full ID.
    pub id: String,
    /// The first line of its message.
    pub subject: String,
    /// Its author's name.
    pub author: String,
    /// When it was authored (Unix milliseconds).
    pub at_ms: i64,
}

/// What the Files tab can browse besides the worktree and turns.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct History {
    /// Branches, as the base picker lists them.
    pub branches: Vec<String>,
    /// The newest commits of `HEAD`, newest first.
    pub commits: Vec<CommitInfo>,
}
