//! The navigator's rows: one pure builder for the sidebar and the
//! full-width navigator.

mod archived;
mod groups;
mod projects;
mod session_rows;

use std::cmp::Reverse;
use std::collections::HashSet;

use jiff::tz::TimeZone;
use termada_proto::agent_view;
use termada_proto::attention::{Attention, Filter, Sort, navigator, rank};
use termada_proto::{
    AgentState, ArchivedSession, GroupId, PaneId, Session, SessionId, WorkspaceId,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::layout::WidthClass;
use crate::theme::{Status, session_status, state_word};
use crate::view::{ClientView, MachineState};
pub use archived::archived_title;
use archived::{archived_rows, fork_order};
pub use groups::{group_chats, groups};
use groups::{grouped_rows, places};
pub use projects::{home_short, machine_workspace};
use projects::{machine_rows, project_rows};
pub use session_rows::{age, ago, clock, mode_and_context, shorten_middle, title};
use session_rows::{matches, session_row, subagent_rows};
use termada_config::{AgentPanelSort, UiConfig};

/// The navigator's own state, kept by the client.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NavState {
    /// The search text, when searching.
    pub search: Option<String>,
    /// True while keys type into the search.
    pub typing: bool,
    /// Projects folded in the Projects tab.
    pub collapsed: HashSet<WorkspaceId>,
    /// The highlighted row, while the navigator has the keys.
    pub cursor: usize,
    /// True when the Archived group is unfolded.
    pub archived_open: bool,
    /// Lines the phone switcher is scrolled down.
    pub scroll: usize,
    /// Sections folded or unfolded against how they start: Snoozed and
    /// Settled start folded, the rest open.
    pub toggled: HashSet<Section>,
    /// The row the list starts at once scrolled by hand; `None` follows the
    /// highlighted row.
    pub list_top: Option<usize>,
    /// The open tab: `Manual` is Projects, the rest the Inbox.
    pub sort: Sort,
    /// Which agents the list shows.
    pub filter: Filter,
    /// The phone switcher lists the messages of the chat on screen in
    /// place of the agents.
    pub chat: bool,
    /// Projects showing all their agents, not just the newest
    /// [`PROJECT_SHOWS`].
    pub more: HashSet<WorkspaceId>,
    /// Projects showing their settled agents, by their main checkout.
    pub settled_open: HashSet<WorkspaceId>,
    /// Groups of chats folded in the inbox.
    pub folded_groups: HashSet<GroupId>,
    /// The one machine shown, by name; `None` shows every machine.
    pub machine: Option<String>,
    /// The one project shown; `None` shows every project.
    pub project: Option<WorkspaceId>,
    /// A menu opened from the phone switcher, which shows again when the
    /// menu closes.
    pub menu_over: bool,
}

/// What the filter menu narrows the list to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Narrow {
    /// Which agents show.
    Agents(Filter),
    /// The machine of this workspace only, or every machine.
    Machine(Option<WorkspaceId>),
    /// This project only, or every project.
    Project(Option<WorkspaceId>),
}

/// The machine the list is narrowed to, while it is one of those shown.
pub fn only_machine(view: &ClientView) -> Option<&String> {
    view.nav
        .machine
        .as_ref()
        .filter(|m| view.machine_of.values().any(|n| n == *m))
}

/// The project the list is narrowed to, while it is open.
pub fn only_project(view: &ClientView) -> Option<WorkspaceId> {
    view.nav
        .project
        .filter(|w| view.model.workspaces.contains_key(w))
}

/// How many of the filter's choices leave something out: which agents,
/// the machine, and the project.
pub fn narrowings(view: &ClientView) -> usize {
    usize::from(view.nav.filter != Filter::All)
        + usize::from(only_machine(view).is_some())
        + usize::from(only_project(view).is_some())
}

/// True when the filter leaves some agents or projects out.
pub fn narrowed(view: &ClientView) -> bool {
    narrowings(view) > 0
}

/// True when the machine or project the list is narrowed to leaves
/// `workspace` out.
fn left_out(view: &ClientView, workspace: WorkspaceId) -> bool {
    only_machine(view).is_some_and(|m| view.machine_of.get(&workspace) != Some(m))
        || only_project(view).is_some_and(|p| !crate::projects::same_family(view, p, workspace))
}

/// Agents a project shows before a `N more` row.
pub const PROJECT_SHOWS: usize = 5;

/// The tab the sidebar starts on: Projects for
/// `agent_panel_sort = "spaces"`, else the Inbox.
pub fn start_sort(ui: &UiConfig) -> Sort {
    match ui.agent_panel_sort {
        AgentPanelSort::Spaces => Sort::Manual,
        AgentPanelSort::Priority => Sort::Attention,
    }
}

/// The inbox's sections in the order they show.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum Section {
    /// Kept at the top by hand.
    Pinned,
    /// Running, or finished a turn under [`REGROUP_AFTER_MS`] ago.
    Working,
    /// The user's turn: waiting on them, failed, finished, or resting.
    Active,
    /// Put aside by the user for now.
    Snoozed,
    /// Settled by the user until its agent does something new.
    Settled,
}

/// How long an agent whose turn just finished stays on the Working shelf:
/// agents pause between steps, and a row should not jump for a pause.
pub const REGROUP_AFTER_MS: i64 = 2_000;

impl Section {
    /// Every section, in the order they show.
    pub const ALL: [Self; 5] = [
        Self::Pinned,
        Self::Working,
        Self::Active,
        Self::Snoozed,
        Self::Settled,
    ];

    /// Its heading.
    pub fn label(self) -> &'static str {
        match self {
            Self::Pinned => "Pinned",
            Self::Active => "Active",
            Self::Working => "Working",
            Self::Snoozed => "Snoozed",
            Self::Settled => "Settled",
        }
    }
}

/// True when project `id` is folded in `view`: never while one of its
/// agents needs you, while searching, or on a phone, whose switcher lists
/// every agent.
fn project_folded(view: &ClientView, id: WorkspaceId, needs_you: bool, searching: bool) -> bool {
    view.nav.collapsed.contains(&id)
        && !needs_you
        && !searching
        && view.width_class != WidthClass::Phone
}

/// True when `section` is folded in `view`; never while searching.
pub fn section_folded(view: &ClientView, section: Section) -> bool {
    let starts_folded = matches!(section, Section::Snoozed | Section::Settled);
    view.nav.search.is_none() && starts_folded != view.nav.toggled.contains(&section)
}

/// When a session's state began: when it started waiting on the user,
/// else its last change.
pub fn changed_at(session: &Session) -> i64 {
    session
        .pending
        .as_ref()
        .map_or(session.last_change_ms, |p| p.since_ms)
}

/// One navigator row: the open tab's, then the Archived group's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavRow {
    /// A machine that stopped answering or, in the Projects order, has no
    /// project.
    Machine {
        /// Its name.
        name: String,
        /// How its connection stands; `None` for this window's machine.
        state: Option<MachineState>,
    },
    /// A section's heading.
    Section {
        /// Which.
        section: Section,
        /// Sessions in it.
        count: usize,
        /// True when its sessions are folded away.
        folded: bool,
        /// True when a blank line comes before it.
        gap: bool,
    },
    /// A group of chats heading those of them in its section of the inbox.
    Group {
        /// The group.
        id: GroupId,
        /// Its name.
        name: String,
        /// Its chats in the section.
        count: usize,
        /// True when they are folded away.
        folded: bool,
        /// Its most urgent chat's state.
        status: Status,
    },
    /// A project, or one of its other checkouts, heading its agents in the
    /// Projects order.
    Project {
        /// The workspace.
        id: WorkspaceId,
        /// Its label.
        label: String,
        /// True when its agents are folded away; never while one needs you.
        folded: bool,
        /// True for a checkout without agents, under its project's heading.
        nested: bool,
        /// True when a blank line comes before it.
        gap: bool,
        /// Its agents that are neither snoozed nor settled.
        count: usize,
        /// True when it lists agents under it, so it folds.
        holds: bool,
        /// Its most urgent agent's state.
        status: Status,
        /// Its folder's branch, when in a repository.
        branch: Option<String>,
        /// Commits its branch's upstream has that it does not.
        behind: u32,
        /// Commits its branch has that its upstream does not.
        ahead: u32,
        /// Its folder, `~` for a home folder, while unfolded and another
        /// project shown has the same name.
        path: Option<String>,
        /// Its machine and how that machine's connection stands, when
        /// several machines show.
        machine: Option<(String, Option<MachineState>)>,
    },
    /// Stands for a project's agents past [`PROJECT_SHOWS`]; a click shows
    /// them.
    More {
        /// The project's main checkout.
        workspace: WorkspaceId,
        /// Agents not shown.
        hidden: usize,
    },
    /// Stands for a project's settled agents; a click shows or hides them.
    Settled {
        /// The project's main checkout.
        project: WorkspaceId,
        /// Its settled agents.
        count: usize,
        /// True while they are hidden.
        folded: bool,
    },
    /// A session running an agent, by its pane.
    Session {
        pane: PaneId,
        /// Its state.
        status: Status,
        /// Its title.
        title: String,
        /// When its state began (Unix milliseconds).
        at_ms: i64,
        /// True while it waits on the user, failed, or finished unseen.
        unread: bool,
        /// Its machine, when several machines show and most chats are on
        /// another; under a project's heading, only when it is not the
        /// heading's.
        machine: Option<String>,
        /// Its project's name.
        workspace: String,
        /// Headings it is under, a project's or a group's; 0 right in a section.
        level: u16,
        /// How much of it shows.
        shape: Shape,
        agent: Option<String>,
        /// True when it is a fork of the session above it.
        fork: bool,
        /// Its state in a word, or the work it left running counted
        /// (`2 shells`).
        word: String,
        /// Its folder's branch, when in a worktree or not its workspace's.
        branch: Option<String>,
        /// True when the row shows how long ago its state began; a
        /// snoozed one says when it wakes instead.
        aged: bool,
    },
    /// A subagent of the session above it.
    Subagent {
        /// The parent session's pane.
        pane: PaneId,
        /// `↳ <kind>`, with its worktree's name when it has its own.
        title: String,
        /// Headings its session is under.
        level: u16,
    },
    /// The Archived group's heading, after the agents.
    ArchivedHeading {
        /// Archived sessions shown under it.
        count: usize,
        /// True when folded; never while searching.
        collapsed: bool,
    },
    /// An archived session.
    Archived {
        session: SessionId,
        /// Its title.
        title: String,
    },
}

impl NavRow {
    /// True for a row that stands alone or heads the rows under it: a
    /// machine, a section, or the Archived group.
    pub fn is_heading(&self) -> bool {
        matches!(
            self,
            Self::Machine { .. } | Self::Section { .. } | Self::ArchivedHeading { .. }
        )
    }
}

/// The navigator's rows, searched and folded as `view.nav` says. A search
/// keeps the workspaces it matches or whose agents it matches.
pub fn rows(view: &ClientView, now_ms: i64) -> Vec<NavRow> {
    let query = view
        .nav
        .search
        .as_deref()
        .map(str::to_lowercase)
        .filter(|q| !q.is_empty());
    let query = query.as_deref();
    match view.nav.sort {
        Sort::Manual => project_rows(view, query, now_ms),
        Sort::Attention | Sort::Recent => inbox_rows(view, query, now_ms),
    }
}

/// The agent reading `source`'s chat to take it over, until it has or stops.
fn taker<'a>(view: &'a ClientView, source: &Session) -> Option<&'a Session> {
    let offer = view.model.handoff_from(source)?;
    let taker = view.model.sessions.get(&offer.to)?;
    (offer.result.is_none() && !view.model.at_rest(taker)).then_some(taker)
}

/// The chat `session`'s agent is reading to take over.
fn taking_over<'a>(view: &'a ClientView, session: &Session) -> Option<&'a Session> {
    let offer = view.model.handoff_to(session)?;
    let source = view.model.sessions.get(&offer.from.as_ref()?.session)?;
    (taker(view, source)?.id == session.id).then_some(source)
}

/// True when the list shows `pane`: it runs an agent, or, while the tab
/// line is hidden, it is the first pane of a screen with no agent, which
/// would have no other way to be opened.
/// A chat another agent is reading to take over shows as that agent's row,
/// unless you are looking at it or it needs you.
fn listed(view: &ClientView, pane: PaneId, session: &Session) -> bool {
    if session.agent.is_some() {
        return taker(view, session).is_none()
            || view.focused() == Some(pane)
            || session_status(session, view.now_ms).needs_you();
    }
    !view.tab_bar
        && view
            .model
            .panes
            .get(&pane)
            .and_then(|p| view.model.tabs.get(&p.tab))
            .is_some_and(|t| {
                let panes = t.layout.panes();
                panes.first() == Some(&pane)
                    && panes
                        .iter()
                        .all(|p| view.model.session_in(*p).is_none_or(|s| s.agent.is_none()))
            })
}

/// How a session's row is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// Its project and state, its title, then its branch and pull request
    /// when it has either.
    Card,
    /// One line: its title, its project, and its state.
    Line,
    /// One line under its project's heading: its title and its state.
    Bare,
}

/// The inbox: every project's agents in [`Section`]s, those that need the
/// user or failed first in theirs, then the newest change. A project folded
/// in the Projects order keeps its agents here.
fn inbox_rows(view: &ClientView, query: Option<&str>, now_ms: i64) -> Vec<NavRow> {
    let mut agents: Vec<(PaneId, &Session)> = Vec::new();
    for group in navigator(&view.model, Sort::Manual, Filter::All, now_ms).groups {
        if left_out(view, group.workspace) {
            continue;
        }
        let name = match view.machine_of.get(&group.workspace) {
            Some(machine) => format!("{machine} · {}", group.label),
            None => group.label.clone(),
        };
        let hit = query.is_none_or(|q| name.to_lowercase().contains(q));
        agents.extend(
            group
                .panes
                .iter()
                .filter_map(|p| Some((*p, view.model.session_in(*p)?)))
                .filter(|(pane, s)| listed(view, *pane, s))
                .filter(|(pane, s)| hit || query.is_some_and(|q| matches(view, *pane, s, q)))
                .filter(|(_, s)| shows(view.nav.filter, session_status(s, now_ms))),
        );
    }
    let mut out = Vec::new();
    if plugin_view(view, &mut agents, now_ms) {
        for (pane, session) in agents {
            out.push(session_row(
                view,
                (pane, session, false),
                (0, Shape::Card),
                now_ms,
            ));
            out.extend(subagent_rows(pane, session, 0));
        }
    } else {
        agents.sort_by_key(|(_, s)| (!urgent(s, now_ms), Reverse(changed_at(s))));
        out.extend(section_rows(view, &agents, &Section::ALL, false, now_ms));
    }
    let usual = usual_machine(view);
    for row in &mut out {
        if let NavRow::Session { machine, .. } = row
            && machine.as_deref() == usual
        {
            *machine = None;
        }
    }
    out.extend(machine_rows(view, query, false));
    out.extend(archived_rows(view, query));
    out
}

/// The machine more than half of the chats are on, which cards leave
/// unsaid; only a chat elsewhere names its machine.
fn usual_machine(view: &ClientView) -> Option<&str> {
    let machines: Vec<Option<&str>> = view
        .model
        .sessions
        .values()
        .filter_map(|s| view.model.panes.get(&s.pane))
        .filter_map(|p| view.model.tabs.get(&p.tab))
        .map(|t| view.machine_of.get(&t.workspace).map(String::as_str))
        .collect();
    let most = |m: &&str| machines.iter().filter(|n| **n == Some(*m)).count() * 2 > machines.len();
    machines.iter().copied().flatten().find(most)
}

/// True when `session` waits on the user or failed: it leads its section,
/// and shows through a fold.
fn urgent(session: &Session, now_ms: i64) -> bool {
    matches!(
        rank(session, now_ms),
        Attention::NeedsYou | Attention::Failed
    )
}

/// Narrows `agents` to those the plugin view on the list keeps, and puts
/// them in its order when it sets one. True when it did, so the list shows
/// them in that order, without sections.
fn plugin_view(view: &ClientView, agents: &mut Vec<(PaneId, &Session)>, now_ms: i64) -> bool {
    let Some(on) = &view.model.agent_view else {
        return false;
    };
    let shown = agent_view::Shown {
        workspace_id: view.workspace.map(|w| w.to_string()),
        tab_id: view.tab().map(|t| t.id.to_string()),
    };
    let mut kept: Vec<((PaneId, &Session), agent_view::Entry)> = agents
        .iter()
        .filter_map(|&(pane, s)| Some(((pane, s), view_entry(view, pane, s, now_ms)?)))
        .filter(|(_, e)| {
            on.filter
                .as_ref()
                .is_none_or(|f| agent_view::matches(&shown, e, f))
        })
        .collect();
    if !on.sort.is_empty() {
        kept.sort_by(|(_, a), (_, b)| agent_view::compare(a, b, &on.sort));
    }
    *agents = kept.into_iter().map(|(agent, _)| agent).collect();
    !on.sort.is_empty()
}

/// The agent in `pane` as a plugin view sees it.
fn view_entry<'a>(
    view: &ClientView,
    pane: PaneId,
    session: &'a Session,
    now_ms: i64,
) -> Option<agent_view::Entry<'a>> {
    let model = &view.model;
    let tab = model.panes.get(&pane)?.tab;
    let workspace = model.tabs.get(&tab)?.workspace;
    let ws = model.workspaces.get(&workspace)?;
    let place = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
    let (status, attention) = match rank(session, now_ms) {
        Attention::NeedsYou => ("blocked", 4),
        Attention::Failed | Attention::FinishedUnseen => ("done", 3),
        Attention::Working => ("working", 2),
        _ if session.activity == AgentState::Unknown => ("unknown", 0),
        _ => ("idle", 1),
    };
    Some(agent_view::Entry {
        status,
        workspace_id: workspace.to_string(),
        tab_id: tab.to_string(),
        pane_id: pane.to_string(),
        agent: session.agent.as_deref(),
        seen: !session.finished_unseen,
        state_change_seq: u64::try_from(session.last_change_ms).unwrap_or_default(),
        workspace_order: place(model.workspace_order.iter().position(|w| *w == workspace)?),
        tab_order: place(ws.tabs.iter().position(|t| *t == tab)? + 1),
        pane_order: place(
            ws.tabs
                .iter()
                .filter_map(|t| model.tabs.get(t))
                .flat_map(|t| t.layout.panes())
                .position(|p| p == pane)?
                + 1,
        ),
        attention,
        tokens: &session.tokens,
        now_ms,
    })
}

/// Each of `sections` that holds one of `agents` (newest first): its
/// heading, then its agents unless folded. `after` puts a blank line
/// before the first heading too.
fn section_rows(
    view: &ClientView,
    agents: &[(PaneId, &Session)],
    sections: &[Section],
    after: bool,
    now_ms: i64,
) -> Vec<NavRow> {
    let mut out = Vec::new();
    let places = places(agents, now_ms);
    for section in sections.iter().copied() {
        let shown: Vec<&(PaneId, &Session)> = agents
            .iter()
            .zip(&places)
            .filter(|(_, place)| **place == section)
            .map(|(agent, _)| agent)
            .collect();
        if shown.is_empty() {
            continue;
        }
        let folded = section_folded(view, section);
        let count = shown.len();
        out.push(NavRow::Section {
            section,
            count,
            folded,
            gap: after || !out.is_empty(),
        });
        if !folded && !matches!(section, Section::Snoozed | Section::Settled) {
            out.extend(grouped_rows(view, &shown, now_ms));
            continue;
        }
        let shape = match section {
            Section::Snoozed | Section::Settled => Shape::Line,
            _ => Shape::Card,
        };
        let (first, rest) = urgent_first(&shown, now_ms);
        for ((pane, session), fork) in first
            .into_iter()
            .chain(rest.into_iter().filter(|_| !folded))
        {
            out.push(session_row(view, (pane, session, fork), (0, shape), now_ms));
            out.extend(subagent_rows(pane, session, 0));
        }
    }
    out
}

/// A chat, and whether it is listed under the one it was forked from.
type Placed<'a> = ((PaneId, &'a Session), bool);

/// `shown` split into the chats that need the user or failed and the rest,
/// each in [`fork_order`]: apart, so a fork that needs the user is not under
/// a quiet parent.
fn urgent_first<'a>(
    shown: &[&(PaneId, &'a Session)],
    now_ms: i64,
) -> (Vec<Placed<'a>>, Vec<Placed<'a>>) {
    let (first, rest): (Vec<_>, Vec<_>) =
        shown.iter().copied().partition(|(_, s)| urgent(s, now_ms));
    (fork_order(&first), fork_order(&rest))
}

/// The section a session goes in: Pinned when pinned, else by its state.
/// A turn that finished under [`REGROUP_AFTER_MS`] ago keeps it working.
pub fn section_of(session: &Session, now_ms: i64) -> Section {
    if session.pinned {
        return Section::Pinned;
    }
    match rank(session, now_ms) {
        Attention::Snoozed => Section::Snoozed,
        Attention::Settled => Section::Settled,
        Attention::Working => Section::Working,
        Attention::NeedsYou | Attention::Failed => Section::Active,
        _ if just_finished(session, now_ms) => Section::Working,
        _ => Section::Active,
    }
}

/// True while `session`'s last turn finished under [`REGROUP_AFTER_MS`]
/// ago.
fn just_finished(session: &Session, now_ms: i64) -> bool {
    session
        .last_finished_ms
        .is_some_and(|at| (0..REGROUP_AFTER_MS).contains(&now_ms.saturating_sub(at)))
}

/// When the next agent whose turn just finished leaves the Working shelf,
/// so the window draws the list again then.
pub fn next_regroup_ms(view: &ClientView, now_ms: i64) -> Option<i64> {
    view.model
        .sessions
        .values()
        .filter(|s| s.agent.is_some() && just_finished(s, now_ms))
        .filter_map(|s| s.last_finished_ms)
        .map(|at| at + REGROUP_AFTER_MS)
        .min()
}

/// True when `filter` keeps an agent in `status`.
pub fn shows(filter: Filter, status: Status) -> bool {
    match filter {
        Filter::All => true,
        Filter::NeedsYou => status.needs_you(),
        Filter::Working => status == Status::Working,
    }
}

/// How many agents each filter keeps: all, needing you, working.
pub fn filter_counts(view: &ClientView, now_ms: i64) -> [usize; 3] {
    let states: Vec<Status> = view
        .model
        .sessions
        .values()
        .filter(|s| s.agent.is_some())
        .map(|s| session_status(s, now_ms))
        .collect();
    [Filter::All, Filter::NeedsYou, Filter::Working]
        .map(|f| states.iter().filter(|s| shows(f, **s)).count())
}

/// A workspace's most urgent agent's state, shown beside the workspace;
/// `Unknown` without agents.
pub fn workspace_status(view: &ClientView, workspace: WorkspaceId, now_ms: i64) -> Status {
    view.model
        .workspaces
        .get(&workspace)
        .into_iter()
        .flat_map(|w| &w.tabs)
        .filter_map(|t| view.model.tabs.get(t))
        .flat_map(|t| t.layout.panes())
        .filter_map(|p| view.model.session_in(p))
        .filter(|s| s.agent.is_some())
        .map(|s| session_status(s, now_ms))
        .max()
        .unwrap_or(Status::Unknown)
}

/// The agents' panes as the sidebar lists them, in its order and past
/// folds left out: the order the previous and next chat keys step through.
pub fn shown_agents(view: &ClientView) -> Vec<PaneId> {
    rows(view, view.now_ms)
        .iter()
        .filter_map(|r| match r {
            NavRow::Session { pane, .. } => Some(*pane),
            _ => None,
        })
        .collect()
}

/// Panes running an agent, in attention order: the order agent numbers
/// (`FocusAgent`) and the strip count in.
pub fn agent_panes(view: &ClientView) -> Vec<PaneId> {
    navigator(&view.model, Sort::Attention, Filter::All, view.now_ms)
        .groups
        .iter()
        .flat_map(|g| &g.panes)
        .copied()
        .filter(|p| view.model.session_in(*p).is_some_and(|s| s.agent.is_some()))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use termada_proto::{
        AgentState, Event, Layout, Model, Pane, PaneId, PaneStatus, Session, SessionId, Tab, TabId,
        Workspace, WorkspaceId,
    };

    use super::*;
    use crate::layout::WidthClass;
    use crate::view::ClientView;

    /// One fixture session: workspace, agent, state, title.
    type Spec = (&'static str, Option<&'static str>, AgentState, &'static str);

    fn view(specs: &[Spec]) -> ClientView {
        let mut model = Model::default();
        let mut tabs: Vec<(&str, WorkspaceId, TabId, Vec<PaneId>)> = Vec::new();
        for (ws_label, agent, state, title) in specs {
            if !tabs.iter().any(|(l, ..)| l == ws_label) {
                let id = WorkspaceId::new();
                model.apply(&Event::WorkspaceCreated {
                    workspace: Workspace {
                        id,
                        label: (*ws_label).into(),
                        cwd: PathBuf::from("/w"),
                        tabs: vec![],
                        tokens: Default::default(),
                    },
                });
                tabs.push((ws_label, id, TabId::new(), Vec::new()));
            }
            let Some(entry) = tabs.iter_mut().find(|(l, ..)| l == ws_label) else {
                continue;
            };
            let pane = PaneId::new();
            let session = SessionId::new();
            let mut s = Session::new(session, pane, 0);
            s.agent = agent.map(str::to_owned);
            s.activity = *state;
            s.title = Some((*title).into());
            model.panes.insert(
                pane,
                Pane {
                    id: pane,
                    tab: entry.2,
                    label: None,
                    cwd: PathBuf::from("/w"),
                    argv: vec![],
                    status: PaneStatus::Running { child_pid: 1 },
                    session,
                    temporary: false,
                    pinned_size: None,
                    right_click_to_program: false,
                    scopes: Vec::new(),
                    lead: None,
                    watches_pr: false,
                },
            );
            model.sessions.insert(session, s);
            entry.3.push(pane);
        }
        for (_, ws, tab, panes) in &tabs {
            let layout = panes[1..].iter().fold(Layout::Pane(panes[0]), |l, p| {
                l.split(
                    *l.panes().last().unwrap_or(p),
                    *p,
                    termada_proto::SplitDirection::SideBySide,
                )
                .unwrap_or(l)
            });
            model.apply(&Event::TabCreated {
                tab: Tab {
                    id: *tab,
                    workspace: *ws,
                    label: None,
                    layout,
                },
            });
        }
        let mut v = ClientView::new(model, WidthClass::Docked, "devbox".into());
        // These cases are about the inbox.
        v.nav.sort = Sort::Attention;
        v
    }

    fn workspace(view: &ClientView, label: &str) -> WorkspaceId {
        view.model
            .workspaces
            .values()
            .find(|w| w.label == label)
            .map(|w| w.id)
            .unwrap_or_default()
    }

    /// The listed sessions' titles, a fork's after an arrow.
    fn titles(v: &ClientView, rows: &[NavRow]) -> Vec<String> {
        rows.iter()
            .filter_map(|r| match r {
                NavRow::Session { pane, fork, .. } => {
                    let title = v.model.session_in(*pane)?.title.clone()?;
                    Some(if *fork { format!("↳ {title}") } else { title })
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_project_folded_in_projects_keeps_its_chats_in_the_inbox() {
        let mut v = view(&[
            ("shop", Some("claude"), AgentState::Idle, "Orders"),
            ("docs", Some("claude"), AgentState::Idle, "Guide"),
        ]);
        let shop = workspace(&v, "shop");
        v.nav.collapsed.insert(shop);
        assert_eq!(titles(&v, &rows(&v, 0)), vec!["Orders", "Guide"]);
        v.nav.sort = Sort::Manual;
        assert_eq!(titles(&v, &rows(&v, 0)), vec!["Guide"]);
    }

    #[test]
    fn a_folded_pinned_section_still_shows_what_needs_you() {
        let mut v = view(&[
            ("shop", Some("claude"), AgentState::Idle, "Orders"),
            ("shop", Some("claude"), AgentState::Blocked, "Billing"),
        ]);
        for s in v.model.sessions.values_mut() {
            s.pinned = true;
        }
        v.nav.toggled.insert(Section::Pinned);
        assert_eq!(titles(&v, &rows(&v, 0)), vec!["Billing"]);
    }

    #[test]
    fn agents_list_holds_only_sessions_with_an_agent() {
        let v = view(&[
            ("shop", Some("claude"), AgentState::Idle, "Orders"),
            ("shop", None, AgentState::Unknown, "shell"),
            ("docs", Some("codex"), AgentState::Idle, "Reference"),
        ]);
        let rows = rows(&v, 0);
        let places: Vec<&str> = rows
            .iter()
            .filter_map(|r| match r {
                NavRow::Session { workspace, .. } => Some(workspace.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(places, vec!["shop", "docs"]);
    }

    #[test]
    fn search_matches_titles_and_workspaces() {
        let mut v = view(&[
            ("api", Some("claude"), AgentState::Idle, "Rate limiter"),
            ("api", Some("claude"), AgentState::Idle, "Auth tokens"),
            ("docs", Some("claude"), AgentState::Idle, "Guide"),
            ("docs", Some("codex"), AgentState::Idle, "Reference"),
        ]);
        v.nav.search = Some("RATE".into());
        assert_eq!(titles(&v, &rows(&v, 0)), vec!["Rate limiter"]);
        v.nav.search = Some("docs".into());
        assert_eq!(titles(&v, &rows(&v, 0)), vec!["Guide", "Reference"]);
        v.nav.search = Some("codex".into());
        assert_eq!(titles(&v, &rows(&v, 0)), vec!["Reference"]);
        v.nav.search = Some("nothing".into());
        assert_eq!(rows(&v, 0), vec![]);
    }

    #[test]
    fn shorten_middle_keeps_both_ends() {
        assert_eq!(shorten_middle("Analytics, UI, Email", 12), "Analyt…Email");
        assert_eq!(shorten_middle("short", 12), "short");
        // Wide characters count as two columns.
        let wide = shorten_middle("漢字漢字漢字漢字", 7);
        assert_eq!(wide, "漢…字");
        assert_eq!(shorten_middle("anything", 0), "");
        assert_eq!(shorten_middle("anything", 1), "…");
    }

    #[test]
    fn age_formats() {
        let now = 10 * 86_400_000;
        assert_eq!(age(now, now - 20_000), "now");
        assert_eq!(age(now, now - 4 * 60_000), "4m");
        assert_eq!(age(now, now - 2 * 3_600_000), "2h");
        assert_eq!(age(now, now - 86_400_000), "1d");
        assert_eq!(age(now, now + 60_000), "now");
    }

    /// Makes the session titled `fork` a fork of the one titled `parent`.
    fn fork_of(v: &mut ClientView, fork: &str, parent: &str) {
        let id = |v: &ClientView, t: &str| {
            v.model
                .sessions
                .values()
                .find(|s| s.title.as_deref() == Some(t))
                .map(|s| s.id)
                .unwrap()
        };
        let (child, parent) = (id(v, fork), id(v, parent));
        v.model.sessions.get_mut(&child).unwrap().forked_from = Some(parent);
    }

    #[test]
    fn forks_follow_their_parent() {
        let mut v = view(&[
            ("shop", Some("claude"), AgentState::Idle, "Orders"),
            ("shop", Some("claude"), AgentState::Working, "Billing"),
            ("shop", Some("claude"), AgentState::Blocked, "Orders retry"),
            (
                "shop",
                Some("claude"),
                AgentState::Idle,
                "Orders retry again",
            ),
        ]);
        fork_of(&mut v, "Orders retry", "Orders");
        fork_of(&mut v, "Orders retry again", "Orders");
        // Within a section a fork follows its parent; one that needs you
        // comes first on its own.
        assert_eq!(
            titles(&v, &rows(&v, 0)),
            vec!["Billing", "Orders retry", "Orders", "↳ Orders retry again"]
        );
    }

    #[test]
    fn a_fork_without_its_parent_stays_top_level() {
        let mut v = view(&[
            ("shop", Some("claude"), AgentState::Idle, "Orders"),
            ("shop", Some("claude"), AgentState::Working, "Billing"),
        ]);
        let gone = SessionId::new();
        for s in v.model.sessions.values_mut() {
            if s.title.as_deref() == Some("Orders") {
                s.forked_from = Some(gone);
            }
        }
        assert_eq!(titles(&v, &rows(&v, 0)), vec!["Billing", "Orders"]);
    }

    #[test]
    fn row_shows_quiet_minutes() {
        let zone = jiff::tz::TimeZone::UTC;
        let now = 10 * 86_400_000;
        let mut s = Session::new(SessionId::new(), PaneId::new(), 0);
        s.activity = AgentState::Working;
        s.permission_mode = Some("plan".into());
        assert_eq!(mode_and_context(&s, now, &zone).as_deref(), Some("plan"));
        s.quiet_since_ms = Some(now - 12 * 60_000);
        assert_eq!(
            mode_and_context(&s, now, &zone).as_deref(),
            Some("quiet 12m")
        );
    }

    #[test]
    fn row_shows_limit_until() {
        let zone = jiff::tz::TimeZone::fixed(jiff::tz::offset(-4));
        let mut s = Session::new(SessionId::new(), PaneId::new(), 0);
        s.usage = Some(termada_proto::Usage {
            context_used: Some(50_000),
            context_window: Some(200_000),
            limit_resets_at: Some(1_792_440_000_000),
        });
        // 2026-10-19 20:00 UTC is 4:00 PM at UTC-4.
        assert_eq!(
            mode_and_context(&s, 1_792_430_000_000, &zone).as_deref(),
            Some("limit until 4:00 PM")
        );
        assert_eq!(
            mode_and_context(&s, 1_792_440_000_000, &zone).as_deref(),
            Some("ctx 25%")
        );
    }
}
