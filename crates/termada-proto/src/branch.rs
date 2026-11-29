//! Where a chat's branch stands, for the chat card: what is changed, what
//! is committed but not pushed, and what its base does not have yet.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// The answer to `Query::Branch`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchReply {
    /// Where the branch stands, when the chat is in a repository.
    pub status: Option<BranchStatus>,
    /// Why there is none, in words for the reader.
    pub problem: Option<String>,
}

/// Where a chat's branch stands.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchStatus {
    /// The checkout's top folder.
    pub top: PathBuf,
    /// The branch checked out; `None` when `HEAD` is detached.
    pub branch: Option<String>,
    /// The branch's upstream, such as `origin/fix`.
    pub upstream: Option<String>,
    /// Commits the branch has that its upstream does not.
    pub ahead: u32,
    /// Commits the upstream has that the branch does not.
    pub behind: u32,
    /// Files changed, staged or not, untracked included.
    pub changed: u32,
    /// Files with staged changes.
    pub staged: u32,
    /// True when the repository has a remote.
    pub has_remote: bool,
    /// The branch it is compared against, as the review panel picks it.
    pub base: Option<String>,
    /// True when the branch is its base, such as `main`.
    pub on_base: bool,
    /// Commits the branch has that its base does not.
    pub past_base: u32,
}
