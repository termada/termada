//! New chat: one list of every machine, each with its projects and its
//! home folder, that starts a chat in a project, in a folder browsed on a
//! machine, or in a fresh clone, and that adds machines. Pure: it reads the
//! view and says what the list holds.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use termada_proto::{Tool, WorkspaceId};

use termada_link::tailnet::Peer;

use crate::action::{AgentKind, agent_choices, chosen_agent, used_agents};
use crate::navigator::{changed_at, home_short};
use crate::projects;
use crate::view::{AddableMachine, ClientView, KnownMachine, MachineState, NewChat, NewChatPage};
use termada_agents::detect::AgentId;

/// What was typed, read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Typed {
    /// Words to find among the projects.
    Search(String),
    /// A folder: the folder it is in, ending in `/`, and the part after.
    Folder {
        /// The folder typed so far, such as `~/code/`.
        dir: String,
        /// What follows it, such as `app`.
        leaf: String,
    },
    /// A git URL to clone.
    Url(String),
}

/// Reads `query`: a folder starts with `/` or `~`, a URL is what git clones
/// over the network, and anything else searches the projects.
pub fn typed(query: &str) -> Typed {
    let q = query.trim();
    if q == "~" {
        return Typed::Folder {
            dir: "~/".into(),
            leaf: String::new(),
        };
    }
    if q.starts_with('/') || q.starts_with("~/") {
        let cut = q.rfind('/').map_or(0, |i| i + 1);
        return Typed::Folder {
            dir: q[..cut].to_owned(),
            leaf: q[cut..].to_owned(),
        };
    }
    if is_git_url(q) {
        return Typed::Url(q.to_owned());
    }
    Typed::Search(q.to_owned())
}

/// A URL git clones over the network: `scheme://…`, or `user@host:path`.
pub fn is_git_url(text: &str) -> bool {
    if text.contains("://") {
        return true;
    }
    // `user@host:path`, where nothing before the colon is a folder.
    text.split_once(':')
        .is_some_and(|(host, _)| host.contains('@') && !host.contains('/'))
}

/// The folder name a clone of `url` gets: its last part without `.git`.
pub fn repo_name(url: &str) -> &str {
    let last = url
        .trim_end_matches('/')
        .rsplit(['/', ':'])
        .next()
        .unwrap_or_default();
    let name = last.strip_suffix(".git").unwrap_or(last);
    if name.is_empty() { "project" } else { name }
}

/// One row of the projects page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    /// A machine's name over its rows, by its index in
    /// [`ClientView::machines`]; never highlighted.
    Heading(usize),
    /// A part's name over its rows; never highlighted.
    Section(&'static str),
    /// A folder an agent worked in lately, on a machine by its index: a
    /// new chat there.
    Recent {
        /// The machine's index in [`ClientView::machines`].
        machine: usize,
        /// The folder, in full.
        path: PathBuf,
        /// When an agent was last active in it (Unix milliseconds).
        last_ms: i64,
    },
    /// A project, by its checkout on the machine a chat of it starts on: a
    /// new chat in it.
    Project(WorkspaceId),
    /// A machine's home folder, by its index: a new chat there; `→` lists
    /// its folders.
    Home(usize),
    /// Start in this folder, as typed; `create` says it is not there yet
    /// and will be made.
    Start {
        /// The folder.
        path: String,
        /// It will be made first.
        create: bool,
    },
    /// The folder above the one listed: choosing it goes up.
    Up,
    /// A folder in the one typed: a new chat there; `→` goes into it.
    Folder(String),
    /// Clone the URL into `dest` on the machine, then start there.
    Clone {
        /// The repository.
        url: String,
        /// The new folder, in full.
        dest: PathBuf,
    },
    /// Says why nothing else shows; never highlighted.
    Note(String),
    /// A new project in a machine's projects folder, by the machine's
    /// index: asks its name, makes it with a git repository, and starts
    /// there.
    NewProject(usize),
    /// Opens the machines page to pair with another machine.
    AddMachine,
}

impl Row {
    /// It can be highlighted.
    pub fn choosable(&self) -> bool {
        !matches!(self, Self::Note(_) | Self::Heading(_) | Self::Section(_))
    }
}

/// One row of the machine chooser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunRow {
    /// A part's name over its rows; never highlighted.
    Heading(String),
    /// A machine, by its index in [`ClientView::machines`].
    Machine(usize),
    /// Opens the machines page to pair with another machine.
    AddMachine,
}

impl RunRow {
    /// It can be highlighted.
    pub fn choosable(&self) -> bool {
        !matches!(self, Self::Heading(_))
    }
}

/// The machine chooser's rows, those whose name holds what was typed: for
/// a project, the machines that hold it, then the others; else every
/// machine.
pub fn run_rows(view: &ClientView, nc: &NewChat) -> Vec<RunRow> {
    let found: Vec<usize> = view
        .machines
        .iter()
        .enumerate()
        .filter(|(_, m)| has_words(&m.name, &nc.run_on.find))
        .map(|(i, _)| i)
        .collect();
    let mut out = Vec::new();
    match nc.run_on.head {
        Some(head) => {
            let holds = |i: &usize| {
                projects::checkouts(view, head)
                    .iter()
                    .any(|ws| machine_name(view, *ws) == Some(view.machines[*i].name.as_str()))
            };
            let (holders, others): (Vec<usize>, Vec<usize>) = found.into_iter().partition(holds);
            let label = view
                .model
                .workspaces
                .get(&head)
                .map(|w| w.label.clone())
                .unwrap_or_default();
            if !holders.is_empty() {
                out.push(RunRow::Heading(format!("Has {label}")));
                out.extend(holders.into_iter().map(RunRow::Machine));
            }
            if !others.is_empty() {
                out.push(RunRow::Heading("Other machines".into()));
                out.extend(others.into_iter().map(RunRow::Machine));
            }
        }
        None => out.extend(found.into_iter().map(RunRow::Machine)),
    }
    if out.is_empty() {
        out.push(RunRow::Heading(format!(
            "no machine is called {}",
            nc.run_on.find.trim()
        )));
    }
    if view.can_add_machines {
        out.push(RunRow::AddMachine);
    }
    out
}

/// One row of the agent picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentRow {
    /// A group's name over its rows; never highlighted.
    Heading(&'static str),
    /// An agent, or the shell.
    Agent(AgentKind),
}

impl AgentRow {
    /// It can be highlighted.
    pub fn choosable(&self) -> bool {
        matches!(self, Self::Agent(_))
    }
}

/// The chat's agent runs and Termada can read all of it, to hand it to
/// another agent.
pub fn can_hand_off(view: &ClientView, s: &termada_proto::Session) -> bool {
    let running = view
        .model
        .panes
        .get(&s.pane)
        .is_some_and(|p| matches!(p.status, termada_proto::PaneStatus::Running { .. }));
    running
        && s.agent
            .as_deref()
            .and_then(termada_agents::chat::transcript::Format::of)
            .is_some()
}

/// The agent picker's rows on the machine a chat from the list's
/// highlighted row starts on, those whose name holds what was typed,
/// grouped by what Enter does there: the agents the chats run, the others
/// installed, those Termada installs or says why it cannot, then the
/// shell. A chat handed off goes to another agent that is there already.
pub fn agent_rows(view: &ClientView, nc: &NewChat) -> Vec<AgentRow> {
    let machine = chat_machine(view, nc);
    let tools = machine.as_deref().and_then(|m| view.tools.get(m));
    let offered = agent_choices(view, machine.as_deref());
    let has = nc
        .hand_off
        .and_then(|pane| view.model.session_in(pane)?.agent.as_deref());
    let found =
        |kind: &AgentKind| has != Some(kind.name()) && has_words(&kind.label(), &nc.picker.find);
    let used = used_agents(view);
    let tool = |agent: AgentId| tools.and_then(|t| t.iter().find(|t| t.agent == agent.as_str()));
    let (recent, rest): (Vec<AgentKind>, Vec<AgentKind>) = offered
        .iter()
        .copied()
        .filter(|k| matches!(k, AgentKind::Agent(_)))
        .partition(|k| matches!(k, AgentKind::Agent(a) if used.contains(a)));
    let installed: Vec<AgentKind> = rest
        .into_iter()
        .filter(|k| matches!(k, AgentKind::Agent(a) if tool(*a).is_some_and(|t| t.installed)))
        .collect();
    let installs: Vec<AgentKind> = tools
        .into_iter()
        .flatten()
        .filter(|t| !t.installed)
        .filter_map(|t| termada_agents::detect::agent(&t.agent))
        .filter(|a| termada_agents::start_refusal(a.as_str(), &[]).is_none())
        .map(AgentKind::Agent)
        .filter(|k| !recent.contains(k))
        .collect();
    let ready = |k: &AgentKind| match k {
        AgentKind::Agent(a) => tool(*a).is_none_or(|t| t.installed),
        AgentKind::Shell => false,
    };
    let (recent, installs) = match nc.hand_off {
        Some(_) => (recent.into_iter().filter(ready).collect(), Vec::new()),
        None => (recent, installs),
    };
    let mut out = Vec::new();
    for (heading, kinds) in [
        ("Recent", recent),
        ("Installed", installed),
        ("Termada installs these", installs),
    ] {
        let kinds: Vec<AgentKind> = kinds.into_iter().filter(found).collect();
        if !kinds.is_empty() {
            out.push(AgentRow::Heading(heading));
            out.extend(kinds.into_iter().map(AgentRow::Agent));
        }
    }
    if nc.hand_off.is_none() && found(&AgentKind::Shell) {
        out.push(AgentRow::Agent(AgentKind::Shell));
    }
    out
}

/// The machines whose names hold what was typed, by their index, for an
/// agent's machines.
pub fn agent_machines(view: &ClientView, nc: &NewChat) -> Vec<usize> {
    view.machines
        .iter()
        .enumerate()
        .filter(|(_, m)| has_words(&m.name, &nc.run_on.find))
        .map(|(i, _)| i)
        .collect()
}

/// Agent `kind` as machine `machine` last said it has it.
pub fn tool_on<'a>(view: &'a ClientView, machine: &str, kind: AgentKind) -> Option<&'a Tool> {
    let AgentKind::Agent(agent) = kind else {
        return None;
    };
    view.tools
        .get(machine)?
        .iter()
        .find(|t| t.agent == agent.as_str())
}

/// Why a chat cannot start on machine `m` yet, which is not online.
pub fn not_ready(m: &KnownMachine) -> String {
    let name = &m.name;
    match m.state {
        MachineState::Online => format!("{name} is ready"),
        MachineState::Offline => format!("{name} is offline; choose it again when it is back"),
        MachineState::Updating => format!("{name} is updating; choose it again when it is back"),
        MachineState::Attention => format!("{name} is not answering"),
        MachineState::Newer => format!("{name} runs a newer Termada; update this window"),
        MachineState::Connecting | MachineState::Reconnecting => {
            format!("connecting to {name}; choose it again once it is connected")
        }
    }
}

/// The agent a chat on `machine` would run, when it is missing there.
pub fn missing_agent<'a>(view: &'a ClientView, machine: &str) -> Option<&'a Tool> {
    let AgentKind::Agent(agent) = chosen_agent(view, Some(machine)) else {
        return None;
    };
    view.tools
        .get(machine)?
        .iter()
        .find(|t| t.agent == agent.as_str() && !t.installed)
}

/// The projects page's rows: what was typed matched, under the name of
/// its machine when several show; a folder's rows start with the way to
/// start there and the way up.
pub fn rows(view: &ClientView, nc: &NewChat) -> Vec<Row> {
    match typed(&nc.query) {
        Typed::Search(words) => search_rows(view, &words),
        Typed::Folder { dir, leaf } => {
            let mut rows = folder_rows(view, nc, &dir, &leaf);
            let first = matches!(rows.first(), Some(Row::Start { .. } | Row::Project(_)));
            rows.insert(usize::from(first).min(rows.len()), Row::Up);
            headed(view, nc, rows)
        }
        Typed::Url(url) => headed(view, nc, clone_rows(view, nc, &url)),
    }
}

/// `rows`, which are on the machine a folder or clone goes on, under that
/// machine's name when several show.
fn headed(view: &ClientView, nc: &NewChat, rows: Vec<Row>) -> Vec<Row> {
    let at = target(view, nc).and_then(|m| view.machines.iter().position(|k| k.name == m.name));
    match at {
        Some(i) if view.machines.len() > 1 => {
            std::iter::once(Row::Heading(i)).chain(rows).collect()
        }
        _ => rows,
    }
}

/// The folders agents worked in lately on every machine, then each
/// project once, by its checkout on the machine a chat of it starts on,
/// then each machine's home folder, those the words match; a machine's
/// name matches everything on it.
fn search_rows(view: &ClientView, words: &str) -> Vec<Row> {
    let recent = recent_rows(view, words);
    let several = view.machines.len() > 1 || !recent.is_empty();
    let found: Vec<Row> = projects(view)
        .into_iter()
        .filter(|head| words.is_empty() || matches(view, *head, words))
        .map(|head| Row::Project(projects::usual_checkout(view, head).unwrap_or(head)))
        .collect();
    let homes: Vec<usize> = view
        .machines
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            m.home.is_some()
                && (words.is_empty() || has_words(&format!("~ home {}", m.name), words))
        })
        .map(|(i, _)| i)
        .collect();
    let mut out = Vec::new();
    if !recent.is_empty() {
        out.push(Row::Section("Recent"));
    }
    out.extend(recent);
    if several && !found.is_empty() {
        out.push(Row::Section("Projects"));
    }
    out.extend(found);
    if several && !homes.is_empty() {
        out.push(Row::Section("Start somewhere else"));
    }
    for i in homes {
        if view.machines.len() > 1 {
            out.push(Row::Heading(i));
        }
        out.push(Row::Home(i));
        if words.is_empty() {
            out.push(Row::NewProject(i));
        }
    }
    let found = out
        .iter()
        .any(|r| matches!(r, Row::Project(_) | Row::Home(_)));
    if !found {
        let hint = "type a folder such as ~/code/app, or paste a git URL";
        out.push(Row::Note(if words.is_empty() {
            hint.to_owned()
        } else {
            format!("nothing matches; {hint}")
        }));
    }
    if view.can_add_machines && words.is_empty() {
        out.push(Row::AddMachine);
    }
    out
}

/// `path` with machine `m`'s home folder as `~`, else as [`home_short`]
/// writes it.
pub fn short_path(m: Option<&KnownMachine>, path: &Path) -> String {
    let home = m.and_then(|m| m.home.as_deref());
    match home.and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~/{}", rest.display()),
        None => home_short(path),
    }
}

/// Where machine `m`'s row starts a chat and lists folders: the folder
/// that holds its projects, else its home, as `~/…` where it can be.
pub fn first_folder(m: &KnownMachine) -> String {
    m.projects
        .as_deref()
        .map_or_else(|| "~".into(), |p| short_path(Some(m), p))
}

/// The most folders Recent lists.
const RECENT_SHOWN: usize = 5;

/// The folders agents worked in lately on the machines shown, newest
/// first, those the words match.
fn recent_rows(view: &ClientView, words: &str) -> Vec<Row> {
    let mut all: Vec<Row> = view
        .machines
        .iter()
        .enumerate()
        .flat_map(|(i, m)| {
            view.recent
                .get(&m.name)
                .into_iter()
                .flatten()
                .filter(move |f| {
                    words.is_empty()
                        || has_words(
                            &format!("{} {}", short_path(Some(m), &f.path), m.name),
                            words,
                        )
                })
                .map(move |f| Row::Recent {
                    machine: i,
                    path: f.path.clone(),
                    last_ms: f.last_ms,
                })
        })
        .collect();
    all.sort_by_key(|r| match r {
        Row::Recent { last_ms, .. } => Reverse(*last_ms),
        _ => Reverse(0),
    });
    all.truncate(RECENT_SHOWN);
    all
}

/// True when `hay` holds every word of `words`, in any case.
fn has_words(hay: &str, words: &str) -> bool {
    let hay = hay.to_lowercase();
    words
        .to_lowercase()
        .split_whitespace()
        .all(|w| hay.contains(w))
}

/// What machine `target` listed of folder `dir`, when that is the listing
/// New chat holds.
pub fn listed_here<'a>(
    view: &ClientView,
    nc: &'a NewChat,
    dir: &str,
) -> Option<&'a crate::view::FolderList> {
    let machine = target(view, nc)?;
    nc.listed
        .as_ref()
        .filter(|l| l.machine == machine.name && l.dir == dir)
}

/// The folders in `names` that `leaf` picks, best first, each with how
/// well it matches: 0 the same name, 1 starting with it, 2 a word in it
/// starting with it, 3 holding it, 4 holding its letters in order.
/// Folders starting with a dot show only once a dot is typed.
pub fn folder_matches<'a>(names: &'a [String], leaf: &str) -> Vec<(u8, &'a String)> {
    let wanted = leaf.to_lowercase();
    let rank = |name: &str| -> Option<u8> {
        let name = name.to_lowercase();
        if name == wanted {
            return Some(0);
        }
        if name.starts_with(&wanted) {
            return Some(1);
        }
        let word_start = name
            .match_indices(&wanted)
            .any(|(at, _)| name[..at].ends_with(['-', '_', '.', ' ']));
        if word_start {
            return Some(2);
        }
        if name.contains(&wanted) {
            return Some(3);
        }
        let mut letters = name.chars();
        wanted.chars().all(|c| letters.any(|n| n == c)).then_some(4)
    };
    let mut out: Vec<(u8, &String)> = names
        .iter()
        .filter(|n| leaf.starts_with('.') || !n.starts_with('.'))
        .filter_map(|n| rank(n).map(|r| (r, n)))
        .collect();
    out.sort_by_key(|(r, _)| *r);
    out
}

fn folder_rows(view: &ClientView, nc: &NewChat, dir: &str, leaf: &str) -> Vec<Row> {
    let Some(machine) = target(view, nc) else {
        return vec![Row::Note("no machine is connected".into())];
    };
    let path = format!("{dir}{leaf}");
    let shown = path.trim_end_matches('/');
    let shown = if shown.is_empty() { "/" } else { shown };
    if let Some(ws) = project_at(view, machine, shown) {
        return vec![Row::Project(ws)];
    }
    if let Some(why) = listed_here(view, nc, dir).and_then(|l| l.unreadable.as_ref()) {
        return vec![
            Row::Start {
                path: shown.to_owned(),
                create: false,
            },
            Row::Note(format!("cannot read {shown}: {why}")),
        ];
    }
    let Some(listed) = listed_here(view, nc, dir) else {
        let mut out = vec![Row::Start {
            path: shown.to_owned(),
            create: false,
        }];
        if !machine.folders {
            let name = &machine.name;
            out.push(Row::Note(match machine.state {
                MachineState::Online => format!("update Termada on {name} to see its folders here"),
                MachineState::Offline => {
                    format!("{name} is offline; its folders show when it is back")
                }
                MachineState::Updating => {
                    format!("{name} is updating; its folders show when it is back")
                }
                MachineState::Attention => {
                    format!("{name} is not answering; its folders show when it does")
                }
                MachineState::Connecting | MachineState::Reconnecting | MachineState::Newer => {
                    format!("connecting to {name}; its folders show once it is connected")
                }
            }));
        }
        return out;
    };
    let names: Vec<&String> = folder_matches(&listed.names, leaf)
        .into_iter()
        .map(|(_, n)| n)
        .collect();
    let here = leaf.is_empty() && !listed.missing || names.iter().any(|n| *n == leaf);
    let start = Row::Start {
        path: shown.to_owned(),
        create: !here,
    };
    let folders = names.into_iter().map(|n| Row::Folder(format!("{dir}{n}/")));
    if here {
        std::iter::once(start).chain(folders).collect()
    } else {
        folders.chain(std::iter::once(start)).collect()
    }
}

fn clone_rows(view: &ClientView, nc: &NewChat, url: &str) -> Vec<Row> {
    let Some(machine) = target(view, nc) else {
        return vec![Row::Note("no machine is connected".into())];
    };
    // In the folder that holds its projects, else next to the newest
    // project there, else in its home folder.
    let parent = machine
        .projects
        .clone()
        .or_else(|| {
            on_machine(view, &machine.name)
                .first()
                .and_then(|ws| view.model.workspaces.get(ws))
                .and_then(|w| w.cwd.parent().map(Path::to_path_buf))
        })
        .or_else(|| machine.home.clone());
    match parent {
        Some(parent) => vec![Row::Clone {
            url: url.to_owned(),
            dest: parent.join(repo_name(url)),
        }],
        None => vec![Row::Note(format!(
            "{} has not said where its home folder is yet",
            machine.name
        ))],
    }
}

/// The projects, each once whatever machines it is on, by its first
/// workspace: the shown one first, then the one an agent changed in last.
pub fn projects(view: &ClientView) -> Vec<WorkspaceId> {
    let heads = projects::heads(view);
    let mut seen = HashSet::new();
    by_recent(view, view.model.workspace_order.iter().copied())
        .into_iter()
        .map(|ws| heads.get(&ws).copied().unwrap_or(ws))
        .filter(|head| seen.insert(*head))
        .collect()
}

/// The workspaces on `machine`, one per folder: the shown one first, then
/// the one an agent changed in last.
fn on_machine(view: &ClientView, machine: &str) -> Vec<WorkspaceId> {
    let mut seen = HashSet::new();
    by_recent(
        view,
        view.model
            .workspace_order
            .iter()
            .copied()
            .filter(|ws| machine_name(view, *ws) == Some(machine)),
    )
    .into_iter()
    .filter(|ws| seen.insert(view.model.workspaces.get(ws).map(|w| w.cwd.clone())))
    .collect()
}

/// `workspaces` with the shown one first, then the one an agent changed in
/// last, else in the spaces order.
fn by_recent(view: &ClientView, workspaces: impl Iterator<Item = WorkspaceId>) -> Vec<WorkspaceId> {
    let latest = |ws: &WorkspaceId| {
        view.model
            .tabs
            .values()
            .filter(|t| t.workspace == *ws)
            .flat_map(|t| t.layout.panes())
            .filter_map(|p| view.model.session_in(p))
            .filter(|s| s.agent.is_some())
            .map(changed_at)
            .max()
    };
    let heads = projects::heads(view);
    let shown = view.workspace.and_then(|w| heads.get(&w).copied());
    let mut all: Vec<(usize, WorkspaceId)> = workspaces.enumerate().collect();
    all.sort_by_key(|(i, ws)| {
        (
            Some(*ws) != view.workspace && heads.get(ws).copied() != shown,
            Reverse(latest(ws)),
            *i,
        )
    });
    all.into_iter().map(|(_, ws)| ws).collect()
}

/// The project's name, its folder, and the machines it is on when several
/// show, in the words one row of the list uses.
pub fn project_words(view: &ClientView, ws: WorkspaceId) -> (String, String, Option<String>) {
    let Some(w) = view.model.workspaces.get(&ws) else {
        return (String::new(), String::new(), None);
    };
    let own = view.machine_of.get(&ws);
    let others = projects::checkouts(view, projects::head_of(view, ws))
        .into_iter()
        .filter_map(|c| view.machine_of.get(&c))
        .filter(|m| Some(*m) != own);
    let machines: Vec<String> = own.into_iter().chain(others).cloned().collect();
    (
        w.label.clone(),
        short_path(
            machine_name(view, ws).and_then(|n| view.machines.iter().find(|m| m.name == n)),
            &w.cwd,
        ),
        (!machines.is_empty()).then(|| machines.join(" · ")),
    )
}

fn matches(view: &ClientView, ws: WorkspaceId, words: &str) -> bool {
    let (label, path, machine) = project_words(view, ws);
    has_words(
        &format!("{label} {path} {}", machine.unwrap_or_default()),
        words,
    )
}

pub use projects::machine_name;

/// The machine a folder or clone goes on: the one picked, else the shown
/// project's, else this window's own.
pub fn target<'a>(view: &'a ClientView, nc: &NewChat) -> Option<&'a KnownMachine> {
    let name = nc
        .machine
        .as_deref()
        .or_else(|| view.workspace.and_then(|ws| machine_name(view, ws)));
    name.and_then(|n| view.machines.iter().find(|m| m.name == n))
        .or_else(|| view.machines.first())
}

/// The machine a chat from the highlighted row starts on, by name.
pub fn chat_machine(view: &ClientView, nc: &NewChat) -> Option<String> {
    if nc.hand_off.is_some() {
        return nc.machine.clone();
    }
    rows(view, nc)
        .get(nc.cursor)
        .and_then(|row| row_machine(view, nc, row))
        .or_else(|| target(view, nc))
        .map(|m| m.name.clone())
}

/// The machine `row` is on: a heading's or home folder's own, a
/// project's, else the one a folder or clone goes on.
pub fn row_machine<'a>(view: &'a ClientView, nc: &NewChat, row: &Row) -> Option<&'a KnownMachine> {
    match row {
        Row::Heading(i) | Row::Home(i) | Row::NewProject(i) | Row::Recent { machine: i, .. } => {
            view.machines.get(*i)
        }
        Row::Project(ws) => {
            machine_name(view, *ws).and_then(|name| view.machines.iter().find(|m| m.name == name))
        }
        _ => target(view, nc),
    }
}

/// Where the cursor starts on `rows`: on the first row of the machine
/// picked, else on the shown project, else on the first row it can rest on.
pub fn start_cursor(view: &ClientView, nc: &NewChat, rows: &[Row]) -> usize {
    let first_after = |at: usize| {
        rows.iter()
            .enumerate()
            .skip(at)
            .find(|(_, r)| r.choosable())
            .map(|(i, _)| i)
    };
    let picked = nc.machine.as_deref().and_then(|name| {
        rows.iter()
            .position(|r| matches!(r, Row::Heading(i) if view.machines.get(*i).is_some_and(|m| m.name == name)))
            .and_then(first_after)
    });
    let shown = || {
        rows.iter()
            .position(|r| matches!(r, Row::Project(ws) if Some(*ws) == view.workspace))
    };
    picked
        .or_else(shown)
        .or_else(|| first_after(0))
        .unwrap_or(0)
}

/// The folder above `dir`, ending in `/`; empty above `~/` and `/`, which
/// leaves the folders for the machines' list.
pub fn folder_up(dir: &str) -> String {
    if dir == "~/" || dir == "/" {
        return String::new();
    }
    let trimmed = dir.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(cut) => trimmed[..=cut].to_owned(),
        None => String::new(),
    }
}

/// The project on `machine` whose folder is `path`, with `~` its home.
pub fn project_at(view: &ClientView, machine: &KnownMachine, path: &str) -> Option<WorkspaceId> {
    let full = expand(path, machine.home.as_deref())?;
    on_machine(view, &machine.name)
        .into_iter()
        .find(|ws| view.model.workspaces.get(ws).is_some_and(|w| w.cwd == full))
}

/// `path` with a leading `~` as `home`; `None` when it needs a home not
/// known yet.
pub fn expand(path: &str, home: Option<&Path>) -> Option<PathBuf> {
    match path.strip_prefix('~') {
        Some(rest) => Some(home?.join(rest.trim_start_matches('/'))),
        None => Some(PathBuf::from(path)),
    }
}

/// The folder to list for what was typed, on which machine, when the
/// last listing is of another: `(machine, folder)`.
pub fn wanted_listing(view: &ClientView, nc: &NewChat) -> Option<(String, String)> {
    let Typed::Folder { dir, .. } = typed(&nc.query) else {
        return None;
    };
    let machine = target(view, nc).filter(|m| m.folders)?;
    let fresh = nc
        .listed
        .as_ref()
        .is_some_and(|l| l.machine == machine.name && l.dir == dir);
    (!fresh).then(|| (machine.name.clone(), dir))
}

/// One row of the machines page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MachineRow {
    /// A machine on the tailnet or in `~/.ssh/config` not paired yet:
    /// pair with it over ssh.
    Add(AddableMachine),
    /// Pair with a code from `termada machine invite`.
    AddCode,
}

/// The machines page's rows: the ways to add a machine.
pub fn machine_rows(view: &ClientView, nc: &NewChat) -> Vec<MachineRow> {
    nc.addable
        .iter()
        .filter(|_| view.can_add_machines)
        .cloned()
        .map(MachineRow::Add)
        .chain(view.can_add_machines.then_some(MachineRow::AddCode))
        .collect()
}

/// The machines to offer to add: those online on the tailnet that can run
/// Termada, then Windows ones, which can inside WSL, then the hosts in
/// `~/.ssh/config`, leaving out the machines this window shows, by name or
/// by tailnet address, and any named twice.
pub fn addable(view: &ClientView, ssh_hosts: &[String], peers: &[Peer]) -> Vec<AddableMachine> {
    let mut seen: HashSet<String> = view
        .machines
        .iter()
        .map(|m| short_host(&m.name).to_lowercase())
        .collect();
    let shown = |p: &Peer| {
        view.machines
            .iter()
            .any(|m| m.addresses.iter().any(|a| p.ips.contains(a)))
    };
    let online: Vec<&Peer> = peers.iter().filter(|p| p.online && !shown(p)).collect();
    let windows = |p: &Peer| p.os.eq_ignore_ascii_case("windows");
    let tailnet = online
        .iter()
        .copied()
        .filter(|p| runs_termada(&p.os))
        .chain(online.iter().copied().filter(|p| windows(p)))
        .map(|p| AddableMachine {
            name: p.host_name.clone(),
            host: p.ssh_host(),
            tailnet: true,
            windows: windows(p),
        });
    let ssh = ssh_hosts.iter().map(|h| AddableMachine {
        name: h.clone(),
        host: h.clone(),
        tailnet: false,
        windows: false,
    });
    tailnet
        .chain(ssh)
        .filter(|m| seen.insert(short_host(&m.name).to_lowercase()))
        .collect()
}

/// True for a system Termada runs on, as Tailscale names it.
fn runs_termada(os: &str) -> bool {
    matches!(os.to_lowercase().as_str(), "linux" | "macos" | "")
}

/// A host's name without its user and domain: `me@box.lan` is `box`.
fn short_host(host: &str) -> &str {
    let host = host.rsplit('@').next().unwrap_or(host);
    host.split('.').next().unwrap_or(host)
}

/// The host aliases in an ssh config file's text: each `Host` name without
/// a pattern character.
pub fn ssh_hosts(config: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in config.lines() {
        let line = line.trim();
        let Some((key, rest)) = line.split_once(|c: char| c.is_whitespace() || c == '=') else {
            continue;
        };
        if !key.eq_ignore_ascii_case("host") {
            continue;
        }
        for name in rest.trim_start_matches(['=', ' ', '\t']).split_whitespace() {
            let name = name.trim_matches('"');
            if !name.contains(['*', '?', '!']) && !out.iter().any(|h| h == name) {
                out.push(name.to_owned());
            }
        }
    }
    out
}

/// The rows of the page shown, as many as the cursor moves over.
pub fn count(view: &ClientView, nc: &NewChat) -> usize {
    match nc.page {
        NewChatPage::Projects => rows(view, nc).len(),
        NewChatPage::Machines => machine_rows(view, nc).len(),
        NewChatPage::RunOn => run_rows(view, nc).len(),
        NewChatPage::Agent => agent_rows(view, nc).len(),
        NewChatPage::AgentOn(_) => agent_machines(view, nc).len(),
    }
}
