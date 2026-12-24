//! Scripting commands: `termada workspace …`, `termada pane …` and
//! `termada tab …`. Each is a protocol client; `--json` prints a stable
//! shape for scripts, otherwise the output is for people.

mod commands;
mod pane_cmd;

use std::path::PathBuf;
use std::str::FromStr;
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow};
use clap::{Subcommand, ValueEnum};
use regex::Regex;
use serde::Serialize;
use termada_core::Paths;
use termada_proto::attention::{Attention, rank};
use termada_proto::{
    Command, Direction, KeyInput, Model, MoveTarget, NOTIFY_MINOR, PaneId, PaneStatus, Query,
    QueryReply, ReplyBody, SessionId, SplitDirection, Steer, TabId, now_ms,
};

use crate::client::{Client, pane_id, print_json, workspace_id};
use crate::report::ReportCmd;
pub use commands::{PaneCmd, SplitWay, TabCmd, Toward, WorkspaceCmd};
pub use pane_cmd::pane;

fn tab_id(text: &str) -> anyhow::Result<TabId> {
    TabId::from_str(text).map_err(|e| anyhow!("{e}; `termada workspace list --json` shows tabs"))
}

/// Parses `--to` for `pane move`.
fn move_target(text: &str) -> anyhow::Result<MoveTarget> {
    match text.split_once(':') {
        None if text == "new-tab" => Ok(MoveTarget::NewTab),
        None if text == "new-workspace" => Ok(MoveTarget::NewWorkspace),
        Some(("tab", id)) => Ok(MoveTarget::Tab(tab_id(id)?)),
        Some(("workspace", id)) => Ok(MoveTarget::Workspace(workspace_id(id)?)),
        _ => Err(anyhow!(
            "cannot move a pane to {text:?}: use new-tab, new-workspace, tab:<id>, or workspace:<id>"
        )),
    }
}

fn session_id(text: Option<&str>) -> anyhow::Result<Option<SessionId>> {
    text.map(|t| {
        SessionId::from_str(t).map_err(|e| anyhow!("{e}; `termada pane list` shows sessions"))
    })
    .transpose()
}

#[derive(Serialize)]
struct WorkspaceRow {
    id: String,
    label: String,
    cwd: PathBuf,
    tabs: Vec<String>,
    panes: Vec<String>,
}

#[derive(Serialize)]
struct PaneRow {
    id: String,
    workspace: String,
    tab: String,
    session: String,
    label: Option<String>,
    cwd: PathBuf,
    argv: Vec<String>,
    status: &'static str,
    agent: Option<String>,
    activity: &'static str,
    best_guess: bool,
    needs_you: bool,
    pinned: bool,
    snoozed: bool,
    /// What it is limited to, when what runs in it may act only on some
    /// panes.
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<String>,
    /// Pull requests tracked on this pane's session.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    prs: Vec<termada_proto::TrackedPr>,
}

fn workspace_rows(model: &Model) -> Vec<WorkspaceRow> {
    model
        .workspace_order
        .iter()
        .filter_map(|id| model.workspaces.get(id))
        .map(|ws| {
            let tabs: Vec<_> = ws.tabs.iter().filter_map(|t| model.tabs.get(t)).collect();
            WorkspaceRow {
                id: ws.id.to_string(),
                label: ws.label.clone(),
                cwd: ws.cwd.clone(),
                tabs: tabs.iter().map(|t| t.id.to_string()).collect(),
                panes: tabs
                    .iter()
                    .flat_map(|t| t.layout.panes())
                    .map(|p| p.to_string())
                    .collect(),
            }
        })
        .collect()
}

/// Every pane, in workspace and tab order.
pub(crate) fn pane_order(model: &Model) -> Vec<PaneId> {
    model
        .workspace_order
        .iter()
        .filter_map(|id| model.workspaces.get(id))
        .flat_map(|ws| ws.tabs.iter().filter_map(|t| model.tabs.get(t)))
        .flat_map(|t| t.layout.panes())
        .collect()
}

fn pane_rows(model: &Model) -> Vec<PaneRow> {
    let now = now_ms();
    pane_order(model)
        .into_iter()
        .filter_map(|id| {
            let pane = model.panes.get(&id)?;
            let session = model.sessions.get(&pane.session)?;
            Some(PaneRow {
                id: id.to_string(),
                workspace: model.workspace_of(pane.id)?.to_string(),
                tab: pane.tab.to_string(),
                session: session.id.to_string(),
                label: pane.label.clone(),
                cwd: pane.cwd.clone(),
                argv: pane.argv.clone(),
                status: match pane.status {
                    PaneStatus::Starting => "starting",
                    PaneStatus::Running { .. } => "running",
                    PaneStatus::Exited { .. } if session.asleep => "asleep",
                    PaneStatus::Exited { .. } if pane.waits_to_resume() => "waiting to resume",
                    PaneStatus::Exited { .. } | PaneStatus::Outside => "exited",
                },
                agent: session.agent.clone(),
                activity: session.activity.word(),
                best_guess: session.state_source == termada_proto::StateSource::ScreenGuess,
                needs_you: rank(session, now) == Attention::NeedsYou,
                pinned: session.pinned,
                snoozed: rank(session, now) == Attention::Snoozed,
                scope: pane.scopes.last().map(ToString::to_string),
                prs: session
                    .prs
                    .iter()
                    .filter(|pr| pr.state.is_some())
                    .cloned()
                    .collect(),
            })
        })
        .collect()
}

/// Runs a `workspace` command.
pub fn workspace(cmd: WorkspaceCmd) -> anyhow::Result<()> {
    let paths = Paths::resolve()?;
    let mut client = Client::connect(&paths)?;
    match cmd {
        WorkspaceCmd::List { json } => {
            let rows = workspace_rows(&client.model()?);
            if json {
                return print_json(&rows);
            }
            for ws in rows {
                let n = ws.panes.len();
                let noun = if n == 1 { "pane" } else { "panes" };
                println!("{}  {}  {}  {n} {noun}", ws.id, ws.label, ws.cwd.display());
            }
        }
        WorkspaceCmd::New { label, cwd, json } => {
            let cwd = match (crate::client::machine(), cwd) {
                (Some(machine), cwd) => {
                    client.far_folder(machine, &cwd.unwrap_or_else(|| PathBuf::from("~")))?
                }
                (None, cwd) => {
                    let cwd = match cwd {
                        Some(cwd) => cwd,
                        None => {
                            std::env::current_dir().context("cannot read the current folder")?
                        }
                    };
                    termada_support::fs::canonical(&cwd)
                        .with_context(|| format!("no folder {}", cwd.display()))?
                }
            };
            let reply = client.command(Command::WorkspaceNew {
                label,
                cwd,
                argv: Vec::new(),
            })?;
            let ReplyBody::Workspace {
                workspace,
                tab,
                pane,
            } = reply
            else {
                return Err(anyhow!("the daemon answered with {reply:?}"));
            };
            if json {
                return print_json(&serde_json::json!({
                    "workspace": workspace.to_string(),
                    "tab": tab.to_string(),
                    "pane": pane.to_string(),
                }));
            }
            println!("{workspace}  pane {pane}");
        }
        WorkspaceCmd::Rename { workspace, label } => {
            client.command(Command::WorkspaceRename {
                id: workspace_id(&workspace)?,
                label,
            })?;
        }
        WorkspaceCmd::Close { workspace } => {
            client.command(Command::WorkspaceClose {
                id: workspace_id(&workspace)?,
            })?;
        }
        WorkspaceCmd::Focus { workspace } => {
            client.steer(Steer::FocusWorkspace(workspace_id(&workspace)?))?;
        }
    }
    Ok(())
}

/// Runs a `tab` command.
pub fn tab(cmd: TabCmd) -> anyhow::Result<()> {
    let paths = Paths::resolve()?;
    let mut client = Client::connect(&paths)?;
    let command = match cmd {
        TabCmd::New {
            workspace,
            label,
            cwd,
        } => {
            let cwd = client.pane_folder(cwd)?;
            let reply = client.command(Command::TabNew {
                workspace: workspace_id(&workspace)?,
                cwd,
                argv: Vec::new(),
                label,
            })?;
            if let ReplyBody::Tab { tab, pane } = reply {
                println!("{tab}  pane {pane}");
            }
            return Ok(());
        }
        TabCmd::Rename { tab, label } => Command::TabRename {
            id: tab_id(&tab)?,
            label: Some(label),
        },
        TabCmd::Close { tab } => Command::TabClose { id: tab_id(&tab)? },
        TabCmd::Focus { tab } => return client.steer(Steer::FocusTab(tab_id(&tab)?)),
        TabCmd::Move {
            tab,
            workspace,
            index,
        } => {
            let tab = tab_id(&tab)?;
            let workspace = match workspace {
                Some(w) => workspace_id(&w)?,
                None => client
                    .model()?
                    .tabs
                    .get(&tab)
                    .map(|t| t.workspace)
                    .ok_or_else(|| {
                        anyhow!("no tab {tab}; `termada workspace list --json` shows tabs")
                    })?,
            };
            Command::TabMove {
                tab,
                workspace,
                index,
            }
        }
        TabCmd::Join { tab, into } => Command::TabJoin {
            tab: tab_id(&tab)?,
            into: tab_id(&into)?,
        },
    };
    client.command(command)?;
    Ok(())
}

/// `command` followed by the Enter key.
pub(crate) fn entered(command: &str) -> String {
    format!("{command}\r")
}

/// How often `pane wait-output` reads the pane.
const WAIT_POLL: Duration = Duration::from_millis(100);

/// Reads `pane` until a line matches `pattern`, and returns that line's
/// number in the text read and the line. Fails after `timeout_ms`, or when
/// the pane exits.
pub(crate) fn wait_output(
    client: &mut Client,
    pane: PaneId,
    pattern: &Regex,
    lines: Option<u32>,
    timeout_ms: Option<u64>,
) -> anyhow::Result<(usize, String)> {
    let start = Instant::now();
    loop {
        // The status is read before the text, so text the program printed
        // just before it exited is searched before the exit is reported.
        let exited = client
            .model()?
            .panes
            .get(&pane)
            .is_none_or(|p| matches!(p.status, PaneStatus::Exited { .. }));
        let text = pane_text(client, pane, lines)?;
        if let Some(found) = text
            .lines()
            .enumerate()
            .find(|(_, line)| pattern.is_match(line))
        {
            return Ok((found.0, found.1.to_owned()));
        }
        if exited {
            return Err(anyhow!("the pane exited"));
        }
        if let Some(ms) = timeout_ms
            && start.elapsed() >= Duration::from_millis(ms)
        {
            return Err(anyhow!("no match after {ms} ms"));
        }
        std::thread::sleep(WAIT_POLL);
    }
}

/// Prints `pane`'s text: its screen, or its last `lines` lines.
pub(crate) fn read(
    client: &mut Client,
    pane: PaneId,
    lines: Option<u32>,
    json: bool,
) -> anyhow::Result<()> {
    let text = pane_text(client, pane, lines)?;
    if json {
        return print_json(&serde_json::json!({ "pane": pane.to_string(), "text": text }));
    }
    println!("{text}");
    Ok(())
}

/// `pane`'s screen, or its last `lines` lines, history included.
pub(crate) fn pane_text(
    client: &mut Client,
    pane: PaneId,
    lines: Option<u32>,
) -> anyhow::Result<String> {
    read_pane(
        client,
        Query::PaneText {
            pane,
            scrollback: lines.unwrap_or(0),
        },
        lines,
    )
}

/// `pane`'s text as [`pane_text`] reads it, with its colours and styles
/// as escape sequences.
pub(crate) fn pane_ansi(
    client: &mut Client,
    pane: PaneId,
    lines: Option<u32>,
) -> anyhow::Result<String> {
    read_pane(
        client,
        Query::PaneAnsi {
            pane,
            scrollback: lines.unwrap_or(0),
        },
        lines,
    )
}

/// The text `query` reads, cut to its last `lines` when given.
fn read_pane(client: &mut Client, query: Query, lines: Option<u32>) -> anyhow::Result<String> {
    let reply = client.query(query)?;
    let QueryReply::Text(text) = reply else {
        return Err(anyhow!(
            "the daemon answered a text query with something else"
        ));
    };
    Ok(match lines {
        Some(n) => last_lines(&text, n),
        None => text,
    })
}

/// Presses `keys` in `pane`, each named as `KeyInput` parses it.
pub(crate) fn send_keys(
    client: &mut Client,
    pane: PaneId,
    keys: &[String],
    expect_session: Option<SessionId>,
) -> anyhow::Result<()> {
    let keys = keys
        .iter()
        .map(|k| KeyInput::from_str(k).map_err(|e| anyhow!(e)))
        .collect::<anyhow::Result<Vec<_>>>()?;
    client.command(Command::PaneSendKeys {
        pane,
        keys,
        expect_session,
        unless_asking: false,
    })?;
    Ok(())
}

/// Names `pane`; an empty name clears it.
pub(crate) fn rename(
    client: &mut Client,
    pane: PaneId,
    label: Option<String>,
) -> anyhow::Result<()> {
    client.command(Command::PaneRename { pane, label })?;
    Ok(())
}

/// `termada detach`: detaches the attached terminal client.
pub fn detach() -> anyhow::Result<()> {
    Client::connect(&Paths::resolve()?)?.steer(Steer::Detach)
}

/// `termada notify`: shows a notification in the attached terminal
/// client.
pub fn notify(title: String, body: Option<String>) -> anyhow::Result<()> {
    if title.trim().is_empty() {
        return Err(anyhow!("the title is empty"));
    }
    let mut client = Client::connect(&Paths::resolve()?)?;
    if client.server_minor() < NOTIFY_MINOR {
        return Err(anyhow!(
            "this daemon cannot show notifications; `termada upgrade` moves it onto this build"
        ));
    }
    client.steer(Steer::Notify {
        title,
        body: body.unwrap_or_default(),
    })
}

/// The last `n` lines of `text`.
fn last_lines(text: &str, n: u32) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let skip = lines
        .len()
        .saturating_sub(usize::try_from(n).unwrap_or(usize::MAX));
    lines[skip..].join("\n")
}

/// The group called `name`, in any case, or a new one.
pub(crate) fn group_named(model: &Model, name: &str) -> termada_proto::Group {
    let name = name.trim();
    model
        .sessions
        .values()
        .filter_map(|s| s.group.as_ref())
        .find(|g| g.name.to_lowercase() == name.to_lowercase())
        .cloned()
        .unwrap_or_else(|| termada_proto::Group {
            id: termada_proto::GroupId::new(),
            name: name.to_owned(),
        })
}
