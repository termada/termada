//! Background pull-request verification, branch discovery, and refresh.
//!
//! Runs off the core task so `gh` calls never stall events or panes. Tracks a
//! short in-memory history of recent non-default branches per pane so stacked
//! or switched branches (such as opening PRs with `--head` or switching back
//! to `main` before a turn finishes) are still discovered on turn end.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use termada_proto::{
    AgentState, Command, CommandId, Event, EventEnvelope, Model, Pane, PaneId, PaneStatus, Session,
    SessionId,
};
use tokio::sync::{Semaphore, mpsc};

use super::{discover_branch_pr, refresh_by_url};

/// How often open tracked PRs are refreshed and active non-main branches are
/// checked in the background.
const REFRESH_EVERY: Duration = Duration::from_secs(45);

/// How long one background `gh pr view` call may take.
pub(crate) const BG_LIMIT: Duration = Duration::from_secs(12);

/// Maximum recent non-default `(dir, branch)` pairs remembered per pane.
const MAX_RECENT_BRANCHES: usize = 5;

/// Work queued for the background pull-request refresher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PrVerify {
    /// An explicit PR URL waiting for GitHub verification before persistence.
    Url { pane: PaneId, url: String },
    /// Discover any pull request for the branches in `dirs` for `pane`
    /// (skipping default branches and repositories without a remote).
    Branch {
        pane: PaneId,
        dirs: Vec<PathBuf>,
        /// Non-default `(dir, branch)` pairs observed for `pane` (remembered in
        /// [`RecentBranches`] even after switching away).
        observed: Vec<(PathBuf, String)>,
        /// When true (e.g. `TurnEnded`), also check every recently observed
        /// non-default branch for `pane`.
        include_recent: bool,
    },
}

/// Recent non-default `(dir, branch)` pairs seen per pane, most recent first.
#[derive(Debug, Default)]
pub(crate) struct RecentBranches {
    by_pane: HashMap<PaneId, Vec<(PathBuf, String)>>,
}

impl RecentBranches {
    pub(crate) fn record(&mut self, pane: PaneId, dir: PathBuf, branch: String) {
        if dir.as_os_str().is_empty()
            || branch.is_empty()
            || matches!(branch.as_str(), "main" | "master" | "HEAD")
        {
            return;
        }
        let list = self.by_pane.entry(pane).or_default();
        list.retain(|(d, b)| !(d == &dir && b == &branch));
        list.insert(0, (dir, branch));
        list.truncate(MAX_RECENT_BRANCHES);
    }

    pub(crate) fn for_pane(&self, pane: PaneId) -> Vec<(PathBuf, String)> {
        self.by_pane.get(&pane).cloned().unwrap_or_default()
    }

    pub(crate) fn prune(&mut self, live: &HashSet<PaneId>) {
        self.by_pane.retain(|pane, _| live.contains(pane));
    }
}

/// Verifies explicitly reported PR URLs against GitHub, discovers PRs for
/// active and recently touched non-main branches across every agent and shell,
/// and keeps open tracked PRs up to date in the background.
pub(crate) fn spawn_refresher(
    store: crate::store::Store,
    core: crate::core::CoreHandle,
    mut verify_rx: mpsc::UnboundedReceiver<PrVerify>,
) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(REFRESH_EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Consume the immediate first tick so startup stays quiet.
        tick.tick().await;
        let in_flight = Arc::new(Mutex::new(HashSet::<String>::new()));
        let failed = Arc::new(Mutex::new(HashSet::<String>::new()));
        let recent = Arc::new(Mutex::new(RecentBranches::default()));
        let limit = Arc::new(Semaphore::new(4));
        loop {
            tokio::select! {
                Some(work) = verify_rx.recv() => {
                    match work {
                        PrVerify::Url { pane, url } => {
                            if failed
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .contains(&url)
                            {
                                continue;
                            }
                            let Ok(model) = store.model().await else { continue };
                            let Some(session) = model.session_in(pane) else { continue };
                            let already_verified = session
                                .prs
                                .iter()
                                .any(|pr| pr.url == url && pr.state.is_some());
                            refresh_url_bg(
                                url,
                                vec![pane],
                                !already_verified,
                                core.clone(),
                                in_flight.clone(),
                                failed.clone(),
                                limit.clone(),
                            );
                        }
                        PrVerify::Branch {
                            pane,
                            dirs,
                            observed,
                            include_recent,
                        } => {
                            let remembered = {
                                let mut guard = recent
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                                for (dir, branch) in observed {
                                    guard.record(pane, dir, branch);
                                }
                                if include_recent {
                                    guard.for_pane(pane)
                                } else {
                                    Vec::new()
                                }
                            };
                            let tracked_heads: HashSet<String> = if remembered.is_empty() {
                                HashSet::new()
                            } else {
                                store
                                    .model()
                                    .await
                                    .ok()
                                    .and_then(|m| {
                                        m.session_in(pane).map(|s| {
                                            s.prs
                                                .iter()
                                                .filter(|pr| pr.state.is_some())
                                                .filter_map(|pr| pr.head.clone())
                                                .collect()
                                        })
                                    })
                                    .unwrap_or_default()
                            };
                            for dir in dirs {
                                discover_branch_bg(
                                    pane,
                                    dir,
                                    None,
                                    core.clone(),
                                    in_flight.clone(),
                                    recent.clone(),
                                    limit.clone(),
                                );
                            }
                            for (dir, branch) in remembered {
                                if tracked_heads.contains(&branch) {
                                    continue;
                                }
                                discover_branch_bg(
                                    pane,
                                    dir,
                                    Some(branch),
                                    core.clone(),
                                    in_flight.clone(),
                                    recent.clone(),
                                    limit.clone(),
                                );
                            }
                        }
                    }
                }
                _ = tick.tick() => {
                    let Ok(model) = store.model().await else { continue };
                    let live: HashSet<PaneId> = model.panes.keys().copied().collect();
                    recent
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .prune(&live);
                    let now = termada_proto::now_ms();
                    let stale_ms = i64::try_from(REFRESH_EVERY.as_millis()).unwrap_or(45_000);
                    let mut by_url: HashMap<String, (Vec<PaneId>, bool)> = HashMap::new();
                    let known_failed = failed
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone();
                    for pane in model.panes.values() {
                        if !matches!(pane.status, PaneStatus::Running { .. }) {
                            continue;
                        }
                        let Some(session) = model.sessions.get(&pane.session) else {
                            continue;
                        };
                        for pr in &session.prs {
                            if now.saturating_sub(pr.updated_ms) < stale_ms {
                                continue;
                            }
                            let should_poll = match pr.state.as_deref() {
                                Some("OPEN") => true,
                                Some(_) => pr.checks_pending > 0,
                                None => !known_failed.contains(&pr.url),
                            };
                            if should_poll {
                                let entry = by_url
                                    .entry(pr.url.clone())
                                    .or_insert_with(|| (Vec::new(), pr.state.is_none()));
                                entry.0.push(pane.id);
                                entry.1 &= pr.state.is_none();
                            }
                        }
                    }
                    for (url, (panes, record_failure)) in by_url {
                        refresh_url_bg(
                            url,
                            panes,
                            record_failure,
                            core.clone(),
                            in_flight.clone(),
                            failed.clone(),
                            limit.clone(),
                        );
                    }
                    for (pane, dirs) in active_branch_candidates(&model) {
                        for dir in dirs {
                            discover_branch_bg(
                                pane,
                                dir,
                                None,
                                core.clone(),
                                in_flight.clone(),
                                recent.clone(),
                                limit.clone(),
                            );
                        }
                    }
                }
            }
        }
    });
}

/// Panes and folders that should be checked for branch PRs on the background
/// tick: actively working panes (or open turns) and any pane that is the sole
/// running pane in its folder. Idle neighbours sharing a workspace folder are
/// skipped so a branch PR never attaches to unrelated sessions.
pub(crate) fn active_branch_candidates(model: &Model) -> Vec<(PaneId, Vec<PathBuf>)> {
    let cwd_counts = running_cwd_counts(model);
    let open_places = open_turn_places(model);
    let mut out = Vec::new();
    for pane in model.panes.values() {
        if !matches!(pane.status, PaneStatus::Running { .. }) {
            continue;
        }
        let Some(session) = model.sessions.get(&pane.session) else {
            continue;
        };
        let open = open_places.get(&session.id);
        let active = session.activity == AgentState::Working || open.is_some();
        let sole = cwd_counts.get(pane.cwd.as_path()).copied().unwrap_or(0) == 1;
        if !active && !sole {
            continue;
        }
        let mut dirs = Vec::new();
        if !pane.cwd.as_os_str().is_empty() {
            dirs.push(pane.cwd.clone());
        }
        if let Some(places) = open {
            for dir in places {
                if !dir.as_os_str().is_empty() && !dirs.contains(dir) {
                    dirs.push(dir.clone());
                }
            }
        }
        if dirs.is_empty() {
            continue;
        }
        if dirs.len() == 1 && known_branch_needs_no_discovery(model, pane, session) {
            continue;
        }
        out.push((pane.id, dirs));
    }
    out
}

/// Branch discovery work triggered by durable events:
/// - `TurnEnded`: always checks the turn's worktrees, the pane's folder, and
///   any recently observed non-default branches of that pane.
/// - `PaneGit` / `WorkspaceGit`: records non-default branches for qualifying
///   (active or sole-in-folder) panes and checks them when no open PR is
///   already tracked for that branch.
pub(crate) fn branch_discovery_for_events(
    model: &Model,
    written: &[EventEnvelope],
) -> Vec<PrVerify> {
    #[derive(Default)]
    struct Entry {
        dirs: Vec<PathBuf>,
        observed: Vec<(PathBuf, String)>,
        include_recent: bool,
    }

    let mut per_pane: HashMap<PaneId, Entry> = HashMap::new();
    let push_dir = |entry: &mut Entry, dir: PathBuf| {
        if !dir.as_os_str().is_empty() && !entry.dirs.contains(&dir) {
            entry.dirs.push(dir);
        }
    };
    let push_observed = |entry: &mut Entry, dir: PathBuf, branch: String| {
        let pair = (dir, branch);
        if !pair.0.as_os_str().is_empty() && !entry.observed.contains(&pair) {
            entry.observed.push(pair);
        }
    };
    let cwd_counts = running_cwd_counts(model);
    let open_places = open_turn_places(model);
    for env in written {
        match &env.event {
            Event::TurnEnded { turn, .. } => {
                let Some(turn) = model.turns.get(turn) else {
                    continue;
                };
                let Some(session) = model.sessions.get(&turn.session) else {
                    continue;
                };
                let Some(pane) = model.panes.get(&session.pane) else {
                    continue;
                };
                let entry = per_pane.entry(pane.id).or_default();
                entry.include_recent = true;
                for place in &turn.places {
                    push_dir(entry, place.top.clone());
                }
                push_dir(entry, pane.cwd.clone());
            }
            Event::PaneGit {
                pane: pane_id,
                branch: Some(branch),
            } => {
                let Some(pane) = model.panes.get(pane_id) else {
                    continue;
                };
                if !matches!(pane.status, PaneStatus::Running { .. }) {
                    continue;
                }
                let Some(session) = model.sessions.get(&pane.session) else {
                    continue;
                };
                let active = session.activity == AgentState::Working
                    || open_places.contains_key(&session.id);
                let sole = cwd_counts.get(pane.cwd.as_path()).copied().unwrap_or(0) == 1;
                if active || sole {
                    let entry = per_pane.entry(pane.id).or_default();
                    push_observed(entry, pane.cwd.clone(), branch.clone());
                    if !has_open_pr_for_branch(session, branch) {
                        push_dir(entry, pane.cwd.clone());
                    }
                }
            }
            Event::WorkspaceGit {
                id: workspace,
                git: Some(git),
            } if !matches!(git.branch.as_str(), "main" | "master") => {
                for pane in model.panes.values() {
                    if !matches!(pane.status, PaneStatus::Running { .. })
                        || model.workspace_of(pane.id) != Some(*workspace)
                        || model.pane_git.contains_key(&pane.id)
                    {
                        continue;
                    }
                    let Some(session) = model.sessions.get(&pane.session) else {
                        continue;
                    };
                    let active = session.activity == AgentState::Working
                        || open_places.contains_key(&session.id);
                    let sole = cwd_counts.get(pane.cwd.as_path()).copied().unwrap_or(0) == 1;
                    if active || sole {
                        let entry = per_pane.entry(pane.id).or_default();
                        push_observed(entry, pane.cwd.clone(), git.branch.clone());
                        if !has_open_pr_for_branch(session, &git.branch) {
                            push_dir(entry, pane.cwd.clone());
                        }
                    }
                }
            }
            _ => {}
        }
    }
    per_pane
        .into_iter()
        .map(|(pane, entry)| PrVerify::Branch {
            pane,
            dirs: entry.dirs,
            observed: entry.observed,
            include_recent: entry.include_recent,
        })
        .collect()
}

fn running_cwd_counts(model: &Model) -> HashMap<&Path, usize> {
    let mut counts = HashMap::new();
    for pane in model.panes.values() {
        if matches!(pane.status, PaneStatus::Running { .. }) {
            *counts.entry(pane.cwd.as_path()).or_insert(0) += 1;
        }
    }
    counts
}

fn open_turn_places(model: &Model) -> HashMap<SessionId, Vec<PathBuf>> {
    let mut places: HashMap<SessionId, Vec<PathBuf>> = HashMap::new();
    for turn in model.turns.values() {
        if turn.ended_ms.is_none() {
            let entry = places.entry(turn.session).or_default();
            for place in &turn.places {
                if !place.top.as_os_str().is_empty() && !entry.contains(&place.top) {
                    entry.push(place.top.clone());
                }
            }
        }
    }
    places
}

fn has_open_pr_for_branch(session: &Session, branch: &str) -> bool {
    session
        .prs
        .iter()
        .any(|pr| pr.state.as_deref() == Some("OPEN") && pr.head.as_deref() == Some(branch))
}

/// True when `git_watch` already knows the pane is on its default branch, or
/// the session already tracks an `OPEN` PR for that branch (which the URL
/// refresh loop keeps up to date).
fn known_branch_needs_no_discovery(model: &Model, pane: &Pane, session: &Session) -> bool {
    if let Some(branch) = model.pane_git.get(&pane.id) {
        return has_open_pr_for_branch(session, branch);
    }
    let Some(ws_id) = model.workspace_of(pane.id) else {
        return false;
    };
    let Some(ws) = model.workspaces.get(&ws_id) else {
        return false;
    };
    if ws.cwd != pane.cwd {
        return false;
    }
    let Some(git) = model.git.get(&ws_id) else {
        return false;
    };
    matches!(git.branch.as_str(), "main" | "master") || has_open_pr_for_branch(session, &git.branch)
}

fn discover_branch_bg(
    pane: PaneId,
    dir: PathBuf,
    branch: Option<String>,
    core: crate::core::CoreHandle,
    in_flight: Arc<Mutex<HashSet<String>>>,
    recent: Arc<Mutex<RecentBranches>>,
    limit: Arc<Semaphore>,
) {
    let key = format!(
        "branch:{pane}:{}:{}",
        dir.display(),
        branch.as_deref().unwrap_or("")
    );
    {
        let mut guard = in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.insert(key.clone()) {
            return;
        }
    }
    tokio::spawn(async move {
        let _permit = limit.acquire_owned().await.ok();
        let query_dir = dir.clone();
        let query_branch = branch.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            let head = if query_branch.is_none() {
                termada_review::git::repo_root(&query_dir)
                    .ok()
                    .and_then(|top| {
                        let head = super::current_branch(&top)?;
                        (!super::is_default_branch(&top, &head)).then_some((top, head))
                    })
            } else {
                None
            };
            let pr = discover_branch_pr(
                &query_dir,
                query_branch.as_deref(),
                OsStr::new("gh"),
                BG_LIMIT,
            )
            .ok()
            .flatten();
            (head, pr)
        })
        .await
        .ok();
        if let Some((head, found)) = outcome {
            if let Some((top, head_branch)) = head {
                recent
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .record(pane, top, head_branch);
            }
            if let Some(pr) = found {
                let _ = core
                    .submit(CommandId::new(), Command::SessionReportPr { pane, pr })
                    .await
                    .await;
            }
        }
        in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&key);
    });
}

fn refresh_url_bg(
    url: String,
    panes: Vec<PaneId>,
    record_failure: bool,
    core: crate::core::CoreHandle,
    in_flight: Arc<Mutex<HashSet<String>>>,
    failed: Arc<Mutex<HashSet<String>>>,
    limit: Arc<Semaphore>,
) {
    {
        let mut guard = in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.insert(url.clone()) {
            return;
        }
    }
    tokio::spawn(async move {
        let _permit = limit.acquire_owned().await.ok();
        let query_url = url.clone();
        let fetched = tokio::task::spawn_blocking(move || {
            refresh_by_url(&query_url, OsStr::new("gh"), BG_LIMIT)
        })
        .await
        .ok()
        .and_then(Result::ok);
        if let Some(updated) = fetched {
            for pane in panes {
                let _ = core
                    .submit(
                        CommandId::new(),
                        Command::SessionReportPr {
                            pane,
                            pr: updated.clone(),
                        },
                    )
                    .await
                    .await;
            }
        } else if record_failure {
            failed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(url.clone());
        }
        in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&url);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use termada_proto::{
        Layout, Tab, TabId, Turn, TurnId, TurnOutcome, TurnPlace, Workspace, WorkspaceGit,
        WorkspaceId,
    };

    #[test]
    fn recent_branches_keeps_newest_non_default_branches_per_pane() {
        let mut recent = RecentBranches::default();
        let pane = PaneId::new();
        let repo = PathBuf::from("/home/me/app");

        recent.record(pane, repo.clone(), "main".into());
        recent.record(pane, repo.clone(), "master".into());
        assert!(recent.for_pane(pane).is_empty());

        for i in 1..=6 {
            recent.record(pane, repo.clone(), format!("feat/b{i}"));
        }
        // Capped at 5 newest, most recent first.
        let got = recent.for_pane(pane);
        assert_eq!(got.len(), MAX_RECENT_BRANCHES);
        assert_eq!(got[0].1, "feat/b6");
        assert_eq!(got[4].1, "feat/b2");

        // Re-visiting an older branch moves it to the front without duplicates.
        recent.record(pane, repo, "feat/b2".into());
        let got = recent.for_pane(pane);
        assert_eq!(got.len(), MAX_RECENT_BRANCHES);
        assert_eq!(got[0].1, "feat/b2");

        // Closed panes are pruned.
        recent.prune(&HashSet::new());
        assert!(recent.for_pane(pane).is_empty());
    }

    #[test]
    fn branch_discovery_targets_active_or_sole_panes_without_polluting_idle_neighbours() {
        let mut model = Model::default();
        let ws = WorkspaceId::new();
        let tab = TabId::new();
        let active_pane = PaneId::new();
        let idle_pane = PaneId::new();
        let sole_pane = PaneId::new();
        let active_session = SessionId::new();
        let idle_session = SessionId::new();
        let sole_session = SessionId::new();

        let shared_dir = PathBuf::from("/home/me/app");
        let worktree_dir = PathBuf::from("/home/me/app-wt");
        let extra_repo = PathBuf::from("/home/me/other");

        model.workspaces.insert(
            ws,
            Workspace {
                id: ws,
                label: "app".into(),
                cwd: shared_dir.clone(),
                tabs: vec![tab],
                tokens: Default::default(),
            },
        );
        model.tabs.insert(
            tab,
            Tab {
                id: tab,
                workspace: ws,
                label: None,
                layout: Layout::Pane(active_pane),
            },
        );
        let mk_pane = |id: PaneId, session: SessionId, cwd: PathBuf| Pane {
            id,
            tab,
            label: None,
            cwd,
            argv: Vec::new(),
            status: PaneStatus::Running { child_pid: 1 },
            session,
            temporary: false,
            pinned_size: None,
            right_click_to_program: false,
            scopes: Vec::new(),
            lead: None,
            watches_pr: false,
        };
        let mk_session = |id: SessionId, pane: PaneId, activity: AgentState| {
            let mut s = Session::new(id, pane, 0);
            s.activity = activity;
            s
        };
        model.panes.insert(
            active_pane,
            mk_pane(active_pane, active_session, shared_dir.clone()),
        );
        model.panes.insert(
            idle_pane,
            mk_pane(idle_pane, idle_session, shared_dir.clone()),
        );
        model
            .panes
            .insert(sole_pane, mk_pane(sole_pane, sole_session, worktree_dir));
        model.sessions.insert(
            active_session,
            mk_session(active_session, active_pane, AgentState::Working),
        );
        model.sessions.insert(
            idle_session,
            mk_session(idle_session, idle_pane, AgentState::Idle),
        );
        model.sessions.insert(
            sole_session,
            mk_session(sole_session, sole_pane, AgentState::Idle),
        );

        let git = WorkspaceGit {
            branch: "fix/thing".into(),
            behind: 0,
            ahead: 1,
            remote: Some("https://github.com/acme/app.git".into()),
            main: Some(shared_dir.clone()),
            linked: false,
        };
        let ws_event = EventEnvelope {
            seq: 1,
            at_ms: 1,
            command_id: None,
            event: Event::WorkspaceGit {
                id: ws,
                git: Some(git),
            },
        };
        let work = branch_discovery_for_events(&model, &[ws_event]);
        let panes: HashSet<_> = work
            .iter()
            .filter_map(|w| match w {
                PrVerify::Branch { pane, .. } => Some(*pane),
                PrVerify::Url { .. } => None,
            })
            .collect();
        // Active pane and sole-in-folder pane are checked; idle neighbour in shared folder is not.
        assert!(panes.contains(&active_pane));
        assert!(panes.contains(&sole_pane));
        assert!(!panes.contains(&idle_pane));

        // TurnEnded always checks the turn's worktrees, the pane's folder, and remembered branches.
        let turn_id = TurnId::new();
        model.turns.insert(
            turn_id,
            Turn {
                id: turn_id,
                session: idle_session,
                number: 1,
                agent_turn_id: None,
                prompt: None,
                started_ms: 1,
                ended_ms: Some(2),
                outcome: Some(TurnOutcome::Finished),
                summary: None,
                places: vec![TurnPlace {
                    top: extra_repo.clone(),
                    start: None,
                    end: None,
                    files: None,
                }],
                authored: Vec::new(),
                checks: Vec::new(),
                restored: None,
                source: Default::default(),
            },
        );
        let turn_event = EventEnvelope {
            seq: 2,
            at_ms: 2,
            command_id: None,
            event: Event::TurnEnded {
                turn: turn_id,
                at_ms: 2,
                outcome: TurnOutcome::Finished,
                summary: None,
            },
        };
        let work = branch_discovery_for_events(&model, &[turn_event]);
        assert_eq!(
            work,
            vec![PrVerify::Branch {
                pane: idle_pane,
                dirs: vec![extra_repo, shared_dir],
                observed: Vec::new(),
                include_recent: true,
            }]
        );
    }
}
