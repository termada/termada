//! Workspaces, tabs and the split layout: creating, moving, importing
//! and closing them.

use std::path::Path;

use crate::store::Decision;
use termada_proto::{
    CommandError, Event, ExitReason, ImportLayout, ImportPane, ImportTab, Layout, Model,
    MoveTarget, Pane, PaneId, PaneStatus, ReplyBody, Session, SessionId, SplitDirection, Tab,
    TabId, Workspace, WorkspaceId,
};
use termada_support::fs::same_folder;

use super::turns::resume_for;
use super::{decision, done, invalid, non_empty, optional_label, pane, tab, workspace};

/// A workspace with one tab running `argv` in `cwd`. A folder that already
/// has a workspace gets the tab there, unless `label` names another one.
pub(super) fn new_workspace(
    model: &Model,
    label: Option<&String>,
    cwd: &Path,
    argv: &[String],
    now_ms: i64,
) -> Result<Decision, CommandError> {
    let open = model
        .workspace_order
        .iter()
        .filter_map(|id| model.workspaces.get(id))
        .filter(|ws| label.is_none_or(|label| *label == ws.label))
        .find(|ws| same_folder(&ws.cwd, cwd));
    let workspace = open.map_or_else(WorkspaceId::new, |ws| ws.id);
    let new = new_tab(workspace, cwd, argv, now_ms);
    let reply = ReplyBody::Workspace {
        workspace,
        tab: new.tab.id,
        pane: new.pane.id,
    };
    if open.is_some() {
        return Ok(decision(reply, new.events()));
    }
    let created = Event::WorkspaceCreated {
        workspace: Workspace {
            id: workspace,
            label: label.cloned().unwrap_or_else(|| label_from_cwd(cwd)),
            cwd: cwd.to_path_buf(),
            tabs: Vec::new(),
            tokens: Default::default(),
        },
    };
    Ok(decision(
        reply,
        std::iter::once(created).chain(new.events()).collect(),
    ))
}

/// A new pane beside `target`, running `argv` in `cwd` or the pane's folder.
pub(super) fn split_pane(
    model: &Model,
    target: PaneId,
    direction: SplitDirection,
    cwd: Option<&Path>,
    argv: &[String],
    temporary: bool,
    now_ms: i64,
) -> Result<Decision, CommandError> {
    let source = pane(model, target)?;
    let t = tab(model, source.tab)?;
    let new_id = PaneId::new();
    let layout = t
        .layout
        .split(target, new_id, direction)
        .ok_or_else(|| CommandError::not_found("pane", target))?;
    let cwd = cwd.map_or_else(|| source.cwd.clone(), Path::to_path_buf);
    let (mut new_pane, session) = new_pane(new_id, t.id, &cwd, argv, now_ms);
    new_pane.temporary = temporary;
    Ok(decision(
        ReplyBody::Pane { pane: new_id },
        vec![
            Event::PaneCreated {
                pane: new_pane,
                session,
            },
            Event::LayoutChanged { tab: t.id, layout },
        ],
    ))
}

/// Moves tab `id` to `index` in workspace `to`; the workspace it leaves
/// closes when that was its last tab.
pub(super) fn move_tab(
    model: &Model,
    id: TabId,
    to: WorkspaceId,
    index: u32,
) -> Result<Decision, CommandError> {
    let t = tab(model, id)?;
    let dest = workspace(model, to)?;
    let from = workspace(model, t.workspace)?;
    let last = if from.id == dest.id {
        dest.tabs.len().saturating_sub(1)
    } else {
        dest.tabs.len()
    };
    let index = clamp_index(index, last);
    if from.id == dest.id && from.tabs.iter().position(|x| *x == id) == Some(index as usize) {
        return Ok(done(Vec::new()));
    }
    let mut events = vec![Event::TabMoved {
        tab: id,
        workspace: to,
        index,
    }];
    if from.id != dest.id && from.tabs.len() == 1 {
        events.push(Event::WorkspaceClosed { id: from.id });
    }
    Ok(done(events))
}

/// Puts tab `id`'s panes beside tab `into`'s, in one split.
pub(super) fn join_tab(model: &Model, id: TabId, into: TabId) -> Result<Decision, CommandError> {
    let t = tab(model, id)?;
    let dest = tab(model, into)?;
    if t.id == dest.id {
        return Err(invalid("a tab cannot be joined into itself"));
    }
    let mut events = vec![Event::LayoutChanged {
        tab: dest.id,
        layout: Layout::Split {
            direction: SplitDirection::SideBySide,
            ratio_permille: 500,
            a: Box::new(dest.layout.clone()),
            b: Box::new(t.layout.clone()),
        },
    }];
    events.extend(
        t.layout
            .panes()
            .into_iter()
            .map(|pane| Event::PaneMoved { pane, tab: dest.id }),
    );
    events.extend(leave_tab(model, t));
    Ok(done(events))
}

pub(super) fn label_from_cwd(cwd: &Path) -> String {
    cwd.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| cwd.display().to_string())
}

pub(super) fn new_pane(
    id: PaneId,
    tab: TabId,
    cwd: &Path,
    argv: &[String],
    now_ms: i64,
) -> (Pane, Session) {
    let session = SessionId::new();
    (
        Pane {
            id,
            tab,
            label: None,
            cwd: cwd.to_path_buf(),
            argv: argv.to_vec(),
            status: PaneStatus::Starting,
            session,
            temporary: false,
            pinned_size: None,
            right_click_to_program: false,
            scopes: Vec::new(),
            lead: None,
            watches_pr: false,
        },
        Session::new(session, id, now_ms),
    )
}

/// The events that create an imported workspace, its tabs, and their
/// panes. A pane whose agent can resume is created waiting to, with its
/// session holding the command; the others start the login shell.
pub(super) fn import_workspace(
    model: &Model,
    label: &str,
    cwd: &Path,
    tabs: &[ImportTab],
    now_ms: i64,
) -> Result<Decision, CommandError> {
    let label = non_empty(label, "workspace name")?;
    if model.workspaces.values().any(|w| w.label == label) {
        return Err(invalid(format!(
            "a workspace named {label:?} exists; rename or close it first"
        )));
    }
    let workspace = WorkspaceId::new();
    let mut events = vec![Event::WorkspaceCreated {
        workspace: Workspace {
            id: workspace,
            label,
            cwd: cwd.to_path_buf(),
            tabs: Vec::new(),
            tokens: Default::default(),
        },
    }];
    let mut first = None;
    for t in tabs {
        let tab = TabId::new();
        let (layout, panes) = import_layout(&t.layout, tab, now_ms);
        first = first.or_else(|| layout.panes().first().map(|p| (tab, *p)));
        events.push(Event::TabCreated {
            tab: Tab {
                id: tab,
                workspace,
                label: optional_label(&t.label),
                layout,
            },
        });
        events.extend(
            panes
                .into_iter()
                .map(|(pane, session)| Event::PaneCreated { pane, session }),
        );
    }
    let Some((tab, pane)) = first else {
        return Err(invalid("an imported workspace needs at least one tab"));
    };
    Ok(decision(
        ReplyBody::Workspace {
            workspace,
            tab,
            pane,
        },
        events,
    ))
}

/// An imported tab's layout and its new panes, in reading order.
fn import_layout(layout: &ImportLayout, tab: TabId, now_ms: i64) -> (Layout, Vec<(Pane, Session)>) {
    match layout {
        ImportLayout::Pane(p) => {
            let (pane, session) = imported_pane(p, tab, now_ms);
            (Layout::Pane(pane.id), vec![(pane, session)])
        }
        ImportLayout::Split {
            direction,
            ratio_permille,
            first,
            second,
        } => {
            let (a, mut panes) = import_layout(first, tab, now_ms);
            let (b, more) = import_layout(second, tab, now_ms);
            panes.extend(more);
            let layout = Layout::Split {
                direction: *direction,
                ratio_permille: (*ratio_permille).clamp(100, 900),
                a: Box::new(a),
                b: Box::new(b),
            };
            (layout, panes)
        }
    }
}

fn imported_pane(p: &ImportPane, tab: TabId, now_ms: i64) -> (Pane, Session) {
    let (mut pane, mut session) = new_pane(PaneId::new(), tab, &p.cwd, &[], now_ms);
    pane.label = optional_label(&p.label);
    let resume = p.agent.as_deref().and_then(|agent| {
        resume_for(
            agent,
            p.agent_session_id.as_ref(),
            None,
            p.resume_argv.as_ref(),
        )
    });
    if let Some(argv) = resume {
        pane.status = PaneStatus::Exited {
            code: None,
            reason: ExitReason::WaitingToResume,
        };
        session.agent.clone_from(&p.agent);
        session.agent_session_id.clone_from(&p.agent_session_id);
        session.resume_argv = Some(argv);
    }
    (pane, session)
}

/// A new tab holding one new pane, for its command to adjust before it
/// becomes events.
pub(super) struct NewTab {
    pub(super) tab: Tab,
    pub(super) pane: Pane,
    pub(super) session: Session,
}

impl NewTab {
    /// The events that create the tab, then its pane.
    pub(super) fn events(self) -> Vec<Event> {
        vec![
            Event::TabCreated { tab: self.tab },
            Event::PaneCreated {
                pane: self.pane,
                session: self.session,
            },
        ]
    }
}

pub(super) fn new_tab(workspace: WorkspaceId, cwd: &Path, argv: &[String], now_ms: i64) -> NewTab {
    let tab = TabId::new();
    let pane_id = PaneId::new();
    let (pane, session) = new_pane(pane_id, tab, cwd, argv, now_ms);
    NewTab {
        tab: Tab {
            id: tab,
            workspace,
            label: None,
            layout: Layout::Pane(pane_id),
        },
        pane,
        session,
    }
}

pub(super) fn close_tab_events(model: &Model, id: TabId) -> Vec<Event> {
    let mut events: Vec<Event> = model
        .tabs
        .get(&id)
        .map(|t| t.layout.panes())
        .unwrap_or_default()
        .into_iter()
        .map(|pane| Event::PaneClosed { pane })
        .collect();
    events.push(Event::TabClosed { id });
    events
}

/// The events that move `target` to `to`: build the destination, move the
/// pane, then repair or close what it left.
pub(super) fn move_pane(
    model: &Model,
    target: PaneId,
    to: MoveTarget,
) -> Result<Decision, CommandError> {
    let p = pane(model, target)?;
    let source = tab(model, p.tab)?;
    let alone = source.layout.panes().len() == 1;
    let new_tab = |workspace: WorkspaceId| {
        let id = TabId::new();
        let event = Event::TabCreated {
            tab: Tab {
                id,
                workspace,
                label: None,
                layout: Layout::Pane(target),
            },
        };
        (id, event)
    };
    let (dest, mut events) = match to {
        MoveTarget::Beside { pane: other, .. } if other == target => {
            return Err(invalid("a pane cannot go beside itself"));
        }
        MoveTarget::Beside { pane: other, side } => {
            let dest = tab(model, pane(model, other)?.tab)?;
            let missing = || CommandError::not_found("pane", other);
            if dest.id == source.id {
                // Within its own tab it leaves its place for the new one;
                // the tab holds `other` too, so it is never left empty.
                let layout = source
                    .layout
                    .without(target)
                    .and_then(|l| l.beside(other, target, side))
                    .ok_or_else(missing)?;
                return Ok(decision(
                    ReplyBody::Pane { pane: target },
                    vec![Event::LayoutChanged {
                        tab: source.id,
                        layout,
                    }],
                ));
            }
            let layout = dest
                .layout
                .beside(other, target, side)
                .ok_or_else(missing)?;
            (
                dest.id,
                vec![Event::LayoutChanged {
                    tab: dest.id,
                    layout,
                }],
            )
        }
        MoveTarget::NewTab if alone => {
            return Err(invalid("the pane is already alone in its tab"));
        }
        MoveTarget::NewTab => {
            let (id, event) = new_tab(source.workspace);
            (id, vec![event])
        }
        MoveTarget::Tab(id) if id == source.id => {
            return Err(invalid("the pane is already in that tab"));
        }
        MoveTarget::Tab(id) => {
            let dest = tab(model, id)?;
            let last = dest
                .layout
                .panes()
                .last()
                .copied()
                .ok_or_else(|| CommandError::not_found("pane", id))?;
            let layout = dest
                .layout
                .split(last, target, SplitDirection::SideBySide)
                .ok_or_else(|| CommandError::not_found("pane", last))?;
            (id, vec![Event::LayoutChanged { tab: id, layout }])
        }
        MoveTarget::Workspace(id) => {
            workspace(model, id)?;
            if id == source.workspace && alone {
                return Err(invalid("the pane is already alone in that workspace's tab"));
            }
            let (tab, event) = new_tab(id);
            (tab, vec![event])
        }
        MoveTarget::NewWorkspace => {
            let id = WorkspaceId::new();
            let (tab, event) = new_tab(id);
            let created = Event::WorkspaceCreated {
                workspace: Workspace {
                    id,
                    label: label_from_cwd(&p.cwd),
                    cwd: p.cwd.clone(),
                    tabs: Vec::new(),
                    tokens: Default::default(),
                },
            };
            (tab, vec![created, event])
        }
    };
    events.push(Event::PaneMoved {
        pane: target,
        tab: dest,
    });
    match source.layout.without(target) {
        Some(layout) => events.push(Event::LayoutChanged {
            tab: source.id,
            layout,
        }),
        None => events.extend(leave_tab(model, source)),
    }
    Ok(decision(ReplyBody::Pane { pane: target }, events))
}

/// Closes a tab whose panes all moved away, and its workspace if that was
/// its last tab. The panes are not closed.
fn leave_tab(model: &Model, t: &Tab) -> Vec<Event> {
    let mut events = vec![Event::TabClosed { id: t.id }];
    if model
        .workspaces
        .get(&t.workspace)
        .is_some_and(|ws| ws.tabs.len() == 1)
    {
        events.push(Event::WorkspaceClosed { id: t.workspace });
    }
    events
}

/// `index` limited to `last`.
pub(super) fn clamp_index(index: u32, last: usize) -> u32 {
    index.min(u32::try_from(last).unwrap_or(u32::MAX))
}
