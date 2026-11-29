//! Requests an agent waits on: answering them, settling the ones a
//! command makes moot, and releasing those the daemon could not deliver.

use crate::store::Decision;
use termada_proto::{
    Answer, AnswerBy, CommandError, CommentId, CommentStatus, Event, MessageId, MessageStatus,
    Model, ReplyBody, Request, RequestId, RequestKind, RequestStatus, Resolution,
};

use super::decision;

/// `events` with each open request cancelled just before the event that
/// makes it moot: its pane exits, closes, or restarts, or another agent
/// takes the session over.
pub(super) fn cancel_moot_requests(model: &Model, events: Vec<Event>, now_ms: i64) -> Vec<Event> {
    // The model as `out` leaves it, copied only when an event needs it:
    // most decisions close, restart, and hand over nothing.
    let mut scratch: Option<Model> = None;
    let mut out = Vec::with_capacity(events.len());
    for event in events {
        let moot: Vec<RequestId> = match &event {
            Event::PaneExited { pane, .. }
            | Event::PaneClosed { pane }
            | Event::PaneRestarted { pane, .. } => as_left(&mut scratch, model, &out)
                .requests
                .values()
                .filter(|r| r.pane == *pane && r.status.is_open())
                .map(|r| r.id)
                .collect(),
            Event::SessionAgentChanged { session, .. } => {
                let now = as_left(&mut scratch, model, &out);
                // Naming the agent for the first time is not a takeover.
                if now.sessions.get(session).is_some_and(|s| s.agent.is_some()) {
                    now.open_requests(*session).map(|r| r.id).collect()
                } else {
                    Vec::new()
                }
            }
            _ => Vec::new(),
        };
        for id in moot {
            let cancel = resolution_event(id, RequestStatus::Cancelled, now_ms);
            if let Some(now) = &mut scratch {
                now.apply(&cancel);
            }
            out.push(cancel);
        }
        if let Some(now) = &mut scratch {
            now.apply(&event);
        }
        out.push(event);
    }
    out
}

/// `model` with `events` applied, made the first time it is asked for and
/// kept up to date by the caller after that.
pub(super) fn as_left<'a>(
    scratch: &'a mut Option<Model>,
    model: &Model,
    events: &[Event],
) -> &'a Model {
    scratch.get_or_insert_with(|| {
        let mut now = model.clone();
        for event in events {
            now.apply(event);
        }
        now
    })
}

/// A request reaching `status` without a decision, seen by the agent or
/// the daemon.
fn resolution_event(id: RequestId, status: RequestStatus, now_ms: i64) -> Event {
    let surface = match status {
        RequestStatus::Released => "daemon",
        _ => "agent",
    };
    Event::RequestResolved {
        id,
        resolution: Resolution {
            status,
            answer: None,
            surface: surface.into(),
            device: None,
            at_ms: now_ms,
        },
    }
}

/// The agent moved past request `r` (`status` is how it looks from the
/// agent's side). An answer being typed when that happens is the one the
/// agent took, so it stays answered from where it came.
pub(super) fn moved_past(r: &Request, status: RequestStatus, now_ms: i64) -> Event {
    if r.status == RequestStatus::Answering && status == RequestStatus::AnsweredInAgent {
        settled(r, RequestStatus::Answered, now_ms)
    } else {
        resolution_event(r.id, status, now_ms)
    }
}

/// `r`, being answered by keys, reaching `status` with its answer and who
/// gave it kept.
fn settled(r: &Request, status: RequestStatus, now_ms: i64) -> Event {
    let by = r.resolution.clone();
    Event::RequestResolved {
        id: r.id,
        resolution: Resolution {
            status,
            answer: by.as_ref().and_then(|x| x.answer.clone()),
            surface: by
                .as_ref()
                .map_or_else(|| "agent".into(), |x| x.surface.clone()),
            device: by.and_then(|x| x.device),
            at_ms: now_ms,
        },
    }
}

/// A typed answer the pane did not show the prompt for: `request` waits
/// again.
pub fn answer_failed(model: &Model, request: RequestId, reason: &str) -> Vec<Event> {
    model
        .requests
        .get(&request)
        .filter(|r| r.status == RequestStatus::Answering)
        .map(|r| Event::RequestAnswerFailed {
            id: r.id,
            reason: reason.to_owned(),
        })
        .into_iter()
        .collect()
}

/// After an answer was typed: `Answered` when the agent took it (its prompt
/// left the screen), `Unconfirmed` when it did not in time. Nothing when a
/// report settled it first.
pub fn confirm(model: &Model, request: RequestId, took: bool, now_ms: i64) -> Vec<Event> {
    let status = if took {
        RequestStatus::Answered
    } else {
        RequestStatus::Unconfirmed
    };
    model
        .requests
        .get(&request)
        .filter(|r| r.status == RequestStatus::Answering)
        .map(|r| settled(r, status, now_ms))
        .into_iter()
        .collect()
}

/// Releases `request` if it is still open: its waiting hook hung up or ran
/// out of time.
pub fn release(model: &Model, request: RequestId, now_ms: i64) -> Vec<Event> {
    model
        .requests
        .get(&request)
        .filter(|r| r.status.is_open())
        .map(|r| resolution_event(r.id, RequestStatus::Released, now_ms))
        .into_iter()
        .collect()
}

/// Why typed comments and messages nobody confirmed fail on daemon start.
const RESTARTED: &str = "not delivered: the daemon restarted before the agent confirmed it";

/// On daemon start: requests whose hook waited on a connection that is now
/// gone are released, and an answer that was being typed is unconfirmed,
/// since nobody is watching for the agent to take it. Other requests
/// answered by keys still can be.
pub fn released_on_start(model: &Model, now_ms: i64) -> Vec<Event> {
    let mut events: Vec<Event> = model
        .requests
        .values()
        .filter(|r| r.status.is_open())
        .filter_map(|r| match (r.answer_by, r.status) {
            (AnswerBy::Reply, _) => Some(resolution_event(r.id, RequestStatus::Released, now_ms)),
            (AnswerBy::Keys, RequestStatus::Answering) => {
                Some(settled(r, RequestStatus::Unconfirmed, now_ms))
            }
            (AnswerBy::Keys, _) => None,
        })
        .collect();
    // Typed comments nobody is confirming any more; untyped ones
    // resume.
    let sent: Vec<CommentId> = model
        .comments
        .values()
        .filter(|c| c.status == CommentStatus::Sent)
        .map(|c| c.id)
        .collect();
    if !sent.is_empty() {
        events.push(Event::CommentsReturned {
            comments: sent,
            reason: RESTARTED.into(),
            at_ms: now_ms,
        });
    }
    // Typed messages fail the same way; waiting ones resume.
    let typed: Vec<MessageId> = model
        .messages
        .values()
        .filter(|m| m.status == MessageStatus::Typed)
        .map(|m| m.id)
        .collect();
    if !typed.is_empty() {
        events.push(Event::MessagesFailed {
            messages: typed,
            reason: RESTARTED.into(),
            at_ms: now_ms,
        });
    }
    events
}

/// The first answer to an open request: a waiting hook's request resolves
/// at once; one answered by keys is marked as being typed.
pub(super) fn answer_request(
    model: &Model,
    id: RequestId,
    answer: &Answer,
    surface: &str,
    device: Option<&String>,
    now_ms: i64,
) -> Result<Decision, CommandError> {
    let r = model
        .requests
        .get(&id)
        .ok_or_else(|| CommandError::not_found("request", id))?;
    if !r.status.is_open() {
        let by = r.resolution.as_ref();
        return Err(CommandError::AlreadyResolved {
            status: r.status,
            surface: by.map(|x| x.surface.clone()).unwrap_or_default(),
            device: by.and_then(|x| x.device.clone()),
            at_ms: by.map_or(r.opened_ms, |x| x.at_ms),
        });
    }
    if let Some(by) = r
        .resolution
        .as_ref()
        .filter(|_| r.status == RequestStatus::Answering)
    {
        return Err(CommandError::AlreadyResolved {
            status: r.status,
            surface: by.surface.clone(),
            device: by.device.clone(),
            at_ms: by.at_ms,
        });
    }
    fits(r, answer)?;
    let event = match r.answer_by {
        AnswerBy::Reply => Event::RequestResolved {
            id,
            resolution: Resolution {
                status: RequestStatus::Answered,
                answer: Some(answer.clone()),
                surface: surface.to_owned(),
                device: device.cloned(),
                at_ms: now_ms,
            },
        },
        AnswerBy::Keys => Event::RequestAnswering {
            id,
            answer: answer.clone(),
            surface: surface.to_owned(),
            device: device.cloned(),
            at_ms: now_ms,
        },
    };
    let status = match r.answer_by {
        AnswerBy::Reply => RequestStatus::Answered,
        AnswerBy::Keys => RequestStatus::Answering,
    };
    Ok(decision(
        ReplyBody::Request {
            request: id,
            status,
        },
        vec![event],
    ))
}

/// Checks that `answer` is a decision `r` can take: allow or deny for a
/// permission or plan; for questions, known questions and labels.
fn fits(r: &Request, answer: &Answer) -> Result<(), CommandError> {
    let invalid = |reason: String| Err(CommandError::Invalid { reason });
    match (r.kind, answer) {
        (RequestKind::Permission | RequestKind::Plan, Answer::Allow | Answer::Deny { .. }) => {
            Ok(())
        }
        (RequestKind::Permission | RequestKind::Plan, Answer::Answers(_)) => {
            invalid("this request takes allow or deny, not answers".into())
        }
        (RequestKind::Question, Answer::Deny { .. }) => Ok(()),
        (RequestKind::Question, Answer::Allow) => {
            invalid("a question needs answers: choose an option for each question".into())
        }
        (RequestKind::Question, Answer::Answers(answers)) => {
            for q in &r.questions {
                let Some(a) = answers.iter().find(|a| a.id == q.id) else {
                    return invalid(format!("question {:?} has no answer", q.id));
                };
                if a.chosen.is_empty() && a.text.is_none() {
                    return invalid(format!("question {:?} has no answer", q.id));
                }
                if a.text.is_some() && !q.free_text {
                    return invalid(format!("question {:?} takes no typed answer", q.id));
                }
                if a.chosen.len() > 1 && !q.multi_select {
                    return invalid(format!("question {:?} takes one choice", q.id));
                }
                if let Some(bad) = a
                    .chosen
                    .iter()
                    .find(|c| !q.options.iter().any(|o| &o.label == *c))
                {
                    let labels: Vec<&str> = q.options.iter().map(|o| o.label.as_str()).collect();
                    return invalid(format!(
                        "{bad:?} is not an option of question {:?}; choose one of {}",
                        q.id,
                        labels.join(", ")
                    ));
                }
            }
            if let Some(extra) = answers
                .iter()
                .find(|a| !r.questions.iter().any(|q| q.id == a.id))
            {
                return invalid(format!("no question {:?} in this request", extra.id));
            }
            Ok(())
        }
    }
}
