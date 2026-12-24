//! Arranges sessions and workspaces: lists workspaces, opens, renames,
//! moves, shows and closes them, renames agents and tabs, organizes
//! sessions on the sidebar, archives them, and moves them between tabs and
//! workspaces.

use std::str::FromStr;

use termada_proto::{
    Direction, MoveTarget, PaneStatus, SessionId, Steer, TabId, WorkspaceId, name_refusal,
};

use super::*;

/// `manage_workspace`'s arguments.
#[derive(Debug, Deserialize)]
pub(super) struct WorkspaceArgs {
    action: String,
    #[serde(default)]
    workspace: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    folder: Option<PathBuf>,
    #[serde(default)]
    position: Option<u32>,
}

/// `rename`'s arguments.
#[derive(Debug, Deserialize)]
pub(super) struct RenameArgs {
    name: String,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    workspace: Option<String>,
    #[serde(default)]
    tab: Option<String>,
}

/// `organize_session`'s arguments.
#[derive(Debug, Deserialize)]
pub(super) struct OrganizeArgs {
    action: String,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    session: Option<String>,
    #[serde(default)]
    minutes: Option<u32>,
    #[serde(default)]
    group: Option<String>,
}

impl OrganizeArgs {
    /// The name of the group to put the session in, when that is asked.
    pub(super) fn group_to_join(&self) -> anyhow::Result<Option<&str>> {
        if self.action != "group" {
            return Ok(None);
        }
        let name = self.group.as_deref();
        Ok(Some(
            name.ok_or_else(|| anyhow!("give group, the group's name"))?,
        ))
    }
}

/// `move_session`'s arguments.
#[derive(Debug, Deserialize)]
pub(super) struct MoveArgs {
    agent: String,
    to: String,
    #[serde(default)]
    workspace: Option<String>,
    #[serde(default)]
    tab: Option<String>,
    #[serde(default)]
    beside: Option<String>,
    #[serde(default)]
    side: Option<String>,
}

/// The workspace `text` names: its ID, or its name in any case.
fn workspace_named(model: &Model, text: &str) -> anyhow::Result<WorkspaceId> {
    let text = text.trim();
    if let Ok(id) = WorkspaceId::from_str(text)
        && model.workspaces.contains_key(&id)
    {
        return Ok(id);
    }
    let found: Vec<WorkspaceId> = model
        .workspace_order
        .iter()
        .filter(|id| {
            model
                .workspaces
                .get(id)
                .is_some_and(|w| w.label.eq_ignore_ascii_case(text))
        })
        .copied()
        .collect();
    match found.as_slice() {
        [one] => Ok(*one),
        [] => Err(anyhow!(
            "no workspace named {text}; list_workspaces shows them"
        )),
        _ => Err(anyhow!(
            "{} workspaces are named {text}; give its ID from list_workspaces",
            found.len()
        )),
    }
}

/// The tab `text` names: its ID, or its name in any case.
fn tab_named(model: &Model, text: &str) -> anyhow::Result<TabId> {
    let text = text.trim();
    if let Ok(id) = TabId::from_str(text)
        && model.tabs.contains_key(&id)
    {
        return Ok(id);
    }
    let found: Vec<TabId> = model
        .tabs
        .values()
        .filter(|t| {
            t.label
                .as_deref()
                .is_some_and(|l| l.eq_ignore_ascii_case(text))
        })
        .map(|t| t.id)
        .collect();
    match found.as_slice() {
        [one] => Ok(*one),
        [] => Err(anyhow!("no tab named {text}; list_workspaces shows them")),
        _ => Err(anyhow!(
            "{} tabs are named {text}; give its ID from list_workspaces",
            found.len()
        )),
    }
}

/// `list_workspaces`'s text: each workspace in the sidebar's order, with
/// its tabs and what runs in each pane.
pub(super) fn list_workspaces(model: &Model, mine: Option<PaneId>) -> String {
    let mut out = Vec::new();
    for (n, ws) in model
        .workspace_order
        .iter()
        .filter_map(|id| model.workspaces.get(id))
        .enumerate()
    {
        let branch = model
            .git
            .get(&ws.id)
            .map(|g| format!(" ({})", g.branch))
            .unwrap_or_default();
        out.push(format!(
            "{}. {}  {}  {}{branch}",
            n + 1,
            ws.label,
            ws.id,
            ws.cwd.display()
        ));
        for (i, tab) in ws.tabs.iter().filter_map(|t| model.tabs.get(t)).enumerate() {
            let panes: Vec<String> = tab
                .layout
                .panes()
                .into_iter()
                .map(|pane| pane_words(model, pane, mine))
                .collect();
            out.push(format!(
                "   tab {}{}  {}: {}",
                i + 1,
                tab.label
                    .as_deref()
                    .map(|l| format!(" {l}"))
                    .unwrap_or_default(),
                tab.id,
                panes.join("; ")
            ));
        }
    }
    if out.is_empty() {
        return "No workspace is open.".into();
    }
    out.join("\n")
}

/// What runs in `pane`, in a few words.
fn pane_words(model: &Model, pane: PaneId, mine: Option<PaneId>) -> String {
    let you = if Some(pane) == mine { " (you)" } else { "" };
    if let Some(row) = agent::row(model, pane) {
        return format!(
            "{}{you}, {} {}",
            agent::name_of(model, pane),
            row.agent,
            row.status.word()
        );
    }
    let Some(p) = model.panes.get(&pane) else {
        return pane.to_string();
    };
    let program = match &p.status {
        PaneStatus::Exited { .. } | PaneStatus::Outside => "exited".to_owned(),
        _ => p
            .argv
            .first()
            .and_then(|a| std::path::Path::new(a).file_name())
            .map_or("a shell".to_owned(), |n| n.to_string_lossy().into_owned()),
    };
    format!(
        "{}{you}, {program}",
        p.label.clone().unwrap_or_else(|| pane.to_string())
    )
}

/// Runs `manage_workspace`.
pub(super) fn manage_workspace(
    client: &mut Client,
    model: &Model,
    mine: Option<PaneId>,
    machine: &Option<String>,
    args: WorkspaceArgs,
) -> anyhow::Result<String> {
    let named = |what: &Option<String>| {
        what.as_deref()
            .ok_or_else(|| anyhow!("{} needs workspace", args.action))
            .and_then(|w| workspace_named(model, w))
    };
    match args.action.as_str() {
        "new" => {
            let cwd = workers::folder_for(model, mine, args.folder, machine)?;
            let label = args.name.filter(|n| !n.trim().is_empty());
            let reply = client.command(Command::WorkspaceNew {
                label,
                cwd: cwd.clone(),
                argv: Vec::new(),
            })?;
            let ReplyBody::Workspace {
                workspace, pane, ..
            } = reply
            else {
                return Err(anyhow!("Termada answered with {reply:?}"));
            };
            let label = client
                .model()?
                .workspaces
                .get(&workspace)
                .map(|w| w.label.clone())
                .unwrap_or_default();
            Ok(format!(
                "Opened workspace {label} ({workspace}) in {}, with a shell in pane {pane}. \
                 start_agent with that folder opens an agent beside you; move_session moves \
                 one into it.",
                cwd.display()
            ))
        }
        "rename" => {
            let id = named(&args.workspace)?;
            let name = args
                .name
                .filter(|n| !n.trim().is_empty())
                .ok_or_else(|| anyhow!("rename needs name"))?;
            client.command(Command::WorkspaceRename {
                id,
                label: name.clone(),
            })?;
            Ok(format!("Renamed the workspace {name}."))
        }
        "move" => {
            let id = named(&args.workspace)?;
            let position = args
                .position
                .filter(|p| *p >= 1)
                .ok_or_else(|| anyhow!("move needs position, from 1 for the top"))?;
            client.command(Command::WorkspaceMove {
                id,
                index: position - 1,
            })?;
            Ok(format!("Moved it to place {position} in the sidebar."))
        }
        "focus" => {
            let id = named(&args.workspace)?;
            client.steer(Steer::FocusWorkspace(id))?;
            Ok("Showing it in the user's window.".into())
        }
        "close" => {
            let id = named(&args.workspace)?;
            let panes: Vec<PaneId> = model
                .workspaces
                .get(&id)
                .into_iter()
                .flat_map(|w| w.tabs.iter().filter_map(|t| model.tabs.get(t)))
                .flat_map(|t| t.layout.panes())
                .collect();
            if mine.is_some_and(|me| panes.contains(&me)) {
                return Err(anyhow!("that workspace holds you; the user closes it"));
            }
            let busy: Vec<String> = panes
                .iter()
                .filter(|p| {
                    agent::row(model, **p).is_some_and(|r| {
                        matches!(r.status, agent::Status::Working | agent::Status::Blocked)
                    })
                })
                .map(|p| agent::name_of(model, *p))
                .collect();
            if !busy.is_empty() {
                return Err(anyhow!(
                    "{} still working or asking something; stop_agent first",
                    busy.join(", ")
                ));
            }
            client.command(Command::WorkspaceClose { id })?;
            Ok(match panes.len() {
                1 => "Closed the workspace and its pane.".to_owned(),
                n => format!("Closed the workspace and its {n} panes."),
            })
        }
        other => Err(anyhow!(
            "no action {other}; new, rename, move, focus or close"
        )),
    }
}

/// Runs `rename`.
pub(super) fn rename(
    client: &mut Client,
    model: &Model,
    args: RenameArgs,
) -> anyhow::Result<String> {
    let name = args.name.trim().to_owned();
    if name.is_empty() {
        return Err(anyhow!("name is the new name"));
    }
    match (args.agent, args.workspace, args.tab) {
        (Some(agent), None, None) => {
            let pane = agent::resolve(model, &agent)?;
            if let Some(why) = name_refusal(&name, "an agent's name") {
                return Err(anyhow!(why));
            }
            let was = agent::name_of(model, pane);
            script::rename(client, pane, Some(name.clone()))?;
            Ok(format!("Renamed {was} {name}."))
        }
        (None, Some(workspace), None) => {
            let id = workspace_named(model, &workspace)?;
            client.command(Command::WorkspaceRename {
                id,
                label: name.clone(),
            })?;
            Ok(format!("Renamed the workspace {name}."))
        }
        (None, None, Some(tab)) => {
            let id = tab_named(model, &tab)?;
            client.command(Command::TabRename {
                id,
                label: Some(name.clone()),
            })?;
            Ok(format!("Renamed the tab {name}."))
        }
        _ => Err(anyhow!("give one of agent, workspace or tab")),
    }
}

/// The session `args` names, as Termada keeps it: a running agent's, or
/// one whose conversation ID is or starts with `session`, live or
/// archived.
fn session_named(model: &Model, args: &OrganizeArgs) -> anyhow::Result<SessionId> {
    match (&args.agent, &args.session) {
        (Some(agent), _) => {
            let pane = agent::resolve(model, agent)?;
            model
                .session_in(pane)
                .map(|s| s.id)
                .ok_or_else(|| anyhow!("{agent} runs no agent now"))
        }
        (None, Some(session)) => {
            let session = session.trim();
            if session.len() < 6 {
                return Err(anyhow!(
                    "session is an ID, or at least its first 6 characters"
                ));
            }
            let named = |s: &termada_proto::Session| {
                s.id.to_string() == session
                    || s.agent_session_id
                        .as_deref()
                        .is_some_and(|id| id.starts_with(session))
            };
            let found: std::collections::BTreeSet<SessionId> = model
                .sessions
                .values()
                .filter(|s| named(s))
                .map(|s| s.id)
                .chain(
                    model
                        .archived
                        .iter()
                        .filter(|(_, a)| named(&a.session))
                        .map(|(id, _)| *id),
                )
                .collect();
            let mut found = found.into_iter();
            match (found.next(), found.next()) {
                (Some(one), None) => Ok(one),
                (None, _) => Err(anyhow!(
                    "no running or archived session here is {session}; an ended one has nothing \
                     to organize"
                )),
                (Some(_), Some(_)) => Err(anyhow!(
                    "several sessions start with {session}; give more of it"
                )),
            }
        }
        (None, None) => Err(anyhow!("give agent or session")),
    }
}

/// The command that ranks `session` in the sidebar as `action` asks; `None`
/// for any other action. A snooze lasts `minutes`, else until it needs the
/// user.
pub(super) fn ranking(action: &str, session: SessionId, minutes: Option<u32>) -> Option<Command> {
    Some(match action {
        "pin" | "unpin" => Command::SessionPin {
            session,
            pinned: action == "pin",
        },
        "snooze" => Command::SessionSnooze {
            session,
            until_ms: Some(minutes.map_or(i64::MAX, |m| now_ms() + i64::from(m) * 60_000)),
        },
        "wake" => Command::SessionSnooze {
            session,
            until_ms: None,
        },
        "settle" | "unsettle" => Command::SessionSettle {
            session,
            settled: action == "settle",
        },
        _ => return None,
    })
}

/// Runs `organize_session`, with the group `args` name.
pub(super) fn organize(
    client: &mut Client,
    model: &Model,
    mine: Option<PaneId>,
    args: OrganizeArgs,
    group: Option<termada_proto::Group>,
) -> anyhow::Result<String> {
    let session = session_named(model, &args)?;
    let mine = mine.and_then(|p| model.session_in(p)).map(|s| s.id);
    if let Some(command) = ranking(&args.action, session, args.minutes) {
        client.command(command)?;
        return Ok(match (args.action.as_str(), args.minutes) {
            ("pin", _) => "Pinned it to the top of its workspace.".to_owned(),
            ("unpin", _) => "Unpinned it.".to_owned(),
            ("snooze", Some(m)) => format!("Snoozed it for {m} minutes, unless it needs the user."),
            ("snooze", None) => "Snoozed it until it needs the user.".to_owned(),
            ("wake", _) => "Ended its snooze.".to_owned(),
            ("settle", _) => {
                "Settled it: it ranks last until it works, needs the user, or fails again."
                    .to_owned()
            }
            _ => "It is no longer settled.".to_owned(),
        });
    }
    let (command, said) = match args.action.as_str() {
        "group" | "ungroup" => {
            agent::leads::can_group(client)?;
            let said = match &group {
                Some(group) => format!("Put it in the group {}.", group.name),
                None => "Took it out of its group.".to_owned(),
            };
            (Command::SessionGroup { session, group }, said)
        }
        "seen" => (
            Command::SessionSeen { session },
            "Marked it seen.".to_owned(),
        ),
        "archive" => {
            if Some(session) == mine {
                return Err(anyhow!("you cannot archive yourself; the user can"));
            }
            (
                Command::SessionArchive { session },
                "Archived it: its pane closed, and unarchive brings it back.".to_owned(),
            )
        }
        "unarchive" => {
            let reply = client.command(Command::SessionUnarchive { session })?;
            let ReplyBody::Unarchived {
                workspace,
                pane,
                notes,
                ..
            } = reply
            else {
                return Err(anyhow!("Termada answered with {reply:?}"));
            };
            let mut text =
                format!("Unarchived it into workspace {workspace}, resuming in pane {pane}.");
            for note in notes {
                text.push(' ');
                text.push_str(&note);
            }
            return Ok(text);
        }
        other => {
            return Err(anyhow!(
                "no action {other}; pin, unpin, group, ungroup, snooze, wake, settle, unsettle, \
                 seen, archive or unarchive"
            ));
        }
    };
    client.command(command)?;
    Ok(said)
}

/// Runs `move_session`.
pub(super) fn move_session(
    client: &mut Client,
    model: &Model,
    args: MoveArgs,
) -> anyhow::Result<String> {
    let pane = agent::resolve(model, &args.agent)?;
    fn need<'a>(what: &'a Option<String>, to: &str, name: &str) -> anyhow::Result<&'a str> {
        what.as_deref()
            .ok_or_else(|| anyhow!("to {to} needs {name}"))
    }
    let to = match args.to.as_str() {
        "new_tab" => MoveTarget::NewTab,
        "new_workspace" => MoveTarget::NewWorkspace,
        "workspace" => MoveTarget::Workspace(workspace_named(
            model,
            need(&args.workspace, &args.to, "workspace")?,
        )?),
        "tab" => MoveTarget::Tab(tab_named(model, need(&args.tab, &args.to, "tab")?)?),
        "beside" => {
            let other = agent::find_pane(model, need(&args.beside, &args.to, "beside")?)?;
            if other == pane {
                return Err(anyhow!("a pane cannot go beside itself"));
            }
            let side = match args.side.as_deref().unwrap_or("right") {
                "left" => Direction::Left,
                "right" => Direction::Right,
                "up" => Direction::Up,
                "down" => Direction::Down,
                other => return Err(anyhow!("no side {other}; left, right, up or down")),
            };
            MoveTarget::Beside { pane: other, side }
        }
        other => {
            return Err(anyhow!(
                "no target {other}; new_tab, new_workspace, workspace, tab or beside"
            ));
        }
    };
    client.command(Command::PaneMove { pane, to })?;
    let model = client.model()?;
    let place = model
        .workspace_of(pane)
        .and_then(|w| model.workspaces.get(&w))
        .map(|w| format!(" It is in workspace {}.", w.label))
        .unwrap_or_default();
    Ok(format!(
        "Moved {}; it keeps running.{place}",
        agent::name_of(&model, pane)
    ))
}
