//! How events change the record of the work: turns, requests, comments and messages.

use super::*;

impl Model {
    /// Applies an event `Model::apply` routes here.
    pub(super) fn apply_work(&mut self, event: &Event) {
        match event {
            Event::RequestOpened { request } => {
                let cutoff = request.opened_ms - RESOLVED_KEPT_MS;
                self.requests.retain(|_, r| {
                    r.status.is_open() || r.resolution.as_ref().is_some_and(|x| x.at_ms >= cutoff)
                });
                self.requests.insert(request.id, request.clone());
                self.refresh_pending(request.session, request.opened_ms);
            }
            Event::RequestAnswering {
                id,
                answer,
                surface,
                device,
                at_ms,
            } => {
                if let Some(r) = self.requests.get_mut(id) {
                    r.status = RequestStatus::Answering;
                    r.resolution = Some(Resolution {
                        status: RequestStatus::Answering,
                        answer: Some(answer.clone()),
                        surface: surface.clone(),
                        device: device.clone(),
                        at_ms: *at_ms,
                    });
                }
            }
            Event::RequestAnswerFailed { id, .. } => {
                if let Some(r) = self.requests.get_mut(id) {
                    r.status = RequestStatus::Pending;
                    r.resolution = None;
                }
            }
            Event::RequestResolved { id, resolution } => {
                if let Some(r) = self.requests.get_mut(id) {
                    r.status = resolution.status;
                    r.resolution = Some(resolution.clone());
                    let session = r.session;
                    self.refresh_pending(session, resolution.at_ms);
                }
            }
            Event::TurnStarted { turn } => {
                if turn.reported()
                    && let Some(s) = self.sessions.get_mut(&turn.session)
                {
                    s.reports_turns = true;
                }
                self.turns.insert(turn.id, turn.clone());
                let old: Vec<TurnId> = self
                    .turns_of(turn.session)
                    .iter()
                    .skip(TURNS_KEPT)
                    .map(|t| t.id)
                    .collect();
                for id in old {
                    self.turns.remove(&id);
                }
            }
            Event::TurnReported {
                turn,
                prompt,
                agent_turn_id,
            } => {
                if let Some(t) = self.turns.get_mut(turn) {
                    t.source = TurnSource::Report;
                    t.prompt.clone_from(prompt);
                    t.agent_turn_id.clone_from(agent_turn_id);
                    if let Some(s) = self.sessions.get_mut(&t.session) {
                        s.reports_turns = true;
                    }
                }
            }
            Event::TurnAuthored { turn, paths } => {
                if let Some(t) = self.turns.get_mut(turn) {
                    t.authored.extend(paths.iter().cloned());
                    t.authored.sort();
                    t.authored.dedup();
                }
            }
            Event::TurnEnded {
                turn,
                outcome,
                summary,
                at_ms,
            } => {
                if let Some(t) = self.turns.get_mut(turn) {
                    t.ended_ms = Some(*at_ms);
                    t.outcome = Some(*outcome);
                    t.summary.clone_from(summary);
                }
            }
            Event::TurnCheckpointed {
                turn,
                edge,
                checkpoint,
            } => {
                if let Some(t) = self.turns.get_mut(turn) {
                    let at = t.places.iter().position(|p| p.top == checkpoint.top);
                    let place = match at {
                        Some(i) => &mut t.places[i],
                        None => {
                            t.places.push(TurnPlace {
                                top: checkpoint.top.clone(),
                                start: None,
                                end: None,
                                files: None,
                                counts: None,
                            });
                            let last = t.places.len() - 1;
                            &mut t.places[last]
                        }
                    };
                    let slot = match edge {
                        TurnEdge::Start => &mut place.start,
                        TurnEdge::End => &mut place.end,
                    };
                    *slot = Some(checkpoint.clone());
                }
            }
            Event::TurnSummarized { turn, files, top } => {
                if let Some(t) = self.turns.get_mut(turn) {
                    let place = match top {
                        Some(top) => t.places.iter_mut().find(|p| &p.top == top),
                        None => t.places.first_mut(),
                    };
                    if let Some(place) = place {
                        place.files = Some(files.clone());
                        place.counts = None;
                    }
                }
            }
            Event::TurnChangesUnavailable { turn } => {
                if let Some(t) = self.turns.get_mut(turn) {
                    t.changes_unavailable = true;
                }
            }
            Event::TurnRestored { turn, restore } => {
                if let Some(t) = self.turns.get_mut(turn) {
                    t.restored = Some(restore.clone());
                }
            }
            Event::CheckpointsPruned { turns } => {
                for turn in turns {
                    if let Some(t) = self.turns.get_mut(turn) {
                        for place in &mut t.places {
                            place.start = None;
                            place.end = None;
                        }
                        t.restored = None;
                    }
                }
            }
            Event::TurnRestoreUndone { turn, .. } => {
                if let Some(t) = self.turns.get_mut(turn) {
                    t.restored = None;
                }
            }
            Event::TurnChecked { turn, checks } => {
                if let Some(t) = self.turns.get_mut(turn) {
                    t.checks.extend(checks.iter().cloned());
                    let over = t.checks.len().saturating_sub(CHECKS_KEPT);
                    t.checks.drain(..over);
                }
            }
            Event::CommentAdded { comment } => {
                let cutoff = comment.created_ms - DELIVERED_KEPT_MS;
                self.comments
                    .retain(|_, c| c.status != CommentStatus::Delivered || c.changed_ms >= cutoff);
                self.comments.insert(comment.id, comment.clone());
            }
            Event::CommentEdited {
                comment,
                text,
                at_ms,
            } => {
                if let Some(c) = self.comments.get_mut(comment) {
                    c.text.clone_from(text);
                    c.changed_ms = *at_ms;
                }
            }
            Event::CommentDeleted { comment } => {
                self.comments.remove(comment);
            }
            Event::CommentsSending { comments, at_ms } => {
                self.set_comments(comments, CommentStatus::Sending, None, *at_ms);
            }
            Event::CommentsSent { comments, at_ms } => {
                self.set_comments(comments, CommentStatus::Sent, None, *at_ms);
            }
            Event::CommentsDelivered { comments, at_ms } => {
                self.set_comments(comments, CommentStatus::Delivered, None, *at_ms);
            }
            Event::CommentsReturned {
                comments,
                reason,
                at_ms,
            } => {
                self.set_comments(comments, CommentStatus::Queued, Some(reason), *at_ms);
            }
            Event::MessageQueued { message } => {
                let cutoff = message.created_ms - MESSAGES_KEPT_MS;
                self.messages.retain(|_, m| {
                    matches!(m.status, MessageStatus::Waiting | MessageStatus::Typed)
                        || m.changed_ms >= cutoff
                });
                self.messages.insert(message.id, message.clone());
            }
            Event::MessageAnswered {
                message,
                result,
                at_ms,
            } => {
                if let Some(m) = self.messages.get_mut(message) {
                    m.result = Some(result.clone());
                    m.changed_ms = *at_ms;
                    if let (Some(handoff), Some(from)) = (&m.handoff, &m.from)
                        && let Some(receiver) = self.sessions.get_mut(&m.to)
                    {
                        receiver.history = handoff.parts(&from.agent);
                    }
                }
            }
            Event::ScheduleSet { schedule } => {
                self.schedules
                    .insert(schedule.name.clone(), schedule.clone());
            }
            Event::ScheduleDeleted { name } => {
                self.schedules.remove(name);
            }
            Event::ScheduleRan { name, next_ms } => {
                if let Some(s) = self.schedules.get_mut(name) {
                    s.next_ms = *next_ms;
                }
            }
            Event::MessagesTyped { messages, at_ms } => {
                self.set_messages(messages, MessageStatus::Typed, None, *at_ms);
            }
            Event::MessagesDelivered { messages, at_ms } => {
                self.set_messages(messages, MessageStatus::Delivered, None, *at_ms);
            }
            Event::MessagesFailed {
                messages,
                reason,
                at_ms,
            } => {
                self.set_messages(messages, MessageStatus::Failed, Some(reason), *at_ms);
            }
            Event::BriefingSeen { at_ms } => {
                self.briefing_seen_ms =
                    Some(self.briefing_seen_ms.map_or(*at_ms, |s| s.max(*at_ms)));
            }
            // `Model::apply` names every event, so none is lost here.
            _ => {}
        }
    }
}
