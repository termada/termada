//! The API's records of workspaces, tabs, panes and agents, built from the
//! daemon's model and what the window shows.

use std::collections::HashMap;

use termada_api::schema::{
    AgentInfo, AgentSessionInfo, AgentSessionRefKind, AgentStatus, PaneInfo, PaneProcessInfo,
    PaneProcessInfoProcess, SessionSnapshot, TabInfo, WorkspaceInfo,
};
use termada_proto::{Model, PaneId, PaneStatus, Shown, TabId, Tokens, WorkspaceId, now_ms};

use crate::agent::{self, Status};

/// The API's word for an agent's status.
pub(crate) fn agent_status(status: Status) -> AgentStatus {
    match status {
        Status::Idle => AgentStatus::Idle,
        Status::Working => AgentStatus::Working,
        Status::Blocked => AgentStatus::Blocked,
        // A failed turn ended: it waits to be looked at, as a finished one.
        Status::Done | Status::Failed => AgentStatus::Done,
        Status::Unknown => AgentStatus::Unknown,
    }
}

/// The status of `pane`'s agent, or unknown when it runs none.
fn pane_status(model: &Model, pane: PaneId) -> AgentStatus {
    model
        .session_in(pane)
        .filter(|s| s.agent.is_some())
        .map_or(AgentStatus::Unknown, |s| agent_status(agent::status(s)))
}

/// The most pressing status of `panes`: blocked, then working, done, idle.
fn rolled_up(model: &Model, panes: impl IntoIterator<Item = PaneId>) -> AgentStatus {
    let rank = |s: AgentStatus| match s {
        AgentStatus::Blocked => 4,
        AgentStatus::Working => 3,
        AgentStatus::Done => 2,
        AgentStatus::Idle => 1,
        AgentStatus::Unknown => 0,
    };
    panes
        .into_iter()
        .map(|p| pane_status(model, p))
        .max_by_key(|s| rank(*s))
        .unwrap_or(AgentStatus::Unknown)
}

fn tab_panes(model: &Model, tab: TabId) -> Vec<PaneId> {
    model
        .tabs
        .get(&tab)
        .map(|t| t.layout.panes())
        .unwrap_or_default()
}

/// The tokens in `kept` that have not expired, by name.
fn live_tokens(kept: &Tokens) -> HashMap<String, String> {
    let now = now_ms();
    kept.keys()
        .filter_map(|name| {
            termada_proto::token_value(kept, name, now).map(|v| (name.clone(), v.to_owned()))
        })
        .collect()
}

/// The tokens reported for the session in `pane`.
fn pane_tokens(model: &Model, pane: PaneId) -> HashMap<String, String> {
    model
        .session_in(pane)
        .map(|s| live_tokens(&s.tokens))
        .unwrap_or_default()
}

/// `workspace` as the API shows it, or `None` when it is gone.
pub(crate) fn workspace(model: &Model, shown: &Shown, id: WorkspaceId) -> Option<WorkspaceInfo> {
    let ws = model.workspaces.get(&id)?;
    let number = model.workspace_order.iter().position(|w| *w == id)? + 1;
    let panes: Vec<PaneId> = ws.tabs.iter().flat_map(|t| tab_panes(model, *t)).collect();
    let active = shown
        .tab
        .filter(|t| ws.tabs.contains(t))
        .or_else(|| ws.tabs.first().copied());
    Some(WorkspaceInfo {
        workspace_id: id.to_string(),
        number,
        label: ws.label.clone(),
        focused: shown.workspace == Some(id),
        pane_count: panes.len(),
        tab_count: ws.tabs.len(),
        active_tab_id: active.map(|t| t.to_string()).unwrap_or_default(),
        agent_status: rolled_up(model, panes),
        tokens: live_tokens(&ws.tokens),
        worktree: None,
    })
}

/// `tab` as the API shows it, or `None` when it is gone.
pub(crate) fn tab(model: &Model, shown: &Shown, id: TabId) -> Option<TabInfo> {
    let tab = model.tabs.get(&id)?;
    let ws = model.workspaces.get(&tab.workspace)?;
    let panes = tab.layout.panes();
    Some(TabInfo {
        tab_id: id.to_string(),
        workspace_id: tab.workspace.to_string(),
        number: ws.tabs.iter().position(|t| *t == id)? + 1,
        label: tab.label.clone().unwrap_or_else(|| {
            panes
                .first()
                .and_then(|p| model.panes.get(p))
                .and_then(|p| p.label.clone())
                .unwrap_or_else(|| {
                    (ws.tabs.iter().position(|t| *t == id).unwrap_or(0) + 1).to_string()
                })
        }),
        focused: shown.tab == Some(id),
        pane_count: panes.len(),
        agent_status: rolled_up(model, panes),
    })
}

/// `pane` as the API shows it, or `None` when it is gone.
pub(crate) fn pane(model: &Model, shown: &Shown, id: PaneId) -> Option<PaneInfo> {
    let p = model.panes.get(&id)?;
    let session = model.sessions.get(&p.session);
    let agent = session.and_then(|s| s.agent.clone());
    Some(PaneInfo {
        pane_id: id.to_string(),
        terminal_id: id.to_string(),
        workspace_id: model.workspace_of(id)?.to_string(),
        tab_id: p.tab.to_string(),
        focused: shown.pane == Some(id),
        cwd: Some(p.cwd.display().to_string()),
        foreground_cwd: None,
        restore_error: None,
        label: p.label.clone(),
        title: session.and_then(|s| s.title.clone()),
        terminal_title: None,
        terminal_title_stripped: None,
        display_agent: None,
        agent_status: pane_status(model, id),
        state_labels: HashMap::new(),
        tokens: pane_tokens(model, id),
        agent_session: session.and_then(|s| {
            Some(AgentSessionInfo {
                source: s.report_source.clone().unwrap_or_default(),
                agent: s.agent.clone()?,
                kind: AgentSessionRefKind::Id,
                value: s.agent_session_id.clone()?,
            })
        }),
        agent,
        scroll: None,
        revision: 0,
    })
}

/// The agent in `pane`, or `None` when it runs none.
pub(crate) fn agent(model: &Model, shown: &Shown, id: PaneId) -> Option<AgentInfo> {
    let row = agent::row(model, id)?;
    let pane = pane(model, shown, id)?;
    let session = model.session_in(id)?;
    Some(AgentInfo {
        terminal_id: pane.terminal_id,
        name: row.name,
        agent: Some(row.agent),
        title: row.title,
        terminal_title: None,
        terminal_title_stripped: None,
        display_agent: None,
        agent_status: agent_status(row.status),
        screen_detection_skipped: false,
        state_labels: HashMap::new(),
        tokens: pane.tokens,
        agent_session: pane.agent_session,
        workspace_id: pane.workspace_id,
        tab_id: pane.tab_id,
        pane_id: pane.pane_id,
        focused: pane.focused,
        launch_pending: false,
        interactive_ready: matches!(row.status, Status::Idle | Status::Done),
        state_change_seq: u64::try_from(session.last_change_ms).unwrap_or_default(),
        completion_seq: session
            .last_finished_ms
            .and_then(|ms| u64::try_from(ms).ok()),
        cwd: Some(row.cwd.display().to_string()),
        foreground_cwd: None,
        revision: 0,
    })
}

/// Every workspace, tab, pane and agent, in order.
pub(crate) fn snapshot(model: &Model, shown: &Shown) -> SessionSnapshot {
    let workspaces = model
        .workspace_order
        .iter()
        .filter_map(|w| workspace(model, shown, *w))
        .collect();
    let tabs = model
        .workspace_order
        .iter()
        .filter_map(|w| model.workspaces.get(w))
        .flat_map(|ws| ws.tabs.iter())
        .filter_map(|t| tab(model, shown, *t))
        .collect();
    let order = crate::script::pane_order(model);
    SessionSnapshot {
        version: termada_proto::VERSION.to_owned(),
        protocol: termada_api::schema::PROTOCOL_VERSION,
        focused_workspace_id: shown.workspace.map(|w| w.to_string()),
        focused_tab_id: shown.tab.map(|t| t.to_string()),
        focused_pane_id: shown.pane.map(|p| p.to_string()),
        workspaces,
        tabs,
        panes: order
            .iter()
            .filter_map(|p| pane(model, shown, *p))
            .collect(),
        layouts: Vec::new(),
        agents: order
            .iter()
            .filter_map(|p| agent(model, shown, *p))
            .collect(),
    }
}

/// The program a pane runs and the job in front on its terminal.
pub(crate) fn process(model: &Model, id: PaneId) -> Option<PaneProcessInfo> {
    let shell_pid = match model.panes.get(&id)?.status {
        PaneStatus::Running { child_pid } => Some(child_pid),
        _ => None,
    };
    let job = shell_pid.and_then(|shell| {
        termada_agents::foreground_job(shell, termada_agents::foreground_group(shell)?)
    });
    Some(PaneProcessInfo {
        pane_id: id.to_string(),
        shell_pid,
        foreground_process_group_id: job.as_ref().map(|j| j.process_group_id),
        tty: None,
        foreground_processes: job
            .map(|j| j.processes)
            .unwrap_or_default()
            .into_iter()
            .map(|p| PaneProcessInfoProcess {
                cmdline: p.cmdline(),
                cwd: termada_agents::cwd(p.pid).map(|c| c.display().to_string()),
                pid: p.pid,
                name: p.name,
                argv0: p.argv0,
                argv: p.argv,
            })
            .collect(),
    })
}
