//! Groups the sidebar's rows by project and machine.

use super::*;

/// One project and the agents it shows, for [`project_rows`].
pub(super) struct Project<'a> {
    pub(super) machine: Option<&'a String>,
    pub(super) id: WorkspaceId,
    pub(super) label: String,
    pub(super) agents: Vec<(PaneId, &'a Session)>,
    pub(super) latest: Option<i64>,
    pub(super) needs_you: bool,
}

/// The Projects order: each workspace heading the agents that want you,
/// the one with the newest change first, tagged with its machine when
/// several machines show; then the Working, Snoozed, and Settled shelves.
/// In a project, pinned agents come first, then those waiting on you, then
/// the newest; past [`PROJECT_SHOWS`] a `N more` row stands for the rest.
/// A search keeps the projects it matches and the agents it matches, in
/// full; with a search or a filter on, a project shows only when it lists
/// an agent or its name matches.
pub(super) fn project_rows(view: &ClientView, query: Option<&str>, now_ms: i64) -> Vec<NavRow> {
    let mut projects: Vec<Project> = Vec::new();
    let mut shelved: Vec<(PaneId, &Session)> = Vec::new();
    for group in navigator(&view.model, Sort::Manual, Filter::All, now_ms).groups {
        if left_out(view, group.workspace) {
            continue;
        }
        let machine = view.machine_of.get(&group.workspace);
        let name = match machine {
            Some(m) => format!("{m} · {}", group.label),
            None => group.label.clone(),
        };
        let hit = query.is_some_and(|q| name.to_lowercase().contains(q));
        let with_agent: Vec<(PaneId, &Session)> = group
            .panes
            .iter()
            .filter_map(|p| Some((*p, view.model.session_in(*p)?)))
            .filter(|(pane, s)| listed(view, *pane, s))
            .collect();
        let agents: Vec<(PaneId, &Session)> = with_agent
            .iter()
            .copied()
            .filter(|(pane, s)| match query {
                Some(q) if !hit => matches(view, *pane, s, q),
                _ => true,
            })
            .filter(|(_, s)| shows(view.nav.filter, session_status(s, now_ms)))
            .collect();
        let (on_shelf, agents): (Vec<_>, Vec<_>) = agents
            .into_iter()
            .partition(|(_, s)| section_of(s, now_ms).shelf());
        let needs_you = with_agent
            .iter()
            .any(|(_, s)| rank(s, now_ms) == Attention::NeedsYou);
        // A folded project keeps its agents off the shelves too.
        let folded = project_folded(view, group.workspace, needs_you, query.is_some());
        if !folded {
            shelved.extend(on_shelf);
        }
        let narrowed = query.is_some() || view.nav.filter != Filter::All;
        if narrowed && !hit && agents.is_empty() {
            continue;
        }
        projects.push(Project {
            machine,
            id: group.workspace,
            label: group.label.clone(),
            latest: with_agent.iter().map(|(_, s)| changed_at(s)).max(),
            needs_you,
            agents,
        });
    }
    // Newest first, those without agents last in the spaces order.
    projects.sort_by_key(|p| Reverse(p.latest));
    let mut seen = HashSet::new();
    let twins: HashSet<String> = projects
        .iter()
        .filter(|p| !seen.insert(&p.label))
        .map(|p| p.label.clone())
        .collect();
    let mut out = Vec::new();
    for p in &mut projects {
        let folded = project_folded(view, p.id, p.needs_you, query.is_some());
        let git = view.model.git.get(&p.id);
        out.push(NavRow::Project {
            id: p.id,
            label: p.label.clone(),
            folded,
            holds: !p.agents.is_empty(),
            status: workspace_status(view, p.id, now_ms),
            branch: git.map(|g| g.branch.clone()),
            behind: git.map_or(0, |g| g.behind),
            ahead: git.map_or(0, |g| g.ahead),
            at_ms: p.latest,
            // The folder tells apart projects of the same name.
            path: view
                .model
                .workspaces
                .get(&p.id)
                .filter(|_| !folded && twins.contains(&p.label))
                .map(|w| home_short(&w.cwd)),
            machine: p
                .machine
                .map(|m| (m.clone(), view.machine_state.get(m).copied())),
        });
        if folded {
            continue;
        }
        p.agents.sort_by_key(|(_, s)| {
            (
                !s.pinned,
                rank(s, now_ms) != Attention::NeedsYou,
                Reverse(changed_at(s)),
            )
        });
        // The phone switcher lists every agent.
        let all = query.is_some()
            || view.nav.more.contains(&p.id)
            || view.width_class == WidthClass::Phone;
        let shown = if all {
            p.agents.len()
        } else {
            p.agents.len().min(PROJECT_SHOWS)
        };
        let listed: Vec<&(PaneId, &Session)> = p.agents.iter().take(shown).collect();
        for ((pane, session), fork) in fork_order(&listed) {
            out.push(session_row(view, (pane, session, fork), true, now_ms));
            out.extend(subagent_rows(pane, session, true));
        }
        if p.agents.len() > shown {
            out.push(NavRow::More {
                workspace: p.id,
                hidden: p.agents.len() - shown,
            });
        }
    }
    out.extend(machines_without_projects(view, query));
    shelved.sort_by_key(|(_, s)| Reverse(changed_at(s)));
    let shelves: Vec<Section> = Section::ALL.into_iter().filter(|s| s.shelf()).collect();
    out.extend(section_rows(
        view,
        &shelved,
        &shelves,
        !out.is_empty(),
        now_ms,
    ));
    out.extend(archived_rows(view, query));
    out
}

/// A heading for each machine shown that holds no project, such as one
/// newly paired or not reached yet, so it has a row to start a chat on or
/// try again from. None with this machine alone, or while searching,
/// which lists only what it matches.
pub(super) fn machines_without_projects(view: &ClientView, query: Option<&str>) -> Vec<NavRow> {
    if view.machine_of.is_empty() || query.is_some() {
        return Vec::new();
    }
    view.machines
        .iter()
        .filter(|m| !view.machine_of.values().any(|n| *n == m.name))
        .map(|m| NavRow::Machine {
            name: m.name.clone(),
            folded: machine_folded(view, &m.name),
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
