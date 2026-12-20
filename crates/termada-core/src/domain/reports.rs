//! What a pane's agent reports, and what the daemon sees on its screen,
//! turned into events.

mod events;

use events::report_events;
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::PathBuf;

use termada_proto::{
    AgentState, Check, Command, Event, Model, PaneId, PaneReport, PaneStatus, Pending, PendingKind,
    Plan, Question, ReportBody, Request, RequestId, RequestMatch, RequestStatus, ResolvedHow,
    Session, StateSource, Subagent, Turn, TurnId, TurnPhase, Unplaced,
};

use super::decide;
use super::deliveries::confirm_deliveries;
use super::requests::{cancel_moot_requests, moved_past};
use super::turns::{
    HOLD_MARGIN_S, TurnReport, activity_turns, ends_another_turn, identify, resume_for, turn_edges,
};
use crate::detection::{Blocker, Observation};

/// An individually addressed question stays open independently of any
/// foreground dialog. Its reply names the item, even when titles repeat.
fn background_question(questions: &[Question], matcher: &RequestMatch) -> bool {
    matches!((questions, &matcher.input_digest), ([item], Some(key))
        if *key == termada_agents::hooks::question_key(&item.id))
}

fn dialog_requests(
    model: &Model,
    session: termada_proto::SessionId,
) -> impl Iterator<Item = &Request> {
    model
        .open_requests(session)
        .filter(|r| !background_question(&r.questions, &r.matcher))
}

/// A live dialog can appear before its hook. Once identified it cannot
/// transfer its dismissal to the next request during a redraw.
pub enum Dialog {
    Unreported,
    Bound(RequestId),
    Ambiguous,
}

impl Dialog {
    fn key_permission(request: &Request) -> bool {
        request.kind == termada_proto::RequestKind::Permission
            && request.answer_by == termada_proto::AnswerBy::Keys
    }

    pub fn visible(model: &Model, pane: PaneId, blocker: Blocker) -> Option<Self> {
        let session = model.session_in(pane)?;
        let mut open = dialog_requests(model, session.id);
        match (open.next(), open.next()) {
            (Some(r), None)
                if session.activity == AgentState::Blocked
                    || (blocker == Blocker::Prompt && Self::key_permission(r)) =>
            {
                Some(Self::Bound(r.id))
            }
            _ if blocker == Blocker::Title => None,
            (None, _) => Some(Self::Unreported),
            _ => Some(Self::Ambiguous),
        }
    }

    pub fn opened(&mut self, request: &Request) {
        if matches!(self, Self::Unreported)
            && !background_question(&request.questions, &request.matcher)
        {
            *self = if Self::key_permission(request) {
                Self::Bound(request.id)
            } else {
                Self::Ambiguous
            };
        }
    }

    pub fn request(&self) -> Option<RequestId> {
        match self {
            Self::Bound(id) => Some(*id),
            _ => None,
        }
    }
}

/// The events a pane's observation produces. A different agent, or none,
/// in the foreground clears the session's identity and everything reported
/// for it. The same agent taking the foreground keeps what its integration
/// reported, since detection can notice the change after the first report.
/// Hooks own activity. A live dialog can still ask for attention and its
/// dismissal can settle a request that has no answering hook.
pub fn observe(
    model: &Model,
    obs: &Observation,
    shown: Option<RequestId>,
    now_ms: i64,
) -> Vec<Event> {
    let events = cancel_moot_requests(model, observe_screen(model, obs, shown, now_ms), now_ms);
    let events = confirm_deliveries(model, events, now_ms);
    let mut events = activity_turns(model, events, now_ms);
    events.extend(agent_folder(model, obs));
    events
}

/// The pane's folder moving to where its agent works, when that differs:
/// a restart starts the agent there again.
fn agent_folder(model: &Model, obs: &Observation) -> Option<Event> {
    let cwd = obs.cwd.as_ref()?;
    (model.panes.get(&obs.pane)?.cwd != *cwd).then(|| Event::PaneCwdChanged {
        pane: obs.pane,
        cwd: cwd.clone(),
    })
}

fn observe_screen(
    model: &Model,
    obs: &Observation,
    shown: Option<RequestId>,
    now_ms: i64,
) -> Vec<Event> {
    let Some(session) = model.session_in(obs.pane) else {
        return Vec::new();
    };
    let mut events = Vec::new();
    let reported = session.report_source.is_some();
    let identity_changed = if obs.new_occupant {
        session.agent != obs.agent
    } else {
        // The same program: a newly recognised agent is named, but an agent
        // only an integration knows about is never cleared.
        obs.agent.is_some() && obs.agent != session.agent && !reported
    };
    let (activity, reported) = if identity_changed {
        events.push(Event::SessionAgentChanged {
            session: session.id,
            agent: obs.agent.clone(),
            at_ms: now_ms,
        });
        (termada_proto::AgentState::Unknown, false)
    } else {
        (session.activity, reported)
    };
    let agent = if identity_changed {
        obs.agent.as_ref()
    } else {
        session.agent.as_ref()
    };
    // A failure an integration reported holds until the agent works again:
    // the idle screen after it says less.
    let reported_failure = activity == AgentState::Failed
        && session.state_source == StateSource::Report
        && !identity_changed;
    if let Some(state) = obs.state
        && agent.is_some()
        && !reported
        && state != activity
        && !(reported_failure && state == AgentState::Idle)
    {
        events.push(Event::SessionActivity {
            session: session.id,
            state,
            source: StateSource::ScreenGuess,
            report_source: None,
            at_ms: now_ms,
        });
    }
    if !reported || agent != obs.agent.as_ref() {
        return events;
    }
    // A visible prompt is enough to draw attention, never to offer an
    // answer. Only an integration can supply an answerable request.
    if obs.blocker.is_some() {
        events.extend(screen_prompt(session, now_ms));
        return events;
    }
    if session
        .pending
        .as_ref()
        .is_some_and(|p| p.kind == PendingKind::Other)
    {
        events.push(Event::SessionPending {
            session: session.id,
            pending: None,
            at_ms: now_ms,
        });
    }
    let Some(state @ (AgentState::Idle | AgentState::Working)) = obs.state else {
        return events;
    };
    let interrupted = obs.after_escape
        && state == AgentState::Idle
        && matches!(activity, AgentState::Working | AgentState::Blocked);
    if interrupted {
        events.extend(
            model
                .open_requests(session.id)
                .map(|r| moved_past(r, RequestStatus::Cancelled, now_ms)),
        );
    } else if obs.dialog_closed {
        // A tool may have finished while its dialog was being redrawn.
        // Its successor must never inherit the dismissal.
        let mut open = dialog_requests(model, session.id);
        if let Some(request) = open.next() {
            if Some(request.id) != shown || open.next().is_some() {
                return events;
            }
            events.push(moved_past(request, RequestStatus::AnsweredInAgent, now_ms));
        }
    }
    if interrupted || (obs.dialog_closed && activity == AgentState::Blocked) {
        events.push(Event::SessionActivity {
            session: session.id,
            state,
            source: StateSource::ScreenGuess,
            report_source: session.report_source.clone(),
            at_ms: now_ms,
        });
    }
    events
}

fn screen_prompt(session: &Session, now_ms: i64) -> Option<Event> {
    (session.pending.is_none()
        && !matches!(session.activity, AgentState::Blocked | AgentState::Failed))
    .then_some(Event::SessionPending {
        session: session.id,
        pending: Some(Pending {
            kind: PendingKind::Other,
            message: None,
            since_ms: now_ms,
        }),
        at_ms: now_ms,
    })
}

/// Marks working agents that have been silent for `after_ms`: no output
/// (`heard`, by pane) and no row change since, counted from `started_ms`
/// at the earliest so a restart raises no false alarm. `after_ms: None`
/// turns the marker off and clears every mark.
pub fn quiet(
    model: &Model,
    heard: &HashMap<PaneId, i64>,
    started_ms: i64,
    now_ms: i64,
    after_ms: Option<i64>,
) -> Vec<Event> {
    model
        .sessions
        .values()
        .filter_map(|s| {
            let since_ms = match after_ms {
                None => None,
                Some(_) if s.quiet_since_ms.is_some() => return None,
                Some(after) => {
                    let running = model
                        .panes
                        .get(&s.pane)
                        .is_some_and(|p| matches!(p.status, PaneStatus::Running { .. }));
                    let last = heard
                        .get(&s.pane)
                        .copied()
                        .unwrap_or(i64::MIN)
                        .max(s.last_change_ms)
                        .max(started_ms);
                    if s.activity != AgentState::Working || !running || now_ms - last < after {
                        return None;
                    }
                    Some(last)
                }
            };
            (since_ms.is_some() || s.quiet_since_ms.is_some()).then_some(Event::SessionQuiet {
                session: s.id,
                since_ms,
            })
        })
        .collect()
}

/// Output or a report from `pane` ends its session's quiet mark.
pub fn heard(model: &Model, pane: PaneId) -> Vec<Event> {
    model
        .session_in(pane)
        .filter(|s| s.quiet_since_ms.is_some())
        .map(|s| Event::SessionQuiet {
            session: s.id,
            since_ms: None,
        })
        .into_iter()
        .collect()
}

/// The events naming `session` `title` produces: none once the user or
/// anything else has named it, so a namer's late answer changes nothing.
pub fn named(model: &Model, session: termada_proto::SessionId, title: String) -> Vec<Event> {
    model
        .sessions
        .get(&session)
        .filter(|s| s.title.is_none())
        .filter(|s| model.panes.get(&s.pane).is_some_and(|p| p.label.is_none()))
        .map(|s| Event::SessionTitled {
            session: s.id,
            title: Some(title),
        })
        .into_iter()
        .collect()
}

/// The events a pane report produces. Staleness is judged before this runs.
/// Each event is applied to a scratch copy as it is made, so later checks see
/// the session as the earlier events left it.
pub fn report(model: &Model, report: &PaneReport, dialog_visible: bool, now_ms: i64) -> Vec<Event> {
    let mut events = cancel_moot_requests(
        model,
        report_events(model, report, dialog_visible, now_ms),
        now_ms,
    );
    events.extend(deliver_notice(model, report, &events));
    let events = confirm_deliveries(model, events, now_ms);
    activity_turns(model, events, now_ms)
}

/// The pane that runs `unplaced`'s conversation: the one on that
/// conversation, else the only one running that agent in that folder
/// with no conversation yet. `None` when no pane, or more than one,
/// could be it.
pub fn owner(model: &Model, unplaced: &Unplaced) -> Option<PaneId> {
    let running = model.panes.values().filter_map(|p| {
        let s = model.sessions.get(&p.session)?;
        let live = !matches!(p.status, PaneStatus::Exited { .. });
        (live && s.agent.as_deref() == Some(unplaced.agent.as_str())).then_some((p, s))
    });
    let on = running
        .clone()
        .find(|(_, s)| s.agent_session_id.as_deref() == Some(unplaced.conversation.as_str()));
    if let Some((p, _)) = on {
        return Some(p.id);
    }
    let mut fresh = running.filter(|(p, s)| s.agent_session_id.is_none() && p.cwd == unplaced.cwd);
    match (fresh.next(), fresh.next()) {
        (Some((p, _)), None) => Some(p.id),
        _ => None,
    }
}

/// Closes the panes older versions made for agents running outside
/// Termada.
pub fn close_outside(model: &Model, now_ms: i64) -> Vec<Event> {
    let outside: Vec<PaneId> = model
        .panes
        .values()
        .filter(|p| p.status == PaneStatus::Outside)
        .map(|p| p.id)
        .collect();
    // Copied at the first close: usually there is none.
    let mut scratch = Cow::Borrowed(model);
    let mut out = Vec::new();
    for pane in outside {
        if let Ok(closed) = decide(&scratch, &Command::PaneClose { pane }, now_ms) {
            for event in closed.events {
                scratch.to_mut().apply(&event);
                out.push(event);
            }
        }
    }
    out
}

/// Waiting `Auto` or `Steer` messages delivered mid-turn via a `TakeNotices`
/// agent's hook context reply (e.g. `PostToolUse`, `PreToolUse`, or
/// `UserPromptSubmit`), returning `(context_text, MessagesDelivered)`.
pub fn steer_on_report(model: &Model, report: &PaneReport, now_ms: i64) -> Option<(String, Event)> {
    let passes_notices = report
        .source
        .strip_prefix("termada:")
        .is_some_and(|agent| termada_agents::can(agent, termada_proto::Ability::TakeNotices));
    // Exclude PreToolUse (FilesEditing), whose hook reply can wait behind a git
    // checkpoint and time out; deliver on fast PostToolUse / UserPromptSubmit hooks.
    let eligible = matches!(
        report.body,
        ReportBody::Turn {
            phase: TurnPhase::Start,
            ..
        } | ReportBody::FilesEdited { .. }
            | ReportBody::RequestResolved { .. }
            | ReportBody::Agent {
                state: AgentState::Working,
                ..
            }
    );
    if !passes_notices || !eligible || report.unplaced.is_some() {
        return None;
    }
    let s = model.session_in(report.pane)?;
    if s.activity != AgentState::Working
        && !matches!(
            report.body,
            ReportBody::Turn {
                phase: TurnPhase::Start,
                ..
            }
        )
    {
        return None;
    }
    let msgs = super::deliveries::hook_steer_messages(model, s.id);
    if msgs.is_empty() {
        return None;
    }
    let prompt = termada_proto::message_prompt(&msgs);
    let ids = msgs.iter().map(|m| m.id).collect();
    Some((
        prompt,
        Event::MessagesDelivered {
            messages: ids,
            at_ms: now_ms,
        },
    ))
}

/// The session's notice, delivered with a prompt that started a turn, when
/// the reporter passes notices on.
fn deliver_notice(model: &Model, report: &PaneReport, events: &[Event]) -> Option<Event> {
    let passes_notices = report
        .source
        .strip_prefix("termada:")
        .is_some_and(|agent| termada_agents::can(agent, termada_proto::Ability::TakeNotices));
    if !passes_notices
        || !events
            .iter()
            .any(|e| matches!(e, Event::TurnStarted { .. }))
    {
        return None;
    }
    let s = model.session_in(report.pane)?;
    Some(Event::SessionNoticeDelivered {
        session: s.id,
        text: s.notice.clone()?,
    })
}

/// How many of a session's latest turns a new turn's start looks at for
/// worktrees the session worked in.
const RECENT_TURNS: usize = 5;

/// The most folders a turn's start captures.
const START_PLACES: usize = 4;

/// The folders a turn's start captures: its pane's, then the worktrees
/// where the session's last `RECENT_TURNS` turns changed files, newest
/// first, at most `START_PLACES` in all. A worktree the agent keeps
/// working in is then captured before any change, shell edits included.
pub fn start_dirs(model: &Model, turn: &Turn) -> Vec<PathBuf> {
    let pane = model
        .sessions
        .get(&turn.session)
        .and_then(|s| model.panes.get(&s.pane))
        .map(|p| p.cwd.clone());
    let recent = model
        .turns_of(turn.session)
        .into_iter()
        .filter(|t| t.id != turn.id)
        .take(RECENT_TURNS)
        .flat_map(|t| {
            t.places
                .iter()
                .filter(move |p| t.work_in(p) > 0)
                .map(|p| p.top.clone())
        });
    let mut dirs: Vec<PathBuf> = Vec::new();
    for dir in pane.into_iter().chain(recent) {
        if dirs.len() == START_PLACES {
            break;
        }
        if !dir.as_os_str().is_empty() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// Files an agent is about to write or just wrote, in its session's open
/// turn.
#[derive(Debug, PartialEq, Eq)]
pub struct Edits {
    /// The open turn.
    pub turn: TurnId,
    /// The files, absolute.
    pub paths: Vec<PathBuf>,
    /// The top folders of the worktrees the turn has places in.
    pub known: Vec<PathBuf>,
    /// Whether the agent waits for the answer before it writes.
    pub waits: bool,
}

/// The edits a `FilesEditing` or `FilesEdited` report names, when its
/// pane's session has an open turn.
pub fn edits(model: &Model, report: &PaneReport) -> Option<Edits> {
    let (paths, waits) = match &report.body {
        ReportBody::FilesEditing { paths } => (paths, true),
        ReportBody::FilesEdited { paths } => (paths, false),
        _ => return None,
    };
    let turn = model.open_turn(model.session_in(report.pane)?.id)?;
    Some(Edits {
        turn: turn.id,
        paths: paths.clone(),
        known: turn.places.iter().map(|p| p.top.clone()).collect(),
        waits,
    })
}
