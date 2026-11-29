//! The API's `worktree.*` methods: git worktrees opened as workspaces, as
//! `termada worktree` opens them.

use std::path::{Path, PathBuf};

use termada_api::schema::{
    ResponseResult, WorktreeCreateParams, WorktreeInfo, WorktreeListParams, WorktreeOpenParams,
    WorktreeRemoveParams, WorktreeSourceInfo,
};
use termada_proto::{Command, Model, PaneId, Steer, TabId, WorkspaceId};
use termada_review::git::Worktree;

use super::{Fail, info};
use crate::client::Client;
use crate::worktree;

/// The folder a workspace or folder names, as the repository to work in.
fn folder(model: &Model, workspace: Option<&str>, cwd: Option<&str>) -> Result<PathBuf, Fail> {
    match (workspace, cwd) {
        (Some(w), _) => {
            let id = super::methods::find_workspace(model, w)?;
            cwd_of(model, id)
        }
        (None, Some(cwd)) => absolute(cwd),
        (None, None) => Err(Fail::new("invalid_params", "give workspace_id or cwd")),
    }
}

fn cwd_of(model: &Model, id: WorkspaceId) -> Result<PathBuf, Fail> {
    model
        .workspaces
        .get(&id)
        .map(|w| w.cwd.clone())
        .ok_or_else(|| Fail::new("workspace_not_found", format!("no workspace {id}")))
}

/// A workspace's first tab and that tab's first pane.
fn first(model: &Model, id: WorkspaceId) -> Result<(TabId, PaneId), Fail> {
    let tab = model
        .workspaces
        .get(&id)
        .and_then(|w| w.tabs.first().copied())
        .ok_or_else(|| Fail::new("workspace_not_found", format!("workspace {id} closed")))?;
    let pane = model
        .tabs
        .get(&tab)
        .and_then(|t| t.layout.panes().first().copied())
        .ok_or_else(|| Fail::new("tab_not_found", format!("tab {tab} closed")))?;
    Ok((tab, pane))
}

fn absolute(path: &str) -> Result<PathBuf, Fail> {
    let path = PathBuf::from(path);
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(Fail::new(
            "invalid_params",
            format!("{} is not an absolute path", path.display()),
        ))
    }
}

fn root(dir: &Path) -> Result<PathBuf, Fail> {
    termada_review::git::repo_root(dir).map_err(|e| Fail::new("worktree_list_failed", e))
}

fn list(root: &Path) -> Result<Vec<Worktree>, Fail> {
    termada_review::git::list(root).map_err(|e| Fail::new("worktree_list_failed", e))
}

/// The open workspace whose folder is `path`.
fn open_in(model: &Model, path: &Path) -> Option<WorkspaceId> {
    model
        .workspace_order
        .iter()
        .find(|w| model.workspaces.get(w).is_some_and(|ws| ws.cwd == path))
        .copied()
}

fn record(model: &Model, tree: &Worktree, linked: bool) -> WorktreeInfo {
    WorktreeInfo {
        path: tree.path.display().to_string(),
        label: tree.branch.as_deref().map_or_else(
            || {
                tree.path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            },
            termada_review::git::branch_slug,
        ),
        branch: tree.branch.clone(),
        is_bare: false,
        is_detached: tree.detached,
        is_prunable: tree.prunable,
        is_linked_worktree: linked,
        open_workspace_id: open_in(model, &tree.path).map(|w| w.to_string()),
    }
}

fn source(root: &Path, from: &Path, workspace: Option<WorkspaceId>) -> WorktreeSourceInfo {
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    WorktreeSourceInfo {
        repo_key: root.display().to_string(),
        repo_name: name,
        repo_root: root.display().to_string(),
        source_checkout_path: from.display().to_string(),
        source_workspace_id: workspace.map(|w| w.to_string()),
    }
}

pub(super) fn list_method(
    client: &mut Client,
    p: WorktreeListParams,
) -> Result<ResponseResult, Fail> {
    let model = super::methods::client_model(client)?;
    let from = folder(&model, p.workspace_id.as_deref(), p.cwd.as_deref())?;
    let root = root(&from)?;
    let trees = list(&root)?;
    Ok(ResponseResult::WorktreeList {
        source: source(&root, &from, open_in(&model, &from)),
        worktrees: trees
            .iter()
            .enumerate()
            .map(|(i, t)| record(&model, t, i > 0))
            .collect(),
    })
}

/// Opens `tree` as a workspace, and focuses it when asked.
fn open(
    client: &mut Client,
    tree: &Worktree,
    label: Option<String>,
    focus: bool,
) -> Result<WorkspaceId, Fail> {
    let (workspace, _, _) =
        worktree::open_workspace(client, &tree.path, tree.branch.as_deref(), label)
            .map_err(|e| Fail::new("worktree_open_failed", e))?;
    if focus {
        super::methods::focus(client, Steer::FocusWorkspace(workspace));
    }
    Ok(workspace)
}

pub(super) fn create(client: &mut Client, p: WorktreeCreateParams) -> Result<ResponseResult, Fail> {
    let model = super::methods::client_model(client)?;
    let from = folder(&model, p.workspace_id.as_deref(), p.cwd.as_deref())?;
    let root = root(&from)?;
    let path = p.path.as_deref().map(absolute).transpose()?;
    let made = worktree::make(
        &root,
        p.branch.as_deref(),
        p.base.as_deref(),
        path.as_deref(),
    )
    .map_err(|e| Fail::new("worktree_create_failed", e))?;
    let tree = list(&root)?
        .into_iter()
        .find(|t| t.path == made.path)
        .ok_or_else(|| {
            Fail::new(
                "worktree_create_failed",
                "git does not list the new checkout",
            )
        })?;
    let workspace = open(client, &tree, p.label, p.focus)?;
    let (model, shown) = super::methods::look(client)?;
    let ws = super::methods::gone(info::workspace(&model, &shown, workspace), "workspace")?;
    let (tab, pane) = first(&model, workspace)?;
    Ok(ResponseResult::WorktreeCreated {
        tab: super::methods::gone(info::tab(&model, &shown, tab), "tab")?,
        root_pane: super::methods::gone(info::pane(&model, &shown, pane), "pane")?,
        worktree: record(&model, &tree, true),
        workspace: ws,
    })
}

pub(super) fn open_method(
    client: &mut Client,
    p: WorktreeOpenParams,
) -> Result<ResponseResult, Fail> {
    let model = super::methods::client_model(client)?;
    let from = folder(&model, p.workspace_id.as_deref(), p.cwd.as_deref())?;
    let root = root(&from)?;
    let trees = list(&root)?;
    let target = match (&p.path, &p.branch) {
        (Some(path), _) => path.clone(),
        (None, Some(branch)) => branch.clone(),
        (None, None) => return Err(Fail::new("invalid_params", "give path or branch")),
    };
    let (index, tree) = trees
        .iter()
        .enumerate()
        .find(|(_, t)| worktree::find(std::slice::from_ref(t), &target).is_some())
        .ok_or_else(|| Fail::new("worktree_not_found", format!("no checkout {target:?}")))?;
    let already = open_in(&model, &tree.path);
    let workspace = match already {
        Some(w) => {
            if p.focus {
                super::methods::focus(client, Steer::FocusWorkspace(w));
            }
            w
        }
        None => open(client, tree, p.label, p.focus)?,
    };
    let (model, shown) = super::methods::look(client)?;
    let (tab, pane) = first(&model, workspace)?;
    Ok(ResponseResult::WorktreeOpened {
        workspace: super::methods::gone(info::workspace(&model, &shown, workspace), "workspace")?,
        tab: super::methods::gone(info::tab(&model, &shown, tab), "tab")?,
        root_pane: super::methods::gone(info::pane(&model, &shown, pane), "pane")?,
        worktree: record(&model, tree, index > 0),
        already_open: already.is_some(),
    })
}

pub(super) fn remove(client: &mut Client, p: WorktreeRemoveParams) -> Result<ResponseResult, Fail> {
    let model = super::methods::client_model(client)?;
    let id = super::methods::find_workspace(&model, &p.workspace_id)?;
    let cwd = cwd_of(&model, id)?;
    // Checked before closing, so a refusal leaves the workspace open.
    let removal = termada_review::git::check_removable(&cwd, p.force)
        .map_err(|e| Fail::new("worktree_remove_failed", e))?;
    client
        .command(Command::WorkspaceClose { id })
        .map_err(|e| Fail::new("worktree_remove_failed", e))?;
    termada_review::git::remove(&removal.main, &removal.top, p.force)
        .map_err(|e| Fail::new("worktree_remove_failed", e))?;
    Ok(ResponseResult::WorktreeRemoved {
        workspace_id: id.to_string(),
        path: removal.top.display().to_string(),
        forced: p.force,
    })
}
