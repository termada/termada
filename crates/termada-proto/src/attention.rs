//! Attention rank and the navigator: one pure function every device uses,
//! so every device orders sessions the same way.

use serde::{Deserialize, Serialize};

use crate::{AgentState, Model, PaneId, Session, WorkspaceId};

/// How urgently a session wants the user, most urgent first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Attention {
    /// Waiting on the user (a pending request, or blocked).
    NeedsYou,
    /// Its turn failed.
    Failed,
    /// Finished a turn nobody has looked at.
    FinishedUnseen,
    /// Working.
    Working,
    /// Idle, or a shell.
    Idle,
    /// Settled by the user.
    #[serde(alias = "Inactive")]
    Settled,
    /// Put aside by the user for now.
    Snoozed,
}

/// A session's attention rank at `now_ms`. A snooze never hides a session
/// that needs the user, and a settled one stays settled whatever its last
/// turn did until it needs the user or works.
/// Subagents its agent left running keep it working; shells do not.
pub fn rank(session: &Session, now_ms: i64) -> Attention {
    if session.pending.is_some() || session.activity == AgentState::Blocked {
        Attention::NeedsYou
    } else if session.snoozed_until_ms.is_some_and(|until| now_ms < until) {
        Attention::Snoozed
    } else if session.settled
        && session.activity != AgentState::Working
        && !session.awaits_background()
    {
        Attention::Settled
    } else if session.activity == AgentState::Failed {
        Attention::Failed
    } else if session.finished_unseen {
        Attention::FinishedUnseen
    } else if session.activity == AgentState::Working || session.awaits_background() {
        Attention::Working
    } else {
        Attention::Idle
    }
}

/// The navigator's order, applied to workspaces and to sessions in them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Sort {
    /// Most urgent first.
    #[default]
    Attention,
    /// Latest change first.
    Recent,
    /// The workspace, tab, and pane order.
    Manual,
}

impl Sort {
    /// The next order in the cycle Attention, Recent, Manual.
    pub fn next(self) -> Self {
        match self {
            Self::Attention => Self::Recent,
            Self::Recent => Self::Manual,
            Self::Manual => Self::Attention,
        }
    }

    /// A short name for the status line.
    pub fn label(self) -> &'static str {
        match self {
            Self::Attention => "attention",
            Self::Recent => "recent",
            Self::Manual => "manual",
        }
    }
}

/// Which sessions the navigator shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Filter {
    /// Every session.
    #[default]
    All,
    /// Only sessions waiting on the user.
    NeedsYou,
    /// Only working sessions.
    Working,
}

impl Filter {
    fn keeps(self, rank: Attention) -> bool {
        match self {
            Self::All => true,
            Self::NeedsYou => rank == Attention::NeedsYou,
            Self::Working => rank == Attention::Working,
        }
    }
}

/// The navigator: sessions grouped by workspace in the chosen order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavigatorModel {
    /// The filter applied.
    pub filter: Filter,
    /// The order applied.
    pub sort: Sort,
    /// Workspaces, in order.
    pub groups: Vec<WorkspaceGroup>,
}

/// One workspace in the navigator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceGroup {
    pub workspace: WorkspaceId,
    /// Its label.
    pub label: String,
    /// Its sessions, by pane, in order.
    pub panes: Vec<PaneId>,
    /// Its most urgent session's rank, if it has sessions.
    pub top: Option<Attention>,
}

/// A session with what ordering needs, in manual order.
struct Row<'a> {
    pane: PaneId,
    session: &'a Session,
    rank: Attention,
}

/// Groups `model`'s sessions by workspace, filtered and ordered at `now_ms`.
/// Groups are kept together in every order; an empty group is dropped unless
/// the filter shows everything. Pinned sessions lead their workspace.
pub fn navigator(model: &Model, sort: Sort, filter: Filter, now_ms: i64) -> NavigatorModel {
    let mut groups: Vec<(usize, WorkspaceGroup, i64)> = model
        .workspace_order
        .iter()
        .filter_map(|id| model.workspaces.get(id))
        .enumerate()
        .filter_map(|(manual, ws)| {
            let mut rows: Vec<Row<'_>> = ws
                .tabs
                .iter()
                .filter_map(|t| model.tabs.get(t))
                .flat_map(|t| t.layout.panes())
                .filter_map(|pane| {
                    let session = model.session_in(pane)?;
                    Some(Row {
                        pane,
                        session,
                        rank: rank(session, now_ms),
                    })
                })
                .filter(|r| filter.keeps(r.rank))
                .collect();
            if rows.is_empty() && filter != Filter::All {
                return None;
            }
            order_rows(&mut rows, sort);
            let latest = rows
                .iter()
                .map(|r| r.session.last_change_ms)
                .max()
                .unwrap_or(i64::MIN);
            let group = WorkspaceGroup {
                workspace: ws.id,
                label: ws.label.clone(),
                top: rows.iter().map(|r| r.rank).min(),
                panes: rows.iter().map(|r| r.pane).collect(),
            };
            Some((manual, group, latest))
        })
        .collect();
    match sort {
        // A workspace without sessions sorts after every rank.
        Sort::Attention => groups.sort_by_key(|(manual, g, _)| (g.top.is_none(), g.top, *manual)),
        Sort::Recent => {
            groups.sort_by_key(|(manual, _, latest)| (std::cmp::Reverse(*latest), *manual))
        }
        Sort::Manual => {}
    }
    NavigatorModel {
        filter,
        sort,
        groups: groups.into_iter().map(|(_, g, _)| g).collect(),
    }
}

/// Orders one workspace's sessions, pinned ones first. The sort is stable,
/// so ties keep manual order.
fn order_rows(rows: &mut [Row<'_>], sort: Sort) {
    match sort {
        Sort::Attention => rows.sort_by_key(|r| {
            // The longest wait first for requests; the latest change first
            // for everything else.
            let when = r.session.last_change_ms;
            let age = if r.rank == Attention::NeedsYou {
                when
            } else {
                when.saturating_neg()
            };
            (r.rank, age)
        }),
        Sort::Recent => rows.sort_by_key(|r| std::cmp::Reverse(r.session.last_change_ms)),
        Sort::Manual => {}
    }
    rows.sort_by_key(|r| !r.session.pinned);
}
