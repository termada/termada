//! `termada agent spawn`: a worker in a tab of its own, given a role and a
//! prompt, whose parent is its lead.

use termada_proto::{Lead, WorkspaceId};

use super::*;

/// What `termada agent spawn` was asked for.
#[derive(Debug)]
pub(super) struct Spawn {
    pub(super) name: String,
    pub(super) kind: String,
    pub(super) workspace: Option<String>,
    pub(super) cwd: Option<PathBuf>,
    pub(super) role: Option<String>,
    pub(super) parent: Option<String>,
    pub(super) timeout: u64,
    pub(super) prompt: Vec<String>,
}

fn role_text(role: &str) -> anyhow::Result<String> {
    if !termada_config::plain_name(role) {
        return Err(anyhow!("{role:?} is not a role name"));
    }
    let home = termada_config::config_path()
        .and_then(|c| c.parent().map(Path::to_owned))
        .ok_or_else(|| anyhow!("cannot find the config folder: set HOME or TERMADA_HOME"))?;
    let file = home.join("roles").join(format!("{role}.md"));
    std::fs::read_to_string(&file).map_err(|e| anyhow!("role {role}: {}: {e}", file.display()))
}

fn workspace_of(model: &Model, paths: &Paths, asked: Option<&str>) -> anyhow::Result<WorkspaceId> {
    if let Some(asked) = asked {
        let found = by_prefix(
            model.workspaces.values().map(|w| (w.id.to_string(), w)),
            asked,
            "workspace",
            "termada workspace list",
        )?;
        return Ok(found.id);
    }
    let own = own_pane(paths)
        .and_then(|p| model.panes.get(&p))
        .and_then(|p| model.tabs.get(&p.tab))
        .map(|t| t.workspace);
    let mut all = model.workspaces.keys().copied();
    match (own, all.next(), all.next()) {
        (Some(w), _, _) | (None, Some(w), None) => Ok(w),
        _ => Err(anyhow!("name a workspace with --workspace")),
    }
}

/// Starts the worker and gives it its prompt.
pub(super) fn spawn(
    client: &mut Client,
    paths: &Paths,
    model: &Model,
    asked: Spawn,
) -> anyhow::Result<AgentRow> {
    let parent = asked
        .parent
        .as_deref()
        .map(|p| resolve(model, p))
        .transpose()?;
    let prompt = asked.prompt.join(" ");
    let text = match asked.role.as_deref().map(role_text).transpose()? {
        Some(role) => format!("{}\n\n{prompt}", role.trim_end()),
        None => prompt,
    };
    let workspace = workspace_of(model, paths, asked.workspace.as_deref())?;
    let cwd = client.pane_folder(asked.cwd)?;
    let ReplyBody::Tab { pane, .. } = client.command(Command::TabNew {
        workspace,
        cwd,
        argv: Vec::new(),
        label: Some(asked.name.clone()),
    })?
    else {
        return Err(anyhow!("the daemon answered a new tab with something else"));
    };
    let row = start(
        client,
        pane,
        Some(asked.name),
        asked.kind,
        Vec::new(),
        asked.timeout,
    )?;
    if let Some(parent) = parent {
        super::leads::set(client, pane, Lead::Pane(parent))?;
    }
    message(
        client,
        pane,
        None,
        None,
        text,
        termada_proto::MessageMode::Auto,
        None,
    )
    .map_err(|e| anyhow!("the worker started in pane {pane}, without its prompt: {e}"))?;
    Ok(row)
}
