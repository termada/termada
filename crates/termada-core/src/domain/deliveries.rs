//! Comments and messages sent to an agent: queued, typed into its pane,
//! and confirmed once the agent shows it took them.

use std::collections::HashSet;

use crate::store::Decision;
use termada_proto::{
    AgentMessage, AgentState, CommandError, Comment, CommentId, CommentStatus, Event, FarSender,
    MessageId, MessageMode, MessageStatus, Model, PaneId, PaneStatus, ReplyBody, Sender, SessionId,
    StateSource,
};

use super::{decision, done, find_session, invalid, non_empty};

/// Sends the session's queued comments to its agent, when its pane runs here.
pub(super) fn send_comments(
    model: &Model,
    session: SessionId,
    now_ms: i64,
) -> Result<Decision, CommandError> {
    let s = find_session(model, session)?;
    if model
        .panes
        .get(&s.pane)
        .is_none_or(|p| matches!(p.status, PaneStatus::Exited { .. }) && !p.waits_to_resume())
    {
        return Err(CommandError::PaneExited);
    }
    let comments: Vec<CommentId> = model
        .comments_of(session)
        .into_iter()
        .filter(|c| c.status == CommentStatus::Queued)
        .map(|c| c.id)
        .collect();
    if comments.is_empty() {
        return Err(invalid("no comments to send"));
    }
    Ok(done(vec![Event::CommentsSending {
        comments,
        at_ms: now_ms,
    }]))
}

/// Queues `text` for the agent in pane `to`, from the agent in pane
/// `from` when there is one, delivered according to `mode`.
#[allow(clippy::too_many_arguments)]
pub(super) fn send_message(
    model: &Model,
    to: PaneId,
    from: Option<PaneId>,
    far: Option<&FarSender>,
    text: &str,
    mode: MessageMode,
    result_schema: Option<&str>,
    now_ms: i64,
) -> Result<Decision, CommandError> {
    let text = non_empty(text, "message")?;
    if result_schema.is_some_and(|s| s.len() > RESULT_LIMIT) {
        return Err(invalid(format!(
            "result_schema is over {} KB",
            RESULT_LIMIT / 1024
        )));
    }
    let result_schema = result_schema
        .map(|s| match serde_json::from_str::<serde_json::Value>(s) {
            Ok(schema @ serde_json::Value::Object(_)) => Ok(schema.to_string()),
            _ => Err(invalid("result_schema is not a JSON Schema object")),
        })
        .transpose()?;
    let pane = model
        .panes
        .get(&to)
        .ok_or_else(|| CommandError::not_found("pane", to))?;
    if matches!(pane.status, PaneStatus::Exited { .. }) && !pane.waits_to_resume() {
        return Err(CommandError::PaneExited);
    }
    let receiver = model
        .sessions
        .get(&pane.session)
        .filter(|s| s.agent.is_some())
        .ok_or_else(|| invalid(format!("pane {to} runs no agent")))?;
    if from == Some(to) {
        return Err(invalid("an agent cannot message itself"));
    }
    let sender = from.and_then(|pane| {
        let p = model.panes.get(&pane)?;
        let s = model.sessions.get(&p.session)?;
        Some(Sender {
            pane,
            session: s.id,
            name: p.label.clone().unwrap_or_else(|| pane.to_string()),
            agent: s.agent.clone()?,
        })
    });
    let message = AgentMessage {
        id: MessageId::new(),
        from: sender,
        from_far: far.cloned(),
        to: receiver.id,
        to_name: pane.label.clone().unwrap_or_else(|| to.to_string()),
        conversation: receiver.agent_session_id.clone(),
        text,
        mode,
        result_schema,
        result: None,
        handoff: None,
        status: MessageStatus::Waiting,
        reason: None,
        created_ms: now_ms,
        changed_ms: now_ms,
    };
    Ok(decision(
        ReplyBody::Message {
            message: message.id,
        },
        vec![Event::MessageQueued { message }],
    ))
}

/// Marks waiting messages addressed to `pane`'s session as delivered once
/// consumed directly (via `read_messages` or `wait_for_agent`), preventing
/// duplicate PTY delivery.
pub(super) fn ack_messages(
    model: &Model,
    pane: PaneId,
    ids: &[MessageId],
    now_ms: i64,
) -> Result<Decision, CommandError> {
    let session = model
        .session_in(pane)
        .ok_or_else(|| CommandError::not_found("pane", pane))?;
    let delivered: Vec<MessageId> = ids
        .iter()
        .copied()
        .filter(|id| {
            model.messages.get(id).is_some_and(|m| {
                m.to == session.id
                    && matches!(m.status, MessageStatus::Waiting | MessageStatus::Typed)
            })
        })
        .collect();
    if delivered.is_empty() {
        return Ok(done(Vec::new()));
    }
    Ok(done(vec![Event::MessagesDelivered {
        messages: delivered,
        at_ms: now_ms,
    }]))
}

/// The longest result an agent may give, as JSON.
const RESULT_LIMIT: usize = 64 * 1024;

/// Records `result` for the newest message to the agent in `pane` that asked
/// for one and has none yet, once it matches that message's schema.
pub(super) fn give_result(
    model: &Model,
    pane: PaneId,
    result: &str,
    now_ms: i64,
) -> Result<Decision, CommandError> {
    let session = model
        .session_in(pane)
        .ok_or_else(|| CommandError::not_found("pane", pane))?;
    let asked = model
        .messages
        .values()
        .filter(|m| m.to == session.id && m.result.is_none() && m.status != MessageStatus::Failed)
        .filter(|m| m.result_schema.is_some())
        .max_by_key(|m| (m.created_ms, m.id))
        .ok_or_else(|| invalid("no message asked you for a result"))?;
    if result.len() > RESULT_LIMIT {
        return Err(invalid(format!(
            "the result is over {} KB",
            RESULT_LIMIT / 1024
        )));
    }
    let value: serde_json::Value = serde_json::from_str(result)
        .map_err(|e| invalid(format!("the result is not JSON: {e}")))?;
    let schema: serde_json::Value =
        serde_json::from_str(asked.result_schema.as_deref().unwrap_or("{}")).unwrap_or_default();
    let problems = crate::json_schema::problems(&schema, &value);
    if !problems.is_empty() {
        return Err(invalid(format!(
            "the result does not match the schema: {}",
            problems.join("; ")
        )));
    }
    Ok(decision(
        ReplyBody::Message { message: asked.id },
        vec![Event::MessageAnswered {
            message: asked.id,
            result: value.to_string(),
            at_ms: now_ms,
        }],
    ))
}

/// A comment that can still change: queued, not on its way.
pub(super) fn queued_comment(model: &Model, id: CommentId) -> Result<&Comment, CommandError> {
    let c = model
        .comments
        .get(&id)
        .ok_or_else(|| CommandError::not_found("comment", id))?;
    if c.status != CommentStatus::Queued {
        return Err(invalid(
            "this comment is being sent or was delivered; it can no longer change",
        ));
    }
    Ok(c)
}

/// What one delivery types: a session's sent comments, or the messages
/// waiting for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parcel {
    /// Review comments the user sent.
    Comments(Vec<CommentId>),
    /// Messages from other agents.
    Messages(Vec<MessageId>),
}

impl Parcel {
    /// The event that takes the parcel out of delivery for `reason`:
    /// comments go back to the queue, messages fail.
    fn undelivered(&self, reason: String, at_ms: i64) -> Event {
        match self {
            Self::Comments(comments) => Event::CommentsReturned {
                comments: comments.clone(),
                reason,
                at_ms,
            },
            Self::Messages(messages) => Event::MessagesFailed {
                messages: messages.clone(),
                reason,
                at_ms,
            },
        }
    }
}

/// A parcel ready to type into an agent as one prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery {
    pub session: SessionId,
    /// Its pane.
    pub pane: PaneId,
    /// What it types.
    pub parcel: Parcel,
    /// The prompt that types it.
    pub prompt: String,
    /// True when injected mid-turn into a `Working` agent (confirmed as soon
    /// as Enter is sent, without waiting for a fresh `TurnStarted`).
    pub mid_turn: bool,
}

/// Each session's parcels waiting to be typed, with their prompt and the
/// conversations they were written for.
fn waiting_parcels(model: &Model) -> Vec<(SessionId, Parcel, String, Vec<Option<String>>)> {
    let mut sessions: Vec<SessionId> = model
        .comments
        .values()
        .filter(|c| c.status == CommentStatus::Sending)
        .map(|c| c.session)
        .chain(
            model
                .messages
                .values()
                .filter(|m| m.status == MessageStatus::Waiting)
                .map(|m| m.to),
        )
        .collect();
    sessions.sort();
    sessions.dedup();
    let mut parcels = Vec::new();
    for session in sessions {
        let comments: Vec<&Comment> = model
            .comments_of(session)
            .into_iter()
            .filter(|c| c.status == CommentStatus::Sending)
            .collect();
        if !comments.is_empty() {
            parcels.push((
                session,
                Parcel::Comments(comments.iter().map(|c| c.id).collect()),
                termada_proto::comment_prompt(&comments),
                comments.iter().map(|c| c.conversation.clone()).collect(),
            ));
        }
        let messages: Vec<&AgentMessage> = model
            .messages_to(session)
            .into_iter()
            .filter(|m| m.status == MessageStatus::Waiting)
            .collect();
        if !messages.is_empty() {
            parcels.push((
                session,
                Parcel::Messages(messages.iter().map(|m| m.id).collect()),
                termada_proto::message_prompt(&messages),
                messages.iter().map(|m| m.conversation.clone()).collect(),
            ));
        }
    }
    parcels
}

/// Whether anything still has to be typed for `session`'s agent.
pub(super) fn waiting(model: &Model, session: SessionId) -> bool {
    waiting_parcels(model).iter().any(|(to, ..)| *to == session)
}

/// Panes that wait to resume and have something to type, which starts them.
pub fn to_wake(model: &Model) -> Vec<PaneId> {
    waiting_parcels(model)
        .iter()
        .filter_map(|(to, ..)| model.panes.get(&model.sessions.get(to)?.pane))
        .filter(|p| p.waits_to_resume())
        .map(|p| p.id)
        .collect()
}

/// The parcels that can be typed now (the agent idle and not waiting on
/// the user), and the events for those that never can be: their pane
/// exited or another conversation took it over. One written before the
/// agent named its conversation goes to the conversation it names.
pub fn deliveries(model: &Model, now_ms: i64) -> (Vec<Delivery>, Vec<Event>) {
    let mut ready = Vec::new();
    let mut events = Vec::new();
    for (session, parcel, prompt, conversations) in waiting_parcels(model) {
        let s = model.sessions.get(&session);
        let pane = s.and_then(|s| model.panes.get(&s.pane));
        let never = |reason: &str| parcel.undelivered(format!("not delivered: {reason}"), now_ms);
        let (Some(s), Some(pane)) = (s, pane) else {
            events.push(never("the pane closed"));
            continue;
        };
        if pane.waits_to_resume() {
            continue;
        }
        if matches!(pane.status, PaneStatus::Exited { .. }) {
            events.push(never("the pane exited"));
        } else if pane.session != session
            || conversations
                .iter()
                .any(|c| c.is_some() && *c != s.agent_session_id)
        {
            events.push(never("the conversation changed"));
        } else if s.activity == AgentState::Idle && s.pending.is_none() {
            ready.push(Delivery {
                session,
                pane: pane.id,
                parcel,
                prompt,
                mid_turn: false,
            });
        } else if s.activity == AgentState::Working
            && s.pending.is_none()
            && let Parcel::Messages(all_ids) = parcel
        {
            // Only explicit `Steer` pastes into a working agent's live PTY.
            // `Auto` delivers safely mid-turn via inbox/wait/hook context and
            // falls back to idle delivery on turn end without touching live stdin.
            let steerable: Vec<&AgentMessage> = all_ids
                .iter()
                .filter_map(|id| model.messages.get(id))
                .filter(|m| m.status == MessageStatus::Waiting && m.mode == MessageMode::Steer)
                .collect();
            if !steerable.is_empty() {
                ready.push(Delivery {
                    session,
                    pane: pane.id,
                    parcel: Parcel::Messages(steerable.iter().map(|m| m.id).collect()),
                    prompt: termada_proto::message_prompt(&steerable),
                    mid_turn: true,
                });
            }
        }
    }
    (ready, events)
}

/// Working sessions with a valid `Waiting` message in [`MessageMode::Interrupt`]
/// that need `PaneCmd::Interrupt` (`Esc`) so delivery proceeds once idle.
pub fn interrupt_sessions(model: &Model) -> Vec<(MessageId, PaneId)> {
    let mut out = Vec::new();
    for m in model.messages.values() {
        if m.status != MessageStatus::Waiting || m.mode != MessageMode::Interrupt {
            continue;
        }
        let Some(s) = model.sessions.get(&m.to) else {
            continue;
        };
        if s.activity != AgentState::Working || s.pending.is_some() {
            continue;
        }
        let Some(pane) = model.panes.get(&s.pane) else {
            continue;
        };
        if !matches!(pane.status, PaneStatus::Running { .. }) || pane.session != s.id {
            continue;
        }
        if m.conversation
            .as_ref()
            .is_some_and(|c| Some(c) != s.agent_session_id.as_ref())
        {
            continue;
        }
        out.push((m.id, pane.id));
    }
    out.sort();
    out
}

/// Waiting `Auto` or `Steer` messages for `session` that can be injected
/// mid-turn via a `TakeNotices` agent's hook context reply.
pub(super) fn hook_steer_messages(model: &Model, session: SessionId) -> Vec<&AgentMessage> {
    let Some(s) = model.sessions.get(&session) else {
        return Vec::new();
    };
    let mut msgs: Vec<&AgentMessage> = model
        .messages_to(session)
        .into_iter()
        .filter(|m| {
            m.status == MessageStatus::Waiting
                && matches!(m.mode, MessageMode::Auto | MessageMode::Steer)
                && m.conversation
                    .as_ref()
                    .is_none_or(|c| Some(c) == s.agent_session_id.as_ref())
        })
        .collect();
    msgs.sort_by_key(|m| (m.created_ms, m.id));
    msgs
}

/// Marks a mid-turn steered parcel as delivered once pasted and submitted.
pub fn mid_turn_delivered(model: &Model, parcel: &Parcel, now_ms: i64) -> Vec<Event> {
    let Parcel::Messages(ids) = parcel else {
        return Vec::new();
    };
    let found: Vec<MessageId> =
        ids.iter()
            .copied()
            .filter(|id| {
                model.messages.get(id).is_some_and(|m| {
                    matches!(m.status, MessageStatus::Waiting | MessageStatus::Typed)
                })
            })
            .collect();
    if found.is_empty() {
        return Vec::new();
    }
    vec![Event::MessagesDelivered {
        messages: found,
        at_ms: now_ms,
    }]
}

/// The parcel's comments or messages still waiting to be typed, now typed.
pub fn typed(model: &Model, parcel: &Parcel, now_ms: i64) -> Vec<Event> {
    match parcel {
        Parcel::Comments(ids) => {
            with_status(model, ids, CommentStatus::Sending).map(|comments| Event::CommentsSent {
                comments,
                at_ms: now_ms,
            })
        }
        Parcel::Messages(ids) => {
            messages_with(model, ids, MessageStatus::Waiting).map(|messages| Event::MessagesTyped {
                messages,
                at_ms: now_ms,
            })
        }
    }
    .into_iter()
    .collect()
}

/// The parcel's comments or messages still waiting or claimed for typing, out
/// of delivery because typing failed.
pub fn not_typed(model: &Model, parcel: &Parcel, reason: &str, now_ms: i64) -> Vec<Event> {
    let failed = match parcel {
        Parcel::Comments(ids) => {
            let found: Vec<CommentId> = ids
                .iter()
                .filter(|id| {
                    model.comments.get(id).is_some_and(|c| {
                        matches!(c.status, CommentStatus::Sending | CommentStatus::Sent)
                    })
                })
                .copied()
                .collect();
            (!found.is_empty()).then_some(Parcel::Comments(found))
        }
        Parcel::Messages(ids) => {
            let found: Vec<MessageId> = ids
                .iter()
                .filter(|id| {
                    model.messages.get(id).is_some_and(|m| {
                        matches!(m.status, MessageStatus::Waiting | MessageStatus::Typed)
                    })
                })
                .copied()
                .collect();
            (!found.is_empty()).then_some(Parcel::Messages(found))
        }
    };
    failed
        .map(|p| p.undelivered(format!("not delivered: {reason}"), now_ms))
        .into_iter()
        .collect()
}

/// The parcel's comments or messages typed and still unconfirmed, out of
/// delivery; nothing is retyped.
pub fn unconfirmed(model: &Model, parcel: &Parcel, now_ms: i64) -> Vec<Event> {
    still(model, parcel, CommentStatus::Sent, MessageStatus::Typed)
        .map(|p| {
            let wait = crate::core::CONFIRM_WAIT.as_secs();
            p.undelivered(
                format!("not delivered: the agent did not confirm it within {wait} seconds"),
                now_ms,
            )
        })
        .into_iter()
        .collect()
}

/// The part of `parcel` still at `comment` or `message` status, if any.
fn still(
    model: &Model,
    parcel: &Parcel,
    comment: CommentStatus,
    message: MessageStatus,
) -> Option<Parcel> {
    match parcel {
        Parcel::Comments(ids) => with_status(model, ids, comment).map(Parcel::Comments),
        Parcel::Messages(ids) => messages_with(model, ids, message).map(Parcel::Messages),
    }
}

/// The comments of `ids` with `status`, if any.
fn with_status(model: &Model, ids: &[CommentId], status: CommentStatus) -> Option<Vec<CommentId>> {
    let found: Vec<CommentId> = ids
        .iter()
        .filter(|id| model.comments.get(id).is_some_and(|c| c.status == status))
        .copied()
        .collect();
    (!found.is_empty()).then_some(found)
}

/// The messages of `ids` with `status`, if any.
fn messages_with(
    model: &Model,
    ids: &[MessageId],
    status: MessageStatus,
) -> Option<Vec<MessageId>> {
    let found: Vec<MessageId> = ids
        .iter()
        .filter(|id| model.messages.get(id).is_some_and(|m| m.status == status))
        .copied()
        .collect();
    (!found.is_empty()).then_some(found)
}

/// `events` with each typed delivery they confirm: a turn whose prompt
/// holds the comments' or the messages' prompt (or that reports none), or,
/// for an agent known only from its screen or that reports no turns, the
/// agent starting to work. Some agents report the prompt with their own
/// text around it.
pub(super) fn confirm_deliveries(model: &Model, events: Vec<Event>, now_ms: i64) -> Vec<Event> {
    let moved: HashSet<SessionId> = events
        .iter()
        .filter_map(|e| super::turns::turn_session(model, e))
        .collect();
    let mut out = Vec::with_capacity(events.len());
    for event in events {
        let session = match &event {
            Event::TurnStarted { turn } => Some((turn.session, turn.prompt.as_deref())),
            Event::TurnReported { turn, prompt, .. } => model
                .turns
                .get(turn)
                .map(|t| (t.session, prompt.as_deref())),
            Event::SessionActivity {
                session,
                state: AgentState::Working,
                source: StateSource::ScreenGuess,
                ..
            } => Some((*session, None)),
            Event::SessionActivity {
                session,
                state: AgentState::Working,
                ..
            } if !moved.contains(session)
                && model
                    .sessions
                    .get(session)
                    .is_some_and(|s| !s.reports_turns) =>
            {
                Some((*session, None))
            }
            _ => None,
        }
        .map(|(session, prompt)| (session, prompt.map(termada_proto::normalised)));
        out.push(event);
        let Some((session, reported)) = session else {
            continue;
        };
        let holds = |typed: String| {
            reported
                .as_ref()
                .is_none_or(|p| p.contains(&termada_proto::normalised(&typed)))
        };
        let sent: Vec<&Comment> = model
            .comments_of(session)
            .into_iter()
            .filter(|c| c.status == CommentStatus::Sent)
            .collect();
        if !sent.is_empty() && holds(termada_proto::comment_prompt(&sent)) {
            out.push(Event::CommentsDelivered {
                comments: sent.iter().map(|c| c.id).collect(),
                at_ms: now_ms,
            });
        }
        let typed: Vec<&AgentMessage> = model
            .messages_to(session)
            .into_iter()
            .filter(|m| m.status == MessageStatus::Typed)
            .collect();
        if !typed.is_empty() && holds(termada_proto::message_prompt(&typed)) {
            out.push(Event::MessagesDelivered {
                messages: typed.iter().map(|m| m.id).collect(),
                at_ms: now_ms,
            });
        }
    }
    out
}
