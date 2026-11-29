//! Where a plugin command was started from: the workspace, tab and pane,
//! with their folders and agent, as `TERMADA_PLUGIN_CONTEXT_JSON` (and
//! Herdr's `HERDR_PLUGIN_CONTEXT_JSON`) carries it.
//!
//! Adapted from Herdr's `src/app/api/plugins/context.rs`
//! (`plugin_context_for_event`; Copyright Herdr contributors, Apache-2.0;
//! see NOTICE). Changed: it reads Termada's model.

use termada_api::schema::{EventData, EventEnvelope, PluginInvocationContext};
use termada_proto::{Model, PaneId, Shown, TabId, WorkspaceId};

use crate::api::info;

/// The workspace, tab and pane a context is about.
#[derive(Debug, Clone, Copy, Default)]
struct Place {
    workspace: Option<WorkspaceId>,
    tab: Option<TabId>,
    pane: Option<PaneId>,
}

/// Fills `place` in from what it names: a pane's tab and workspace, a
/// tab's workspace and the pane shown in it.
fn completed(model: &Model, shown: &Shown, place: Place) -> Place {
    let pane = place.pane.filter(|p| model.panes.contains_key(p));
    let tab = pane
        .and_then(|p| model.panes.get(&p))
        .map(|p| p.tab)
        .or(place.tab)
        .filter(|t| model.tabs.contains_key(t));
    let workspace = tab
        .and_then(|t| model.tabs.get(&t))
        .map(|t| t.workspace)
        .or(place.workspace)
        .filter(|w| model.workspaces.contains_key(w));
    let shown_tab = tab.or_else(|| {
        let ws = model.workspaces.get(&workspace?)?;
        shown
            .tab
            .filter(|t| ws.tabs.contains(t))
            .or_else(|| ws.tabs.first().copied())
    });
    let pane = pane.or_else(|| {
        let panes = model.tabs.get(&shown_tab?)?.layout.panes();
        shown
            .pane
            .filter(|p| panes.contains(p))
            .or_else(|| panes.first().copied())
    });
    Place {
        workspace,
        tab: shown_tab,
        pane,
    }
}

/// The context of `place`, completed from the model; ids of records that
/// are gone are kept as given.
fn of_place(
    model: &Model,
    shown: &Shown,
    given: Place,
    correlation_id: &str,
) -> PluginInvocationContext {
    let place = completed(model, shown, given);
    let workspace = place.workspace.and_then(|w| model.workspaces.get(&w));
    let tab = place.tab.and_then(|t| info::tab(model, shown, t));
    let pane = place.pane.and_then(|p| info::pane(model, shown, p));
    let id = |completed: Option<String>, given: Option<String>| completed.or(given);
    PluginInvocationContext {
        workspace_id: id(
            workspace.map(|w| w.id.to_string()),
            given.workspace.map(|w| w.to_string()),
        ),
        workspace_label: workspace.map(|w| w.label.clone()),
        workspace_cwd: workspace.map(|w| w.cwd.display().to_string()),
        worktree: None,
        tab_id: id(
            tab.as_ref().map(|t| t.tab_id.clone()),
            given.tab.map(|t| t.to_string()),
        ),
        tab_label: tab.map(|t| t.label),
        focused_pane_id: id(
            pane.as_ref().map(|p| p.pane_id.clone()),
            given.pane.map(|p| p.to_string()),
        ),
        focused_pane_cwd: pane.as_ref().and_then(|p| p.cwd.clone()),
        focused_pane_agent: pane.as_ref().and_then(|p| p.agent.clone()),
        focused_pane_status: pane.map(|p| p.agent_status),
        selected_text: None,
        invocation_source: None,
        correlation_id: Some(correlation_id.to_owned()),
        clicked_url: None,
        link_handler_id: None,
    }
}

/// The context of what the window shows, or of `pane` when one is named.
pub(crate) fn current(
    model: &Model,
    shown: &Shown,
    pane: Option<PaneId>,
    correlation_id: &str,
) -> PluginInvocationContext {
    let place = match pane {
        Some(pane) => Place {
            pane: Some(pane),
            ..Place::default()
        },
        None => Place {
            workspace: shown.workspace,
            tab: shown.tab,
            pane: shown.pane,
        },
    };
    of_place(model, shown, place, correlation_id)
}

/// The context a caller gave, with what it left out filled in from the
/// pane it names, or else from what the window shows.
pub(crate) fn merged(
    model: &Model,
    shown: &Shown,
    given: Option<PluginInvocationContext>,
    correlation_id: &str,
) -> PluginInvocationContext {
    let Some(given) = given else {
        return current(model, shown, None, correlation_id);
    };
    let pane = given
        .focused_pane_id
        .as_deref()
        .and_then(|p| find(model.panes.keys(), p));
    let base = current(model, shown, pane, correlation_id);
    PluginInvocationContext {
        workspace_id: given.workspace_id.or(base.workspace_id),
        workspace_label: given.workspace_label.or(base.workspace_label),
        workspace_cwd: given.workspace_cwd.or(base.workspace_cwd),
        worktree: given.worktree.or(base.worktree),
        tab_id: given.tab_id.or(base.tab_id),
        tab_label: given.tab_label.or(base.tab_label),
        focused_pane_id: given.focused_pane_id.or(base.focused_pane_id),
        focused_pane_cwd: given.focused_pane_cwd.or(base.focused_pane_cwd),
        focused_pane_agent: given.focused_pane_agent.or(base.focused_pane_agent),
        focused_pane_status: given.focused_pane_status.or(base.focused_pane_status),
        selected_text: given.selected_text,
        invocation_source: given.invocation_source,
        correlation_id: given.correlation_id.or(base.correlation_id),
        clicked_url: given.clicked_url,
        link_handler_id: given.link_handler_id,
    }
}

/// The context of the workspace, tab or pane `event` is about.
pub(crate) fn of_event(
    model: &Model,
    shown: &Shown,
    event: &EventEnvelope,
    correlation_id: &str,
) -> PluginInvocationContext {
    let (workspace, tab, pane) = subject(&event.data);
    let place = Place {
        workspace: workspace.and_then(|w| find(model.workspaces.keys(), w)),
        tab: tab.and_then(|t| find(model.tabs.keys(), t)),
        pane: pane.and_then(|p| find(model.panes.keys(), p)),
    };
    let mut context = of_place(model, shown, place, correlation_id);
    // A closed record is no longer in the model; its id still says which.
    context.workspace_id = context.workspace_id.or(workspace.map(str::to_owned));
    context.tab_id = context.tab_id.or(tab.map(str::to_owned));
    context.focused_pane_id = context.focused_pane_id.or(pane.map(str::to_owned));
    context
}

/// The record of `ids` whose id reads `text`.
fn find<'m, T: ToString + Copy + 'm>(ids: impl Iterator<Item = &'m T>, text: &str) -> Option<T> {
    ids.copied().find(|id| id.to_string() == text)
}

/// The workspace, tab and pane ids an event names.
fn subject(data: &EventData) -> (Option<&str>, Option<&str>, Option<&str>) {
    match data {
        EventData::WorkspaceCreated { workspace }
        | EventData::WorkspaceUpdated { workspace }
        | EventData::WorkspaceMetadataUpdated { workspace }
        | EventData::WorktreeCreated { workspace, .. }
        | EventData::WorktreeOpened { workspace, .. } => {
            (Some(&workspace.workspace_id), None, None)
        }
        EventData::WorkspaceClosed { workspace_id, .. }
        | EventData::WorkspaceRenamed { workspace_id, .. }
        | EventData::WorkspaceMoved { workspace_id, .. }
        | EventData::WorkspaceFocused { workspace_id }
        | EventData::WorktreeRemoved { workspace_id, .. } => (Some(workspace_id), None, None),
        EventData::WorkspaceReordered { workspace_ids, .. } => {
            (workspace_ids.first().map(String::as_str), None, None)
        }
        EventData::TabCreated { tab } => (Some(&tab.workspace_id), Some(&tab.tab_id), None),
        EventData::TabClosed {
            tab_id,
            workspace_id,
        }
        | EventData::TabRenamed {
            tab_id,
            workspace_id,
            ..
        }
        | EventData::TabMoved {
            tab_id,
            workspace_id,
            ..
        }
        | EventData::TabFocused {
            tab_id,
            workspace_id,
        } => (Some(workspace_id), Some(tab_id), None),
        EventData::MachineConnected { .. } | EventData::MachineLost { .. } => (None, None, None),
        EventData::LayoutUpdated { layout } => {
            (Some(&layout.workspace_id), Some(&layout.tab_id), None)
        }
        EventData::PaneCreated { pane } | EventData::PaneUpdated { pane } => (
            Some(&pane.workspace_id),
            Some(&pane.tab_id),
            Some(&pane.pane_id),
        ),
        EventData::PaneMoved { pane, .. } => (
            Some(&pane.workspace_id),
            Some(&pane.tab_id),
            Some(&pane.pane_id),
        ),
        EventData::PaneClosed {
            pane_id,
            workspace_id,
        }
        | EventData::PaneFocused {
            pane_id,
            workspace_id,
        }
        | EventData::PaneOutputChanged {
            pane_id,
            workspace_id,
            ..
        }
        | EventData::PaneExited {
            pane_id,
            workspace_id,
        }
        | EventData::PaneAgentDetected {
            pane_id,
            workspace_id,
            ..
        }
        | EventData::PaneAgentStatusChanged {
            pane_id,
            workspace_id,
            ..
        }
        | EventData::TurnFinished {
            pane_id,
            workspace_id,
            ..
        }
        | EventData::RequestAsked {
            pane_id,
            workspace_id,
            ..
        }
        | EventData::RequestAnswered {
            pane_id,
            workspace_id,
            ..
        }
        | EventData::CommentAdded {
            pane_id,
            workspace_id,
            ..
        }
        | EventData::CommentUpdated {
            pane_id,
            workspace_id,
            ..
        }
        | EventData::CommentDeleted {
            pane_id,
            workspace_id,
            ..
        } => (Some(workspace_id), None, Some(pane_id)),
    }
}
