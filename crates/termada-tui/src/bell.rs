//! The bell: what wants the user on every machine shown, most urgent
//! first. Pure.

use termada_proto::attention::{Attention, rank};
use termada_proto::{PaneId, PendingKind, Session, SessionId};

use crate::navigator::{changed_at, title};
use crate::theme::{FINISHED_KEPT_MS, Status, session_status};
use crate::view::{ClientView, ConnectOffer, MachineState, OfferKind, UpdateStage};

/// Maximum already-read `DONE` items kept in the bell dropdown so long
/// sessions stay scannable. Unread completions are never capped.
const MAX_READ_DONE: usize = 5;

/// What a bell item is about, most urgent first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum BellKind {
    /// An agent waits on the user.
    NeedsYou,
    /// An agent's turn failed; stays unread until visited, marked read, or
    /// settled.
    Failed,
    /// Something is wrong with an agent's pane that `termada doctor`
    /// names; it stays until it is repaired.
    Trouble,
    /// Termada itself has an update available, in progress, or recently
    /// completed.
    SystemUpdate,
    /// Agents on a machine are not connected to Termada; it stays until
    /// the user connects them or says not now.
    Connect,
    /// Agents on a machine have a newer version on offer; it stays until
    /// the user updates them or says not now.
    Updates,
    /// An agent finished a turn, read or not.
    Finished,
    /// A paired machine stopped answering.
    MachineLost,
}

impl BellKind {
    /// Its section's heading.
    pub fn heading(self) -> &'static str {
        match self {
            Self::NeedsYou => "NEEDS YOU",
            Self::Failed => "FAILED",
            Self::Trouble => "LOOK INTO",
            Self::SystemUpdate => "TERMADA UPDATE",
            Self::Connect => "CONNECT AGENTS",
            Self::Updates => "UPDATE AGENTS",
            Self::Finished => "DONE",
            Self::MachineLost => "MACHINES",
        }
    }
}

/// One bell item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BellItem {
    /// What it is about.
    pub kind: BellKind,
    /// The agent's state; `None` for a machine.
    pub status: Option<Status>,
    /// The agent's pane; `None` for a machine.
    pub pane: Option<PaneId>,
    /// The agent's session; `None` for a machine.
    pub session: Option<SessionId>,
    /// The machine, while several machines show, or the lost machine, or
    /// the machine whose agents to connect.
    pub machine: Option<String>,
    /// The agent's task title, or the machine's name.
    pub title: String,
    /// Where the agent runs (its workspace) and which agent it is.
    pub place: Vec<String>,
    /// What it asks, its last words, or how the machine stands.
    pub detail: Option<String>,
    /// When it happened (Unix milliseconds); `None` when age does not apply.
    pub at_ms: Option<i64>,
    /// True until the user has seen it; only unread items count on the
    /// bell.
    pub unread: bool,
}

/// What an agent waiting on the user wants, in its own words when it
/// gave some.
fn waiting(session: &Session) -> String {
    let Some(p) = &session.pending else {
        return "is waiting on you".into();
    };
    match (p.kind, p.message.as_deref()) {
        (PendingKind::Permission, Some(m)) => format!("permission: {m}"),
        (PendingKind::Plan, Some(m)) => format!("plan: {m}"),
        (PendingKind::Question | PendingKind::Other, Some(m)) => m.to_owned(),
        (PendingKind::Permission, None) => "asks permission".into(),
        (PendingKind::Question, None) => "asks a question".into(),
        (PendingKind::Plan, None) => "has a plan for you".into(),
        (PendingKind::Other, None) => "needs you".into(),
    }
}

/// The bell's items: agents that need the user, failed, or finished a
/// turn (unread, or read within a day), then lost machines; unread first
/// and newest first within each kind.
pub fn items(view: &ClientView) -> Vec<BellItem> {
    let now = view.now_ms;
    let mut out: Vec<BellItem> = view
        .model
        .panes
        .keys()
        .filter_map(|pane| {
            let session = view.model.session_in(*pane)?;
            session.agent.as_ref()?;
            // The title already shows, so only the agent's last words add.
            let summary = || session.last_summary.clone();
            let (kind, detail, at_ms, unread) = match rank(session, now) {
                Attention::NeedsYou => (
                    BellKind::NeedsYou,
                    Some(waiting(session)),
                    changed_at(session),
                    true,
                ),
                Attention::Failed => (
                    BellKind::Failed,
                    summary(),
                    session.last_change_ms,
                    view.seen_failed.get(&session.id).copied() != Some(session.last_change_ms),
                ),
                Attention::FinishedUnseen => (
                    BellKind::Finished,
                    summary(),
                    session.last_finished_ms.unwrap_or(session.last_change_ms),
                    true,
                ),
                Attention::Idle => {
                    let at = session
                        .last_finished_ms
                        .filter(|at| now.saturating_sub(*at) < FINISHED_KEPT_MS)?;
                    (BellKind::Finished, summary(), at, false)
                }
                Attention::Settled | Attention::Working | Attention::Snoozed => return None,
            };
            let workspace = view.model.workspace_of(*pane);
            let label = workspace
                .and_then(|w| view.model.workspaces.get(&w))
                .map(|w| w.label.clone());
            let machine = workspace.and_then(|w| view.machine_of.get(&w)).cloned();
            Some(BellItem {
                kind,
                status: Some(session_status(session, now)),
                pane: Some(*pane),
                session: Some(session.id),
                title: title(view, *pane, session),
                place: machine
                    .iter()
                    .cloned()
                    .chain(label)
                    .chain(session.agent.clone())
                    .collect(),
                machine,
                detail: detail.map(|d| d.lines().next().unwrap_or_default().to_owned()),
                at_ms: Some(at_ms),
                unread,
            })
        })
        .collect();
    // Deduplicate doctor findings against panes already listed in NeedsYou or Failed.
    let listed: std::collections::HashSet<PaneId> = out
        .iter()
        .filter(|i| matches!(i.kind, BellKind::NeedsYou | BellKind::Failed))
        .filter_map(|i| i.pane)
        .collect();
    out.extend(
        trouble(view)
            .into_iter()
            .filter(|t| t.pane.is_none_or(|p| !listed.contains(&p))),
    );
    if let Some(update) = &view.update {
        let detail = match update.stage {
            UpdateStage::Available => Some("Enter to update without ending panes".to_owned()),
            UpdateStage::Updating => Some("Live update in progress".to_owned()),
            UpdateStage::Updated => Some("Running the latest build".to_owned()),
            UpdateStage::Differs => None,
        };
        out.push(BellItem {
            kind: BellKind::SystemUpdate,
            status: None,
            pane: None,
            session: None,
            machine: None,
            title: update.text.clone(),
            place: Vec::new(),
            detail,
            at_ms: None,
            unread: false,
        });
    }
    out.extend(view.machine_state.iter().filter_map(|(name, state)| {
        // An offline machine is listed but not counted: nothing is asked
        // of the user, and it connects again when it is back.
        let (detail, unread, at_ms) = match state {
            MachineState::Reconnecting => ("lost; reconnecting".to_owned(), true, Some(now)),
            MachineState::Offline => (
                view.offline_why.get(name).map_or_else(
                    || "offline; Enter to retry".to_owned(),
                    |why| format!("offline; Enter to retry · {why}"),
                ),
                false,
                None,
            ),
            MachineState::Attention => {
                ("not answering; Enter to retry".to_owned(), true, Some(now))
            }
            // The bar and TERMADA UPDATE section already show build status.
            MachineState::Online
            | MachineState::Connecting
            | MachineState::Updating
            | MachineState::Newer => {
                return None;
            }
        };
        Some(BellItem {
            kind: BellKind::MachineLost,
            status: None,
            pane: None,
            session: None,
            machine: Some(name.clone()),
            title: name.clone(),
            place: Vec::new(),
            detail: Some(detail),
            at_ms,
            unread,
        })
    }));
    out.extend(view.offers.iter().map(|offer| BellItem {
        kind: offer_kind(offer),
        status: None,
        pane: None,
        session: None,
        machine: Some(offer.machine.clone()),
        title: offer_title(offer),
        place: if view.machine_state.is_empty() {
            Vec::new()
        } else {
            vec![offer.machine.clone()]
        },
        detail: offer_detail(view, offer),
        at_ms: Some(offer.since_ms),
        // Passive connect/update offers appear in the bell without inflating
        // the urgent interrupt badge.
        unread: false,
    }));
    out.sort_by(|a, b| {
        let time_ord = if a.kind == BellKind::NeedsYou && b.kind == BellKind::NeedsYou {
            a.at_ms.cmp(&b.at_ms)
        } else {
            b.at_ms.cmp(&a.at_ms)
        };
        (a.kind, !a.unread)
            .cmp(&(b.kind, !b.unread))
            .then(time_ord)
            .then_with(|| a.title.cmp(&b.title))
    });
    // Cap already-read DONE items so long sessions never bloat the dropdown.
    let mut read_done = 0usize;
    out.retain(|item| {
        if item.kind == BellKind::Finished && !item.unread {
            read_done += 1;
            return read_done <= MAX_READ_DONE;
        }
        true
    });
    out
}

/// One item for each agent's pane `termada doctor` would name, counted
/// on the bell when it can lose the user's work. Conversation files are
/// on the agents' machines, so a lost one is left to `termada doctor`.
fn trouble(view: &ClientView) -> Vec<BellItem> {
    let found = termada_proto::findings(&view.model, |_| true, termada_agents::can);
    let mut out: Vec<BellItem> = Vec::new();
    for f in &found {
        if out.iter().any(|i| i.pane == Some(f.pane)) {
            continue;
        }
        let Some(session) = view.model.session_in(f.pane) else {
            continue;
        };
        let problems: Vec<_> = found
            .iter()
            .filter(|o| o.pane == f.pane)
            .map(|o| o.problem)
            .collect();
        let workspace = view.model.workspace_of(f.pane);
        let machine = workspace.and_then(|w| view.machine_of.get(&w)).cloned();
        out.push(BellItem {
            kind: BellKind::Trouble,
            status: None,
            pane: Some(f.pane),
            session: Some(session.id),
            title: title(view, f.pane, session),
            place: machine
                .iter()
                .cloned()
                .chain(session.agent.clone())
                .collect(),
            machine,
            detail: Some(format!(
                "{}; Enter to triage",
                problems
                    .iter()
                    .map(|p| p.summary())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
            at_ms: Some(session.last_change_ms),
            unread: problems.iter().any(|p| p.loses_work()),
        });
    }
    out
}

/// What an offer asks: "Connect Claude Code, Codex and 2 more?", or
/// "Update" when each agent is connected by an older Termada.
fn offer_title(offer: &ConnectOffer) -> String {
    const NAMED: usize = 3;
    let verb = if offer.agents.iter().all(|a| a.outdated) {
        "Update"
    } else {
        "Connect"
    };
    let names: Vec<&str> = offer.agents.iter().map(|a| a.name.as_str()).collect();
    let listed = match names.len() {
        0 => String::new(),
        1 => names[0].to_owned(),
        n if n <= NAMED => format!("{} and {}", names[..n - 1].join(", "), names[n - 1]),
        n => format!(
            "{} and {} more",
            names[..NAMED - 1].join(", "),
            n - (NAMED - 1)
        ),
    };
    format!("{verb} {listed}?")
}

/// The bell's kind for `offer`.
fn offer_kind(offer: &ConnectOffer) -> BellKind {
    match offer.what {
        OfferKind::Connect => BellKind::Connect,
        OfferKind::Update => BellKind::Updates,
    }
}

/// An offer's second line: how its work goes, or for an update, each
/// version it moves to.
fn offer_detail(view: &ClientView, offer: &ConnectOffer) -> Option<String> {
    match (offer.what, offer.connecting) {
        (OfferKind::Connect, true) => Some("connecting…".to_owned()),
        (OfferKind::Update, true) => Some("updating…".to_owned()),
        (OfferKind::Connect, false) => None,
        (OfferKind::Update, false) => {
            let tools = view.tools.get(&offer.machine)?;
            let moves: Vec<String> = offer
                .agents
                .iter()
                .filter_map(|a| tools.iter().find(|t| t.agent == a.agent))
                .map(|t| {
                    let from = t.version.as_deref().unwrap_or("?");
                    format!("{from} → {}", t.latest.as_deref().unwrap_or("?"))
                })
                .collect();
            Some(format!(
                "{}; chats start again on it once idle",
                moves.join(", ")
            ))
        }
    }
}

/// The offer an item of kind [`BellKind::Connect`] or
/// [`BellKind::Updates`] shows.
pub fn offer<'a>(view: &'a ClientView, item: &BellItem) -> Option<&'a ConnectOffer> {
    let machine = item.machine.as_deref()?;
    view.offers
        .iter()
        .find(|o| o.machine == machine && offer_kind(o) == item.kind)
}

/// How many items the bell's badge counts: the unread ones.
pub fn unread(items: &[BellItem]) -> usize {
    items.iter().filter(|i| i.unread).count()
}
