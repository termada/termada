//! Requests: an agent stopped to ask the user something. A request is
//! answered once, from wherever the answer lands first.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::ids::{PaneId, RequestId, SessionId};
use crate::model::PendingKind;

/// What an agent asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RequestKind {
    /// Permission to use a tool.
    Permission,
    /// One or more questions with options.
    Question,
    /// A plan to approve or send back.
    Plan,
}

impl RequestKind {
    /// The matching [`PendingKind`] for the session's row.
    pub fn pending_kind(self) -> PendingKind {
        match self {
            Self::Permission => PendingKind::Permission,
            Self::Question => PendingKind::Question,
            Self::Plan => PendingKind::Plan,
        }
    }
}

/// One choice the agent offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestOption {
    /// The agent's own label.
    pub label: String,
    /// The agent's explanation, when it gives one.
    pub description: Option<String>,
}

/// One question in a [`RequestKind::Question`] request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    /// The agent's ID for it, or its text when it has none.
    pub id: String,
    /// A short heading.
    pub header: Option<String>,
    /// The question.
    pub text: String,
    /// The choices, in the agent's order.
    pub options: Vec<RequestOption>,
    /// More than one choice may be picked.
    pub multi_select: bool,
    /// A typed answer is accepted.
    pub free_text: bool,
}

/// How an answer reaches the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnswerBy {
    /// The integration's hook waits and replies with the decision.
    Reply,
    /// Termada types the answer into the pane after checking the screen.
    Keys,
}

/// The fields an integration uses to name a request when it resolves it.
/// Unset fields match anything.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestMatch {
    /// The agent's own session ID.
    pub agent_session_id: Option<String>,
    /// The agent's turn or prompt ID.
    pub turn_id: Option<String>,
    /// The tool asked about.
    pub tool: Option<String>,
    /// A SHA-256 digest of the canonical tool input.
    pub input_digest: Option<String>,
}

impl RequestMatch {
    /// True when every field set in `other` equals this one's.
    pub fn matches(&self, other: &Self) -> bool {
        let same =
            |mine: &Option<String>, theirs: &Option<String>| theirs.is_none() || mine == theirs;
        same(&self.agent_session_id, &other.agent_session_id)
            && same(&self.turn_id, &other.turn_id)
            && same(&self.tool, &other.tool)
            && same(&self.input_digest, &other.input_digest)
    }
}

/// Where a request is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RequestStatus {
    /// Waiting for an answer.
    Pending,
    /// An answer is being typed into the pane.
    Answering,
    /// Answered from outside the pane.
    Answered,
    /// Answered in the agent's own pane.
    AnsweredInAgent,
    /// Let go with no decision (its hook's time ran out, or the daemon restarted).
    Released,
    /// Moot: the turn was interrupted or the agent ended.
    Cancelled,
    /// Typed, but the agent did not confirm it.
    Unconfirmed,
}

impl RequestStatus {
    /// Still waiting, or being answered.
    pub fn is_open(self) -> bool {
        matches!(self, Self::Pending | Self::Answering)
    }
}

impl fmt::Display for RequestStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Pending => "waiting",
            Self::Answering => "being answered",
            Self::Answered => "answered",
            Self::AnsweredInAgent => "answered in the pane",
            Self::Released => "released",
            Self::Cancelled => "cancelled",
            Self::Unconfirmed => "typed but not confirmed",
        })
    }
}

/// The answer to one question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionAnswer {
    /// The question's ID.
    pub id: String,
    /// The chosen labels.
    pub chosen: Vec<String>,
    /// A typed answer, where the question accepts one.
    pub text: Option<String>,
}

impl QuestionAnswer {
    /// The chosen labels and any typed text, joined with ", ".
    pub fn joined(&self) -> String {
        self.chosen
            .iter()
            .chain(self.text.as_ref())
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// A decision on a request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Answer {
    /// Allow the tool, or approve the plan.
    Allow,
    /// Deny the tool or send the plan back, with what to do instead.
    Deny {
        /// Told to the agent.
        message: Option<String>,
    },
    /// Answers to a question request.
    Answers(Vec<QuestionAnswer>),
}

/// How a request was resolved, or who is answering it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resolution {
    /// The status it reached.
    pub status: RequestStatus,
    /// The decision, when one was made outside the pane.
    pub answer: Option<Answer>,
    /// Where: `cli`, `phone`, `agent`, `daemon`.
    pub surface: String,
    /// Which device, when known.
    pub device: Option<String>,
    /// When (Unix milliseconds).
    pub at_ms: i64,
}

/// One request from an agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// ID.
    pub id: RequestId,
    /// The pane the agent runs in.
    pub pane: PaneId,
    /// The session that asked.
    pub session: SessionId,
    /// The agent, by manifest ID.
    pub agent: Option<String>,
    /// What it asks for.
    pub kind: RequestKind,
    /// One line, in the agent's words.
    pub title: String,
    /// More detail, such as a plan's text.
    pub body: Option<String>,
    /// The tool asked about.
    pub tool: Option<String>,
    /// The tool's input, as compact JSON.
    pub tool_input: Option<String>,
    /// The questions, for a question request.
    pub questions: Vec<Question>,
    /// How an answer reaches the agent.
    pub answer_by: AnswerBy,
    /// The fields the integration resolves it by.
    pub matcher: RequestMatch,
    /// Where it is.
    pub status: RequestStatus,
    /// Who answered or is answering, and how.
    pub resolution: Option<Resolution>,
    /// When it was opened (Unix milliseconds).
    pub opened_ms: i64,
    /// When a waiting hook is let go, if one waits.
    pub hold_until_ms: Option<i64>,
}
