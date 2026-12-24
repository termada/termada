//! New chat's keys and clicks: typing finds a project on any machine or
//! names a folder or git URL, Enter starts the chat on the highlighted row,
//! `→` goes into a folder and `←` back up, Tab changes the agent and Ctrl-T
//! the checkout, and the add row opens the machines page. A click
//! highlights a row and a second click on it does what Enter does. Machine
//! work goes to the app as [`NewChatJob`]s.

use std::collections::HashSet;
use std::path::PathBuf;

use ratatui::layout::{Position, Rect};
use termada_link::tailnet::Peer;
use termada_proto::{
    Command, KeyCode, KeyInput, Mods, MouseButton, MouseKind, SessionHit, Tool, WorkspaceId,
};

use super::{After, Effect, WorktreeJob};
use crate::action::{AgentKind, chosen_agent};
use crate::new_chat::{self, AgentRow, MachineRow, Row, RunRow, Typed};
use crate::projects::Place;
use crate::view::{
    ClientView, FolderList, KnownMachine, MachineState, NewChat, NewChatPage, Overlay, Picker,
    Prompt, RecentFolder, RunOn, TextTarget,
};

/// Machine work New chat asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewChatJob {
    /// Find the machines to offer to add, on the tailnet and in
    /// `~/.ssh/config`, for the open box.
    FindMachines,
    /// Ask every machine which folders its agents worked in lately.
    Recent,
    /// List the folders in `dir` on `machine`, for the open box.
    Folders {
        /// The machine, by name.
        machine: String,
        /// The folder as typed, ending in `/`.
        dir: String,
    },
    /// Make the folder `path` on `machine` if it is missing, open it as a
    /// project named `label` (default: the folder's name), and start
    /// `argv` there.
    Start {
        /// The machine, by name.
        machine: String,
        /// The folder; `~` is the machine's home.
        path: String,
        /// What the chat runs; empty for a shell.
        argv: Vec<String>,
        /// The project's name, when one was typed.
        label: Option<String>,
    },
    /// Clone `url` into `dest` on `machine`, then start `argv` there.
    Clone {
        /// The machine, by name.
        machine: String,
        /// The repository.
        url: String,
        /// The new folder.
        dest: PathBuf,
        /// What the chat runs; empty for a shell.
        argv: Vec<String>,
    },
    /// Ask `machine` which agents it has and can install, for the agent
    /// choice.
    Tools {
        /// The machine, by name.
        machine: String,
    },
    /// Install `agent` on `machine`, then do `then`.
    Install {
        /// The machine, by name.
        machine: String,
        /// The agent, such as `codex`.
        agent: String,
        /// What starts the chat once it is installed.
        then: Vec<Effect>,
    },
    /// Make the new project `path` on `machine` with a git repository,
    /// then start a chat there running `argv`, named `label`.
    NewProject {
        /// The machine, by name.
        machine: String,
        /// The new folder; `~` is the machine's home.
        path: String,
        /// What the chat runs; empty for a shell.
        argv: Vec<String>,
        /// The project's name.
        label: Option<String>,
    },
    /// Update `agent` on `machine` the way it was installed.
    Update {
        /// The machine, by name.
        machine: String,
        /// The agent, such as `codex`.
        agent: String,
    },
    /// Pair with a machine reached over ssh as `host`.
    AddSsh(String),
    /// Pair with a machine showing this code.
    Pair(String),
}

/// Opens New chat with `query` typed.
pub fn open(view: &mut ClientView, query: &str) -> Vec<Effect> {
    opened(view, NewChat::new(query.to_owned()))
}

/// Opens the box to add a machine.
pub fn open_add(view: &mut ClientView) -> Vec<Effect> {
    let mut nc = NewChat::new(String::new());
    nc.page = NewChatPage::Machines;
    nc.add_only = true;
    view.overlay = Some(Overlay::NewChat(Box::new(nc)));
    vec![Effect::NewChat(NewChatJob::FindMachines)]
}

/// Opens New chat on machine `name`'s rows.
pub fn open_on(view: &mut ClientView, name: &str) -> Vec<Effect> {
    let mut nc = NewChat::new(String::new());
    nc.machine = Some(name.to_owned());
    opened(view, nc)
}

/// Opens the agent picker to hand the focused chat to another agent.
pub fn open_hand_off(view: &mut ClientView) -> Vec<Effect> {
    let Some((pane, machine)) = view.focused_session().and_then(|s| {
        let machine = crate::projects::machine_name(view, view.model.workspace_of(s.pane)?)?;
        new_chat::can_hand_off(view, s).then(|| (s.pane, machine.to_owned()))
    }) else {
        view.message = Some("no chat here that Termada can hand off".into());
        return Vec::new();
    };
    let mut nc = NewChat::new(String::new());
    nc.machine = Some(machine);
    nc.hand_off = Some(pane);
    open_picker(view, &mut nc);
    view.overlay = Some(Overlay::NewChat(Box::new(nc)));
    ask_tools(view)
}

/// Asks the machines that have not said which agents they have yet.
fn ask_tools(view: &ClientView) -> Vec<Effect> {
    view.machines
        .iter()
        .filter(|m| !view.tools.contains_key(&m.name))
        .map(|m| {
            Effect::NewChat(NewChatJob::Tools {
                machine: m.name.clone(),
            })
        })
        .collect()
}

fn opened(view: &mut ClientView, mut nc: NewChat) -> Vec<Effect> {
    nc.cursor = new_chat::start_cursor(view, &nc, &new_chat::rows(view, &nc));
    let mut effects = vec![
        Effect::NewChat(NewChatJob::FindMachines),
        Effect::NewChat(NewChatJob::Recent),
    ];
    effects.extend(ask_tools(view));
    effects.extend(listing(view, &nc));
    view.overlay = Some(Overlay::NewChat(Box::new(nc)));
    effects
}

/// A key while New chat is open.
pub fn key(view: &mut ClientView, mut nc: NewChat, key: &KeyInput) -> Vec<Effect> {
    match nc.page {
        NewChatPage::Projects => projects_key(view, nc, key),
        NewChatPage::RunOn => run_on_key(view, nc, key),
        NewChatPage::Agent => agent_key(view, nc, key),
        NewChatPage::AgentOn(kind) => agent_on_key(view, nc, kind, key),
        NewChatPage::Machines => {
            let rows = new_chat::machine_rows(view, &nc);
            let last = rows.len().saturating_sub(1);
            match key.code {
                KeyCode::Esc | KeyCode::Left if nc.add_only => {
                    view.overlay = None;
                    return Vec::new();
                }
                KeyCode::Esc | KeyCode::Left => {
                    nc.page = NewChatPage::Projects;
                    nc.cursor = new_chat::start_cursor(view, &nc, &new_chat::rows(view, &nc));
                }
                KeyCode::Up => nc.cursor = nc.cursor.saturating_sub(1),
                KeyCode::Down => nc.cursor = (nc.cursor + 1).min(last),
                KeyCode::Enter => {
                    if let Some(row) = rows.get(nc.cursor).cloned() {
                        return machine_chosen(view, nc, row);
                    }
                }
                _ => {}
            }
            view.overlay = Some(Overlay::NewChat(Box::new(nc)));
            Vec::new()
        }
    }
}

fn projects_key(view: &mut ClientView, mut nc: NewChat, key: &KeyInput) -> Vec<Effect> {
    let rows = new_chat::rows(view, &nc);
    let row = rows.get(nc.cursor).cloned();
    match key.code {
        KeyCode::Esc => {
            view.overlay = None;
            return Vec::new();
        }
        KeyCode::Up => nc.cursor = step(&rows, nc.cursor, false, Row::choosable),
        KeyCode::Down => nc.cursor = step(&rows, nc.cursor, true, Row::choosable),
        // `→` goes into a folder or a machine's home, or changes where a
        // clone goes.
        KeyCode::Right => {
            if let Some(path) = row.as_ref().and_then(|r| folder_of(view, r)) {
                return typed(view, nc, path);
            }
            if let Some(Row::Clone { url, dest }) = row {
                return ask_clone_folder(view, nc, url, &dest);
            }
        }
        KeyCode::Tab => {
            if let Some(query) = completed(view, &nc, row.as_ref()) {
                return typed(view, nc, query);
            }
            if let Some(Row::Clone { url, dest }) = row {
                return ask_clone_folder(view, nc, url, &dest);
            }
        }
        // `←` goes up a folder, and above a machine's top folder back to
        // the machines.
        KeyCode::Left => return up(view, nc),
        KeyCode::Char('a') if key.mods.contains(Mods::CTRL) => open_picker(view, &mut nc),
        KeyCode::Char('t') if key.mods.contains(Mods::CTRL) => {
            view.new_worktree = !view.new_worktree;
        }
        KeyCode::Char('o') if key.mods.contains(Mods::CTRL) => {
            nc.run_on = RunOn {
                head: list_head(view, &nc),
                ..RunOn::default()
            };
            nc.page = NewChatPage::RunOn;
            nc.problem = None;
            nc.run_on.cursor = first_run_row(view, &nc);
        }
        KeyCode::Enter => {
            if let Some(row) = row {
                return chosen(view, nc, row);
            }
        }
        KeyCode::Backspace => {
            let mut query = nc.query.clone();
            query.pop();
            return typed(view, nc, query);
        }
        KeyCode::Char(c) if !key.mods.contains(Mods::CTRL) => {
            let query = format!("{}{c}", nc.query);
            return typed(view, nc, query);
        }
        _ => {}
    }
    view.overlay = Some(Overlay::NewChat(Box::new(nc)));
    Vec::new()
}

/// A key on the machine chooser.
fn run_on_key(view: &mut ClientView, mut nc: NewChat, key: &KeyInput) -> Vec<Effect> {
    let rows = new_chat::run_rows(view, &nc);
    let at = nc.run_on.cursor;
    if key.code != KeyCode::Enter {
        nc.problem = None;
    }
    match key.code {
        KeyCode::Esc | KeyCode::Left => nc.page = NewChatPage::Projects,
        KeyCode::Up => nc.run_on.cursor = step(&rows, at, false, RunRow::choosable),
        KeyCode::Down => nc.run_on.cursor = step(&rows, at, true, RunRow::choosable),
        KeyCode::Enter => {
            if let Some(row) = rows.get(at).cloned() {
                return run_on_chosen(view, nc, row);
            }
        }
        KeyCode::Backspace => {
            nc.run_on.find.pop();
            nc.run_on.cursor = first_run_row(view, &nc);
        }
        KeyCode::Char(c) if !key.mods.contains(Mods::CTRL) => {
            nc.run_on.find.push(c);
            nc.run_on.cursor = first_run_row(view, &nc);
        }
        _ => {}
    }
    view.overlay = Some(Overlay::NewChat(Box::new(nc)));
    Vec::new()
}

/// The folder `→` goes into from `row`: a folder's, or the one a
/// machine's row starts in.
fn folder_of(view: &ClientView, row: &Row) -> Option<String> {
    match row {
        Row::Folder(path) => Some(path.clone()),
        Row::Home(i) => view
            .machines
            .get(*i)
            .map(|m| format!("{}/", new_chat::first_folder(m).trim_end_matches('/'))),
        _ => None,
    }
}

/// What Tab makes of what was typed, as a shell completes a path: the one
/// folder starting with it, else the start those folders share, else the
/// highlighted folder; off a path, it goes into the highlighted row's
/// folder, as `→` does.
fn completed(view: &ClientView, nc: &NewChat, row: Option<&Row>) -> Option<String> {
    let highlighted = || row.and_then(|r| folder_of(view, r));
    let Typed::Folder { dir, leaf } = new_chat::typed(&nc.query) else {
        return highlighted();
    };
    let names = new_chat::listed_here(view, nc, &dir).map(|l| l.names.as_slice())?;
    let starting: Vec<&String> = new_chat::folder_matches(names, &leaf)
        .into_iter()
        .filter(|(rank, _)| *rank <= 1)
        .map(|(_, name)| name)
        .collect();
    let shared = starting.split_first().map(|(first, rest)| {
        rest.iter().fold(first.as_str(), |common, name| {
            let len = common
                .char_indices()
                .zip(name.chars())
                .take_while(|((_, a), b)| a == b)
                .last()
                .map_or(0, |((at, a), _)| at + a.len_utf8());
            &common[..len]
        })
    });
    match (starting.as_slice(), shared) {
        ([one], _) => Some(format!("{dir}{one}/")),
        (_, Some(shared)) if shared.chars().count() > leaf.chars().count() => {
            Some(format!("{dir}{shared}"))
        }
        _ => highlighted(),
    }
}

/// The project the list's highlighted row is, by its first workspace.
fn list_head(view: &ClientView, nc: &NewChat) -> Option<WorkspaceId> {
    match new_chat::rows(view, nc).get(nc.cursor) {
        Some(Row::Project(ws)) => Some(crate::projects::head_of(view, *ws)),
        _ => None,
    }
}

/// A key on agent `kind`'s machines: Enter starts it on the highlighted
/// one, `i` installs it there and `u` updates it, without starting.
fn agent_on_key(
    view: &mut ClientView,
    mut nc: NewChat,
    kind: AgentKind,
    key: &KeyInput,
) -> Vec<Effect> {
    let rows = new_chat::agent_machines(view, &nc);
    let at = nc.run_on.cursor;
    let picked = rows.get(at).map(|&i| view.machines[i].clone());
    if key.code != KeyCode::Enter {
        nc.problem = None;
    }
    let tool = picked
        .as_ref()
        .and_then(|m| new_chat::tool_on(view, &m.name, kind))
        .cloned();
    match key.code {
        KeyCode::Esc | KeyCode::Left => nc.page = NewChatPage::Agent,
        KeyCode::Up => nc.run_on.cursor = at.saturating_sub(1),
        KeyCode::Down => nc.run_on.cursor = (at + 1).min(rows.len().saturating_sub(1)),
        KeyCode::Enter => {
            if let (Some(m), Some(i)) = (&picked, rows.get(at)) {
                if let Some(tool) = tool.filter(|t| !t.installed && !t.can_install) {
                    nc.problem = Some(cannot_install(&tool, &m.name));
                } else {
                    view.agent = Some(kind);
                    return run_on_chosen(view, nc, RunRow::Machine(*i));
                }
            }
        }
        KeyCode::Char('i') if !key.mods.contains(Mods::CTRL) && nc.run_on.find.is_empty() => {
            if let (Some(m), Some(t)) = (&picked, tool) {
                let effects = install_only(view, &mut nc, m, &t);
                view.overlay = Some(Overlay::NewChat(Box::new(nc)));
                return effects;
            }
        }
        KeyCode::Char('u') if !key.mods.contains(Mods::CTRL) && nc.run_on.find.is_empty() => {
            if let (Some(m), Some(t)) = (&picked, tool) {
                if t.behind() && t.can_update {
                    view.tell(format!("Updating {} on {}…", t.name, m.name));
                    view.overlay = Some(Overlay::NewChat(Box::new(nc)));
                    return vec![Effect::NewChat(NewChatJob::Update {
                        machine: m.name.clone(),
                        agent: t.agent,
                    })];
                }
                nc.problem = Some(format!("{} on {} has no update to run", t.name, m.name));
            }
        }
        KeyCode::Backspace => {
            nc.run_on.find.pop();
            nc.run_on.cursor = 0;
        }
        KeyCode::Char(c) if !key.mods.contains(Mods::CTRL) => {
            nc.run_on.find.push(c);
            nc.run_on.cursor = 0;
        }
        _ => {}
    }
    view.overlay = Some(Overlay::NewChat(Box::new(nc)));
    Vec::new()
}

/// Installs agent `tool` on machine `m` without starting a chat, or says
/// why not.
fn install_only(
    view: &mut ClientView,
    nc: &mut NewChat,
    m: &KnownMachine,
    tool: &Tool,
) -> Vec<Effect> {
    let why = if m.state != MachineState::Online {
        Some(new_chat::not_ready(m))
    } else if tool.installed {
        Some(format!("{} is on {} already", tool.name, m.name))
    } else if tool.installing {
        Some(format!("{} is installing on {} already", tool.name, m.name))
    } else if !tool.can_install {
        Some(cannot_install(tool, &m.name))
    } else {
        None
    };
    if let Some(why) = why {
        nc.problem = Some(why);
        return Vec::new();
    }
    view.install_failed
        .remove(&(m.name.clone(), tool.agent.clone()));
    if let Some(t) = view
        .tools
        .get_mut(&m.name)
        .and_then(|tools| tools.iter_mut().find(|t| t.agent == tool.agent))
    {
        t.installing = true;
    }
    view.tell(format!("Installing {} on {}…", tool.name, m.name));
    vec![Effect::NewChat(NewChatJob::Install {
        machine: m.name.clone(),
        agent: tool.agent.clone(),
        then: Vec::new(),
    })]
}

/// Opens the agent picker on the agent a chat from the highlighted row
/// runs.
fn open_picker(view: &ClientView, nc: &mut NewChat) {
    nc.page = NewChatPage::Agent;
    nc.problem = None;
    nc.picker = Picker::default();
    let machine = new_chat::chat_machine(view, nc);
    let now = AgentRow::Agent(chosen_agent(view, machine.as_deref()));
    let rows = new_chat::agent_rows(view, nc);
    nc.picker.cursor = rows
        .iter()
        .position(|r| *r == now)
        .or_else(|| rows.iter().position(AgentRow::choosable))
        .unwrap_or(0);
}

/// A key on the agent picker.
fn agent_key(view: &mut ClientView, mut nc: NewChat, key: &KeyInput) -> Vec<Effect> {
    let rows = new_chat::agent_rows(view, &nc);
    let at = nc.picker.cursor;
    if key.code != KeyCode::Enter {
        nc.problem = None;
    }
    let first = |view: &ClientView, nc: &NewChat| {
        new_chat::agent_rows(view, nc)
            .iter()
            .position(AgentRow::choosable)
            .unwrap_or(0)
    };
    match key.code {
        KeyCode::Esc if nc.hand_off.is_some() => {
            view.overlay = None;
            return Vec::new();
        }
        KeyCode::Left | KeyCode::Right if nc.hand_off.is_some() => {}
        KeyCode::Esc | KeyCode::Left => nc.page = NewChatPage::Projects,
        KeyCode::Right => {
            if let Some(AgentRow::Agent(kind @ AgentKind::Agent(_))) = rows.get(at) {
                nc.run_on = RunOn {
                    head: list_head(view, &nc),
                    ..RunOn::default()
                };
                let machine = new_chat::chat_machine(view, &nc);
                nc.page = NewChatPage::AgentOn(*kind);
                nc.run_on.cursor = new_chat::agent_machines(view, &nc)
                    .iter()
                    .position(|&i| Some(&view.machines[i].name) == machine.as_ref())
                    .unwrap_or(0);
            }
        }
        KeyCode::Up => nc.picker.cursor = step(&rows, at, false, AgentRow::choosable),
        KeyCode::Down => nc.picker.cursor = step(&rows, at, true, AgentRow::choosable),
        KeyCode::Enter => {
            if let Some(AgentRow::Agent(kind)) = rows.get(at) {
                return agent_chosen(view, nc, *kind);
            }
        }
        KeyCode::Backspace => {
            nc.picker.find.pop();
            nc.picker.cursor = first(view, &nc);
        }
        KeyCode::Char(c) if !key.mods.contains(Mods::CTRL) => {
            nc.picker.find.push(c);
            nc.picker.cursor = first(view, &nc);
        }
        _ => {}
    }
    view.overlay = Some(Overlay::NewChat(Box::new(nc)));
    Vec::new()
}

/// Enter on agent `kind` in the picker: chats run it from now on, and a
/// chat starts at the list's highlighted row, after installing it there
/// when it is missing; when Termada cannot install it, the picker says why.
fn agent_chosen(view: &mut ClientView, mut nc: NewChat, kind: AgentKind) -> Vec<Effect> {
    if let (Some(pane), AgentKind::Agent(agent)) = (nc.hand_off, kind) {
        view.overlay = None;
        view.tell(format!("Handing this chat to {}…", kind.label()));
        return vec![Effect::HandOff(pane, agent)];
    }
    let machine = new_chat::chat_machine(view, &nc).unwrap_or_default();
    if let AgentKind::Agent(agent) = kind
        && let Some(tool) = view
            .tools
            .get(&machine)
            .and_then(|t| t.iter().find(|t| t.agent == agent.as_str()))
        && !tool.installed
        && !tool.can_install
    {
        nc.problem = Some(cannot_install(tool, &machine));
        view.overlay = Some(Overlay::NewChat(Box::new(nc)));
        return Vec::new();
    }
    view.agent = Some(kind);
    nc.page = NewChatPage::Projects;
    match new_chat::rows(view, &nc).get(nc.cursor).cloned() {
        Some(row) if starts(&row) => chosen(view, nc, row),
        _ => {
            view.overlay = Some(Overlay::NewChat(Box::new(nc)));
            Vec::new()
        }
    }
}

/// The chooser's first row a cursor can rest on.
fn first_run_row(view: &ClientView, nc: &NewChat) -> usize {
    new_chat::run_rows(view, nc)
        .iter()
        .position(RunRow::choosable)
        .unwrap_or(0)
}

/// Enter on a row of the machine chooser: for a project, a chat in its
/// checkout on that machine, or in a copy cloned there; for a folder, the
/// machine typed folders and clones go on.
fn run_on_chosen(view: &mut ClientView, mut nc: NewChat, row: RunRow) -> Vec<Effect> {
    let machine = match row {
        RunRow::Heading(_) => None,
        RunRow::AddMachine => {
            nc.cursor = 0;
            nc.page = NewChatPage::Machines;
            None
        }
        RunRow::Machine(i) => view.machines.get(i).cloned(),
    };
    let Some(m) = machine else {
        view.overlay = Some(Overlay::NewChat(Box::new(nc)));
        return Vec::new();
    };
    if m.state != MachineState::Online {
        nc.problem = Some(new_chat::not_ready(&m));
        view.overlay = Some(Overlay::NewChat(Box::new(nc)));
        return Vec::new();
    }
    let Some(head) = nc.run_on.head else {
        nc.machine = Some(m.name);
        nc.page = NewChatPage::Projects;
        let effects = listing(view, &nc).into_iter().collect();
        view.overlay = Some(Overlay::NewChat(Box::new(nc)));
        return effects;
    };
    match crate::projects::place_on(view, head, &m) {
        Place::Not(why) => {
            nc.problem = Some(why);
            view.overlay = Some(Overlay::NewChat(Box::new(nc)));
            Vec::new()
        }
        Place::Open(ws) => {
            nc.page = NewChatPage::Projects;
            install_first(view, nc, Some(m.name), |view, nc| {
                start_row(view, nc, Row::Project(ws))
            })
        }
        place @ Place::Clone { .. } => {
            nc.page = NewChatPage::Projects;
            let name = m.name.clone();
            install_first(view, nc, Some(m.name), move |view, mut nc| {
                match start_at(view, place, &name) {
                    Ok(effects) => {
                        view.overlay = None;
                        effects
                    }
                    Err(why) => {
                        nc.problem = Some(why);
                        view.overlay = Some(Overlay::NewChat(Box::new(nc)));
                        Vec::new()
                    }
                }
            })
        }
    }
}

/// Pasted text goes on the end of what was typed.
pub fn paste(view: &mut ClientView, nc: NewChat, text: &str) -> Vec<Effect> {
    if nc.page != NewChatPage::Projects {
        view.overlay = Some(Overlay::NewChat(Box::new(nc)));
        return Vec::new();
    }
    let query = format!("{}{}", nc.query, text.trim());
    typed(view, nc, query)
}

/// What was typed changed to `query`: the first row is highlighted, and the
/// folder it names is listed when it is not yet. A folder or URL typed from
/// the list goes on the machine of the row highlighted then; the list comes
/// back on that machine.
fn typed(view: &mut ClientView, mut nc: NewChat, query: String) -> Vec<Effect> {
    let searching = |q: &str| matches!(new_chat::typed(q), Typed::Search(_));
    if searching(&nc.query) && !searching(&query) {
        let rows = new_chat::rows(view, &nc);
        if let Some(m) = rows
            .get(nc.cursor)
            .and_then(|r| new_chat::row_machine(view, &nc, r))
        {
            nc.machine = Some(m.name.clone());
        }
    }
    nc.query = query;
    nc.problem = None;
    nc.left = None;
    let rows = new_chat::rows(view, &nc);
    nc.cursor = if nc.query.is_empty() {
        new_chat::start_cursor(view, &nc, &rows)
    } else {
        first_choosable(&rows)
    };
    let effects = listing(view, &nc).into_iter().collect();
    view.overlay = Some(Overlay::NewChat(Box::new(nc)));
    effects
}

fn listing(view: &ClientView, nc: &NewChat) -> Option<Effect> {
    let (machine, dir) = new_chat::wanted_listing(view, nc)?;
    Some(Effect::NewChat(NewChatJob::Folders { machine, dir }))
}

/// Goes up from the folder listed, to the folder above with the one left
/// highlighted, or above a machine's top folder back to the machines with
/// its home folder highlighted. Nothing happens away from a folder.
fn up(view: &mut ClientView, nc: NewChat) -> Vec<Effect> {
    let Typed::Folder { dir, .. } = new_chat::typed(&nc.query) else {
        view.overlay = Some(Overlay::NewChat(Box::new(nc)));
        return Vec::new();
    };
    let machine = nc.machine.clone();
    let effects = typed(view, nc, new_chat::folder_up(&dir));
    if let Some(Overlay::NewChat(mut nc)) = view.overlay.take() {
        let rows = new_chat::rows(view, &nc);
        let home = |i: &usize| view.machines.get(*i).map(|m| &m.name) == machine.as_ref();
        match rows.iter().position(|r| match r {
            Row::Folder(path) => *path == dir,
            Row::Home(i) => home(i),
            _ => false,
        }) {
            Some(at) => nc.cursor = at,
            // The folder above is not listed yet: highlight it on arrival.
            None => nc.left = Some(dir),
        }
        view.overlay = Some(Overlay::NewChat(nc));
    }
    effects
}

/// A mouse event on New chat: a click on the agent or the checkout changes
/// it, on a row's `›` goes in, on a row highlights it, and on the
/// highlighted row does what Enter does; the wheel moves the highlight. A
/// click off it closes it. `None` leaves it to the other popups' handling.
pub fn mouse(
    view: &mut ClientView,
    screen: Rect,
    nc: NewChat,
    at: Position,
    kind: MouseKind,
) -> Option<Vec<Effect>> {
    if nc.page == NewChatPage::Machines || kind != MouseKind::Down(MouseButton::Left) {
        return None;
    }
    let parts = crate::draw::new_chat::layout(view, screen, &nc);
    let press = |code| KeyInput::press(code);
    if matches!(
        nc.page,
        NewChatPage::RunOn | NewChatPage::Agent | NewChatPage::AgentOn(_)
    ) {
        let (i, _) = parts.shown.iter().copied().find(|(_, r)| r.contains(at))?;
        let mut nc = nc;
        let choosable = match nc.page {
            NewChatPage::RunOn => new_chat::run_rows(view, &nc)
                .get(i)
                .is_some_and(RunRow::choosable),
            NewChatPage::AgentOn(_) => i < new_chat::agent_machines(view, &nc).len(),
            _ => new_chat::agent_rows(view, &nc)
                .get(i)
                .is_some_and(AgentRow::choosable),
        };
        let cursor = match nc.page {
            NewChatPage::RunOn | NewChatPage::AgentOn(_) => &mut nc.run_on.cursor,
            _ => &mut nc.picker.cursor,
        };
        if *cursor == i {
            return Some(key(view, nc, &press(KeyCode::Enter)));
        }
        if choosable {
            *cursor = i;
        }
        view.overlay = Some(Overlay::NewChat(Box::new(nc)));
        return Some(Vec::new());
    }
    if parts.agent.contains(at) {
        let ctrl_a = KeyInput {
            mods: Mods::CTRL,
            ..press(KeyCode::Char('a'))
        };
        return Some(key(view, nc, &ctrl_a));
    }
    if parts.machine.contains(at) {
        let ctrl_o = KeyInput {
            mods: Mods::CTRL,
            ..press(KeyCode::Char('o'))
        };
        return Some(key(view, nc, &ctrl_o));
    }
    if parts.checkout.is_some_and(|r| r.contains(at)) {
        let ctrl_t = KeyInput {
            mods: Mods::CTRL,
            ..press(KeyCode::Char('t'))
        };
        return Some(key(view, nc, &ctrl_t));
    }
    let (i, rect) = parts.shown.iter().copied().find(|(_, r)| r.contains(at))?;
    let into = at.x + crate::draw::new_chat::INTO_COLS >= rect.right();
    let mut nc = nc;
    let again = nc.cursor == i;
    nc.cursor = i;
    let rows = new_chat::rows(view, &nc);
    match rows.get(i) {
        Some(Row::Folder(_) | Row::Home(_)) if into => Some(key(view, nc, &press(KeyCode::Right))),
        Some(_) if again => Some(key(view, nc, &press(KeyCode::Enter))),
        _ => {
            view.overlay = Some(Overlay::NewChat(Box::new(nc)));
            Some(Vec::new())
        }
    }
}

/// The next row the cursor can rest on, down or up from `at`.
fn step<R>(rows: &[R], at: usize, down: bool, choosable: impl Fn(&R) -> bool) -> usize {
    let mut i = at;
    loop {
        let next = if down {
            i + 1
        } else {
            match i.checked_sub(1) {
                Some(n) => n,
                None => return at,
            }
        };
        match rows.get(next) {
            Some(row) if choosable(row) => return next,
            Some(_) => i = next,
            None => return at,
        }
    }
}

/// The row the cursor starts on after typing: the first it can rest on
/// other than the way up.
fn first_choosable(rows: &[Row]) -> usize {
    rows.iter()
        .position(|r| r.choosable() && *r != Row::Up)
        .or_else(|| rows.iter().position(Row::choosable))
        .unwrap_or(0)
}

/// A chat in project `ws` with the agent New chat starts: on machine
/// `machine` (its place in the window's machines), cloning the project
/// there first when it is not there, else on the machine it was last
/// worked on.
pub fn start_in(view: &mut ClientView, ws: WorkspaceId, machine: Option<usize>) -> Vec<Effect> {
    let head = crate::projects::head_of(view, ws);
    let on = match machine {
        Some(at) => view.machines.get(at),
        None => crate::projects::usual_machine(view, head)
            .and_then(|name| view.machines.iter().find(|m| m.name == name)),
    };
    let place = match on {
        Some(m) => crate::projects::place_on(view, head, m),
        // One machine: the workspace itself.
        None => Place::Open(ws),
    };
    let machine = on.map(|m| m.name.clone()).unwrap_or_default();
    match start_at(view, place, &machine) {
        Ok(effects) => effects,
        Err(why) => {
            view.message = Some(why);
            Vec::new()
        }
    }
}

/// The effects that start a chat at `place` on `machine`, or why it
/// cannot start.
fn start_at(view: &mut ClientView, place: Place, machine: &str) -> Result<Vec<Effect>, String> {
    let argv = chosen_agent(view, Some(machine)).argv();
    match place {
        Place::Open(ws) => {
            let w = view.model.workspaces.get(&ws).ok_or("the project closed")?;
            Ok(vec![Effect::Command(
                Command::TabNew {
                    workspace: w.id,
                    cwd: Some(w.cwd.clone()),
                    argv,
                    label: None,
                },
                After::Reveal,
            )])
        }
        Place::Clone { url, dest } => {
            view.tell(format!("copying {url} to {machine}…"));
            Ok(vec![Effect::NewChat(NewChatJob::Clone {
                machine: machine.to_owned(),
                url,
                dest,
                argv,
            })])
        }
        Place::Not(why) => Err(why),
    }
}

/// Enter on a row of the projects page.
/// Enter on `row`: a chat starts there, after installing its agent on
/// that machine when the agent is missing and Termada can install it.
fn chosen(view: &mut ClientView, nc: NewChat, row: Row) -> Vec<Effect> {
    let machine = starts(&row)
        .then(|| new_chat::row_machine(view, &nc, &row))
        .flatten()
        .map(|m| m.name.clone());
    install_first(view, nc, machine, |view, nc| start_row(view, nc, row))
}

/// Enter on `row` starts a chat.
fn starts(row: &Row) -> bool {
    matches!(
        row,
        Row::Folder(_)
            | Row::Home(_)
            | Row::Recent { .. }
            | Row::Project(_)
            | Row::Start { .. }
            | Row::Clone { .. }
            | Row::NewProject(_)
    )
}

/// Runs `start`, after installing the chosen agent on `machine` when it is
/// missing there and Termada can install it.
fn install_first(
    view: &mut ClientView,
    mut nc: NewChat,
    machine: Option<String>,
    start: impl FnOnce(&mut ClientView, NewChat) -> Vec<Effect>,
) -> Vec<Effect> {
    let missing = machine.and_then(|m| new_chat::missing_agent(view, &m).map(|t| (m, t.clone())));
    let Some((machine, tool)) = missing else {
        return start(view, nc);
    };
    if !tool.can_install {
        nc.problem = Some(cannot_install(&tool, &machine));
        view.overlay = Some(Overlay::NewChat(Box::new(nc)));
        return Vec::new();
    }
    let then = start(view, nc);
    view.tell(if tool.installing {
        format!(
            "{} is installing on {machine}; the chat starts once it is in",
            tool.name
        )
    } else {
        format!("Installing {} on {machine}…", tool.name)
    });
    vec![Effect::NewChat(NewChatJob::Install {
        machine,
        agent: tool.agent,
        then,
    })]
}

/// Why agent `tool` cannot start on `machine`, which lacks it.
fn cannot_install(tool: &Tool, machine: &str) -> String {
    match &tool.why_not {
        Some(why) => format!("{} is not on {machine}; {why}", tool.name),
        None => format!(
            "{} is not on {machine}, and Termada cannot install it there",
            tool.name
        ),
    }
}

/// Starts a chat at `row`, or does what the row does.
fn start_row(view: &mut ClientView, mut nc: NewChat, row: Row) -> Vec<Effect> {
    let machine = new_chat::row_machine(view, &nc, &row).map(|m| m.name.clone());
    let argv = chosen_agent(view, machine.as_deref()).argv();
    match row {
        Row::Note(_) | Row::Heading(_) | Row::Section(_) => {
            view.overlay = Some(Overlay::NewChat(Box::new(nc)));
            Vec::new()
        }
        Row::Up => up(view, nc),
        Row::Folder(path) => {
            let path = path.trim_end_matches('/').to_owned();
            start_folder(view, nc, path, argv)
        }
        Row::Home(i) => {
            let m = view.machines.get(i);
            nc.machine = m.map(|m| m.name.clone());
            let folder = m.map_or_else(|| "~".into(), new_chat::first_folder);
            start_folder(view, nc, folder, argv)
        }
        Row::Recent { machine, path, .. } => {
            nc.machine = view.machines.get(machine).map(|m| m.name.clone());
            start_folder(view, nc, path.display().to_string(), argv)
        }
        Row::NewProject(i) => {
            let m = view.machines.get(i);
            view.overlay = None;
            view.prompt = Some(Prompt::Text {
                target: TextTarget::NewProject {
                    machine: m.map(|m| m.name.clone()).unwrap_or_default(),
                    parent: m.map_or_else(|| "~".into(), new_chat::first_folder),
                    argv,
                },
                text: String::new(),
                at: None,
            });
            Vec::new()
        }
        Row::AddMachine => {
            nc.cursor = 0;
            nc.page = NewChatPage::Machines;
            view.overlay = Some(Overlay::NewChat(Box::new(nc)));
            Vec::new()
        }
        Row::Project(workspace) => {
            if view.new_worktree {
                view.overlay = None;
                view.tell("making a worktree…".to_owned());
                return vec![Effect::Worktree(WorktreeJob::New {
                    workspace,
                    branch: None,
                    argv,
                })];
            }
            let machine = new_chat::row_machine(view, &nc, &Row::Project(workspace))
                .map(|m| m.name.clone())
                .unwrap_or_default();
            match start_at(view, Place::Open(workspace), &machine) {
                Ok(effects) => {
                    view.overlay = None;
                    effects
                }
                Err(why) => {
                    nc.problem = Some(why);
                    view.overlay = Some(Overlay::NewChat(Box::new(nc)));
                    Vec::new()
                }
            }
        }
        Row::Start { path, .. } => start_folder(view, nc, path, argv),
        Row::Clone { url, dest } => {
            let Some(machine) = new_chat::target(view, &nc).map(|m| m.name.clone()) else {
                return no_machine(view, nc);
            };
            view.overlay = None;
            view.tell(format!("cloning {url}…"));
            vec![Effect::NewChat(NewChatJob::Clone {
                machine,
                url,
                dest,
                argv,
            })]
        }
    }
}

/// A chat running `argv` in folder `path` on the machine folders go on.
fn start_folder(
    view: &mut ClientView,
    nc: NewChat,
    path: String,
    argv: Vec<String>,
) -> Vec<Effect> {
    let Some(target) = new_chat::target(view, &nc) else {
        return no_machine(view, nc);
    };
    let machine = target.name.clone();
    let opened = new_chat::project_at(view, target, &path).is_some();
    view.overlay = None;
    // A folder that becomes a project asks its name first, as New project
    // does, so it is named before it appears.
    if view.config.config.ui.prompt_new_workspace_name && !opened {
        view.prompt = Some(Prompt::Text {
            target: TextTarget::NewChatFolder {
                machine,
                path,
                argv,
            },
            text: String::new(),
            at: None,
        });
        return Vec::new();
    }
    vec![Effect::NewChat(NewChatJob::Start {
        machine,
        path,
        argv,
        label: None,
    })]
}

/// Asks the folder a clone of `url` goes into, filled in with `dest`.
fn ask_clone_folder(
    view: &mut ClientView,
    nc: NewChat,
    url: String,
    dest: &std::path::Path,
) -> Vec<Effect> {
    let Some(m) = new_chat::target(view, &nc) else {
        return no_machine(view, nc);
    };
    let machine = m.name.clone();
    let text = new_chat::short_path(Some(m), dest);
    let argv = chosen_agent(view, Some(&machine)).argv();
    view.overlay = None;
    view.prompt = Some(Prompt::Text {
        target: TextTarget::CloneInto { machine, url, argv },
        text,
        at: None,
    });
    Vec::new()
}

/// Enter at the folder a clone goes into: clones `url` into `text` on
/// `machine`, `~` there being its home.
pub(super) fn clone_into(
    view: &mut ClientView,
    machine: String,
    url: String,
    argv: Vec<String>,
    text: &str,
) -> Vec<Effect> {
    let text = text.trim();
    let home = view
        .machines
        .iter()
        .find(|m| m.name == machine)
        .and_then(|m| m.home.clone());
    let Some(dest) = new_chat::expand(text, home.as_deref()).filter(|d| d.is_absolute()) else {
        let why = format!("cannot clone into \"{text}\": start the folder with / or ~");
        return clone_failed(view, &machine, &url, why);
    };
    view.tell(format!("cloning {url}…"));
    vec![Effect::NewChat(NewChatJob::Clone {
        machine,
        url,
        dest,
        argv,
    })]
}

/// A clone of `url` on `machine` that failed: New chat opens again with
/// the URL typed and why, or, while something else is open, says why.
pub fn clone_failed(view: &mut ClientView, machine: &str, url: &str, why: String) -> Vec<Effect> {
    if view.overlay.is_some() || view.prompt.is_some() {
        view.message = Some(why);
        return Vec::new();
    }
    let mut nc = NewChat::new(url.to_owned());
    nc.machine = Some(machine.to_owned());
    nc.problem = Some(why);
    opened(view, nc)
}

/// No machine is shown to start on: the box stays open and says so.
fn no_machine(view: &mut ClientView, mut nc: NewChat) -> Vec<Effect> {
    nc.problem = Some("no machine is connected yet".into());
    view.overlay = Some(Overlay::NewChat(Box::new(nc)));
    Vec::new()
}

/// Enter on a row of the machines page.
fn machine_chosen(view: &mut ClientView, mut nc: NewChat, row: MachineRow) -> Vec<Effect> {
    let mut effects = Vec::new();
    match row {
        MachineRow::Add(machine) if machine.windows => {
            nc.problem = Some(format!(
                "{} runs Windows, so Termada runs there inside WSL: install Tailscale \
                 in its Linux and that Linux is listed here as a machine of its own",
                machine.name
            ));
            view.overlay = Some(Overlay::NewChat(Box::new(nc)));
            return effects;
        }
        MachineRow::Add(machine) => {
            if nc.adding.is_none() {
                nc.adding = Some(machine.name.clone());
                nc.problem = None;
                effects.push(Effect::NewChat(NewChatJob::AddSsh(machine.host)));
            }
            view.overlay = Some(Overlay::NewChat(Box::new(nc)));
            return effects;
        }
        MachineRow::AddCode => {
            view.overlay = Some(Overlay::NewChat(Box::new(nc)));
            view.prompt = Some(Prompt::Text {
                target: TextTarget::PairCode,
                text: String::new(),
                at: None,
            });
        }
    }
    effects
}

/// Enter at the pairing code prompt.
pub fn code_entered(view: &mut ClientView, text: &str) -> Vec<Effect> {
    let code = text.trim().to_owned();
    if code.is_empty() {
        return Vec::new();
    }
    if let Some(Overlay::NewChat(nc)) = view.overlay.as_mut() {
        nc.adding = Some("the machine with that code".into());
        nc.problem = None;
    }
    vec![Effect::NewChat(NewChatJob::Pair(code))]
}

/// The hosts `~/.ssh/config` names and the machines on the tailnet, for
/// the open box: those not shown here are offered to add.
pub fn machines_found(view: &mut ClientView, ssh_hosts: &[String], peers: &[Peer]) {
    let addable = new_chat::addable(view, ssh_hosts, peers);
    if let Some(Overlay::NewChat(nc)) = view.overlay.as_mut() {
        if nc.add_only && addable.is_empty() && nc.problem.is_none() {
            nc.problem = Some(
                "no other machine found on the tailnet or in ~/.ssh/config; \
                 pair with a code instead"
                    .into(),
            );
        }
        nc.addable = addable;
    }
}

/// A machine listed a folder, for the open box, with the folder just left
/// by going up highlighted; an answer for a folder no longer typed, which
/// arrives after a newer one, is dropped.
pub fn listed(view: &mut ClientView, list: FolderList) {
    let Some(Overlay::NewChat(mut nc)) = view.overlay.take() else {
        return;
    };
    if matches!(new_chat::typed(&nc.query), Typed::Folder { dir, .. } if dir == list.dir) {
        let untouched = nc.cursor == first_choosable(&new_chat::rows(view, &nc));
        nc.listed = Some(list);
        let rows = new_chat::rows(view, &nc);
        if let Some(left) = nc.left.take()
            && let Some(at) = rows
                .iter()
                .position(|r| matches!(r, Row::Folder(path) if *path == left))
        {
            nc.cursor = at;
        } else if untouched {
            nc.cursor = first_choosable(&rows);
        }
    }
    view.overlay = Some(Overlay::NewChat(nc));
}

/// The most folders kept from each machine for Recent.
const RECENT_KEPT: usize = 10;

/// Machine `machine` said which conversations its agents had lately,
/// newest first: Recent keeps their folders, and the open list keeps the
/// row it highlights.
pub fn recent_found(view: &mut ClientView, machine: String, hits: Vec<SessionHit>) {
    let mut seen = HashSet::new();
    let mut folders: Vec<RecentFolder> = hits
        .into_iter()
        .filter_map(|h| Some((h.folder?, h.last_ms.or(h.first_ms)?)))
        .map(|(path, last_ms)| RecentFolder { path, last_ms })
        .collect();
    folders.sort_by_key(|f| std::cmp::Reverse(f.last_ms));
    folders.retain(|f| seen.insert(f.path.clone()));
    folders.truncate(RECENT_KEPT);
    let mut nc = match view.overlay.take() {
        Some(Overlay::NewChat(nc)) if nc.page != NewChatPage::Machines => nc,
        other => {
            view.overlay = other;
            view.recent.insert(machine, folders);
            return;
        }
    };
    let rows = new_chat::rows(view, &nc);
    let untouched = nc.cursor == new_chat::start_cursor(view, &nc, &rows);
    let was = rows.get(nc.cursor).cloned();
    view.recent.insert(machine, folders);
    let rows = new_chat::rows(view, &nc);
    nc.cursor = match was.and_then(|w| rows.iter().position(|r| *r == w)) {
        Some(at) if !untouched => at,
        _ => new_chat::start_cursor(view, &nc, &rows),
    };
    view.overlay = Some(Overlay::NewChat(nc));
}

/// Adding a machine finished: on success the list shows its rows; on
/// failure the box says why.
pub fn added(view: &mut ClientView, outcome: Result<Option<String>, String>) {
    match outcome {
        Ok(name) => {
            let said = name.clone().unwrap_or_else(|| "the machine".into());
            view.tell(format!("added {said}"));
            if let Some(Overlay::NewChat(nc)) = view.overlay.as_ref()
                && nc.add_only
            {
                view.overlay = None;
            }
            if let Some(Overlay::NewChat(mut nc)) = view.overlay.take() {
                nc.adding = None;
                nc.machine = name.or(nc.machine.take());
                nc.page = NewChatPage::Projects;
                nc.cursor = new_chat::start_cursor(view, &nc, &new_chat::rows(view, &nc));
                view.overlay = Some(Overlay::NewChat(nc));
            }
        }
        Err(why) => match view.overlay.as_mut() {
            Some(Overlay::NewChat(nc)) => {
                nc.adding = None;
                nc.problem = Some(why);
            }
            _ => view.message = Some(why),
        },
    }
}
