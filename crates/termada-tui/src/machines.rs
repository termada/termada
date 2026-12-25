//! The machines one client shows: the one it was started for, then, when
//! that is this machine, every machine paired from here. Each keeps its
//! own connection, model, and event sequence; the client draws them
//! merged and sends each message to the machine that owns what it names.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::mpsc::Sender;
use std::time::Instant;

use termada_proto::{
    CommentId, MachineInfo, Model, PaneId, RequestId, SessionId, TabId, TurnId, WorkspaceId,
};

use crate::conn::{Conn, Heard, Target};
use crate::view::Trouble;

/// One machine the client shows.
#[derive(Debug)]
pub struct Machine {
    /// How it is reached.
    pub target: Target,
    /// The live connection, while there is one.
    pub conn: Option<Conn>,
    /// The connection whose messages count; older readers are ignored.
    pub current: Arc<AtomicU64>,
    /// Its model, as its events built it.
    pub model: Model,
    /// The last event applied.
    pub seq: u64,
    /// What its daemon said about itself.
    pub info: Option<MachineInfo>,
    /// When its connection last brought bytes.
    pub heard: Heard,
    /// When it was last asked whether it is there.
    pub last_ping: Instant,
    /// It refused this device for good, and why.
    pub ended: Option<String>,
    /// True once it sent its model.
    pub answered: bool,
    /// What the bar says about it: lost and reconnecting, unreachable,
    /// refused.
    pub status: Option<Trouble>,
    /// Brings the background try to reach it forward; dropping it ends
    /// those tries.
    pub wake: Option<Sender<()>>,
    /// When a try was last brought forward without the user asking.
    pub woken: Option<Instant>,
    /// The user asked to try it now: say why if that try fails.
    pub asked: bool,
    /// Why it did not answer the last try to reach it, while it has not.
    /// Another machine that is off is not the user's trouble: its sidebar
    /// heading says so, the bell says why, and the bar stays free.
    pub offline: Option<String>,
    /// What it last said about a newer build installed there: `Some` with
    /// that build's name, if it gives one, while one is ready.
    pub ready: Option<Option<String>>,
    /// A published release newer than its build, by version, when it last
    /// said it found one.
    pub released: Option<String>,
    /// When it was last asked about one.
    pub update_checked: Option<Instant>,
    /// When it was asked to switch to the newer build, until it comes back.
    pub updating: Option<Instant>,
    /// When it was last asked which of its agents to offer to connect.
    pub offer_checked: Option<Instant>,
    /// The agents running there when it was last asked.
    pub offer_agents: BTreeSet<String>,
    /// When it was last asked which agents it has and what is on offer.
    pub tools_checked: Option<Instant>,
    /// The agent versions the user said not now to updating to there.
    pub declined: BTreeSet<(String, String)>,
}

impl Machine {
    /// A machine not reached yet.
    pub fn new(target: Target) -> Self {
        Self {
            target,
            conn: None,
            current: Arc::new(AtomicU64::new(0)),
            model: Model::default(),
            seq: 0,
            info: None,
            heard: Heard::now(),
            last_ping: Instant::now(),
            ended: None,
            answered: false,
            status: None,
            wake: None,
            woken: None,
            asked: false,
            offline: None,
            ready: None,
            released: None,
            update_checked: None,
            updating: None,
            offer_checked: None,
            offer_agents: BTreeSet::new(),
            tools_checked: None,
            declined: BTreeSet::new(),
        }
    }

    /// Its name for people: what its daemon calls itself, else what the
    /// client calls it.
    pub fn name(&self) -> &str {
        match &self.info {
            Some(info) => &info.name,
            None => self.target.name(),
        }
    }

    /// Whether it owns `id`.
    fn owns(&self, id: &Id) -> bool {
        let m = &self.model;
        match id {
            Id::Workspace(w) => m.workspaces.contains_key(w),
            Id::Tab(t) => m.tabs.contains_key(t),
            Id::Pane(p) => m.panes.contains_key(p),
            Id::Session(s) => m.sessions.contains_key(s) || m.archived.contains_key(s),
            Id::Turn(t) => m.turns.contains_key(t),
            Id::Comment(c) => m.comments.contains_key(c),
            Id::Request(r) => m.requests.contains_key(r),
        }
    }
}

/// A record ID a message can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Id {
    Workspace(WorkspaceId),
    Tab(TabId),
    Pane(PaneId),
    Session(SessionId),
    Turn(TurnId),
    Comment(CommentId),
    Request(RequestId),
}

impl Id {
    fn parse(text: &str) -> Option<Self> {
        text.parse()
            .map(Self::Workspace)
            .or_else(|_| text.parse().map(Self::Tab))
            .or_else(|_| text.parse().map(Self::Pane))
            .or_else(|_| text.parse().map(Self::Session))
            .or_else(|_| text.parse().map(Self::Turn))
            .or_else(|_| text.parse().map(Self::Comment))
            .or_else(|_| text.parse().map(Self::Request))
            .ok()
    }
}

/// The message names records on more than one machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mixed;

/// The machine that owns every record `message` names, `None` when it
/// names none of theirs.
pub fn owner(
    machines: &[Machine],
    message: &impl serde::Serialize,
) -> Result<Option<usize>, Mixed> {
    let Ok(value) = serde_json::to_value(message) else {
        return Ok(None);
    };
    let mut ids = Vec::new();
    collect(&value, &mut ids);
    let mut found = None;
    for id in ids {
        let Some(at) = machines.iter().position(|m| m.owns(&id)) else {
            continue;
        };
        match found {
            Some(other) if other != at => return Err(Mixed),
            _ => found = Some(at),
        }
    }
    Ok(found)
}

fn collect(value: &serde_json::Value, ids: &mut Vec<Id>) {
    match value {
        serde_json::Value::String(text) => ids.extend(Id::parse(text)),
        serde_json::Value::Array(items) => items.iter().for_each(|v| collect(v, ids)),
        serde_json::Value::Object(fields) => fields.values().for_each(|v| collect(v, ids)),
        _ => {}
    }
}

/// The machine `pane` is on.
pub fn of_pane(machines: &[Machine], pane: PaneId) -> Option<usize> {
    machines
        .iter()
        .position(|m| m.model.panes.contains_key(&pane))
}

/// The machine `workspace` is on.
pub fn of_workspace(machines: &[Machine], workspace: WorkspaceId) -> Option<usize> {
    machines
        .iter()
        .position(|m| m.model.workspaces.contains_key(&workspace))
}

/// Every machine's records in one model. Workspaces keep each machine's
/// order, machine after machine; the model's single values (archive key,
/// briefing mark, peers, the agents list's view) are `current`'s.
pub fn merged(machines: &[Machine], current: usize) -> Model {
    let mut out = machines
        .get(current)
        .map(|m| Model {
            workspaces: Default::default(),
            workspace_order: Vec::new(),
            tabs: Default::default(),
            panes: Default::default(),
            sessions: Default::default(),
            requests: Default::default(),
            turns: Default::default(),
            comments: Default::default(),
            archived: Default::default(),
            git: Default::default(),
            ..m.model.clone()
        })
        .unwrap_or_default();
    for m in machines {
        let model = &m.model;
        out.workspaces.extend(model.workspaces.clone());
        out.workspace_order.extend(&model.workspace_order);
        out.tabs.extend(model.tabs.clone());
        out.panes.extend(model.panes.clone());
        out.sessions.extend(model.sessions.clone());
        out.requests.extend(model.requests.clone());
        out.turns.extend(model.turns.shared().values().cloned());
        out.comments.extend(model.comments.clone());
        out.archived.extend(model.archived.clone());
        out.git.extend(model.git.clone());
        out.pane_git.extend(model.pane_git.clone());
    }
    out
}

/// Each workspace's machine name, when more than one machine is shown;
/// with one, rows leave the machine out.
pub fn names(machines: &[Machine]) -> HashMap<WorkspaceId, String> {
    if machines.len() < 2 {
        return HashMap::new();
    }
    machines
        .iter()
        .flat_map(|m| {
            let name = m.name().to_owned();
            m.model
                .workspace_order
                .iter()
                .map(move |w| (*w, name.clone()))
        })
        .collect()
}
