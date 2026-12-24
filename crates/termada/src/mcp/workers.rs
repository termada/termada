//! Starts worker agents and reaches other machines.

use super::*;

/// How long the tools wait for paired machines to answer.
pub(super) const FAR_WAIT: Duration = Duration::from_secs(5);

/// A paired machine's daemon, reached, and what it holds.
pub(super) struct Far {
    pub(super) machine: String,
    pub(super) client: Client,
    pub(super) model: Model,
}

/// The paired machines that answer within [`FAR_WAIT`], reached at once,
/// and why each other one did not.
pub(super) fn paired(paths: &Paths) -> (Vec<Far>, Vec<String>) {
    let names: Vec<String> = crate::machine::targets(paths)
        .unwrap_or_default()
        .into_iter()
        .map(|m| m.name)
        .collect();
    let (tx, answers) = mpsc::channel();
    for name in names.iter().cloned() {
        let (tx, paths) = (tx.clone(), paths.clone());
        std::thread::spawn(move || {
            let far = Client::to_machine(&paths, &name).and_then(|mut client| {
                let model = client.model()?;
                Ok(Far {
                    machine: name.clone(),
                    client,
                    model,
                })
            });
            let _ = tx.send((name, far));
        });
    }
    drop(tx);
    let deadline = Instant::now() + FAR_WAIT;
    let mut reached = Vec::new();
    let mut failed = Vec::new();
    let mut answered = Vec::new();
    while let Ok((name, far)) =
        answers.recv_timeout(deadline.saturating_duration_since(Instant::now()))
    {
        match far {
            Ok(far) => reached.push(far),
            Err(e) => failed.push(format!("{name} ({e:#})")),
        }
        answered.push(name);
    }
    failed.extend(
        names
            .iter()
            .filter(|n| !answered.contains(n))
            .map(|n| format!("{n} (no answer in {} seconds)", FAR_WAIT.as_secs())),
    );
    reached.sort_by(|a, b| a.machine.cmp(&b.machine));
    (reached, failed)
}

/// The one paired machine with an agent named `target`.
pub(super) fn elsewhere(paths: &Paths, target: &str) -> anyhow::Result<Far> {
    let (reached, failed) = paired(paths);
    let mut found = Vec::new();
    for far in reached {
        let named = agent::matching_pane(&far.model, target)
            .map_err(|e| anyhow!("on {}: {e}", far.machine))?;
        if named.is_some_and(|pane| agent::row(&far.model, pane).is_some()) {
            found.push(far);
        }
    }
    if found.len() > 1 {
        let machines: Vec<&str> = found.iter().map(|f| f.machine.as_str()).collect();
        return Err(anyhow!(
            "{target} names an agent on {}; pass machine to pick one",
            machines.join(" and ")
        ));
    }
    found.pop().ok_or_else(|| {
        let unanswered = if failed.is_empty() {
            String::new()
        } else {
            format!(" Not reached: {}.", failed.join("; "))
        };
        anyhow!("no agent named {target} here or on a paired machine; list_agents shows them.{unanswered}")
    })
}

/// How long `run_command` lets a command print before showing its output.
pub(super) const FIRST_OUTPUT: std::time::Duration = std::time::Duration::from_secs(2);

/// The folder a worker works in: `folder`, from the caller's when it is
/// relative, else the caller's own.
pub(super) fn folder_for(
    model: &Model,
    mine: Option<PaneId>,
    folder: Option<PathBuf>,
    machine: &Option<String>,
) -> anyhow::Result<PathBuf> {
    let caller = mine.and_then(|p| model.panes.get(&p));
    match (folder, caller) {
        (Some(f), _) if machine.is_some() && !f.is_absolute() => {
            Err(anyhow!("give an absolute folder on another machine"))
        }
        (Some(f), Some(c)) if f.is_relative() => Ok(c.cwd.join(f)),
        (Some(f), _) => Ok(f),
        (None, Some(c)) => Ok(c.cwd.clone()),
        (None, None) => Err(anyhow!("say which folder it works in")),
    }
}

/// A worktree made for a worker.
pub(super) struct NewTree {
    /// Its folder.
    pub(super) path: PathBuf,
    /// Its project's name.
    pub(super) label: String,
    /// Its branch, when the machine says it.
    pub(super) branch: Option<String>,
    /// How many local files it got from the main checkout.
    pub(super) copied: usize,
}

/// Makes a worktree on `branch` (default: a made-up one) of the
/// repository `folder` is in. Here it is made as `termada worktree new`
/// makes one; another machine makes it for one of its projects in that
/// repository, with its own settings.
pub(super) fn new_worktree(
    client: &mut Client,
    model: &Model,
    folder: &std::path::Path,
    machine: &Option<String>,
    branch: Option<String>,
) -> anyhow::Result<NewTree> {
    let Some(machine) = machine else {
        let made = crate::worktree::make(folder, branch.as_deref(), None, None)?;
        return Ok(NewTree {
            label: termada_review::git::branch_slug(&made.branch),
            path: made.path,
            branch: Some(made.branch),
            copied: made.copied,
        });
    };
    // The project nearest the folder, which is in the same repository.
    let workspace = model
        .workspaces
        .values()
        .filter(|w| folder.starts_with(&w.cwd))
        .max_by_key(|w| w.cwd.components().count())
        .ok_or_else(|| {
            anyhow!(
                "{} is in no project on {machine}; open it as a project there first",
                folder.display()
            )
        })?;
    match client.run(termada_proto::Job::WorktreeNew {
        workspace: workspace.id,
        branch: branch.clone(),
    })? {
        termada_proto::JobDone::Open {
            path,
            label,
            copied,
        } => Ok(NewTree {
            label: label.unwrap_or_else(|| {
                path.file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
            }),
            path,
            branch,
            copied,
        }),
        other => Err(anyhow!("{machine} answered with {other:?}")),
    }
}

/// Opens a pane for an agent, at a shell, and returns it. For a worker
/// (`!detached`): below the last pane workers opened on this machine, else
/// beside the caller, else in a new tab of the workspace whose folder is
/// `folder`, else in a new workspace there. For a standalone agent
/// (`detached`): in a new tab of the workspace for `folder` (or the caller's
/// workspace when in the same folder), else a new workspace there.
pub(super) fn open_pane(
    client: &mut Client,
    model: &Model,
    mine: Option<PaneId>,
    folder: Option<PathBuf>,
    machine: &Option<String>,
    workers: &mut Workers,
    detached: bool,
) -> anyhow::Result<PaneId> {
    let caller = mine.and_then(|p| model.panes.get(&p));
    let folder = folder_for(model, mine, folder, machine)?;
    let last = (!detached)
        .then(|| workers.get(machine).copied())
        .flatten()
        .filter(|p| {
            model
                .panes
                .get(p)
                .is_some_and(|p| matches!(p.status, PaneStatus::Running { .. }))
        });
    let split = |pane, direction| Command::PaneSplit {
        pane,
        direction,
        cwd: Some(folder.clone()),
        argv: Vec::new(),
        temporary: false,
    };
    let standalone_workspace = || {
        model
            .workspaces
            .values()
            .find(|w| w.cwd == folder)
            .map(|w| w.id)
            .or_else(|| {
                caller
                    .filter(|c| c.cwd == folder)
                    .and_then(|c| model.workspace_of(c.id))
            })
    };
    let command = match (detached, last, caller) {
        (false, Some(last), _) => split(last, SplitDirection::Stacked),
        (false, None, Some(c)) => split(c.id, SplitDirection::SideBySide),
        _ => match standalone_workspace() {
            Some(workspace) => Command::TabNew {
                workspace,
                cwd: Some(folder.clone()),
                argv: Vec::new(),
                label: None,
            },
            None => Command::WorkspaceNew {
                label: None,
                cwd: folder.clone(),
                argv: Vec::new(),
            },
        },
    };
    let pane = match client.command(command)? {
        ReplyBody::Pane { pane }
        | ReplyBody::Tab { pane, .. }
        | ReplyBody::Workspace { pane, .. } => pane,
        other => return Err(anyhow!("the daemon answered with {other:?}")),
    };
    if !detached {
        workers.insert(machine.clone(), pane);
    }
    Ok(pane)
}

/// Options for opening a command pane via MCP `run_command`.
pub(super) struct CommandPaneSpec<'a> {
    pub(super) mine: Option<PaneId>,
    pub(super) folder: Option<PathBuf>,
    pub(super) machine: &'a Option<String>,
    pub(super) argv: Vec<String>,
    pub(super) temporary: bool,
    pub(super) background: bool,
    pub(super) label: Option<String>,
}

/// Opens a pane for `run_command`. When `background` is true, opens in a
/// background `"commands"` tab in the workspace instead of splitting the
/// user's active tab; when `temporary` is true on a split, the daemon closes
/// the pane automatically as soon as its command exits.
pub(super) fn open_command_pane(
    client: &mut Client,
    model: &Model,
    spec: CommandPaneSpec<'_>,
) -> anyhow::Result<PaneId> {
    let CommandPaneSpec {
        mine,
        folder,
        machine,
        argv,
        temporary,
        background,
        label,
    } = spec;
    let caller = mine.and_then(|p| model.panes.get(&p));
    let folder = folder_for(model, mine, folder, machine)?;
    let workspace_id = caller.and_then(|c| model.workspace_of(c.id)).or_else(|| {
        model
            .workspaces
            .values()
            .find(|w| folder.starts_with(&w.cwd))
            .map(|w| w.id)
    });
    let command = if background {
        let existing_bg_pane = workspace_id.and_then(|ws| {
            model
                .tabs
                .values()
                .filter(|t| t.workspace == ws && t.label.as_deref() == Some("commands"))
                .find_map(|t| {
                    model
                        .panes
                        .values()
                        .find(|p| p.tab == t.id && matches!(p.status, PaneStatus::Running { .. }))
                        .map(|p| p.id)
                })
        });
        match (existing_bg_pane, workspace_id) {
            (Some(bg_pane), _) => Command::PaneSplit {
                pane: bg_pane,
                direction: SplitDirection::Stacked,
                cwd: Some(folder),
                argv,
                temporary,
            },
            (None, Some(ws)) => Command::TabNew {
                workspace: ws,
                cwd: Some(folder),
                argv,
                label: Some(label.unwrap_or_else(|| "commands".into())),
            },
            (None, None) => Command::WorkspaceNew {
                label,
                cwd: folder,
                argv,
            },
        }
    } else {
        match (caller, workspace_id) {
            (Some(c), _) => Command::PaneSplit {
                pane: c.id,
                direction: SplitDirection::SideBySide,
                cwd: Some(folder),
                argv,
                temporary,
            },
            (None, Some(ws)) => Command::TabNew {
                workspace: ws,
                cwd: Some(folder),
                argv,
                label,
            },
            (None, None) => Command::WorkspaceNew {
                label,
                cwd: folder,
                argv,
            },
        }
    };
    let pane = match client.command(command)? {
        ReplyBody::Pane { pane }
        | ReplyBody::Tab { pane, .. }
        | ReplyBody::Workspace { pane, .. } => pane,
        other => return Err(anyhow!("the daemon answered with {other:?}")),
    };
    Ok(pane)
}

/// Shell argv that runs `command` and exits as soon as it finishes.
pub(super) fn command_argv(command: &str) -> Vec<String> {
    #[cfg(windows)]
    {
        vec!["cmd".into(), "/C".into(), command.to_owned()]
    }
    #[cfg(not(windows))]
    {
        vec!["sh".into(), "-lc".into(), command.to_owned()]
    }
}

/// Reads `pane` until a line of output, not the command line typed,
/// holds `wanted`, and returns it; fails after `seconds` or when the pane
/// exits.
pub(super) fn output_line(
    client: &mut Client,
    pane: PaneId,
    command: &str,
    wanted: &str,
    seconds: u64,
) -> anyhow::Result<String> {
    let start = std::time::Instant::now();
    loop {
        let exited = client
            .model()?
            .panes
            .get(&pane)
            .is_none_or(|p| matches!(p.status, PaneStatus::Exited { .. }));
        let text = script::pane_text(client, pane, Some(SCREEN_LINES_MAX))?;
        if let Some(line) = text
            .lines()
            .find(|line| line.contains(wanted) && !line.contains(command))
        {
            return Ok(line.trim_end().to_owned());
        }
        if exited {
            return Err(anyhow!("the command ended without printing {wanted:?}"));
        }
        if start.elapsed().as_secs() >= seconds {
            return Err(anyhow!(
                "no line held {wanted:?} after {seconds} s; it still runs in pane {pane}"
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}
