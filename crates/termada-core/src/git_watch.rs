//! Reads the git branch of each workspace's folder every few seconds and
//! records what changed, so the sidebar can show it under the workspace's
//! name, and the branch of each agent pane working on another one, such as
//! in its own worktree, so its row can show that. Only `HEAD` and the
//! upstream are read; the working tree is never scanned, so a large
//! repository costs no more than a small one.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Stdio};
use std::time::Duration;

use crate::store::Store;
use termada_proto::{Command, CommandId, Model, PaneId, WorkspaceGit, WorkspaceId};

use crate::core::CoreHandle;

/// How often the folders are read.
const EVERY: Duration = Duration::from_secs(10);

/// Starts the watcher.
pub fn spawn(store: Store, core: CoreHandle) {
    tokio::spawn(run(store, core));
}

async fn run(store: Store, core: CoreHandle) {
    let mut tick = tokio::time::interval(EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let model = match store.model_at().await {
            Ok((model, _)) => model,
            Err(e) => {
                tracing::warn!(error = %e, "git branches not read: no model");
                continue;
            }
        };
        let wanted = folders(&model);
        let agents = agent_folders(&model);
        let read = tokio::task::spawn_blocking(move || {
            let found = read_all(&wanted);
            let own = read_agents(&agents, &found);
            (found, own)
        });
        let (found, own) = match read.await {
            Ok(read) => read,
            Err(e) => {
                tracing::warn!(error = %e, "git branches not read");
                continue;
            }
        };
        let changed = found
            .iter()
            .any(|(id, git)| model.git.get(id) != git.as_ref());
        if changed
            && let Err(e) = core
                .execute(CommandId::new(), Command::WorkspaceGit { found })
                .await
        {
            tracing::warn!(error = ?e, "git branches not recorded");
        }
        let changed = own
            .iter()
            .any(|(pane, branch)| model.pane_git.get(pane) != branch.as_ref());
        if changed
            && let Err(e) = core
                .execute(CommandId::new(), Command::PaneGit { found: own })
                .await
        {
            tracing::warn!(error = ?e, "agent branches not recorded");
        }
    }
}

/// Each workspace with the folders to try in order: its own, then its
/// panes' (a workspace started in the home folder whose agents work in a
/// repository shows that repository's branch).
fn folders(model: &Model) -> Vec<(WorkspaceId, Vec<PathBuf>)> {
    model
        .workspaces
        .values()
        .map(|ws| {
            let panes = ws.tabs.iter().flat_map(|tab| {
                model
                    .panes
                    .values()
                    .filter(move |p| p.tab == *tab)
                    .map(|p| p.cwd.clone())
            });
            let mut dirs: Vec<PathBuf> = Vec::new();
            for dir in std::iter::once(ws.cwd.clone()).chain(panes) {
                if !dirs.contains(&dir) {
                    dirs.push(dir);
                }
            }
            (ws.id, dirs)
        })
        .collect()
}

fn read_all(wanted: &[(WorkspaceId, Vec<PathBuf>)]) -> Vec<(WorkspaceId, Option<WorkspaceGit>)> {
    wanted
        .iter()
        .map(|(id, dirs)| (*id, dirs.iter().find_map(|d| read(d))))
        .collect()
}

/// Each pane with its workspace and the folder to read: an agent's own
/// folder when it is not its workspace's. Other panes get none, so a pane
/// whose agent ended loses its branch.
fn agent_folders(model: &Model) -> Vec<(PaneId, WorkspaceId, Option<PathBuf>)> {
    model
        .panes
        .values()
        .filter_map(|p| {
            let ws = model.workspace_of(p.id)?;
            let agent = model
                .sessions
                .get(&p.session)
                .is_some_and(|s| s.agent.is_some());
            let elsewhere = model.workspaces.get(&ws).is_none_or(|w| w.cwd != p.cwd);
            Some((p.id, ws, (agent && elsewhere).then(|| p.cwd.clone())))
        })
        .collect()
}

/// Each agent pane's branch where it differs from its workspace's, as just
/// read in `found`; `None` where it is the same or outside a repository.
/// A folder several agents share is read once.
fn read_agents(
    agents: &[(PaneId, WorkspaceId, Option<PathBuf>)],
    found: &[(WorkspaceId, Option<WorkspaceGit>)],
) -> Vec<(PaneId, Option<String>)> {
    let mut read: HashMap<&Path, Option<String>> = HashMap::new();
    agents
        .iter()
        .map(|(pane, ws, dir)| {
            let theirs = found
                .iter()
                .find(|(id, _)| id == ws)
                .and_then(|(_, git)| git.as_ref())
                .map(|g| g.branch.as_str());
            let own = dir
                .as_deref()
                .and_then(|dir| read.entry(dir).or_insert_with(|| branch(dir)).clone());
            (*pane, own.filter(|b| Some(b.as_str()) != theirs))
        })
        .collect()
}

/// The branch `dir` is on, or `None` outside a repository.
fn read(dir: &Path) -> Option<WorkspaceGit> {
    let branch = branch(dir)?;
    let count = |range: &str| {
        git(dir, &["rev-list", "--count", range])
            .and_then(|n| n.parse().ok())
            .unwrap_or(0)
    };
    Some(WorkspaceGit {
        branch,
        behind: count("HEAD..@{upstream}"),
        ahead: count("@{upstream}..HEAD"),
        remote: termada_review::git::remote_url(dir),
        main: termada_review::git::main_of(dir),
        linked: termada_review::git::is_linked_worktree(dir),
    })
}

/// The branch `dir` is on, or its commit when detached; `None` outside a
/// repository.
fn branch(dir: &Path) -> Option<String> {
    git(dir, &["symbolic-ref", "--short", "-q", "HEAD"])
        .or_else(|| git(dir, &["rev-parse", "--short", "HEAD"]))
}

/// Runs git in `dir`; its trimmed output when it succeeds with some.
fn git(dir: &Path, args: &[&str]) -> Option<String> {
    if !dir.is_dir() {
        return None;
    }
    let out = Process::new("git")
        .arg("-C")
        .arg(dir)
        .args(termada_review::git::NO_REPO_PROGRAMS)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (out.status.success() && !text.is_empty()).then_some(text)
}
