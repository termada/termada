//! Startup recovery: adopt every keeper that outlived the previous daemon.
//! A pane whose keeper is gone is marked exited; a keeper whose pane no
//! longer exists is closed. After the machine restarts, when no keeper
//! survived, every pane starts again in its folder instead, running the
//! command its program reported to resume with (OSC 7577) or its agent's.
//! Panes still waiting to resume when a daemon starts resume then, but
//! sleeping agents, and with `[session] resume_agents_on_restore =
//! "on_demand"` all of them, wait on.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::store::Store;
use termada_agents::resume::{SessionRef, resume_argv};
use termada_config::AgentRestore;
use termada_proto::attention::{Filter, Sort, navigator};
use termada_proto::{AgentState, Event, ExitReason, Model, PaneId, PaneStatus, StateSource};
use termada_support::process;

use crate::core::Runtime;
use crate::now_ms;
use crate::pane_actor::{Fact, Facts, PaneCmd, PaneHandle, Start};
use crate::panes;
use crate::paths::Paths;
use crate::program_resume;
use crate::restart::Program;

/// What the previous daemon left: the model and the keepers' sockets.
/// Read before any client can open a pane, so a pane opened while
/// recovery runs is never taken for a dead or orphaned one.
pub struct Found {
    model: Arc<Model>,
    keepers: Vec<PathBuf>,
}

/// Reads what the previous daemon left; `None` when the model cannot be
/// read, which is logged.
pub async fn found(store: &Store, runtime: &Runtime) -> Option<Found> {
    let model = match store.model().await {
        Ok(m) => m,
        Err(e) => {
            tracing::error!(error = %e, "recovery could not read the model");
            return None;
        }
    };
    let keepers = fs::read_dir(runtime.paths.keepers())
        .map(|entries| entries.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    Some(Found { model, keepers })
}

/// Adopts surviving keepers and records what was found.
pub async fn recover(found: Found, runtime: Runtime, facts: Facts, previous_daemon: Option<u32>) {
    // Reads and writes a file, and on macOS runs sysctl: off the async
    // workers.
    let boot_file = runtime.paths.state.join("boot-id");
    let rebooted = tokio::task::spawn_blocking(move || rebooted(&boot_file))
        .await
        .unwrap_or(false);
    let Found { mut model, keepers } = found;
    // Counts the old daemon had not finished: a capture taken now would
    // include edits made since.
    let uncounted: Vec<Event> = model
        .turns
        .values()
        .filter(|t| t.counting())
        .map(|t| {
            tracing::warn!(turn = %t.id, "the daemon stopped before this turn was counted");
            Event::TurnChangesUnavailable { turn: t.id }
        })
        .collect();
    if !uncounted.is_empty() && facts.send(Fact::Events(uncounted)).is_err() {
        return;
    }
    // Hooks that waited on requests lost their connections with the old
    // daemon; their requests can no longer be answered by reply.
    let released = crate::domain::released_on_start(&model, now_ms());
    if !released.is_empty() && facts.send(Fact::Events(released.clone())).is_err() {
        return;
    }
    for event in &released {
        std::sync::Arc::make_mut(&mut model).apply(event);
    }
    let closed = crate::domain::close_outside(&model, now_ms());
    if !closed.is_empty() && facts.send(Fact::Events(closed.clone())).is_err() {
        return;
    }
    for event in &closed {
        std::sync::Arc::make_mut(&mut model).apply(event);
    }
    let live: Vec<PaneId> = model
        .panes
        .values()
        .filter(|p| !matches!(p.status, PaneStatus::Exited { .. }))
        .map(|p| p.id)
        .collect();
    let settings = panes::settings();
    let scrollback = settings.advanced.scrollback_limit_bytes;
    let mut tasks = Vec::new();
    for pane in live {
        let (runtime, facts) = (runtime.clone(), facts.clone());
        let saved = panes::saved(&runtime.paths, pane, &settings);
        tasks.push(tokio::task::spawn_blocking(move || {
            let socket = runtime.paths.keeper_sock(pane);
            let adopted = panes::adopt(
                &socket,
                pane,
                Start::Recovered,
                facts,
                scrollback,
                saved,
                Some(panes::files(&runtime.paths, pane, previous_daemon)),
            );
            if adopted.is_err() {
                // A keeper killed outright leaves its socket behind.
                let _ = fs::remove_file(&socket);
            }
            (pane, adopted)
        }));
    }
    let mut observed = Vec::new();
    let mut adopted = 0;
    for task in tasks {
        let Ok((pane, result)) = task.await else {
            continue;
        };
        adopted += usize::from(result.is_ok());
        observed.extend(adoption_events(&model, pane, result, &runtime));
    }
    tracing::info!(
        panes = model.panes.len(),
        adopted,
        rebooted,
        "recovery done"
    );
    close_orphans(keepers, &model).await;
    // Comments and messages sent before the restart and not typed yet.
    let _ = facts.send(Fact::Deliver);
    // Archived bundles still on their way to a store.
    let _ = facts.send(Fact::Uploads);
    let _ = facts.send(Fact::Sweep { auto: true });
    if rebooted && adopted == 0 && !model.panes.is_empty() {
        restore(Arc::unwrap_or_clone(model), &runtime, &facts).await;
    } else {
        if !observed.is_empty() && facts.send(Fact::Events(observed)).is_err() {
            return;
        }
        // A daemon that stopped during a restore left these waiting.
        let mut waiting = waiting(&model);
        let programs = program_resumes(&runtime, waiting.clone()).await;
        let on_demand =
            panes::settings().session.resume_agents_on_restore == AgentRestore::OnDemand;
        waiting.retain(|pane| {
            let asleep = model.session_in(*pane).is_some_and(|s| s.asleep);
            programs.contains_key(pane) || !(asleep || on_demand)
        });
        stagger(&model, resumes(&model, &waiting, &programs), &facts).await;
    }
}

/// Starts every pane again after a reboot: panes without a resume command
/// get the login shell at once; programs and agents with one resume one at
/// a time, most urgent first, unless the agents wait for the user.
async fn restore(mut model: Model, runtime: &Runtime, facts: &Facts) {
    let resume = panes::settings().session.resume_agents_on_restore;
    let kept = model.panes.values().filter(|p| !p.temporary).map(|p| p.id);
    let programs = program_resumes(runtime, kept.collect()).await;
    let (shells, resumes) = reboot_plan(&model, now_ms(), resume, &programs);
    tracing::info!(
        shells = shells.len(),
        resumes = resumes.len(),
        "restoring panes after a reboot"
    );
    // Agents waiting their turn show as waiting until they resume; the
    // state is in the log, so a daemon that dies meanwhile resumes them.
    let waiting = resumes.iter().filter_map(|e| match e {
        Event::PaneRestarted { pane, .. } => Some(Event::PaneExited {
            pane: *pane,
            code: None,
            reason: ExitReason::WaitingToResume,
        }),
        _ => None,
    });
    let first: Vec<Event> = shells.into_iter().chain(waiting).collect();
    for event in &first {
        model.apply(event);
    }
    if !first.is_empty() && facts.send(Fact::Events(first)).is_err() {
        return;
    }
    stagger(&model, resumes, facts).await;
}

/// Restarts panes one at a time, `[session] startup_per_agent_delay_ms`
/// apart, each agent on a conversation of its own (see [`own_thread`]).
pub(crate) async fn stagger(model: &Model, resumes: Vec<Event>, facts: &Facts) {
    let gap = Duration::from_millis(panes::settings().session.startup_per_agent_delay_ms);
    for (i, event) in resumes.into_iter().enumerate() {
        let event = own_thread(model, event).await;
        if i > 0 {
            tokio::time::sleep(gap).await;
        }
        let Event::PaneRestarted { pane, .. } = event else {
            continue;
        };
        let event = Box::new(event);
        if facts.send(Fact::Resume { pane, event }).is_err() {
            return;
        }
    }
}

/// `resume` as it is, unless its agent can split conversations and a
/// another pane runs the same one, or one with a lower ID waits to: then on a
/// copy of this pane's own thread, as `termada agent split` makes. Resuming the
/// one conversation in both would open only its newest thread. The
/// conversation is resumed as it is when this pane's thread cannot be
/// told apart; `termada doctor` then names the pair.
async fn own_thread(model: &Model, resume: Event) -> Event {
    let Event::PaneRestarted {
        pane,
        typed: Some(_),
        ..
    } = resume
    else {
        return resume;
    };
    let Some((agent, path, last_reply)) = held_by_another(model, pane) else {
        return resume;
    };
    let copied = crate::blocking(move || crate::split::copy(&path, None, last_reply.as_deref()))
        .await
        .and_then(|(to, _)| {
            resume_argv(&agent, &SessionRef::Id(to.clone()))
                .map(|argv| (to, argv))
                .ok_or_else(|| format!("Termada does not know how {agent} resumes"))
        });
    match copied {
        Ok((to, argv)) => {
            tracing::info!(%pane, conversation = %to, "resuming a shared conversation's own thread");
            Program::Typed(argv).restart(pane)
        }
        Err(reason) => {
            tracing::warn!(%pane, %reason, "resuming a conversation another pane shares");
            resume
        }
    }
}

/// The agent, conversation file and last reply of `pane` when its agent
/// splits conversations and another pane runs the same one, or one with a
/// lower ID waits to.
fn held_by_another(model: &Model, pane: PaneId) -> Option<(String, PathBuf, Option<String>)> {
    let s = model.session_in(pane)?;
    let id = s.agent_session_id.as_deref()?;
    let path = s.agent_session_path.clone()?;
    let agent = s.agent.as_deref()?;
    if !termada_agents::can(agent, termada_proto::Ability::SplitConversations) {
        return None;
    }
    let held = model.panes.values().any(|other| {
        other.id != pane
            && (matches!(other.status, PaneStatus::Running { .. })
                || other.id < pane && other.waits_to_resume())
            && model.sessions.get(&other.session).is_some_and(|o| {
                o.agent.as_deref() == Some(agent) && o.agent_session_id.as_deref() == Some(id)
            })
    });
    held.then(|| (agent.to_owned(), path, s.last_summary.clone()))
}

/// Restarts for those of `panes` still waiting to resume, in attention
/// order: the agents an import just created.
pub(crate) fn resumes_of(model: &Model, panes: &[PaneId]) -> Vec<Event> {
    let mine: Vec<PaneId> = waiting(model)
        .into_iter()
        .filter(|p| panes.contains(p))
        .collect();
    resumes(model, &mine, &HashMap::new())
}

/// Panes still waiting to resume, in attention order.
fn waiting(model: &Model) -> Vec<PaneId> {
    let order = navigator(model, Sort::Attention, Filter::All, now_ms());
    order
        .groups
        .iter()
        .flat_map(|g| &g.panes)
        .copied()
        .filter(|pane| model.panes.get(pane).is_some_and(|p| p.waits_to_resume()))
        .collect()
}

/// Restarts for `panes`, each with its program's command from `programs`,
/// else its agent's, else the login shell alone.
fn resumes(model: &Model, panes: &[PaneId], programs: &HashMap<PaneId, Vec<String>>) -> Vec<Event> {
    panes
        .iter()
        .map(|pane| {
            let argv = programs
                .get(pane)
                .cloned()
                .or_else(|| resume_command(model, *pane));
            Program::agent(argv.unwrap_or_default()).restart(*pane)
        })
        .collect()
}

/// The commands that start the programs of `panes` again as they reported
/// (OSC 7577), unless `[session] resume_programs_on_restore` is off.
async fn program_resumes(runtime: &Runtime, panes: Vec<PaneId>) -> HashMap<PaneId, Vec<String>> {
    if panes.is_empty() || !panes::settings().session.resume_programs_on_restore {
        return HashMap::new();
    }
    let (paths, bin) = (Arc::clone(&runtime.paths), runtime.bin.clone());
    crate::blocking(move || {
        Ok(panes
            .into_iter()
            .filter_map(|pane| Some((pane, program_command(&paths, &bin, pane)?)))
            .collect())
    })
    .await
    .unwrap_or_default()
}

/// What `pane` types to start its program again: `termada resume-program`
/// with a file holding the command, which it deletes as it reads it, so
/// no part of the command is ever shell input. `None` when the program
/// reported nothing, ran as another user, or named a folder that is gone.
fn program_command(paths: &Paths, bin: &Path, pane: PaneId) -> Option<Vec<String>> {
    let record =
        program_resume::read::<program_resume::Kept>(&paths.program_resume(pane))?.record?;
    #[cfg(unix)]
    let same_user = record.uid == termada_support::process::own_user();
    #[cfg(windows)]
    let same_user = false;
    if !same_user {
        tracing::warn!(%pane, "a program of another user is not resumed");
        return None;
    }
    if let Some(cwd) = record.cwd.as_ref().filter(|c| !c.is_dir()) {
        tracing::info!(%pane, folder = %cwd.display(), "a program is not resumed: its folder is gone");
        return None;
    }
    let run = paths.resume_run(pane);
    if let Err(e) = program_resume::write(&run, &record) {
        tracing::warn!(%pane, error = %e, "a program is not resumed");
        return None;
    }
    Some(
        [bin.as_os_str(), "resume-program".as_ref(), run.as_os_str()]
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect(),
    )
}

/// What starts `pane`'s agent again on its conversation.
fn resume_command(model: &Model, pane: PaneId) -> Option<Vec<String>> {
    let session = model.session_in(pane)?;
    session
        .resume_argv
        .clone()
        .or_else(|| crate::restart::continue_here(model, pane, session.agent.as_deref()?))
}

/// The events that restart every pane after a reboot: one batch for panes
/// that start the login shell, and one event per resumed agent in attention
/// order. An agent the user is to start waits, its state cleared: nothing
/// it was doing goes on. A pane that gets a shell forgets the agent it
/// ran. A temporary pane is marked exited instead, which closes it.
fn reboot_plan(
    model: &Model,
    now_ms: i64,
    resume: AgentRestore,
    programs: &HashMap<PaneId, Vec<String>>,
) -> (Vec<Event>, Vec<Event>) {
    let order = navigator(model, Sort::Attention, Filter::All, now_ms);
    let mut shells = Vec::new();
    let mut resumes = Vec::new();
    for pane in order.groups.iter().flat_map(|g| &g.panes) {
        if model.panes.get(pane).is_some_and(|p| p.temporary) {
            shells.push(Event::PaneExited {
                pane: *pane,
                code: None,
                reason: ExitReason::KeeperGone,
            });
            continue;
        }
        let Some(session) = model.session_in(*pane) else {
            continue;
        };
        // A reboot does not wake a sleeping chat.
        if session.asleep {
            continue;
        }
        let agent = resume_command(model, *pane).filter(|_| resume != AgentRestore::Shell);
        let program = programs.get(pane).cloned();
        if resume == AgentRestore::OnDemand && program.is_none() && agent.is_some() {
            shells.extend([
                Event::PaneExited {
                    pane: *pane,
                    code: None,
                    reason: ExitReason::WaitingToResume,
                },
                Event::SessionPending {
                    session: session.id,
                    pending: None,
                    at_ms: session.last_change_ms,
                },
                Event::SessionActivity {
                    session: session.id,
                    state: AgentState::Unknown,
                    source: StateSource::None,
                    report_source: None,
                    at_ms: session.last_change_ms,
                },
            ]);
            continue;
        }
        match program.or(agent) {
            Some(argv) => resumes.push(Program::agent(argv).restart(*pane)),
            None => {
                if session.agent.is_some() {
                    shells.push(Event::SessionAgentChanged {
                        session: session.id,
                        agent: None,
                        at_ms: now_ms,
                    });
                }
                shells.push(Program::Direct(Vec::new()).restart(*pane));
            }
        }
    }
    (shells, resumes)
}

/// Compares this boot with the one stored and stores this one. True when
/// the machine restarted since the stored boot; false on the first start or
/// when the boot cannot be identified.
fn rebooted(stored_at: &Path) -> bool {
    let Some(current) = process::boot_id() else {
        return false;
    };
    let stored = fs::read_to_string(stored_at).ok();
    if let Err(e) = fs::write(stored_at, format!("{current}\n")) {
        tracing::warn!(error = %e, path = %stored_at.display(), "cannot store the boot ID");
    }
    stored.is_some_and(|s| s.trim() != current)
}

fn adoption_events(
    model: &Model,
    pane: PaneId,
    adopted: io::Result<(PaneHandle, u32)>,
    runtime: &Runtime,
) -> Vec<Event> {
    match adopted {
        Ok((handle, child_pid)) => {
            let pinned = model.panes.get(&pane).and_then(|p| p.pinned_size);
            if pinned.is_some() {
                handle.send(PaneCmd::Pin(pinned));
            }
            runtime.panes.insert(pane, handle);
            let known = model
                .panes
                .get(&pane)
                .is_some_and(|p| p.status == PaneStatus::Running { child_pid });
            if known {
                Vec::new()
            } else {
                vec![Event::PaneStarted { pane, child_pid }]
            }
        }
        Err(e) => {
            tracing::warn!(%pane, error = %e, "keeper gone; marking the pane exited");
            vec![Event::PaneExited {
                pane,
                code: None,
                reason: ExitReason::KeeperGone,
            }]
        }
    }
}

/// The events that start `pane` again running `program`, keeping what a
/// restart clears: the unread finished turn, the agent's state, and what
/// it waits on.
/// Its agent starts over too, so a turn it was working on is not kept:
/// kept, the resumed agent's first idle would count as a finished turn.
pub(crate) fn restarted_as(
    model: &Model,
    pane: &termada_proto::Pane,
    program: Program,
) -> Vec<Event> {
    let restart = program.restart(pane.id);
    let Some(s) = model.sessions.get(&pane.session) else {
        return vec![restart];
    };
    let unread = s.finished_unseen.then(|| Event::SessionTurnFinished {
        session: s.id,
        summary: s.last_summary.clone(),
        at_ms: s.last_finished_ms.unwrap_or(s.last_change_ms),
    });
    let kept = s.activity != AgentState::Working;
    let state = (kept && s.state_source != StateSource::None).then(|| Event::SessionActivity {
        session: s.id,
        state: s.activity,
        source: s.state_source,
        report_source: s.report_source.clone(),
        at_ms: s.last_change_ms,
    });
    let pending = s.pending.as_ref().map(|p| Event::SessionPending {
        session: s.id,
        pending: Some(p.clone()),
        at_ms: s.last_change_ms,
    });
    std::iter::once(restart)
        .chain(unread)
        .chain(state)
        .chain(pending)
        .collect()
}

/// Closes keepers whose pane was closed while no daemon ran.
async fn close_orphans(keepers: Vec<PathBuf>, model: &Model) {
    for path in keepers {
        let Some(pane) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.parse::<PaneId>().ok())
        else {
            continue;
        };
        if model.panes.contains_key(&pane) {
            continue;
        }
        let closed = tokio::task::spawn_blocking(move || {
            // Facts about a pane that no longer exists are not recorded.
            let (facts_sink, _) = tokio::sync::mpsc::unbounded_channel();
            // Adopted only to be closed, so it needs no scrollback.
            let adopted = panes::adopt(&path, pane, Start::Recovered, facts_sink, 0, None, None);
            match adopted {
                Ok((handle, _)) => {
                    handle.send(PaneCmd::Close);
                }
                Err(_) => {
                    let _ = fs::remove_file(&path);
                }
            }
        })
        .await;
        if closed.is_err() {
            tracing::warn!(%pane, "could not close an orphan keeper");
        }
    }
}
