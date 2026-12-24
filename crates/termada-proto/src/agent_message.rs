//! Messages between agents: one agent's note to another, queued on the
//! receiver's session and typed into it as a prompt once it is free.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::ids::{MessageId, PaneId, SessionId, TurnId};
use crate::model::{Model, Session};

/// How long a delivered or failed message stays in the model.
pub(crate) const MESSAGES_KEPT_MS: i64 = 24 * 3_600_000;

/// The agent that sent a message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sender {
    /// Its pane.
    pub pane: PaneId,
    /// Its session when it sent the message.
    pub session: SessionId,
    /// Its name, or its pane's ID when it has none.
    pub name: String,
    /// The agent, by manifest ID (`claude`, `codex`).
    pub agent: String,
}

/// An agent on another machine that sent a message or started a worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FarSender {
    /// Its name, or its pane's ID when it has none.
    pub name: String,
    /// The agent, by manifest ID (`claude`, `codex`).
    pub agent: String,
    /// Its machine's name, as that machine calls itself.
    pub machine: String,
    /// Its pane there; none from a Termada before protocol minor 44.
    #[serde(default)]
    pub pane: Option<PaneId>,
}

impl FarSender {
    /// What finds it on its machine: its pane, which keeps its ID when the
    /// agent is renamed and shares it with no other.
    pub fn address(&self) -> String {
        self.pane
            .map_or_else(|| self.name.clone(), |pane| pane.to_string())
    }

    /// Whether `other` is this same agent.
    pub fn is(&self, other: &Self) -> bool {
        self.machine == other.machine
            && match (self.pane, other.pane) {
                (Some(pane), Some(theirs)) => pane == theirs,
                _ => self.name == other.name,
            }
    }
}

/// The agent that started a worker: it hears when the worker finishes or
/// asks something, and may stop it or answer for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Lead {
    /// An agent on this machine, by its pane.
    Pane(PaneId),
    /// An agent on another machine.
    Far(FarSender),
}

/// Where a message is on its way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MessageStatus {
    /// Waiting for the receiver to be free.
    Waiting,
    /// Typed into the receiver; waiting for it to take it.
    Typed,
    /// The receiver took it as a prompt.
    Delivered,
    /// It never reached the receiver; the reason says why.
    Failed,
}

impl MessageStatus {
    /// The status in words: `waiting`, `typed`, `delivered`, `failed`.
    pub fn word(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Typed => "typed",
            Self::Delivered => "delivered",
            Self::Failed => "failed",
        }
    }
}

/// How a message should be delivered when the target agent is actively working.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageMode {
    /// Deliver immediately when idle; when the target is working, deliver
    /// cleanly mid-turn via inbox (`read_messages` / `wait_for_agent`) or
    /// hook context without touching live PTY stdin, falling back to idle
    /// delivery when the turn finishes.
    #[default]
    Auto,
    /// Inject immediately into an active turn (via hook notice or live PTY
    /// steer), or deliver now if idle.
    Steer,
    /// Queue for the next idle turn boundary without interrupting or steering.
    Queue,
    /// Interrupt an active turn (`Esc`) and deliver immediately once idle.
    Interrupt,
}

impl MessageMode {
    /// The mode in words: `auto`, `steer`, `queue`, `interrupt`.
    pub fn word(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Steer => "steer",
            Self::Queue => "queue",
            Self::Interrupt => "interrupt",
        }
    }

    /// True when this is the default `Auto` mode (omitted on the wire for
    /// backwards compatibility with older daemons).
    pub fn is_auto(&self) -> bool {
        *self == Self::Auto
    }
}

/// A chat offered to another agent, as it was when its agent asked. The
/// conversation itself stays in the transcript its agent saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handoff {
    /// The sender's conversation.
    pub conversation: String,
    /// The sender's last turn then, usually the one that asked.
    pub turn: Option<TurnId>,
    /// The agent to take over.
    pub agent: String,
    /// Where the sender saves its conversation.
    #[serde(default)]
    pub path: PathBuf,
    /// Where the conversation ended then.
    pub bytes: u64,
    /// The chat before the sender took it over, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub earlier: Vec<HandoffPart>,
}

/// What one agent wrote of a chat that changed hands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffPart {
    /// The agent.
    pub agent: String,
    /// Its conversation.
    pub conversation: String,
    /// Where it saves it.
    pub path: PathBuf,
    /// Where its part ends.
    pub to: u64,
}

impl Handoff {
    /// The whole chat, oldest first, ending with the work of `sender`.
    pub fn parts(&self, sender: &str) -> Vec<HandoffPart> {
        let mut parts = self.earlier.clone();
        parts.push(HandoffPart {
            agent: sender.to_owned(),
            conversation: self.conversation.clone(),
            path: self.path.clone(),
            to: self.bytes,
        });
        parts
    }

    /// Whether `source` has done nothing since: a later prompt to it, even a
    /// finished one, takes the offer back.
    pub fn current(&self, model: &Model, source: &Session) -> bool {
        source.agent_session_id.as_ref() == Some(&self.conversation)
            && model.turns_of(source.id).first().map(|t| t.id) == self.turn
    }
}

/// A message for an agent's session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMessage {
    /// ID.
    pub id: MessageId,
    /// The agent that sent it; `None` when it came from no agent's pane.
    pub from: Option<Sender>,
    /// The agent on another machine that sent it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_far: Option<FarSender>,
    /// The session it goes to.
    pub to: SessionId,
    /// The receiver's name when it was sent, or its pane's ID when it had
    /// none: what the sender knows it by, after its pane is gone too.
    #[serde(default)]
    pub to_name: String,
    /// The receiver's conversation when it was sent; another conversation
    /// in the same pane never receives it.
    pub conversation: Option<String>,
    /// What it says.
    pub text: String,
    /// Delivery mode when the receiver is working.
    #[serde(default, skip_serializing_if = "MessageMode::is_auto")]
    pub mode: MessageMode,
    /// The JSON Schema, as JSON, of the result the sender asks for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_schema: Option<String>,
    /// The result the receiver gave, as JSON, once it matched the schema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    /// The chat it offers its receiver; answered once the receiver takes over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<Handoff>,
    /// Where it is.
    pub status: MessageStatus,
    /// Why it failed.
    pub reason: Option<String>,
    /// When it was sent (Unix milliseconds).
    pub created_ms: i64,
    /// When it last changed.
    pub changed_ms: i64,
}

/// The prompt that sends `messages`, oldest first, each in its own
/// paragraph after the line naming its sender and how to reply.
pub fn message_prompt(messages: &[&AgentMessage]) -> String {
    let mut sorted = messages.to_vec();
    sorted.sort_by_key(|m| (m.created_ms, m.id));
    sorted
        .iter()
        .map(|m| match (&m.from, &m.from_far) {
            _ if m.handoff.is_some() => m.text.trim().to_owned(),
            (_, Some(far)) => format!(
                "[Message from agent \"{name}\" ({agent}) on {machine} through Termada. Reply \
                 with the send_message tool to \"{address}\"; Termada finds it on {machine}.] \
                 {text}",
                name = far.name,
                agent = far.agent,
                machine = far.machine,
                address = far.address(),
                text = m.text.trim()
            ),
            (Some(from), None) => format!(
                "[Message from agent \"{name}\" ({agent}) through Termada. Reply with the \
                 send_message tool to \"{pane}\", or run: termada agent message {pane} \
                 \"<reply>\"] {text}",
                name = from.name,
                agent = from.agent,
                pane = from.pane,
                text = m.text.trim()
            ),
            (None, None) => m.text.trim().to_owned(),
        } + &result_ask(m))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// What a message that asks for a result adds: how to give it.
fn result_ask(m: &AgentMessage) -> String {
    m.result_schema
        .as_deref()
        .map(|schema| {
            format!(
                "\n\nWhen you are done, give your result with the submit_result tool, as JSON \
                 that matches this JSON Schema: {schema} Without that tool, run: termada agent \
                 submit '<json>'"
            )
        })
        .unwrap_or_default()
}
