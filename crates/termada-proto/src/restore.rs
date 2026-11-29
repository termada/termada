//! Restoring a turn: putting the files the agent wrote back to how they
//! were before it, after saving the current state so it can be undone.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::ids::TurnId;
use crate::turn::Checkpoint;

/// A restore that was made and can be undone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Restore {
    /// The worktree just before the restore wrote anything.
    pub point: Checkpoint,
    /// The files it wrote or deleted, relative to the checkpoint's `top`.
    pub files: Vec<PathBuf>,
    /// When (Unix milliseconds).
    pub at_ms: i64,
}

/// What restoring a turn would change, for the user to confirm.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestorePlan {
    pub turn: TurnId,
    /// The files to write that differ now from before the turn, relative
    /// to `top`.
    pub files: Vec<PathBuf>,
    /// The files the start checkpoint left out for their size.
    pub unrestorable: Vec<PathBuf>,
    /// Whether `HEAD` moved since the turn started.
    pub head_moved: bool,
    /// The worktree it restores.
    #[serde(default)]
    pub top: PathBuf,
    /// Those of `files` changed since the agent's last turn there.
    #[serde(default)]
    pub edited_since: Vec<PathBuf>,
    /// Those of `files` the agent's edit tools did not report writing.
    #[serde(default)]
    pub unreported: Vec<PathBuf>,
    /// Changed files left alone because another agent worked in `top`.
    #[serde(default)]
    pub shared: Vec<PathBuf>,
    /// Files the agent wrote that git ignores, so no checkpoint holds.
    #[serde(default)]
    pub ignored: Vec<PathBuf>,
    /// Other worktrees the turn worked in, which this leaves alone.
    #[serde(default)]
    pub elsewhere: Vec<PathBuf>,
}
