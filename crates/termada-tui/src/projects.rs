//! Projects across machines: one repository open on several machines is one
//! project, with a checkout on each. Pure: it reads the view.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use termada_proto::WorkspaceId;

use crate::navigator::home_short;
use crate::view::{ClientView, KnownMachine};

/// What makes two workspaces on different machines one project: the same
/// name, and the same repository, else the same folder under home.
fn key(view: &ClientView, ws: WorkspaceId) -> Option<(String, String)> {
    let w = view.model.workspaces.get(&ws)?;
    let place = remote(view, ws).map_or_else(
        || format!("dir:{}", home_short(&w.cwd)),
        |url| format!("git:{}", termada_review::git::remote_key(url)),
    );
    Some((w.label.clone(), place))
}

/// The URL workspace `ws`'s repository fetches from.
fn remote(view: &ClientView, ws: WorkspaceId) -> Option<&str> {
    view.model.git.get(&ws)?.remote.as_deref()
}

/// Each workspace's project, named by its first workspace in the spaces
/// order: one workspace per machine joins a project, and a second of the
/// same repository on one machine, such as a worktree's, is a project of
/// its own.
pub fn heads(view: &ClientView) -> HashMap<WorkspaceId, WorkspaceId> {
    let mut out = HashMap::new();
    let mut open: Vec<Open> = Vec::new();
    for ws in view.model.workspace_order.iter().copied() {
        let machine = view.machine_of.get(&ws);
        let found = key(view, ws).map(|k| {
            let at = open
                .iter()
                .position(|o| o.key == k && !o.machines.contains(&machine));
            at.unwrap_or_else(|| {
                open.push(Open {
                    key: k,
                    head: ws,
                    machines: Vec::new(),
                });
                open.len() - 1
            })
        });
        let head = found.map_or(ws, |at| {
            open[at].machines.push(machine);
            open[at].head
        });
        out.insert(ws, head);
    }
    out
}

/// A project [`heads`] has found so far.
struct Open<'a> {
    /// What its workspaces share.
    key: (String, String),
    /// Its first workspace.
    head: WorkspaceId,
    /// The machines it is on so far.
    machines: Vec<Option<&'a String>>,
}

/// The repository workspace `ws` is a checkout of: where it is fetched
/// from, else its main checkout on this machine.
fn repository(view: &ClientView, ws: WorkspaceId) -> Option<String> {
    if let Some(url) = remote(view, ws) {
        return Some(termada_review::git::remote_key(url));
    }
    let main = view.model.git.get(&ws)?.main.as_ref()?;
    let machine = view.machine_of.get(&ws).map_or("", String::as_str);
    Some(format!("{machine}:{}", main.display()))
}

/// True when the sidebar lists `a` and `b` under one project: they are one
/// workspace, or checkouts of one repository.
pub fn same_family(view: &ClientView, a: WorkspaceId, b: WorkspaceId) -> bool {
    a == b || repository(view, a).is_some_and(|r| Some(r) == repository(view, b))
}

/// Every workspace by repository, for the sidebar: one repository's
/// checkouts together, its worktrees and those on other machines too, the
/// first of its main checkouts leading. A folder outside a repository
/// stands alone.
pub fn families(view: &ClientView) -> Vec<Vec<WorkspaceId>> {
    let mut out: Vec<(Option<String>, Vec<WorkspaceId>)> = Vec::new();
    for ws in view.model.workspace_order.iter().copied() {
        let repository = repository(view, ws);
        match out
            .iter_mut()
            .find(|(key, _)| key.is_some() && *key == repository)
        {
            Some((_, family)) => family.push(ws),
            None => out.push((repository, vec![ws])),
        }
    }
    let linked = |ws: &WorkspaceId| view.model.git.get(ws).is_some_and(|g| g.linked);
    out.into_iter()
        .map(|(_, mut family)| {
            family.sort_by_key(linked);
            family
        })
        .collect()
}

/// What the project of workspace `ws` is called: its label, or for a
/// worktree the user did not name, the name of its repository's main checkout.
pub fn name(view: &ClientView, ws: WorkspaceId) -> String {
    let label = |ws: &WorkspaceId| view.model.workspaces.get(ws).map(|w| w.label.clone());
    let main = view
        .model
        .git
        .get(&ws)
        .filter(|g| g.linked && !named_by_user(view, ws, &g.branch))
        .and_then(|g| g.main.as_deref());
    let Some(main) = main else {
        return label(&ws).unwrap_or_default();
    };
    let machine = view.machine_of.get(&ws);
    view.model
        .workspaces
        .values()
        .find(|w| w.cwd == main && view.machine_of.get(&w.id) == machine)
        .map(|w| w.label.clone())
        .or_else(|| Some(main.file_name()?.to_string_lossy().into_owned()))
        .or_else(|| label(&ws))
        .unwrap_or_default()
}

/// Whether worktree `ws` on `branch` has a name other than those it can open
/// with: its folder's and its branch's.
fn named_by_user(view: &ClientView, ws: WorkspaceId, branch: &str) -> bool {
    view.model.workspaces.get(&ws).is_some_and(|w| {
        w.cwd
            .file_name()
            .is_none_or(|folder| folder != w.label.as_str())
            && w.label != termada_review::git::branch_slug(branch)
    })
}

/// The project `ws` is part of, named by its first workspace.
pub fn head_of(view: &ClientView, ws: WorkspaceId) -> WorkspaceId {
    heads(view).get(&ws).copied().unwrap_or(ws)
}

/// The workspaces of project `head`, one per machine, in the spaces order.
pub fn checkouts(view: &ClientView, head: WorkspaceId) -> Vec<WorkspaceId> {
    let heads = heads(view);
    view.model
        .workspace_order
        .iter()
        .copied()
        .filter(|ws| heads.get(ws) == Some(&head))
        .collect()
}

/// The machine workspace `ws` is on: its name when several show, else the
/// only machine's.
pub fn machine_name(view: &ClientView, ws: WorkspaceId) -> Option<&str> {
    view.machine_of
        .get(&ws)
        .map(String::as_str)
        .or_else(|| view.machines.first().map(|m| m.name.as_str()))
}

/// Whether workspace `ws` is on the machine this window runs on.
pub fn is_here(view: &ClientView, ws: WorkspaceId) -> bool {
    match view.machine_of.get(&ws) {
        Some(name) => view.machines.first().is_some_and(|m| m.name == *name),
        None => view.remote_home.is_none(),
    }
}

/// Where a new chat of a project goes on a machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// Its checkout there.
    Open(WorkspaceId),
    /// Clone it from `url` into `dest` there first.
    Clone {
        /// The repository.
        url: String,
        /// The new folder there, in full.
        dest: PathBuf,
    },
    /// It cannot start there, and why.
    Not(String),
}

/// Where a chat of project `head` starts on `machine`: its checkout there,
/// else a clone of its repository in the same folder under that machine's
/// home as on the machine it came from.
pub fn place_on(view: &ClientView, head: WorkspaceId, machine: &KnownMachine) -> Place {
    let all = checkouts(view, head);
    if let Some(ws) = all
        .iter()
        .find(|ws| machine_name(view, **ws) == Some(machine.name.as_str()))
    {
        return Place::Open(*ws);
    }
    let Some((from, url)) = all
        .iter()
        .find_map(|ws| Some((*ws, remote(view, *ws)?.to_owned())))
    else {
        return Place::Not(format!(
            "not on {}, and no git remote to copy it from",
            machine.name
        ));
    };
    let Some(home) = machine.home.as_deref() else {
        return Place::Not(format!(
            "{} has not said where its home folder is yet",
            machine.name
        ));
    };
    let Some(w) = view.model.workspaces.get(&from) else {
        return Place::Not("the project closed".into());
    };
    let dest = under_home(&w.cwd, view, from).map_or_else(
        || home.join(termada_git_name(&url, &w.label)),
        |rest| home.join(rest),
    );
    Place::Clone { url, dest }
}

/// `cwd`'s path under the home folder of workspace `ws`'s machine, when it
/// is in it.
fn under_home(cwd: &Path, view: &ClientView, ws: WorkspaceId) -> Option<PathBuf> {
    let name = machine_name(view, ws)?;
    let home = view
        .machines
        .iter()
        .find(|m| m.name == name)?
        .home
        .as_deref()?;
    cwd.strip_prefix(home)
        .ok()
        .filter(|rest| !rest.as_os_str().is_empty())
        .map(Path::to_path_buf)
}

/// The folder name a clone of `url` gets, else `label`.
fn termada_git_name(url: &str, label: &str) -> String {
    let name = crate::new_chat::repo_name(url);
    if name == "project" {
        label.to_owned()
    } else {
        name.to_owned()
    }
}

/// The machine a new chat of project `head` starts on when none is picked:
/// the one [`usual_checkout`] is on.
pub fn usual_machine(view: &ClientView, head: WorkspaceId) -> Option<&str> {
    machine_name(view, usual_checkout(view, head)?)
}

/// The checkout of project `head` a new chat starts in when no machine is
/// picked: the one shown, else the one an agent changed in last, else the
/// first.
pub fn usual_checkout(view: &ClientView, head: WorkspaceId) -> Option<WorkspaceId> {
    let latest = |ws: &WorkspaceId| {
        view.model
            .tabs
            .values()
            .filter(|t| t.workspace == *ws)
            .flat_map(|t| t.layout.panes())
            .filter_map(|p| view.model.session_in(p))
            .filter(|s| s.agent.is_some())
            .map(crate::navigator::changed_at)
            .max()
    };
    let all = checkouts(view, head);
    let shown = view.workspace.filter(|w| all.contains(w));
    shown.or_else(|| {
        all.iter()
            .copied()
            .enumerate()
            .max_by_key(|(i, ws)| (latest(ws), std::cmp::Reverse(*i)))
            .map(|(_, ws)| ws)
    })
}
