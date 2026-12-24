//! The bell: what is wrong or on offer on every machine shown, most urgent
//! first. What agents are doing is the sidebar's. Pure.

use termada_proto::PaneId;

use crate::navigator::title;
use crate::view::{ClientView, ConnectOffer, MachineState, OfferKind};

/// What a bell item is about, most urgent first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum BellKind {
    /// An agent's pane is at risk of losing work; it stays until it is
    /// repaired.
    Trouble,
    /// A paired machine stopped answering.
    MachineLost,
    /// Agents on a machine are not connected to Termada; it stays until
    /// the user connects them or says not now.
    Connect,
    /// Agents on a machine have a newer version on offer; it stays until
    /// the user updates them or says not now.
    Updates,
}

impl BellKind {
    /// Its section's heading.
    pub fn heading(self) -> &'static str {
        match self {
            Self::Trouble => "WORK AT RISK",
            Self::MachineLost => "MACHINES",
            Self::Connect => "CONNECT AGENTS",
            Self::Updates => "UPDATE AGENTS",
        }
    }
}

/// One bell item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BellItem {
    /// What it is about.
    pub kind: BellKind,
    /// The agent's pane; `None` for a machine.
    pub pane: Option<PaneId>,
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
    /// Something is wrong, rather than on offer: it counts on the bell.
    pub wrong: bool,
}

/// The bell's items, by kind, what is wrong first and newest first in each.
pub fn items(view: &ClientView) -> Vec<BellItem> {
    let now = view.now_ms;
    let mut out = trouble(view);
    out.extend(view.machine_state.iter().filter_map(|(name, state)| {
        // An offline machine is listed but not counted: nothing is asked
        // of the user, and it connects again when it is back.
        let (detail, wrong, at_ms) = match state {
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
            // The build notice already shows build status.
            MachineState::Online
            | MachineState::Connecting
            | MachineState::Updating
            | MachineState::Newer => {
                return None;
            }
        };
        Some(BellItem {
            kind: BellKind::MachineLost,
            pane: None,
            machine: Some(name.clone()),
            title: name.clone(),
            place: Vec::new(),
            detail: Some(detail),
            at_ms,
            wrong,
        })
    }));
    out.extend(view.offers.iter().map(|offer| BellItem {
        kind: offer_kind(offer),
        pane: None,
        machine: Some(offer.machine.clone()),
        title: offer_title(offer),
        place: if view.machine_state.is_empty() {
            Vec::new()
        } else {
            vec![offer.machine.clone()]
        },
        detail: offer_detail(view, offer),
        at_ms: Some(offer.since_ms),
        wrong: false,
    }));
    out.sort_by(|a, b| {
        (a.kind, !a.wrong)
            .cmp(&(b.kind, !b.wrong))
            .then(b.at_ms.cmp(&a.at_ms))
            .then_with(|| a.title.cmp(&b.title))
    });
    out
}

/// One item for each agent's pane `termada doctor` says can lose the user's
/// work. Conversation files are
/// on the agents' machines, so a lost one is left to `termada doctor`.
fn trouble(view: &ClientView) -> Vec<BellItem> {
    let found: Vec<_> = termada_proto::findings(&view.model, |_| true, termada_agents::can)
        .into_iter()
        .filter(|f| f.problem.loses_work())
        .collect();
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
            pane: Some(f.pane),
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
            wrong: true,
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

/// How many items the bell's badge counts.
pub fn wrong(items: &[BellItem]) -> usize {
    items.iter().filter(|i| i.wrong).count()
}
