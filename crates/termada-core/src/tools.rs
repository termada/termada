//! Installing and updating the agents on this machine for clients
//! (`Job::Tools`, `Job::ToolInstall`, `Job::ToolUpdate`), and moving each
//! chat of an updated agent onto the new version: once its agent is idle
//! with nothing typed, its pane starts again on its own conversation.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use termada_agents::detect::{AgentId, known_agent};
use termada_agents::tools::{self, Updated};
use termada_proto::{Command, CommandId, JobDone, Model, PaneId, Tool};
use tokio::time::Instant;

use crate::hub::Hub;

/// How long an updated agent's chats are waited on to be idle.
const MOVE_WAIT: Duration = Duration::from_secs(12 * 3600);
/// How often they are looked at.
const LOOK_EVERY: Duration = Duration::from_secs(5);

/// The user's login shell, as panes start it.
pub(crate) fn login_shell() -> PathBuf {
    let terminal = crate::panes::settings().terminal;
    crate::panes::program(&[], &terminal)
        .into_iter()
        .next()
        .map_or_else(|| PathBuf::from("/bin/sh"), PathBuf::from)
}

/// Whether the user's login shell here finds the command that starts
/// `agent`; `None` when that cannot be told.
pub async fn found(agent: &str) -> Option<bool> {
    let executable = termada_agents::executable(termada_agents::agent(agent)?).to_owned();
    let shell = login_shell();
    crate::blocking(move || Ok(tools::found(&shell, &executable)))
        .await
        .ok()
        .flatten()
}

/// The agent installs running here, one at a time for each agent.
#[derive(Debug, Default)]
pub struct Installs {
    /// The lock an install of each agent holds while it runs.
    gates: std::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl Installs {
    /// The lock an install of `agent` holds while it runs.
    fn gate(&self, agent: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut gates = self.gates.lock().unwrap_or_else(PoisonError::into_inner);
        gates.entry(agent.to_owned()).or_default().clone()
    }

    /// An install of `agent` is running.
    fn running(&self, agent: &str) -> bool {
        let gates = self.gates.lock().unwrap_or_else(PoisonError::into_inner);
        gates.get(agent).is_some_and(|g| g.try_lock().is_err())
    }
}

/// Each agent Termada can install or update here, and whether an install
/// of it is running.
pub async fn status(installs: &Installs, latest: bool) -> Result<JobDone, String> {
    let shell = login_shell();
    let found = crate::blocking(move || tools::status(&shell, latest)).await?;
    Ok(JobDone::Tools(
        found
            .into_iter()
            .map(|t| Tool {
                installing: installs.running(&t.agent),
                ..t
            })
            .collect(),
    ))
}

/// Installs `agent` here, after any install of it already running, which
/// usually leaves it installed.
pub async fn install(installs: &Installs, agent: String) -> Result<JobDone, String> {
    let agent = known_agent(&agent)?;
    let gate = installs.gate(agent.as_str());
    let _running = gate.lock().await;
    let shell = login_shell();
    crate::blocking(move || tools::install(&shell, agent).map(JobDone::Notice)).await
}

/// Updates `agents` here, or every one that is behind, then moves their
/// chats onto the new version as each goes idle.
pub async fn update(hub: Hub, agents: Vec<String>) -> Result<JobDone, String> {
    let agents = agents
        .iter()
        .map(|a| known_agent(a))
        .collect::<Result<Vec<AgentId>, String>>()?;
    let shell = login_shell();
    let (updated, failed) = crate::blocking(move || tools::update(&shell, &agents)).await?;
    if updated.is_empty() && !failed.is_empty() {
        return Err(failed.join("; "));
    }
    let moved: Vec<AgentId> = updated
        .iter()
        .filter(|u| u.from != u.to || u.to.is_none())
        .map(|u| u.agent)
        .collect();
    let chats = match hub.store.model().await {
        Ok(model) => {
            let panes = chats_of(&model, &moved);
            let count = panes.len();
            if count > 0 {
                tokio::spawn(move_chats(hub.clone(), panes));
            }
            count
        }
        Err(e) => {
            tracing::warn!(error = %e, "cannot find the updated agents' chats");
            0
        }
    };
    Ok(JobDone::Notice(said(&updated, &failed, chats)))
}

/// What an update came to, in a sentence or two.
fn said(updated: &[Updated], failed: &[String], chats: usize) -> String {
    let mut text = String::new();
    for u in updated {
        let name = tools::name(u.agent);
        let line = match (&u.from, &u.to) {
            (Some(from), Some(to)) if from == to => format!("{name} is up to date ({to})"),
            (Some(from), Some(to)) => format!("Updated {name} {from} → {to}"),
            (_, Some(to)) => format!("Updated {name} to {to}"),
            _ => format!("Updated {name}"),
        };
        let _ = write!(text, "{}{line}", if text.is_empty() { "" } else { "; " });
    }
    if updated.is_empty() {
        text.push_str("Every agent here is up to date");
    }
    match chats {
        0 => {}
        1 => text.push_str("; its chat starts again on it once idle"),
        n => {
            let _ = write!(text, "; {n} chats start again on it once idle");
        }
    }
    for why in failed {
        let _ = write!(text, "; {why}");
    }
    text
}

/// The panes in Termada whose agent is one of `agents`.
fn chats_of(model: &Model, agents: &[AgentId]) -> Vec<PaneId> {
    model
        .panes
        .keys()
        .copied()
        .filter(|pane| {
            model
                .session_in(*pane)
                .and_then(|s| s.agent.as_deref())
                .is_some_and(|agent| agents.iter().any(|a| a.as_str() == agent))
        })
        .collect()
}

/// Whether `pane`'s agent has nothing typed in its input box: read off
/// the screen where Termada knows the agent's box, else nothing typed in
/// the pane since its agent last changed state at `changed_ms`.
pub(crate) async fn box_empty(panes: &crate::panes::Panes, pane: PaneId, changed_ms: i64) -> bool {
    if let Ok(Some(empty)) = crate::saving::pane_input_empty(panes, pane).await {
        return empty;
    }
    let Some(handle) = panes.get(pane) else {
        return false;
    };
    let (reply, ago) = tokio::sync::oneshot::channel();
    handle.send(crate::pane_actor::PaneCmd::TypedAgo { reply });
    match tokio::time::timeout(crate::pane_actor::ANSWER_WAIT, ago).await {
        Ok(Ok(None)) => true,
        Ok(Ok(Some(ago))) => {
            let typed_ms = crate::now_ms() - i64::try_from(ago.as_millis()).unwrap_or(i64::MAX);
            typed_ms < changed_ms
        }
        _ => false,
    }
}

/// Starts each of `panes` again, through the pane restart a user asks
/// for, once its agent is idle with nothing typed (see [`box_empty`]). A
/// restart that would lose a conversation is refused there, and that chat
/// is left as it is.
async fn move_chats(hub: Hub, mut panes: Vec<PaneId>) {
    let deadline = Instant::now() + MOVE_WAIT;
    while !panes.is_empty() && Instant::now() < deadline {
        tokio::time::sleep(LOOK_EVERY).await;
        let Ok(model) = hub.store.model().await else {
            return;
        };
        let mut waiting = Vec::new();
        for pane in panes {
            let Some(session) = model.session_in(pane) else {
                continue;
            };
            let idle = !session.busy() && box_empty(&hub.panes, pane, session.last_change_ms).await;
            if !idle {
                waiting.push(pane);
                continue;
            }
            match hub
                .core
                .execute(CommandId::new(), Command::PaneRestart { pane })
                .await
            {
                Ok(_) => tracing::info!(%pane, "chat started again on its agent's new version"),
                Err(e) => {
                    tracing::warn!(%pane, error = %e, "chat not started again on its agent's new version");
                }
            }
        }
        panes = waiting;
    }
}
