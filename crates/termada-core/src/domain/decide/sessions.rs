//! Commands on agents' sessions.

use crate::domain::*;

/// Decides a command `decide_command` routes here.
pub(in crate::domain) fn decide(
    model: &Model,
    command: &Command,
    now_ms: i64,
) -> Result<Decision, CommandError> {
    match command {
        Command::SessionPin { session, pinned } => {
            let s = find_session(model, *session)?;
            if s.pinned == *pinned {
                return Ok(done(Vec::new()));
            }
            Ok(done(vec![Event::SessionPinned {
                session: *session,
                pinned: *pinned,
            }]))
        }
        Command::SessionGroup { session, group } => {
            groups::put(find_session(model, *session)?, group.as_ref())
        }
        Command::SessionFork { session } | Command::SessionStartFresh { session } => start_like(
            model,
            *session,
            matches!(command, Command::SessionFork { .. }),
            now_ms,
        ),
        Command::SessionSetBase { session, base } => {
            let s = find_session(model, *session)?;
            if s.review_base == *base {
                return Ok(done(Vec::new()));
            }
            Ok(done(vec![Event::SessionBaseChosen {
                session: *session,
                base: base.clone(),
            }]))
        }
        Command::SessionSnooze { session, until_ms } => {
            let s = find_session(model, *session)?;
            if s.snoozed_until_ms == *until_ms {
                return Ok(done(Vec::new()));
            }
            Ok(done(vec![Event::SessionSnoozed {
                session: *session,
                until_ms: *until_ms,
            }]))
        }
        Command::SessionSettle { session, settled } => {
            let s = find_session(model, *session)?;
            let clears_snooze = *settled && s.snoozed_until_ms.is_some();
            if s.settled == *settled && !clears_snooze {
                return Ok(done(Vec::new()));
            }
            let mut events = Vec::new();
            if clears_snooze {
                events.push(Event::SessionSnoozed {
                    session: *session,
                    until_ms: None,
                });
            }
            if s.settled != *settled {
                events.push(Event::SessionSettled {
                    session: *session,
                    settled: *settled,
                });
            }
            Ok(done(events))
        }
        Command::PaneRestart { pane } => pane_restart(model, *pane),
        Command::HandoffOffer {
            from,
            to,
            handoff,
            brief,
        } => handoff::offer(model, (*from, *to), handoff, brief, now_ms),
        Command::HandoffAccept { pane } => handoff::accept(model, *pane, now_ms),
        Command::PaneSleep { pane } => pane_sleep(model, *pane),
        Command::AgentStart {
            pane,
            name,
            agent,
            args,
        } => agent_start(model, *pane, name.as_deref(), agent, args),
        Command::SessionSave { pane } => session_save(model, *pane),
        Command::AgentSplit { pane, .. } => agent_split(model, *pane),
        Command::AgentViewSet { view } => {
            let view = termada_proto::agent_view::checked(view.clone()).map_err(invalid)?;
            let changed = model.agent_view.as_ref() != Some(&view);
            Ok(done(
                changed
                    .then_some(Event::AgentViewChanged { view: Some(view) })
                    .into_iter()
                    .collect(),
            ))
        }
        Command::AgentViewClear { source } => {
            let source = source
                .as_deref()
                .map(termada_proto::agent_view::checked_source)
                .transpose()
                .map_err(invalid)?;
            let clears = model
                .agent_view
                .as_ref()
                .is_some_and(|on| source.as_ref().is_none_or(|s| *s == on.source));
            Ok(done(
                clears
                    .then_some(Event::AgentViewChanged { view: None })
                    .into_iter()
                    .collect(),
            ))
        }
        Command::SessionSeen { session } => {
            let s = find_session(model, *session)?;
            if !s.finished_unseen {
                return Ok(done(Vec::new()));
            }
            Ok(done(vec![Event::SessionSeen { session: *session }]))
        }
        _ => Err(misrouted()),
    }
}
