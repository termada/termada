//! What Termada can do with an agent, as its manifest declares.

use serde::Deserialize;

/// One thing an agent supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ability {
    /// Its conversation can be copied so two panes each keep their own.
    SplitConversations,
    /// It can be made to save a conversation it stopped saving.
    SaveOnRequest,
    /// Its hooks can pass Termada's notices on to it.
    TakeNotices,
    /// It runs Termada's hooks only once the user approves them.
    ApproveHooks,
    /// It reports nothing until its first turn.
    SilentUntilFirstTurn,
}
