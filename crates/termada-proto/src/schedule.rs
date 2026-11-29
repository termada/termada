//! Prompts the daemon gives agents later, once or again and again.

use serde::{Deserialize, Serialize};

use crate::PaneId;

/// A prompt given at a set time, kept by its name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    /// Its name, one of a kind on the machine.
    pub name: String,
    /// The pane of the agent that set it, which hears how each run went.
    pub by: Option<PaneId>,
    /// What it does with its prompt.
    pub does: Scheduled,
    /// The prompt.
    pub prompt: String,
    /// The paired machine it works on, by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// How long after each run it runs again, such as `1h` or `1 day`;
    /// it runs once without.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every: Option<String>,
    /// When it runs next (Unix milliseconds).
    pub next_ms: i64,
}

/// What a schedule does with its prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Scheduled {
    /// Sends it to the agent named `to`, or to the agent that set it.
    Message { to: Option<String> },
    /// Starts an agent of kind `agent` with it as its task, in `folder` or
    /// the folder of the agent that set it, in a worktree of its own with
    /// `worktree`.
    Start {
        agent: String,
        folder: Option<String>,
        worktree: bool,
    },
}
