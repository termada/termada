//! Groups the sidebar's rows by project and machine.

use std::path::Path;

use super::*;

/// One checkout of a project and the agents it shows.
struct Checkout<'a> {
    id: WorkspaceId,
    label: String,
    machine: Option<&'a String>,
    /// Its agents that are neither snoozed nor settled.
    agents: Vec<(PaneId, &'a Session)>,
    settled: Vec<(PaneId, &'a Session)>,
    /// Its newest agent change.
    latest: Option<i64>,
    needs_you: bool,
}

/// The Projects tab: each repository, or folder outside one, heading its
/// agents, the one with the newest change first: those of its main checkout,
/// its worktrees and its checkouts on other machines in one list, then its
/// checkouts without agents, then its settled agents behind one line. The
/// Snoozed shelf ends the list.
/// In a project, pinned agents come first, then those that need the user
/// or failed, then the newest; past [`PROJECT_SHOWS`] a `N more` row stands
/// for those not working.
/// A search keeps the checkouts and the agents it matches, in full; with a
/// search or a filter on, a checkout shows only when it lists an agent or
/// its name matches.
pub(super) fn project_rows(view: &ClientView, query: Option<&str>, now_ms: i64) -> Vec<NavRow> {
    let mut snoozed: Vec<(PaneId, &Session)> = Vec::new();
    let mut projects: Vec<Vec<Checkout>> = Vec::new();
    for family in crate::projects::families(view) {
        let checkouts: Vec<Checkout> = family
            .into_iter()
            .filter(|id| !left_out(view, *id))
            .filter_map(|id| checkout(view, query, id, &mut snoozed, now_ms))
            .collect();
        if !checkouts.is_empty() {
            projects.push(checkouts);
        }
    }
    // Newest first, those without agents last in the spaces order.
    projects.sort_by_key(|p| Reverse(p.iter().filter_map(|c| c.latest).max()));
    let mut seen = HashSet::new();
    let twins: HashSet<String> = projects
        .iter()
        .filter(|p| !seen.insert(p[0].label.clone()))
        .map(|p| p[0].label.clone())
        .collect();
    let mut out = Vec::new();
    // Headings with nothing shown under them stand together.
    let mut after_open = false;
    for project in &projects {
        let main = &project[0];
        let needs_you = project.iter().any(|c| c.needs_you);
        let folded = project_folded(view, main.id, needs_you, query.is_some());
        let mut settled: Vec<(PaneId, &Session)> =
            project.iter().flat_map(|c| c.settled.clone()).collect();
        newest_first(&mut settled, now_ms);
        let mut agents: Vec<(PaneId, &Session)> =
            project.iter().flat_map(|c| c.agents.clone()).collect();
        newest_first(&mut agents, now_ms);
        let mut head = checkout_row(view, main, main.label.clone(), folded, false, now_ms);
        // The heading speaks for all its checkouts.
        if let NavRow::Project {
            holds,
            status,
            path,
            gap,
            count,
            ..
        } = &mut head
        {
            *holds = project.len() > 1 || !agents.is_empty() || !settled.is_empty();
            let open = *holds && !folded;
            *gap = !out.is_empty() && (open || after_open);
            after_open = open;
            *count = agents.len();
            *status = project
                .iter()
                .map(|c| workspace_status(view, c.id, now_ms))
                .max()
                .unwrap_or(Status::Unknown);
            // The folder tells apart projects of the same name.
            *path = view
                .model
                .workspaces
                .get(&main.id)
                .filter(|_| !folded && twins.contains(&main.label))
                .map(|w| home_short(&w.cwd));
        }
        out.push(head);
        if folded {
            continue;
        }
        out.extend(project_agents(view, main.id, &agents, query, now_ms));
        // A folder open in two workspaces is one checkout.
        let mut places: HashSet<_> = std::iter::once(main)
            .chain(project.iter().filter(|c| !c.agents.is_empty()))
            .map(|c| place(view, c))
            .collect();
        for c in &project[1..] {
            if !places.insert(place(view, c)) {
                continue;
            }
            let label = checkout_name(view, main, c);
            out.push(checkout_row(view, c, label, false, true, now_ms));
        }
        out.extend(settled_rows(view, main.id, settled, query, now_ms));
    }
    out.extend(machine_rows(view, query, true));
    snoozed.sort_by_key(|(_, s)| Reverse(changed_at(s)));
    out.extend(section_rows(
        view,
        &snoozed,
        &[Section::Snoozed],
        !out.is_empty(),
        now_ms,
    ));
    out.extend(archived_rows(view, query));
    out
}

/// Workspace `id` with the agents the search and the filter keep, its
/// snoozed ones added to `snoozed`; `None` when they leave it out.
fn checkout<'a>(
    view: &'a ClientView,
    query: Option<&str>,
    id: WorkspaceId,
    snoozed: &mut Vec<(PaneId, &'a Session)>,
    now_ms: i64,
) -> Option<Checkout<'a>> {
    let w = view.model.workspaces.get(&id)?;
    let machine = view.machine_of.get(&id);
    let name = match machine {
        Some(m) => format!("{m} · {}", w.label),
        None => w.label.clone(),
    };
    let hit = query.is_some_and(|q| name.to_lowercase().contains(q));
    let all: Vec<(PaneId, &Session)> = w
        .tabs
        .iter()
        .filter_map(|t| view.model.tabs.get(t))
        .flat_map(|t| t.layout.panes())
        .filter_map(|p| Some((p, view.model.session_in(p)?)))
        .filter(|(pane, s)| listed(view, *pane, s))
        .collect();
    let mut agents = Vec::new();
    let mut settled = Vec::new();
    for (pane, s) in all.iter().copied() {
        let found = hit || query.is_none_or(|q| matches(view, pane, s, q));
        if !found || !shows(view.nav.filter, session_status(s, now_ms)) {
            continue;
        }
        match section_of(s, now_ms) {
            Section::Snoozed => snoozed.push((pane, s)),
            Section::Settled => settled.push((pane, s)),
            _ => agents.push((pane, s)),
        }
    }
    let narrowed = query.is_some() || view.nav.filter != Filter::All;
    if narrowed && !hit && agents.is_empty() && settled.is_empty() {
        return None;
    }
    Some(Checkout {
        id,
        label: w.label.clone(),
        machine,
        agents,
        settled,
        latest: all.iter().map(|(_, s)| changed_at(s)).max(),
        needs_you: all
            .iter()
            .any(|(_, s)| rank(s, now_ms) == Attention::NeedsYou),
    })
}

/// The heading of checkout `c`; `nested` under its project's.
fn checkout_row(
    view: &ClientView,
    c: &Checkout,
    label: String,
    folded: bool,
    nested: bool,
    now_ms: i64,
) -> NavRow {
    let git = view.model.git.get(&c.id);
    NavRow::Project {
        id: c.id,
        // A worktree's name is its branch, so it is not said twice.
        branch: git.map(|g| g.branch.clone()).filter(|b| *b != label),
        label,
        folded,
        nested,
        gap: false,
        count: c.agents.len(),
        holds: !c.agents.is_empty(),
        status: workspace_status(view, c.id, now_ms),
        behind: git.map_or(0, |g| g.behind),
        ahead: git.map_or(0, |g| g.ahead),
        path: None,
        machine: c
            .machine
            .map(|m| (m.clone(), view.machine_state.get(m).copied())),
    }
}

/// The machine and folder of checkout `c`.
fn place<'a>(view: &'a ClientView, c: &Checkout<'a>) -> (Option<&'a String>, Option<&'a Path>) {
    let folder = view.model.workspaces.get(&c.id).map(|w| w.cwd.as_path());
    (c.machine, folder)
}

/// What checkout `c` is called under `main`'s heading: a worktree by its
/// branch, one of another name by that, else by its machine or folder.
fn checkout_name(view: &ClientView, main: &Checkout, c: &Checkout) -> String {
    let git = view.model.git.get(&c.id);
    if let Some(git) = git.filter(|g| g.linked) {
        return git.branch.clone();
    }
    if c.label != main.label {
        return c.label.clone();
    }
    match c.machine.filter(|m| Some(*m) != main.machine) {
        Some(machine) => machine.clone(),
        None => view
            .model
            .workspaces
            .get(&c.id)
            .map(|w| home_short(&w.cwd))
            .unwrap_or_default(),
    }
}

/// Puts pinned agents first, then those that need the user or failed, then
/// the newest.
fn newest_first(agents: &mut [(PaneId, &Session)], now_ms: i64) {
    agents.sort_by_key(|(_, s)| (!s.pinned, !urgent(s, now_ms), Reverse(changed_at(s))));
}

/// The rows of `agents`, those of the project headed by `main`.
fn project_agents(
    view: &ClientView,
    main: WorkspaceId,
    agents: &[(PaneId, &Session)],
    query: Option<&str>,
    now_ms: i64,
) -> Vec<NavRow> {
    // The phone switcher lists every agent.
    let all =
        query.is_some() || view.nav.more.contains(&main) || view.width_class == WidthClass::Phone;
    let shown: Vec<&(PaneId, &Session)> = agents
        .iter()
        .enumerate()
        .filter(|(i, (_, s))| {
            all || *i < PROJECT_SHOWS || section_of(s, now_ms) == Section::Working
        })
        .map(|(_, agent)| agent)
        .collect();
    let mut out = Vec::new();
    for ((pane, session), fork) in fork_order(&shown) {
        let mut row = session_row(view, (pane, session, fork), (1, Shape::Bare), now_ms);
        // The heading speaks for the main checkout's machine.
        if let NavRow::Session { machine, .. } = &mut row
            && machine.as_ref() == view.machine_of.get(&main)
        {
            *machine = None;
        }
        out.push(row);
        out.extend(subagent_rows(pane, session, 1));
    }
    if agents.len() > shown.len() {
        out.push(NavRow::More {
            workspace: main,
            hidden: agents.len() - shown.len(),
        });
    }
    out
}

/// The settled agents of the project headed by `main`, behind one line.
fn settled_rows(
    view: &ClientView,
    main: WorkspaceId,
    settled: Vec<(PaneId, &Session)>,
    query: Option<&str>,
    now_ms: i64,
) -> Vec<NavRow> {
    if settled.is_empty() {
        return Vec::new();
    }
    let folded = query.is_none() && !view.nav.settled_open.contains(&main);
    let mut out = vec![NavRow::Settled {
        project: main,
        count: settled.len(),
        folded,
    }];
    if !folded {
        out.extend(
            settled
                .into_iter()
                .map(|(pane, s)| session_row(view, (pane, s, false), (2, Shape::Bare), now_ms)),
        );
    }
    out
}

/// A row for each machine that stopped answering, to say so and try again
/// from, and with `empty` for each that holds no project, to start a chat
/// on. None with this machine alone, or while searching, which lists only
/// what it matches.
pub(super) fn machine_rows(view: &ClientView, query: Option<&str>, empty: bool) -> Vec<NavRow> {
    if view.machine_of.is_empty() || query.is_some() {
        return Vec::new();
    }
    view.machines
        .iter()
        .filter(|m| {
            let lost = matches!(
                view.machine_state.get(&m.name),
                Some(MachineState::Reconnecting | MachineState::Offline | MachineState::Attention)
            );
            lost || (empty && !view.machine_of.values().any(|n| *n == m.name))
        })
        .map(|m| NavRow::Machine {
            name: m.name.clone(),
            state: view.machine_state.get(&m.name).copied(),
        })
        .collect()
}

/// `path` with its home folder, a user's folder under `home` or `Users`,
/// shown as `~`, on any machine.
pub fn home_short(path: &std::path::Path) -> String {
    let parts: Vec<_> = path.components().collect();
    let home = matches!(
        parts.get(1).and_then(|c| c.as_os_str().to_str()),
        Some("home" | "Users")
    ) && parts.len() >= 3;
    if !home {
        return path.display().to_string();
    }
    let rest: std::path::PathBuf = parts[3..].iter().collect();
    if rest.as_os_str().is_empty() {
        "~".into()
    } else {
        format!("~/{}", rest.display())
    }
}

/// The workspace a machine's heading stands for: its first, in the
/// spaces order.
pub fn machine_workspace(view: &ClientView, name: &str) -> Option<WorkspaceId> {
    view.model
        .workspace_order
        .iter()
        .find(|w| view.machine_of.get(w).is_some_and(|m| m == name))
        .copied()
}
