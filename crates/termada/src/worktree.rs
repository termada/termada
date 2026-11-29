//! `termada worktree …`: git worktrees opened as workspaces.

use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow};
use clap::Subcommand;
use serde::Serialize;
use termada_core::Paths;
use termada_proto::{Command, Job, JobDone, Model, PaneId, ReplyBody, TabId, WorkspaceId};
use termada_review::git::Worktree;

use crate::client::{Client, print_json, workspace_id};

/// `termada worktree …`.
#[derive(Debug, Subcommand)]
pub enum WorktreeCmd {
    /// List the checkouts of a repository.
    List {
        /// The repository the workspace's folder is in; defaults to the
        /// current folder's.
        #[arg(long)]
        workspace: Option<String>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Check out a branch in a new folder and open it as a workspace.
    New {
        /// The repository the workspace's folder is in.
        #[arg(long, conflicts_with = "cwd")]
        workspace: Option<String>,
        /// A folder in the repository; defaults to the current one.
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// The branch; an existing one is checked out, otherwise it is
        /// created. Defaults to a generated `worktree/…` name.
        #[arg(long)]
        branch: Option<String>,
        /// What a new branch starts from; defaults to the current commit.
        #[arg(long)]
        base: Option<String>,
        /// The folder; defaults to `<[worktrees] directory>/<repo>/<branch>`.
        #[arg(long)]
        path: Option<PathBuf>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Open an existing checkout, by folder or branch, as a workspace.
    Open {
        /// The checkout's folder or branch.
        target: String,
        /// The repository the workspace's folder is in; defaults to the
        /// current folder's.
        #[arg(long)]
        workspace: Option<String>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Close a worktree's workspace, then remove its checkout. The branch
    /// stays.
    Remove {
        /// The workspace.
        workspace: String,
        /// Remove the checkout even with changes or untracked files.
        #[arg(long)]
        force: bool,
    },
}

#[derive(Serialize)]
struct Row {
    path: PathBuf,
    branch: Option<String>,
    detached: bool,
    prunable: bool,
}

pub fn run(cmd: WorktreeCmd) -> anyhow::Result<()> {
    let paths = Paths::resolve()?;
    let mut client = Client::connect(&paths)?;
    if let Some(machine) = crate::client::machine() {
        return on_machine(&mut client, machine, cmd);
    }
    match cmd {
        WorktreeCmd::List { workspace, json } => {
            let root = repo(&mut client, workspace.as_deref(), None)?;
            let trees = termada_review::git::list(&root)?;
            if json {
                let rows: Vec<Row> = trees
                    .into_iter()
                    .map(|t| Row {
                        path: t.path,
                        branch: t.branch,
                        detached: t.detached,
                        prunable: t.prunable,
                    })
                    .collect();
                return print_json(&rows);
            }
            for t in trees {
                let branch = t.branch.as_deref().unwrap_or("(detached)");
                let gone = if t.prunable { "  missing" } else { "" };
                println!("{}  {branch}{gone}", t.path.display());
            }
        }
        WorktreeCmd::New {
            workspace,
            cwd,
            branch,
            base,
            path,
            json,
        } => {
            let root = repo(&mut client, workspace.as_deref(), cwd)?;
            let made = make(&root, branch.as_deref(), base.as_deref(), path.as_deref())?;
            if made.copied > 0 && !json {
                eprintln!("{}", termada_review::git::copied_note(made.copied));
            }
            open(&mut client, &made.path, Some(&made.branch), None, json)?;
        }
        WorktreeCmd::Open {
            target,
            workspace,
            json,
        } => {
            let root = repo(&mut client, workspace.as_deref(), None)?;
            let trees = termada_review::git::list(&root)?;
            let tree = find(&trees, &target).ok_or_else(|| {
                anyhow!("no checkout {target:?}; `termada worktree list` shows them")
            })?;
            open(&mut client, &tree.path, tree.branch.as_deref(), None, json)?;
        }
        WorktreeCmd::Remove { workspace, force } => {
            let id = workspace_id(&workspace)?;
            let cwd = workspace_cwd(&client.model()?, &workspace)?;
            // Checked before closing, so a refusal leaves the workspace open.
            let removal = termada_review::git::check_removable(&cwd, force)?;
            client.command(Command::WorkspaceClose { id })?;
            termada_review::git::remove(&removal.main, &removal.top, force)?;
        }
    }
    Ok(())
}

/// The top folder of the repository named by a workspace's folder, a
/// given folder, or the current folder.
fn repo(
    client: &mut Client,
    workspace: Option<&str>,
    cwd: Option<PathBuf>,
) -> anyhow::Result<PathBuf> {
    let dir = match (workspace, cwd) {
        (Some(w), _) => workspace_cwd(&client.model()?, w)?,
        (None, Some(dir)) => dir,
        (None, None) => std::env::current_dir().context("cannot read the current folder")?,
    };
    Ok(termada_review::git::repo_root(&dir)?)
}

/// Runs `cmd` on `--machine`'s checkouts, which only its daemon can reach.
fn on_machine(client: &mut Client, machine: &str, cmd: WorktreeCmd) -> anyhow::Result<()> {
    match cmd {
        WorktreeCmd::New {
            workspace: Some(workspace),
            cwd: None,
            branch,
            base: None,
            path: None,
            json,
        } => {
            let job = Job::WorktreeNew {
                workspace: workspace_id(&workspace)?,
                branch: branch.clone(),
            };
            let JobDone::Open {
                path,
                label,
                copied,
            } = client.run(job)?
            else {
                return Err(anyhow!("the daemon did not open a worktree"));
            };
            if copied > 0 && !json {
                eprintln!("{}", termada_review::git::copied_note(copied));
            }
            open(client, &path, branch.as_deref(), label, json)
        }
        WorktreeCmd::Remove { workspace, force } => {
            let job = Job::WorktreeRemove {
                workspace: workspace_id(&workspace)?,
                force,
            };
            if let JobDone::Notice(notice) = client.run(job)? {
                println!("{notice}");
            }
            Ok(())
        }
        _ => Err(anyhow!(
            "with --machine, `worktree` takes `new --workspace` with an optional \
             --branch, and `remove`; `termada --remote {machine}` does the rest"
        )),
    }
}

fn workspace_cwd(model: &Model, workspace: &str) -> anyhow::Result<PathBuf> {
    let id = workspace_id(workspace)?;
    model
        .workspaces
        .get(&id)
        .map(|w| w.cwd.clone())
        .ok_or_else(|| anyhow!("no workspace {id}; `termada workspace list` shows them"))
}

/// Makes a worktree of the repository `root` is in, with this machine's
/// settings, as the daemon does ([`termada_core::make_worktree`]).
pub(crate) fn make(
    root: &Path,
    branch: Option<&str>,
    base: Option<&str>,
    path: Option<&Path>,
) -> anyhow::Result<termada_review::git::Created> {
    let config = termada_config::current()?.config;
    termada_core::make_worktree(&config, root, branch, base, path).map_err(|e| anyhow!(e))
}

/// The checkout at folder `target`, or else on branch `target`.
pub(crate) fn find<'a>(trees: &'a [Worktree], target: &str) -> Option<&'a Worktree> {
    let folder = termada_support::fs::canonical(target).ok();
    trees
        .iter()
        .find(|t| folder.as_deref() == Some(t.path.as_path()))
        .or_else(|| trees.iter().find(|t| t.branch.as_deref() == Some(target)))
}

/// Opens `path` as a workspace named `label`, else for its branch, else
/// its folder, and returns the workspace, its tab and its pane.
pub(crate) fn open_workspace(
    client: &mut Client,
    path: &Path,
    branch: Option<&str>,
    label: Option<String>,
) -> anyhow::Result<(WorkspaceId, TabId, PaneId)> {
    let label = label.or_else(|| {
        branch.map_or_else(
            || path.file_name().map(|n| n.to_string_lossy().into_owned()),
            |b| Some(termada_review::git::branch_slug(b)),
        )
    });
    let reply = client.command(Command::WorkspaceNew {
        label,
        cwd: path.to_path_buf(),
        argv: Vec::new(),
    })?;
    match reply {
        ReplyBody::Workspace {
            workspace,
            tab,
            pane,
        } => Ok((workspace, tab, pane)),
        other => Err(anyhow!("the daemon answered with {other:?}")),
    }
}

/// Opens `path` as [`open_workspace`] does and prints it.
fn open(
    client: &mut Client,
    path: &Path,
    branch: Option<&str>,
    label: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let (workspace, tab, pane) = open_workspace(client, path, branch, label)?;
    if json {
        return print_json(&serde_json::json!({
            "workspace": workspace.to_string(),
            "tab": tab.to_string(),
            "pane": pane.to_string(),
            "path": path,
            "branch": branch,
        }));
    }
    println!("{workspace}  {}", path.display());
    Ok(())
}
