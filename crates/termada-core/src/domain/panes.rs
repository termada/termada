//! Starting, restarting and closing the programs in panes, and the shell
//! a pane falls back to.

use crate::store::Decision;
use termada_proto::{
    Ability, AgentState, Command, CommandError, Event, ExitReason, Model, PaneId, PaneStatus,
    ReplyBody, Session, SessionId,
};

use super::groups;
use super::layout::new_tab;
use super::requests::cancel_moot_requests;
use super::{decide, decision, done, find_session, invalid, pane, tab};

/// A new tab beside the session's pane running its agent again: a fork of
/// its conversation, or fresh.
pub(super) fn start_like(
    model: &Model,
    session: SessionId,
    fork: bool,
    now_ms: i64,
) -> Result<Decision, CommandError> {
    let s = find_session(model, session)?;
    let source = pane(model, s.pane)?;
    let workspace = tab(model, source.tab)?.workspace;
    let agent = s
        .agent
        .as_deref()
        .ok_or_else(|| invalid("this pane runs no agent"))?;
    let argv = if fork {
        let id = s
            .agent_session_id
            .as_deref()
            .ok_or_else(|| invalid(format!("{agent} has not reported its conversation yet")))?;
        termada_agents::resume::fork_argv(agent, id)
            .ok_or_else(|| invalid(format!("{agent} cannot fork here")))?
    } else {
        termada_agents::resume::fresh_argv(agent)
            .ok_or_else(|| invalid(format!("{agent} has no start command")))?
    };
    let mut new = new_tab(workspace, &source.cwd, &argv, now_ms);
    if fork {
        new.session.forked_from = Some(session);
    }
    let reply = ReplyBody::Tab {
        tab: new.tab.id,
        pane: new.pane.id,
    };
    let session = new.session.id;
    let mut events = new.events();
    if fork {
        events.extend(groups::join(model, s, session));
    }
    Ok(decision(reply, events))
}

/// `events` with each temporary pane whose program exited closed right
/// after its exit, so no layout keeps a dead temporary pane. A pane waiting
/// to resume has not exited for good and stays.
pub fn close_exited_temporary(model: &Model, events: Vec<Event>, now_ms: i64) -> Vec<Event> {
    let events = cancel_moot_requests(model, events, now_ms);
    let exited = |event: &Event| match event {
        Event::PaneExited { pane, reason, .. } if *reason != ExitReason::WaitingToResume => {
            Some(*pane)
        }
        _ => None,
    };
    let temporary = |m: &Model, pane: PaneId| m.panes.get(&pane).is_some_and(|p| p.temporary);
    if !events
        .iter()
        .filter_map(exited)
        .any(|pane| temporary(model, pane))
    {
        return events;
    }
    // Each close is decided against the model as the events before it
    // leave it, so two closes in one tab both find their pane.
    let mut scratch = model.clone();
    let mut out = Vec::new();
    for event in events {
        let pane = exited(&event);
        scratch.apply(&event);
        out.push(event);
        let Some(pane) = pane.filter(|p| temporary(&scratch, *p)) else {
            continue;
        };
        if let Ok(closed) = decide(&scratch, &Command::PaneClose { pane }, now_ms) {
            for event in closed.events {
                scratch.apply(&event);
                out.push(event);
            }
        }
    }
    out
}

/// Accepts a restart of a running pane whose agent is not busy, and of one
/// waiting to resume; the core ends the program, if any, and starts it
/// again.
pub(super) fn pane_restart(model: &Model, target: PaneId) -> Result<Decision, CommandError> {
    let p = pane(model, target)?;
    if p.waits_to_resume() {
        return Ok(done(Vec::new()));
    }
    if !matches!(p.status, PaneStatus::Running { .. }) {
        return Err(invalid("this pane is not running"));
    }
    if model.sessions.get(&p.session).is_some_and(Session::busy) {
        return Err(invalid("its agent is busy; restart it once it is idle"));
    }
    if let Some(reason) = shared(model, target) {
        return Err(invalid(reason));
    }
    Ok(done(Vec::new()))
}

/// Accepts putting an idle agent to sleep. What the model cannot tell,
/// such as its saved conversation, [`crate::restart::sleep`] checks.
pub(super) fn pane_sleep(model: &Model, target: PaneId) -> Result<Decision, CommandError> {
    let p = pane(model, target)?;
    if p.waits_to_resume() {
        return Err(invalid("this pane is not running"));
    }
    let session = find_session(model, p.session)?;
    if session.busy() {
        return Err(invalid("its agent is busy"));
    }
    let accepted = pane_restart(model, target)?;
    let reason = if session.agent.is_none() {
        "this pane runs no agent"
    } else if p.temporary {
        "a temporary pane closes when its agent ends"
    } else if session.activity != AgentState::Idle {
        "its agent is not known to be idle"
    } else if session.wakes_itself == Some(true) {
        "its agent set a timer or left a task that starts it again"
    } else if super::deliveries::waiting(model, session.id) {
        "a message is on its way to its agent"
    } else {
        return Ok(accepted);
    };
    Err(invalid(reason))
}

/// Panes whose agents have been idle for `after_ms` and may sleep, the
/// longest idle first. One whose agent has not said whether it starts again
/// by itself stays awake, and so does one that hears about a pull request.
pub fn due_to_sleep(model: &Model, now_ms: i64, after_ms: i64) -> Vec<PaneId> {
    let mut due: Vec<&Session> = model
        .sessions
        .values()
        .filter(|s| {
            now_ms - s.last_change_ms >= after_ms
                && s.wakes_itself.is_some()
                && model.panes.get(&s.pane).is_some_and(|p| !p.watches_pr)
                && pane_sleep(model, s.pane).is_ok()
        })
        .collect();
    due.sort_unstable_by_key(|s| (s.last_change_ms, s.pane));
    due.into_iter().map(|s| s.pane).collect()
}

/// Why starting `pane`'s agent again would lose a thread of its
/// conversation: another pane's agent resumed the same one, and resuming
/// it opens only the thread written last. `None` when no other pane did.
fn shared(model: &Model, pane: PaneId) -> Option<String> {
    let others = model.sharing(pane);
    let other = others.first()?;
    let name = model
        .panes
        .get(other)
        .and_then(|p| p.label.as_deref())
        .filter(|l| !l.is_empty())
        .map_or_else(|| other.to_string(), |l| format!("{other} ({l})"));
    let splits = model
        .session_in(pane)
        .and_then(|s| s.agent.as_deref())
        .is_some_and(|a| termada_agents::can(a, Ability::SplitConversations));
    Some(if splits {
        format!(
            "pane {name} resumed this same conversation, and starting it again would open \
             only the thread written last; give this pane its own copy first with \
             `termada agent split {pane}`"
        )
    } else {
        format!(
            "pane {name} resumed this same conversation, and starting it again would open \
             only the thread written last; quit the agent in one of the two panes first"
        )
    })
}

/// Accepts giving `pane`'s agent a copy of its own thread of its
/// conversation; the core makes the copy and starts the agent on it.
pub(super) fn agent_split(model: &Model, target: PaneId) -> Result<Decision, CommandError> {
    let p = pane(model, target)?;
    if !matches!(p.status, PaneStatus::Running { .. }) {
        return Err(invalid("this pane is not running"));
    }
    let Some(s) = model.sessions.get(&p.session) else {
        return Err(invalid("this pane runs no agent"));
    };
    let agent = s.agent.as_deref().unwrap_or_default();
    if !termada_agents::can(agent, Ability::SplitConversations) {
        return Err(invalid(format!(
            "{} cannot split a conversation",
            termada_agents::detect::name(agent)
        )));
    }
    if s.agent_session_path.is_none() {
        return Err(invalid(
            "Termada has not heard where this conversation is saved",
        ));
    }
    if s.busy() {
        return Err(invalid("its agent is busy; split it once it is idle"));
    }
    Ok(done(Vec::new()))
}

/// Accepts starting `agent` named `name` in `target` at its shell prompt:
/// the pane takes the name; the core checks the shell is in front first and
/// types the command after. Adapted from Herdr's `src/app/agents.rs`
/// (`start_agent`; Copyright Herdr contributors, Apache-2.0; see NOTICE).
pub(super) fn agent_start(
    model: &Model,
    target: PaneId,
    name: Option<&str>,
    agent: &str,
    args: &[String],
) -> Result<Decision, CommandError> {
    let p = pane(model, target)?;
    if let Some(reason) = name.and_then(|n| model.agent_name_refusal(target, n)) {
        return Err(invalid(reason));
    }
    if let Err(reason) = termada_agents::known_agent(agent) {
        return Err(invalid(reason));
    }
    if let Some(reason) = termada_agents::start_refusal(agent, args) {
        return Err(invalid(reason));
    }
    if args.iter().any(|a| a.chars().any(char::is_control)) {
        return Err(invalid("an argument holds a control character"));
    }
    if !matches!(p.status, PaneStatus::Running { .. }) {
        return Err(invalid(format!("pane {target} is not running")));
    }
    if let Some(running) = model
        .sessions
        .get(&p.session)
        .and_then(|s| s.agent.as_deref())
    {
        return Err(invalid(format!("pane {target} already runs {running}")));
    }
    Ok(done(
        name.map(|n| Event::PaneRenamed {
            pane: target,
            label: Some(n.to_owned()),
        })
        .into_iter()
        .collect(),
    ))
}

/// Accepts getting a running agent that is not saving its conversation
/// to save it; the core does the work.
pub(super) fn session_save(model: &Model, target: PaneId) -> Result<Decision, CommandError> {
    let p = pane(model, target)?;
    let Some(s) = model.sessions.get(&p.session).filter(|s| s.not_saving) else {
        return Err(invalid("its agent saves its conversation already"));
    };
    let agent = s.agent.as_deref().unwrap_or_default();
    if !termada_agents::can(agent, Ability::SaveOnRequest) {
        return Err(invalid(format!(
            "{} cannot be saved this way",
            termada_agents::detect::name(agent)
        )));
    }
    if !matches!(p.status, PaneStatus::Running { .. }) {
        return Err(invalid("this pane is not running"));
    }
    if let Some(reason) = shared(model, target) {
        return Err(invalid(reason));
    }
    Ok(done(Vec::new()))
}

/// Starts `pane`'s login shell in its folder in place of its program
/// that ended, as a terminal leaves its shell when the program run from
/// it ends. Its agent ended with that program. After a clean quit this
/// happens at once, but only for a pane's own command (a pane whose shell
/// ended stays ended); after a crash the pane keeps showing how its
/// program ended until Enter is pressed in it. Not for a Herdr viewer or
/// a temporary pane.
pub fn open_shell(model: &Model, pane: PaneId, why: ShellWhy, now_ms: i64) -> Vec<Event> {
    let Some(p) = model.panes.get(&pane) else {
        return Vec::new();
    };
    let wanted = match why {
        ShellWhy::Quit => !p.argv.is_empty() && !p.status.ended_unexpectedly(),
        ShellWhy::Enter => true,
    };
    let ended = matches!(p.status, PaneStatus::Exited { .. }) && !p.waits_to_resume();
    if !wanted || p.temporary || !ended {
        return Vec::new();
    }
    let forgets = model
        .sessions
        .get(&p.session)
        .filter(|s| s.agent.is_some())
        .map(|s| Event::SessionAgentChanged {
            session: s.id,
            agent: None,
            at_ms: now_ms,
        });
    forgets
        .into_iter()
        .chain([Event::PaneRestarted {
            pane,
            argv: Vec::new(),
            typed: None,
        }])
        .collect()
}

/// Why a pane's shell starts in place of its program that ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellWhy {
    /// The program ended by itself.
    Quit,
    /// Enter was pressed in the pane after its program ended.
    Enter,
}

/// Records that `pane`'s agent saves no transcript, once per run; not
/// once saving was turned on for it, though its footer still says so.
pub fn not_saving(model: &Model, pane: PaneId) -> Vec<Event> {
    model
        .session_in(pane)
        .and_then(not_saving_event)
        .into_iter()
        .collect()
}

/// Records that `session`'s agent saves no transcript, as [`not_saving`].
pub fn not_saving_event(session: &Session) -> Option<Event> {
    (!session.not_saving && !session.saving_turned_on).then_some(Event::SessionNotSaving {
        session: session.id,
    })
}

/// Records that `session`'s agent saves its conversation now that saving
/// was turned on for it.
pub fn saving(model: &Model, session: SessionId) -> Vec<Event> {
    model
        .sessions
        .contains_key(&session)
        .then_some(Event::SessionSaving { session })
        .into_iter()
        .collect()
}

/// The event for the background shells counted on `pane`'s screen, when
/// the count changed. It is kept whatever runs there, since the agent may
/// be recognised after its first count; only an agent's count matters.
pub fn background_shells(model: &Model, pane: PaneId, shells: u16, now_ms: i64) -> Vec<Event> {
    model
        .session_in(pane)
        .filter(|s| s.background_shells != shells)
        .map(|s| Event::SessionBackground {
            session: s.id,
            shells,
            at_ms: now_ms,
        })
        .into_iter()
        .collect()
}
