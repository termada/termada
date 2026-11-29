//! The API's events: what changed between two looks at the daemon's model
//! and what the window shows, as event records.
//!
//! `events.subscribe` streams them, and plugin event hooks run on them.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc;
use std::time::Duration;
use termada_support::local::Stream;

use termada_api::schema::{
    AgentStatus, EventData, EventEnvelope, EventKind, EventsSubscribeParams,
    PaneAgentStatusChangedEvent, ResponseResult, Subscription, SubscriptionEventData,
    SubscriptionEventEnvelope, SubscriptionEventKind, SuccessResponse,
};
use termada_core::Paths;
use termada_proto::{
    ClientMsg, Comment, CommentId, Model, PaneId, PaneStatus, RequestId, RequestStatus, ServerMsg,
    SessionId, Shown, TabId, TurnId, TurnOutcome, WorkspaceId,
};

use super::{Fail, closed, info, write_line};
use crate::client::{Client, running_daemon};

/// How often what the window shows is read, for focus events.
const SHOWN_POLL: Duration = Duration::from_millis(250);

/// A pane, as its events compare it.
#[derive(Debug, Clone, PartialEq)]
struct PaneLook {
    workspace: WorkspaceId,
    tab: TabId,
    label: Option<String>,
    title: Option<String>,
    cwd: String,
    exited: bool,
    agent: Option<String>,
    status: AgentStatus,
}

/// The parts of the model and window that events report changes to.
#[derive(Debug, Default)]
pub(crate) struct Look {
    workspaces: Vec<(WorkspaceId, String)>,
    tabs: BTreeMap<TabId, (WorkspaceId, String, usize)>,
    panes: BTreeMap<PaneId, PaneLook>,
    /// The turns that have ended.
    ended_turns: BTreeSet<TurnId>,
    /// Each request and where it is.
    requests: BTreeMap<RequestId, RequestStatus>,
    comments: BTreeMap<CommentId, Comment>,
    shown: Shown,
    /// The paired devices with a window attached, by fingerprint.
    attached: BTreeSet<String>,
}

/// What the daemon is asked every [`SHOWN_POLL`], as no event tells of
/// it: what the window shows, and which paired devices have one attached.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Polled {
    pub(crate) shown: Shown,
    pub(crate) attached: BTreeSet<String>,
}

impl Look {
    pub(crate) fn of(model: &Model, polled: &Polled) -> Self {
        let none = Shown::default();
        let tabs = model
            .workspaces
            .values()
            .flat_map(|ws| ws.tabs.iter())
            .filter_map(|t| info::tab(model, &none, *t))
            .filter_map(|t| {
                let id = t.tab_id.parse().ok()?;
                let ws = t.workspace_id.parse().ok()?;
                Some((id, (ws, t.label, t.number)))
            })
            .collect();
        let panes = model
            .panes
            .values()
            .filter_map(|p| {
                let session = model.sessions.get(&p.session);
                let agent = session.and_then(|s| s.agent.clone());
                Some((
                    p.id,
                    PaneLook {
                        workspace: model.workspace_of(p.id)?,
                        tab: p.tab,
                        label: p.label.clone(),
                        title: session.and_then(|s| s.title.clone()),
                        cwd: p.cwd.display().to_string(),
                        exited: matches!(p.status, PaneStatus::Exited { .. }),
                        status: info::pane(model, &none, p.id)?.agent_status,
                        agent,
                    },
                ))
            })
            .collect();
        Self {
            workspaces: model
                .workspace_order
                .iter()
                .filter_map(|w| Some((*w, model.workspaces.get(w)?.label.clone())))
                .collect(),
            tabs,
            panes,
            ended_turns: model
                .turns
                .values()
                .filter(|t| t.ended_ms.is_some())
                .map(|t| t.id)
                .collect(),
            requests: model.requests.values().map(|r| (r.id, r.status)).collect(),
            comments: model.comments.clone(),
            shown: polled.shown,
            attached: polled.attached.clone(),
        }
    }
}

/// The pane and workspace a session runs in, as the API names them.
fn where_session(model: &Model, session: SessionId) -> Option<(String, String)> {
    let pane = model.panes.values().find(|p| p.session == session)?;
    Some((
        pane.id.to_string(),
        model.workspace_of(pane.id)?.to_string(),
    ))
}

/// Paired devices that attached a window, and those whose last window
/// went, since `before`.
fn machine_changes(before: &Look, after: &Look, model: &Model) -> Vec<EventEnvelope> {
    let named = |fingerprint: &String| {
        let name = model
            .peers
            .get(fingerprint)
            .map_or_else(|| fingerprint.clone(), |p| p.name.clone());
        (fingerprint.clone(), name)
    };
    let connected = after.attached.difference(&before.attached).map(|f| {
        let (machine_id, name) = named(f);
        envelope(
            EventKind::MachineConnected,
            EventData::MachineConnected { machine_id, name },
        )
    });
    let lost = before.attached.difference(&after.attached).map(|f| {
        let (machine_id, name) = named(f);
        envelope(
            EventKind::MachineLost,
            EventData::MachineLost { machine_id, name },
        )
    });
    connected.chain(lost).collect()
}

/// Turns that ended, requests asked or settled, and comments written,
/// changed or gone since `before`.
fn agent_changes(before: &Look, after: &Look, model: &Model) -> Vec<EventEnvelope> {
    let turns = after
        .ended_turns
        .difference(&before.ended_turns)
        .filter_map(|id| {
            let turn = model.turns.get(id)?;
            let (pane_id, workspace_id) = where_session(model, turn.session)?;
            let outcome = match turn.outcome? {
                TurnOutcome::Finished => "finished",
                TurnOutcome::Interrupted => "interrupted",
                TurnOutcome::Failed => "failed",
            };
            Some(envelope(
                EventKind::TurnFinished,
                EventData::TurnFinished {
                    pane_id,
                    workspace_id,
                    turn: turn.number,
                    outcome: outcome.to_owned(),
                    summary: turn.summary.clone(),
                },
            ))
        });
    let requests = after.requests.iter().filter_map(|(id, status)| {
        let was = before.requests.get(id);
        let request = model.requests.get(id)?;
        let pane_id = request.pane.to_string();
        let workspace_id = model.workspace_of(request.pane)?.to_string();
        let request_id = id.to_string();
        let how = match status {
            RequestStatus::Answered => "answered",
            RequestStatus::AnsweredInAgent => "answered_in_agent",
            RequestStatus::Released => "released",
            RequestStatus::Pending if was.is_none() => {
                return Some(envelope(
                    EventKind::RequestAsked,
                    EventData::RequestAsked {
                        pane_id,
                        workspace_id,
                        request_id,
                        title: request.title.clone(),
                    },
                ));
            }
            _ => return None,
        };
        (was != Some(status)).then(|| {
            envelope(
                EventKind::RequestAnswered,
                EventData::RequestAnswered {
                    pane_id,
                    workspace_id,
                    request_id,
                    how: how.to_owned(),
                },
            )
        })
    });
    turns
        .chain(requests)
        .chain(comment_changes(before, after, model))
        .collect()
}

/// Comments written, changed and gone since `before`.
fn comment_changes(before: &Look, after: &Look, model: &Model) -> Vec<EventEnvelope> {
    let mut out = Vec::new();
    for (id, c) in &after.comments {
        let was = before.comments.get(id);
        if was == Some(c) {
            continue;
        }
        let (Some((pane_id, workspace_id)), Ok(comment)) =
            (where_session(model, c.session), serde_json::to_value(c))
        else {
            continue;
        };
        out.push(match was {
            None => envelope(
                EventKind::CommentAdded,
                EventData::CommentAdded {
                    pane_id,
                    workspace_id,
                    comment,
                },
            ),
            Some(_) => envelope(
                EventKind::CommentUpdated,
                EventData::CommentUpdated {
                    pane_id,
                    workspace_id,
                    comment,
                },
            ),
        });
    }
    for (id, c) in &before.comments {
        if after.comments.contains_key(id) {
            continue;
        }
        if let Some((pane_id, workspace_id)) = where_session(model, c.session) {
            out.push(envelope(
                EventKind::CommentDeleted,
                EventData::CommentDeleted {
                    pane_id,
                    workspace_id,
                    comment_id: id.to_string(),
                },
            ));
        }
    }
    out
}

fn envelope(event: EventKind, data: EventData) -> EventEnvelope {
    EventEnvelope { event, data }
}

/// What changed from `before` to `after`, read from `model` and `shown`
/// (which `after` was made from), in the order a reader expects:
/// creations, then changes, then closings, then focus.
pub(crate) fn changes(before: &Look, after: &Look, model: &Model) -> Vec<EventEnvelope> {
    let shown = &after.shown;
    let mut out = Vec::new();
    let old_ws: BTreeMap<_, _> = before.workspaces.iter().cloned().collect();
    let new_ws: BTreeMap<_, _> = after.workspaces.iter().cloned().collect();
    let all_workspaces = || {
        model
            .workspace_order
            .iter()
            .filter_map(|w| info::workspace(model, shown, *w))
            .collect::<Vec<_>>()
    };

    for (index, (id, label)) in after.workspaces.iter().enumerate() {
        match old_ws.get(id) {
            None => {
                if let Some(workspace) = info::workspace(model, shown, *id) {
                    out.push(envelope(
                        EventKind::WorkspaceCreated,
                        EventData::WorkspaceCreated { workspace },
                    ));
                }
            }
            Some(old) => {
                if old != label {
                    out.push(envelope(
                        EventKind::WorkspaceRenamed,
                        EventData::WorkspaceRenamed {
                            workspace_id: id.to_string(),
                            label: label.clone(),
                        },
                    ));
                }
                let was = before.workspaces.iter().position(|(w, _)| w == id);
                let others_kept = before.workspaces.len() == after.workspaces.len();
                if others_kept && was != Some(index) {
                    out.push(envelope(
                        EventKind::WorkspaceMoved,
                        EventData::WorkspaceMoved {
                            workspace_id: id.to_string(),
                            insert_index: index,
                            workspaces: all_workspaces(),
                        },
                    ));
                }
            }
        }
    }

    for (id, (ws, label, number)) in &after.tabs {
        match before.tabs.get(id) {
            None => {
                if let Some(tab) = info::tab(model, shown, *id) {
                    out.push(envelope(
                        EventKind::TabCreated,
                        EventData::TabCreated { tab },
                    ));
                }
            }
            Some((old_ws, old_label, old_number)) => {
                if old_label != label {
                    out.push(envelope(
                        EventKind::TabRenamed,
                        EventData::TabRenamed {
                            tab_id: id.to_string(),
                            workspace_id: ws.to_string(),
                            label: label.clone(),
                        },
                    ));
                }
                if old_ws != ws || old_number != number {
                    out.push(envelope(
                        EventKind::TabMoved,
                        EventData::TabMoved {
                            tab_id: id.to_string(),
                            workspace_id: ws.to_string(),
                            insert_index: number.saturating_sub(1),
                            tabs: model
                                .workspaces
                                .get(ws)
                                .map(|w| {
                                    w.tabs
                                        .iter()
                                        .filter_map(|t| info::tab(model, shown, *t))
                                        .collect()
                                })
                                .unwrap_or_default(),
                        },
                    ));
                }
            }
        }
    }

    for (id, now) in &after.panes {
        let pane = || info::pane(model, shown, *id);
        let Some(was) = before.panes.get(id) else {
            if let Some(pane) = pane() {
                out.push(envelope(
                    EventKind::PaneCreated,
                    EventData::PaneCreated { pane },
                ));
            }
            continue;
        };
        if was.tab != now.tab
            && let Some(pane) = pane()
        {
            out.push(envelope(
                EventKind::PaneMoved,
                EventData::PaneMoved {
                    previous_pane_id: id.to_string(),
                    previous_workspace_id: was.workspace.to_string(),
                    previous_tab_id: was.tab.to_string(),
                    pane: Box::new(pane),
                    created_workspace: None,
                    created_tab: None,
                    closed_workspace_id: None,
                    closed_tab_id: None,
                },
            ));
        }
        if (was.label != now.label || was.title != now.title || was.cwd != now.cwd)
            && let Some(pane) = pane()
        {
            out.push(envelope(
                EventKind::PaneUpdated,
                EventData::PaneUpdated { pane },
            ));
        }
        if !was.exited && now.exited {
            out.push(envelope(
                EventKind::PaneExited,
                EventData::PaneExited {
                    pane_id: id.to_string(),
                    workspace_id: now.workspace.to_string(),
                },
            ));
        }
        if was.agent != now.agent {
            out.push(envelope(
                EventKind::PaneAgentDetected,
                EventData::PaneAgentDetected {
                    pane_id: id.to_string(),
                    workspace_id: now.workspace.to_string(),
                    agent: now.agent.clone().or_else(|| was.agent.clone()),
                    released: now.agent.is_none(),
                    final_status: now.agent.is_none().then_some(was.status),
                },
            ));
        }
        if was.status != now.status && now.agent.is_some() {
            out.push(envelope(
                EventKind::PaneAgentStatusChanged,
                EventData::PaneAgentStatusChanged {
                    pane_id: id.to_string(),
                    workspace_id: now.workspace.to_string(),
                    agent_status: now.status,
                    agent: now.agent.clone(),
                    title: now.title.clone(),
                    display_agent: None,
                    state_labels: Default::default(),
                },
            ));
        }
    }

    for (id, was) in &before.panes {
        if !after.panes.contains_key(id) {
            out.push(envelope(
                EventKind::PaneClosed,
                EventData::PaneClosed {
                    pane_id: id.to_string(),
                    workspace_id: was.workspace.to_string(),
                },
            ));
        }
    }
    for (id, (ws, _, _)) in &before.tabs {
        if !after.tabs.contains_key(id) {
            out.push(envelope(
                EventKind::TabClosed,
                EventData::TabClosed {
                    tab_id: id.to_string(),
                    workspace_id: ws.to_string(),
                },
            ));
        }
    }
    for (id, _) in &before.workspaces {
        if !new_ws.contains_key(id) {
            out.push(envelope(
                EventKind::WorkspaceClosed,
                EventData::WorkspaceClosed {
                    workspace_id: id.to_string(),
                    workspace: None,
                },
            ));
        }
    }

    out.extend(agent_changes(before, after, model));
    out.extend(machine_changes(before, after, model));

    let was = &before.shown;
    if let Some(w) = shown.workspace.filter(|w| was.workspace != Some(*w)) {
        out.push(envelope(
            EventKind::WorkspaceFocused,
            EventData::WorkspaceFocused {
                workspace_id: w.to_string(),
            },
        ));
    }
    if let Some(t) = shown.tab.filter(|t| was.tab != Some(*t))
        && let Some((ws, _, _)) = after.tabs.get(&t)
    {
        out.push(envelope(
            EventKind::TabFocused,
            EventData::TabFocused {
                tab_id: t.to_string(),
                workspace_id: ws.to_string(),
            },
        ));
    }
    if let Some(p) = shown.pane.filter(|p| was.pane != Some(*p))
        && let Some(pane) = after.panes.get(&p)
    {
        out.push(envelope(
            EventKind::PaneFocused,
            EventData::PaneFocused {
                pane_id: p.to_string(),
                workspace_id: pane.workspace.to_string(),
            },
        ));
    }
    out
}

/// What a subscription turns into lines.
enum Wanted {
    /// Every event of a kind.
    Kind(EventKind),
    /// One pane's agent status changes, perhaps only to one status.
    AgentStatus(PaneId, Option<AgentStatus>),
}

fn wanted(model: &Model, subscription: Subscription) -> Result<Wanted, Fail> {
    use EventKind as K;
    Ok(Wanted::Kind(match subscription {
        Subscription::WorkspaceCreated {} => K::WorkspaceCreated,
        Subscription::WorkspaceUpdated {} => K::WorkspaceUpdated,
        Subscription::WorkspaceMetadataUpdated {} => K::WorkspaceMetadataUpdated,
        Subscription::WorkspaceRenamed {} => K::WorkspaceRenamed,
        Subscription::WorkspaceMoved {} => K::WorkspaceMoved,
        Subscription::WorkspaceReordered {} => K::WorkspaceReordered,
        Subscription::WorkspaceClosed {} => K::WorkspaceClosed,
        Subscription::WorkspaceFocused {} => K::WorkspaceFocused,
        Subscription::WorktreeCreated {} => K::WorktreeCreated,
        Subscription::WorktreeOpened {} => K::WorktreeOpened,
        Subscription::WorktreeRemoved {} => K::WorktreeRemoved,
        Subscription::TabCreated {} => K::TabCreated,
        Subscription::TabClosed {} => K::TabClosed,
        Subscription::TabFocused {} => K::TabFocused,
        Subscription::TabRenamed {} => K::TabRenamed,
        Subscription::TabMoved {} => K::TabMoved,
        Subscription::PaneCreated {} => K::PaneCreated,
        Subscription::PaneClosed {} => K::PaneClosed,
        Subscription::PaneUpdated {} => K::PaneUpdated,
        Subscription::PaneFocused {} => K::PaneFocused,
        Subscription::PaneMoved {} => K::PaneMoved,
        Subscription::PaneExited {} => K::PaneExited,
        Subscription::PaneAgentDetected {} => K::PaneAgentDetected,
        Subscription::LayoutUpdated {} => K::LayoutUpdated,
        Subscription::CommentAdded {} => K::CommentAdded,
        Subscription::CommentUpdated {} => K::CommentUpdated,
        Subscription::CommentDeleted {} => K::CommentDeleted,
        Subscription::PaneAgentStatusChanged {
            pane_id,
            agent_status,
        } => {
            let pane = crate::agent::find_pane(model, &pane_id)
                .map_err(|e| Fail::new("pane_not_found", e))?;
            return Ok(Wanted::AgentStatus(pane, agent_status));
        }
        Subscription::PaneOutputMatched { .. } | Subscription::PaneScrollChanged { .. } => {
            return Err(Fail::new(
                "invalid_params",
                "pane.output_matched and pane.scroll_changed subscriptions are not supported \
                 yet; use pane.wait_for_output",
            ));
        }
    }))
}

/// The line `event` makes for `wanted`, if any.
fn line(wanted: &Wanted, event: &EventEnvelope) -> Option<String> {
    match wanted {
        Wanted::Kind(kind) => (event.event == *kind)
            .then(|| serde_json::to_string(event).ok())
            .flatten(),
        Wanted::AgentStatus(pane, status) => {
            let EventData::PaneAgentStatusChanged {
                pane_id,
                workspace_id,
                agent_status,
                agent,
                title,
                ..
            } = &event.data
            else {
                return None;
            };
            if *pane_id != pane.to_string() || status.is_some_and(|s| s != *agent_status) {
                return None;
            }
            serde_json::to_string(&SubscriptionEventEnvelope {
                event: SubscriptionEventKind::PaneAgentStatusChanged,
                data: SubscriptionEventData::PaneAgentStatusChanged(PaneAgentStatusChangedEvent {
                    pane_id: pane_id.clone(),
                    workspace_id: workspace_id.clone(),
                    agent_status: *agent_status,
                    agent: agent.clone(),
                    title: title.clone(),
                    display_agent: None,
                    state_labels: Default::default(),
                }),
            })
            .ok()
        }
    }
}

/// What the watching threads see. What the window shows is sent at every
/// poll, changed or not, so the receiver wakes to check on its caller and
/// a gone receiver ends the poller.
pub(crate) enum Seen {
    Model(Box<Model>),
    Polled(Polled),
}

/// Streams the daemon's model, and what the window shows, to `tx` until
/// either side goes away. Returns the first model.
pub(crate) fn watch(paths: &Paths, tx: mpsc::Sender<Seen>) -> Result<(Model, Polled), Fail> {
    let unavailable = |e: anyhow::Error| Fail::new("server_unavailable", e);
    let mut events = running_daemon(paths, "termada-api-events")
        .ok_or_else(|| Fail::new("server_unavailable", "the daemon is not answering"))?;
    events
        .send(&ClientMsg::Subscribe { from_seq: None })
        .map_err(unavailable)?;
    let mut model = match events.next().map_err(unavailable)? {
        ServerMsg::Snapshot { model, .. } => model,
        other => {
            return Err(Fail::new(
                "internal_error",
                format!("the daemon answered a subscription with {other:?}"),
            ));
        }
    };
    let mut shown_client = running_daemon(paths, "termada-api-shown")
        .ok_or_else(|| Fail::new("server_unavailable", "the daemon is not answering"))?;
    let first = (model.clone(), polled(&mut shown_client));
    let model_tx = tx.clone();
    std::thread::spawn(move || {
        while let Ok(msg) = events.next() {
            if let ServerMsg::Event(envelope) = msg {
                model.apply(&envelope.event);
                if model_tx.send(Seen::Model(Box::new(model.clone()))).is_err() {
                    return;
                }
            }
        }
    });
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(SHOWN_POLL);
            if tx.send(Seen::Polled(polled(&mut shown_client))).is_err() {
                return;
            }
        }
    });
    Ok(first)
}

fn polled(client: &mut Client) -> Polled {
    let shown = match client.query(termada_proto::Query::Shown) {
        Ok(termada_proto::QueryReply::Shown(shown)) => shown,
        _ => Shown::default(),
    };
    let attached = match client.query(termada_proto::Query::Attached) {
        Ok(termada_proto::QueryReply::Attached(attached)) => attached.into_iter().collect(),
        _ => BTreeSet::new(),
    };
    Polled { shown, attached }
}

/// `events.subscribe`: acknowledges, then writes a line for each wanted
/// event until the caller goes away.
pub(super) fn subscribe(
    paths: &Paths,
    stream: &Stream,
    id: String,
    params: EventsSubscribeParams,
) -> Result<(), Fail> {
    let (tx, rx) = mpsc::channel();
    let (mut model, polled) = watch(paths, tx)?;
    let wanted = params
        .subscriptions
        .into_iter()
        .map(|s| wanted(&model, s))
        .collect::<Result<Vec<_>, _>>()?;
    let started = serde_json::to_string(&SuccessResponse {
        id,
        result: ResponseResult::SubscriptionStarted {},
    })
    .map_err(|e| Fail::new("internal_error", e))?;
    if !write_line(stream, &started) {
        return Ok(());
    }
    let mut seen = Look::of(&model, &polled);
    let mut polled = polled;
    for msg in rx {
        match msg {
            Seen::Model(m) => model = *m,
            Seen::Polled(p) if p == polled => {
                if closed(stream) {
                    return Ok(());
                }
                continue;
            }
            Seen::Polled(p) => polled = p,
        }
        let now = Look::of(&model, &polled);
        for event in changes(&seen, &now, &model) {
            for want in &wanted {
                if let Some(line) = line(want, &event)
                    && !write_line(stream, &line)
                {
                    return Ok(());
                }
            }
        }
        seen = now;
    }
    Ok(())
}
