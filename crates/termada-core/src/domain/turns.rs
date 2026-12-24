//! An agent's turns: where each starts and ends, from its reports and
//! its activity.

use std::collections::HashSet;
use std::path::PathBuf;

use termada_proto::{
    AgentState, Event, Model, Session, SessionId, StateSource, Turn, TurnId, TurnOutcome,
    TurnPhase, TurnSource,
};

use super::requests::as_left;

/// What a turn report says about turns.
pub(super) struct TurnReport {
    pub(super) phase: TurnPhase,
    pub(super) agent_turn_id: Option<String>,
    pub(super) prompt: Option<String>,
    /// The agent's last message, or the error a turn failed with.
    pub(super) closing: Option<String>,
}

/// Whether an end report names a turn other than the open one, so it
/// changes nothing: Grok reports a cancelled turn off its command loop, and
/// that report can come after the next turn's prompt.
pub(crate) fn ends_another_turn(
    model: &Model,
    session: SessionId,
    phase: TurnPhase,
    turn_id: Option<&str>,
) -> bool {
    phase != TurnPhase::Start
        && model
            .open_turn(session)
            .and_then(|t| t.agent_turn_id.as_deref())
            .zip(turn_id)
            .is_some_and(|(open, ended)| open != ended)
}

/// The turn events a turn report makes. A start first ends the open turn as
/// interrupted, then opens the next, numbered after the newest kept; an end
/// closes the open turn, or records a turn on its own when a fresh non-empty
/// summary arrives without a prior start (such as a zero-tool background wake).
pub(super) fn turn_edges(
    model: &Model,
    session: SessionId,
    report: TurnReport,
    now_ms: i64,
) -> Vec<Event> {
    let open = model.open_turn(session).map(|t| t.id);
    let ended = |outcome: TurnOutcome, summary: Option<String>| {
        open.map(|turn| Event::TurnEnded {
            turn,
            outcome,
            summary,
            at_ms: now_ms,
        })
    };
    match report.phase {
        // The agent's activity opened the turn first: the report claims it,
        // keeping its start checkpoint.
        TurnPhase::Start => match model.open_turn(session).filter(|t| !t.reported()) {
            Some(t) => vec![Event::TurnReported {
                turn: t.id,
                prompt: report.prompt,
                agent_turn_id: report.agent_turn_id,
            }],
            None => {
                let turn = new_turn(
                    model,
                    session,
                    TurnSource::Report,
                    report.prompt,
                    report.agent_turn_id,
                    now_ms,
                );
                ended(TurnOutcome::Interrupted, None)
                    .into_iter()
                    .chain([Event::TurnStarted { turn }])
                    .collect()
            }
        },
        TurnPhase::End => match ended(TurnOutcome::Finished, report.closing.clone()) {
            Some(event) => vec![event],
            None if is_fresh_summary_end(model, session, &report) => {
                let turn = new_turn(
                    model,
                    session,
                    TurnSource::Report,
                    None,
                    report.agent_turn_id,
                    now_ms,
                );
                let id = turn.id;
                vec![
                    Event::TurnStarted { turn },
                    Event::TurnEnded {
                        turn: id,
                        outcome: TurnOutcome::Finished,
                        summary: report.closing,
                        at_ms: now_ms,
                    },
                ]
            }
            None => Vec::new(),
        },
        TurnPhase::Failed => ended(TurnOutcome::Failed, report.closing)
            .into_iter()
            .collect(),
        TurnPhase::Interrupted => ended(TurnOutcome::Interrupted, report.closing)
            .into_iter()
            .collect(),
    }
}

/// True when an `End` report with no open turn carries a fresh non-empty
/// summary that does not duplicate the session's latest ended turn.
fn is_fresh_summary_end(model: &Model, session: SessionId, report: &TurnReport) -> bool {
    let Some(summary) = report.closing.as_deref().filter(|s| !s.trim().is_empty()) else {
        return false;
    };
    let latest = model.turns_of(session).into_iter().next();
    let same_id = latest
        .and_then(|t| t.agent_turn_id.as_deref())
        .zip(report.agent_turn_id.as_deref())
        .is_some_and(|(a, b)| a == b);
    let same_summary = latest.and_then(|t| t.summary.as_deref()) == Some(summary);
    !same_id && !same_summary
}

/// A new turn of `session`, numbered after the newest kept.
fn new_turn(
    model: &Model,
    session: SessionId,
    source: TurnSource,
    prompt: Option<String>,
    agent_turn_id: Option<String>,
    now_ms: i64,
) -> Turn {
    Turn {
        id: TurnId::new(),
        session,
        number: model.turns_of(session).first().map_or(0, |t| t.number) + 1,
        agent_turn_id,
        prompt,
        started_ms: now_ms,
        ended_ms: None,
        outcome: None,
        summary: None,
        places: Vec::new(),
        authored: Vec::new(),
        checks: Vec::new(),
        changes_unavailable: false,
        restored: None,
        source,
    }
}

/// Turns from activity, for agents whose integrations report none: leaving
/// idle starts one and idle again ends it. A named agent giving way to
/// another, or to the shell, interrupts any open turn. Sessions whose agent
/// reports its turns, and sessions a batch already moves turns for, are
/// left to the reports.
pub(super) fn activity_turns(model: &Model, events: Vec<Event>, now_ms: i64) -> Vec<Event> {
    let moved: HashSet<SessionId> = events
        .iter()
        .filter_map(|e| turn_session(model, e))
        .collect();
    // The model as `out` leaves it, copied only when an event after the
    // first needs it: most batches hold one.
    let mut scratch: Option<Model> = None;
    let mut out = Vec::with_capacity(events.len());
    for event in events {
        let edge = match &event {
            Event::SessionAgentChanged { session, .. } | Event::SessionActivity { session, .. }
                if !moved.contains(session) =>
            {
                let now = if scratch.is_none() && out.is_empty() {
                    model
                } else {
                    as_left(&mut scratch, model, &out)
                };
                activity_edge(now, &event, now_ms)
            }
            _ => None,
        };
        for e in edge.into_iter().chain([event]) {
            if let Some(now) = &mut scratch {
                now.apply(&e);
            }
            out.push(e);
        }
    }
    wake_snoozed_on_work(model, &mut out);
    out
}

/// Clears a session's snooze when new work starts: a new turn opens, or
/// the session enters `Working` from a non-working state. A session
/// snoozed while already working stays snoozed through further `Working`
/// reports of the same turn.
fn wake_snoozed_on_work(model: &Model, events: &mut Vec<Event>) {
    let mut woke = HashSet::new();
    let wake: Vec<Event> = events
        .iter()
        .filter_map(|event| match event {
            Event::TurnStarted { turn } => Some(turn.session),
            Event::SessionActivity {
                session,
                state: AgentState::Working,
                ..
            } if model
                .sessions
                .get(session)
                .is_some_and(|s| s.activity != AgentState::Working) =>
            {
                Some(*session)
            }
            _ => None,
        })
        .filter(|session| {
            model
                .sessions
                .get(session)
                .is_some_and(|s| s.snoozed_until_ms.is_some())
                && woke.insert(*session)
        })
        .map(|session| Event::SessionSnoozed {
            session,
            until_ms: None,
        })
        .collect();
    events.extend(wake);
}

/// The session whose turn `event` starts, ends or claims.
pub(super) fn turn_session(model: &Model, event: &Event) -> Option<SessionId> {
    match event {
        Event::TurnStarted { turn } => Some(turn.session),
        Event::TurnEnded { turn, .. } | Event::TurnReported { turn, .. } => {
            model.turns.get(turn).map(|t| t.session)
        }
        _ => None,
    }
}

/// The turn event a session's agent changing or its activity makes, judged
/// on `m` as it stands just before `event`.
fn activity_edge(m: &Model, event: &Event, now_ms: i64) -> Option<Event> {
    let (session, state, source) = match event {
        Event::SessionAgentChanged { session, .. } => (*session, None, None),
        Event::SessionActivity {
            session,
            state,
            source,
            ..
        } => (*session, Some(*state), Some(*source)),
        _ => return None,
    };
    let s = m.sessions.get(&session)?;
    if s.agent.is_none() || !m.panes.contains_key(&s.pane) {
        return None;
    }
    let open = m.open_turn(session);
    let outcome = match state {
        None => TurnOutcome::Interrupted,
        Some(AgentState::Working | AgentState::Blocked) => {
            return (open.is_none() && (!s.reports_turns || source == Some(StateSource::Report)))
                .then(|| Event::TurnStarted {
                    turn: new_turn(m, session, TurnSource::Activity, None, None, now_ms),
                });
        }
        Some(_) if s.reports_turns => return None,
        Some(AgentState::Failed) => TurnOutcome::Failed,
        Some(AgentState::Idle)
            if matches!(s.activity, AgentState::Working | AgentState::Blocked) =>
        {
            TurnOutcome::Finished
        }
        // Idle after the agent's state was lost, such as a restart.
        Some(AgentState::Idle) => TurnOutcome::Interrupted,
        Some(AgentState::Unknown) => return None,
    };
    let open = open.filter(|t| state.is_none() || !t.reported())?;
    Some(Event::TurnEnded {
        turn: open.id,
        outcome,
        summary: None,
        at_ms: now_ms,
    })
}

/// Seconds before an agent's hook limit that its held request is let
/// go.
pub(super) const HOLD_MARGIN_S: u32 = 15;

/// The resume command a report gives: the one it reports when that passes
/// the checks, else the agent's own command for the conversation it names,
/// by session file first as pi and omp resume from one.
pub(super) fn resume_for(
    agent: &str,
    id: Option<&String>,
    path: Option<&PathBuf>,
    reported: Option<&Vec<String>>,
) -> Option<Vec<String>> {
    use termada_agents::resume::{SessionRef, resume_argv, validate_resume_argv};
    reported
        .filter(|argv| validate_resume_argv(argv).is_ok())
        .cloned()
        .or_else(|| path.and_then(|p| resume_argv(agent, &SessionRef::Path(p.clone()))))
        .or_else(|| id.and_then(|id| resume_argv(agent, &SessionRef::Id(id.clone()))))
}

/// A `SessionIdentified` when a report names the conversation differently.
/// A new conversation ID drops the old transcript and resume command.
pub(super) fn identify(
    cur: &Session,
    id: Option<&String>,
    path: Option<&PathBuf>,
    resume: Option<Vec<String>>,
) -> Option<Event> {
    let same_conversation = id.is_none() || id == cur.agent_session_id.as_ref();
    let keep = |new: Option<&PathBuf>, old: &Option<PathBuf>| {
        new.cloned()
            .or_else(|| old.clone().filter(|_| same_conversation))
    };
    let agent_session_id = id.cloned().or_else(|| cur.agent_session_id.clone());
    let agent_session_path = keep(path, &cur.agent_session_path);
    let resume_argv = resume.or_else(|| cur.resume_argv.clone().filter(|_| same_conversation));
    let unchanged = agent_session_id == cur.agent_session_id
        && agent_session_path == cur.agent_session_path
        && resume_argv == cur.resume_argv;
    (!unchanged).then_some(Event::SessionIdentified {
        session: cur.id,
        agent_session_id,
        agent_session_path,
        resume_argv,
    })
}
