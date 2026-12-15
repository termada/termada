//! Termada's own methods: turns and what they changed,
//! agents' requests, paired machines, the briefing, and messages between
//! agents. Each answers as the `termada` command of the same name does,
//! and carries Termada's records as that command's `--json` prints them.

use serde::{Deserialize, Serialize};

use super::is_false;

/// `turn.list`: turns, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TurnListParams {
    /// Only this pane's turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane_id: Option<String>,
}

/// Target one turn, by its ID or a unique prefix of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TurnTarget {
    pub turn_id: String,
}

/// `turn.diff`: what a turn changed, as a patch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TurnDiffParams {
    pub turn_id: String,
    /// Every file that changed during the turn, not only the agent's.
    #[serde(default, skip_serializing_if = "is_false")]
    pub also: bool,
}

/// `turn.restore_plan`: what restoring a turn would change, without
/// changing it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TurnRestorePlanParams {
    pub turn_id: String,
    /// The worktree's top folder; left out, the one review follows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
}

/// `turn.restore`: put files from a restore plan back to before the turn.
/// The worktree is saved first, so `turn.restore_undo` brings them back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TurnRestoreParams {
    pub turn_id: String,
    /// The plan's `files`.
    pub files: Vec<String>,
    /// The plan's `top`; left out, the worktree review follows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
}

/// `review.diff`: a pane's changes, as the review panel shows them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ReviewDiffParams {
    pub pane_id: String,
    /// `uncommitted`, `branch`, `session`, or a turn's ID.
    pub scope: String,
    /// The worktree's top folder; left out, the one review follows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    /// Leave out changes that only touch whitespace.
    #[serde(default, skip_serializing_if = "is_false")]
    pub hide_whitespace: bool,
}

/// `review.file`: a file's lines in the pane's worktree, or as a turn left
/// it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ReviewFileParams {
    pub pane_id: String,
    /// Relative to the repository's top folder.
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
}

/// `comment.add`: queue a comment on a file or lines of a diff for the
/// pane's agent. `comment.send` delivers the queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct CommentAddParams {
    pub pane_id: String,
    /// `uncommitted`, `branch`, `session`, or a turn's ID.
    pub scope: String,
    /// The worktree's top folder; left out, the one review follows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    /// Relative to the worktree's top folder.
    pub path: String,
    /// Left out, the comment is on the whole file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<CommentLines>,
    pub text: String,
}

/// Lines of a diff, inclusive, counted from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct CommentLines {
    pub start: u32,
    pub end: u32,
    /// Which side the numbers count on.
    #[serde(default)]
    pub side: CommentSide,
}

/// A side of a diff.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum CommentSide {
    /// The file after the change.
    #[default]
    New,
    /// The file before it.
    Old,
}

/// A comment, by its ID or the start of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct CommentTarget {
    pub comment_id: String,
}

/// `comment.edit`: change a queued comment's text. A comment being sent
/// or delivered can no longer change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct CommentEditParams {
    /// Its ID or the start of it.
    pub comment_id: String,
    pub text: String,
}

/// `request.list`: what agents are asking now, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RequestListParams {
    /// Also list requests resolved in the last day.
    #[serde(default, skip_serializing_if = "is_false")]
    pub all: bool,
}

/// `request.get`: one request, by its ID or the start of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RequestTarget {
    pub request_id: String,
}

/// `request.answer`: one decision, as `termada request answer` takes it.
/// The first answer from anywhere wins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RequestAnswerParams {
    pub request_id: String,
    /// Allow the tool, or approve the plan.
    #[serde(default, skip_serializing_if = "is_false")]
    pub allow: bool,
    /// Deny the tool, or send the plan back.
    #[serde(default, skip_serializing_if = "is_false")]
    pub deny: bool,
    /// What the agent should do instead, with `deny`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Options chosen, as `QUESTION=LABEL`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choose: Vec<String>,
    /// Typed answers, as `QUESTION=TEXT`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub text: Vec<String>,
}

/// `briefing.get`: what happened, here and on every paired machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct BriefingGetParams {
    /// Since this time, in Unix milliseconds; else since the last briefing
    /// a window closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<i64>,
}

/// Delivery mode for `agent.message` when the target agent is actively working.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum AgentMessageMode {
    /// Deliver immediately when idle, steer mid-turn when working, or queue if blocked.
    #[default]
    Auto,
    /// Inject immediately into an active turn (via hook context or live PTY steer).
    Steer,
    /// Queue for the next idle turn boundary without interrupting or blocking.
    Queue,
    /// Interrupt an active turn (`Esc`) and deliver immediately once idle.
    Interrupt,
}

/// `agent.message`: send a message to an agent, delivering immediately,
/// steering mid-turn, queueing, or interrupting according to `mode`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentMessageParams {
    /// The agent's name, pane, or session.
    pub target: String,
    pub text: String,
    /// How to deliver when the target is working (`auto`, `steer`, `queue`, or `interrupt`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<AgentMessageMode>,
    /// The sender's pane, when the sender is an agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_pane_id: Option<String>,
}
