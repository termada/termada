//! A hook is one item on the core queue. Its sender's clock distinguishes a
//! delayed request from a new one, even if unrelated work arrived first.

use super::*;
use termada_proto::{AnswerBy, PaneReport, ReportBody, RequestKind, RequestMatch, TurnPhase};
use tokio::time::Instant;

/// Keep only the requests and completions that could still race a hook
/// reading its first byte and frame.
pub(super) struct CommandHook {
    until: Instant,
    pub(super) pane: PaneId,
    source: String,
    sent: u64,
    matcher: RequestMatch,
    completed: bool,
}

fn command_match(body: &ReportBody) -> Option<&RequestMatch> {
    match body {
        ReportBody::Request {
            kind: RequestKind::Permission,
            answer_by: AnswerBy::Keys,
            matcher,
            ..
        }
        | ReportBody::RequestResolved { matcher, .. } => Some(matcher),
        _ => None,
    }
}

impl Core {
    fn expire_hooks(&mut self) {
        let now = Instant::now();
        while self
            .recent_hooks
            .front()
            .is_some_and(|entry| entry.until <= now)
        {
            self.recent_hooks.pop_front();
        }
    }

    pub(super) async fn place_report(
        &self,
        mut report: Box<PaneReport>,
    ) -> Option<Box<PaneReport>> {
        if let Some(unplaced) = report.unplaced.take() {
            let model = self.store.model().await.ok()?;
            report.pane = crate::domain::owner(&model, &unplaced)?;
        }
        Some(report)
    }

    pub(super) async fn on_hook(
        &mut self,
        first: Box<PaneReport>,
        tail: Vec<ReportBody>,
    ) -> Vec<oneshot::Receiver<ReportAck>> {
        let Some(first) = self.place_report(first).await else {
            let (ack, response) = oneshot::channel();
            let _ = ack.send(ReportAck::UnknownPane);
            return vec![response];
        };
        self.expire_hooks();
        let PaneReport {
            pane,
            source,
            body,
            seq: sent,
            ..
        } = *first;
        let key = (pane, source.clone());
        let mut seq = self
            .last_report
            .get(&key)
            .map_or(sent, |last| sent.max(last.saturating_add(1)));

        // A later turn supersedes both a delayed turn edge and its activity.
        // Files, checkpoints and answers still carry independent evidence.
        let mut past_turn = self
            .last_boundary
            .get(&key)
            .is_some_and(|last| sent < *last);
        // A hook may be generated after its turn ended. Only foreground
        // commands carry activity. Subagents can have their own turn IDs.
        let reports = std::iter::once(&body).chain(&tail);
        let ended = reports.clone().find_map(|item| match item {
            ReportBody::Turn {
                phase,
                turn_id: Some(id),
                ..
            } if *phase != TurnPhase::Start => Some((*phase, id)),
            _ => None,
        });
        let foreground = reports
            .clone()
            .any(|r| matches!(r, ReportBody::Agent { .. }));
        let command = reports
            .clone()
            .find_map(command_match)
            .and_then(|m| m.turn_id.as_deref())
            .filter(|id| foreground && !id.is_empty());
        if !past_turn
            && (ended.is_some() || command.is_some())
            && let Ok(model) = self.store.model().await
            && let Some(session) = model.session_in(pane)
        {
            if let Some((phase, id)) = ended {
                past_turn = crate::domain::ends_another_turn(&model, session.id, phase, Some(id));
            } else if let Some(id) = command {
                past_turn = model
                    .turns
                    .values()
                    .filter(|t| t.session == session.id && t.agent_turn_id.as_deref() == Some(id))
                    .max_by_key(|t| t.number)
                    .is_some_and(|turn| turn.ended_ms.is_some());
            }
        }
        // A late session start can fill in a missing transcript, but cannot
        // replace the conversation of a newer prompt.
        let current = if past_turn
            && reports
                .clone()
                .any(|b| matches!(b, ReportBody::AgentSession { .. }))
        {
            self.store
                .model()
                .await
                .ok()
                .and_then(|m| m.session_in(pane)?.agent_session_id.clone())
        } else {
            None
        };
        let newer = self
            .recent_hooks
            .iter()
            .filter(|entry| entry.pane == pane && entry.source == source && entry.sent > sent);
        let bodies = std::iter::once(body)
            .chain(tail)
            .map(|body| {
                let stale = match &body {
                    ReportBody::AgentSession {
                        agent_session_id, ..
                    } => current.as_ref().is_some_and(|id| id != agent_session_id),
                    ReportBody::Turn { .. }
                    | ReportBody::Agent { .. }
                    | ReportBody::Plan { .. } => past_turn,
                    ReportBody::Request { matcher, .. } => {
                        past_turn
                            || newer
                                .clone()
                                .any(|entry| entry.completed && &entry.matcher == matcher)
                    }
                    ReportBody::RequestResolved { matcher, .. } => newer
                        .clone()
                        .any(|entry| !entry.completed && entry.matcher.matches(matcher)),
                    _ => false,
                };
                (body, stale)
            })
            .collect::<Vec<_>>();
        // A late request or completion cannot change the newer activity.
        let moot = bodies.iter().any(|(_, stale)| *stale);
        let mut replies = Vec::with_capacity(bodies.len());
        for (body, stale) in bodies {
            let (ack, response) = oneshot::channel();
            replies.push(response);
            let completed = matches!(body, ReportBody::RequestResolved { .. });
            let command = command_match(&body)
                .filter(|m| m.tool.is_some() && m.input_digest.is_some())
                .cloned();
            if stale || (moot && matches!(body, ReportBody::Agent { .. })) {
                let _ = ack.send(ReportAck::Stale);
                // A superseded completion still closes an older request in flight.
                if !completed {
                    continue;
                }
            } else {
                let turn = matches!(body, ReportBody::Turn { .. });
                let report = PaneReport {
                    pane,
                    source: source.clone(),
                    seq,
                    body,
                    unplaced: None,
                };
                // A steer on the current turn starts no new checkpoint.
                let boundary = self.on_reported(Box::new(report), ack).await && turn;
                let applied = self.last_report.get(&key) == Some(&seq);
                seq = seq.saturating_add(1);
                if !applied {
                    continue;
                }
                if boundary {
                    self.last_boundary.insert(key.clone(), sent);
                }
            }
            if let Some(matcher) = command {
                self.recent_hooks.push_back(CommandHook {
                    until: Instant::now() + crate::reports::READ_LIMIT * 2,
                    pane,
                    source: source.clone(),
                    sent,
                    matcher,
                    completed,
                });
            }
        }
        replies
    }
}
