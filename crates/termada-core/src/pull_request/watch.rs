//! Background pull-request verification, branch discovery, and refresh.
//!
//! Runs off the core task so `gh` calls never stall events or panes.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use termada_proto::{
    AgentState, Command, CommandId, Event, EventEnvelope, Model, Pane, PaneId, PaneStatus, Session,
    SessionId, TurnEdge, parse_github_pr_urls,
};
use tokio::sync::{Semaphore, mpsc};

use super::{
    PrInspection, discover_branch_pr, discover_commit_prs, gh_login, inspect_by_url, refresh_by_url,
};

/// How often open tracked PRs are refreshed and active non-main branches are
/// checked in the background.
const REFRESH_EVERY: Duration = Duration::from_secs(45);

/// Wait after daemon startup before backfilling live sessions' recorded turns
/// so keeper recovery finishes adopting panes first.
const STARTUP_BACKFILL_DELAY: Duration = Duration::from_secs(2);

/// How long one background `gh` call may take.
pub(crate) const BG_LIMIT: Duration = Duration::from_secs(12);

/// Grace period before `turn.started_ms` when matching a PR's create/merge time
/// to a turn summary (covers split-turn recaps right after a merge).
const TURN_WINDOW_BEFORE_MS: i64 = 10 * 60 * 1000;

/// Clock-skew grace period after `turn.ended_ms` when matching a PR timestamp.
const TURN_WINDOW_AFTER_MS: i64 = 60 * 1000;

/// How long the 45s tick keeps retrying commit-to-PR discovery for a turn that
/// moved `HEAD` before its PR was opened.
const RECENT_COMMIT_RETRY_MS: i64 = 15 * 60 * 1000;

/// How far back daemon startup catches up turns on live panes (48 hours).
/// Replaces arbitrary per-session commit/turn caps so busy sessions stacking
/// many commits never drop recent PRs, while idle sessions from last week make
/// zero GitHub API calls on restart.
const STARTUP_LOOKBACK_MS: i64 = 48 * 60 * 60 * 1000;

/// Work queued for the background pull-request refresher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PrVerify {
    /// An explicit PR URL (from the `gh` shim or `report_pr`) waiting for
    /// GitHub verification before persistence.
    Url { pane: PaneId, url: String },
    /// Discover any pull request for the checked-out branch in `dirs` for
    /// `pane` (skipping default branches and repositories without a remote).
    Branch { pane: PaneId, dirs: Vec<PathBuf> },
    /// Discover any pull request containing commit `sha` produced by a turn in
    /// `dir` for `pane`, via `GET /repos/{owner}/{repo}/commits/{sha}/pulls`.
    Commit {
        pane: PaneId,
        dir: PathBuf,
        sha: String,
    },
    /// Verify a PR URL appearing in a turn's `summary` and attach it to `pane`
    /// only if authored by the signed-in GitHub user and created or merged
    /// within the turn's time window.
    TurnUrl {
        pane: PaneId,
        url: String,
        window_start_ms: i64,
        window_end_ms: i64,
    },
}

/// Shared state for background PR refresher tasks.
#[derive(Clone)]
struct BgState {
    core: crate::core::CoreHandle,
    in_flight: Arc<Mutex<HashSet<String>>>,
    failed: Arc<Mutex<HashSet<String>>>,
    found_commits: Arc<Mutex<HashSet<(PaneId, String)>>>,
    gh_user: Arc<Mutex<Option<String>>>,
    limit: Arc<Semaphore>,
}

impl BgState {
    fn new(core: crate::core::CoreHandle) -> Self {
        Self {
            core,
            in_flight: Arc::new(Mutex::new(HashSet::new())),
            failed: Arc::new(Mutex::new(HashSet::new())),
            found_commits: Arc::new(Mutex::new(HashSet::new())),
            gh_user: Arc::new(Mutex::new(None)),
            limit: Arc::new(Semaphore::new(4)),
        }
    }
}

/// Verifies reported PR URLs against GitHub, discovers PRs from turn commits
/// and turn-window verified URLs (plus active branch fallback), and keeps open
/// tracked PRs up to date in the background.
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
        let startup = tokio::time::sleep(STARTUP_BACKFILL_DELAY);
        tokio::pin!(startup);
        let mut startup_done = false;
        let bg = BgState::new(core);
        loop {
            tokio::select! {
                () = &mut startup, if !startup_done => {
                    startup_done = true;
                    if let Ok(model) = store.model().await {
                        for work in startup_backfill(&model, termada_proto::now_ms()) {
                            dispatch_verify(&store, &bg, work).await;
                        }
                    }
                }
                Some(work) = verify_rx.recv() => {
                    dispatch_verify(&store, &bg, work).await;
                }
                _ = tick.tick() => {
                    let Ok(model) = store.model().await else { continue };
                    let now = termada_proto::now_ms();
                    let stale_ms = i64::try_from(REFRESH_EVERY.as_millis()).unwrap_or(45_000);
                    let mut by_url: HashMap<String, (Vec<PaneId>, bool)> = HashMap::new();
                    let known_failed = bg
                        .failed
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
                        refresh_url_bg(url, panes, record_failure, bg.clone());
                    }
                    for (pane, dirs) in active_branch_candidates(&model) {
                        for dir in dirs {
                            discover_branch_bg(pane, dir, bg.clone());
                        }
                    }
                    for work in recent_commit_candidates(&model, now) {
                        dispatch_verify(&store, &bg, work).await;
                    }
                }
            }
        }
    });
}

async fn dispatch_verify(store: &crate::store::Store, bg: &BgState, work: PrVerify) {
    match work {
        PrVerify::Url { pane, url } => {
            if bg
                .failed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains(&url)
            {
                return;
            }
            let Ok(model) = store.model().await else {
                return;
            };
            let Some(session) = model.session_in(pane) else {
                return;
            };
            let already_verified = session
                .prs
                .iter()
                .any(|pr| pr.url == url && pr.state.is_some());
            refresh_url_bg(url, vec![pane], !already_verified, bg.clone());
        }
        PrVerify::Branch { pane, dirs } => {
            for dir in dirs {
                discover_branch_bg(pane, dir, bg.clone());
            }
        }
        PrVerify::Commit { pane, dir, sha } => {
            if bg
                .found_commits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains(&(pane, sha.clone()))
            {
                return;
            }
            discover_commit_bg(pane, dir, sha, bg.clone());
        }
        PrVerify::TurnUrl {
            pane,
            url,
            window_start_ms,
            window_end_ms,
        } => {
            if bg
                .failed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains(&url)
            {
                return;
            }
            let Ok(model) = store.model().await else {
                return;
            };
            let Some(session) = model.session_in(pane) else {
                return;
            };
            if session
                .prs
                .iter()
                .any(|pr| pr.url == url && pr.state.is_some())
            {
                return;
            }
            verify_turn_url_bg(pane, url, window_start_ms, window_end_ms, bg.clone());
        }
    }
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

/// Discovery work triggered by durable events:
/// - `TurnEnded`: checks the turn's worktrees, the pane's folder, any moved
///   `HEAD` commits, and PR URLs mentioned in that turn's `summary` (which are
///   verified against author + turn time window).
/// - `TurnCheckpointed (End)`: checks any place whose `HEAD` commit moved
///   during the turn via GitHub's `commits/{sha}/pulls` API.
/// - `PaneGit` / `WorkspaceGit`: checks qualifying (active or sole-in-folder)
///   panes when no open PR is already tracked for that branch.
pub(crate) fn branch_discovery_for_events(
    model: &Model,
    written: &[EventEnvelope],
) -> Vec<PrVerify> {
    let mut per_pane: HashMap<PaneId, Vec<PathBuf>> = HashMap::new();
    let mut extra: Vec<PrVerify> = Vec::new();
    let push_dir = |dirs: &mut Vec<PathBuf>, dir: PathBuf| {
        if !dir.as_os_str().is_empty() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    };
    let cwd_counts = running_cwd_counts(model);
    let open_places = open_turn_places(model);
    for env in written {
        match &env.event {
            Event::TurnEnded {
                turn,
                summary,
                at_ms,
                ..
            } => {
                let Some(turn) = model.turns.get(turn) else {
                    continue;
                };
                let Some(session) = model.sessions.get(&turn.session) else {
                    continue;
                };
                let Some(pane) = model.panes.get(&session.pane) else {
                    continue;
                };
                let dirs = per_pane.entry(pane.id).or_default();
                for place in &turn.places {
                    push_dir(dirs, place.top.clone());
                    if let Some(sha) = moved_head(place) {
                        let work = PrVerify::Commit {
                            pane: pane.id,
                            dir: place.top.clone(),
                            sha,
                        };
                        if !extra.contains(&work) {
                            extra.push(work);
                        }
                    }
                }
                push_dir(dirs, pane.cwd.clone());
                let text = summary
                    .as_deref()
                    .or(turn.summary.as_deref())
                    .unwrap_or_default();
                let window_end_ms = turn.ended_ms.unwrap_or(*at_ms);
                for pr in parse_github_pr_urls(text, 0) {
                    if session
                        .prs
                        .iter()
                        .any(|known| known.url == pr.url && known.state.is_some())
                    {
                        continue;
                    }
                    let work = PrVerify::TurnUrl {
                        pane: pane.id,
                        url: pr.url,
                        window_start_ms: turn.started_ms,
                        window_end_ms,
                    };
                    if !extra.contains(&work) {
                        extra.push(work);
                    }
                }
            }
            Event::TurnCheckpointed {
                turn,
                edge: TurnEdge::End,
                checkpoint,
            } => {
                let Some(turn) = model.turns.get(turn) else {
                    continue;
                };
                let Some(session) = model.sessions.get(&turn.session) else {
                    continue;
                };
                let Some(pane) = model.panes.get(&session.pane) else {
                    continue;
                };
                if let Some(place) = turn.places.iter().find(|p| p.top == checkpoint.top)
                    && let Some(sha) = moved_head(place)
                {
                    let work = PrVerify::Commit {
                        pane: pane.id,
                        dir: place.top.clone(),
                        sha,
                    };
                    if !extra.contains(&work) {
                        extra.push(work);
                    }
                }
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
                if (active || sole) && !has_open_pr_for_branch(session, branch) {
                    push_dir(per_pane.entry(pane.id).or_default(), pane.cwd.clone());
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
                    if (active || sole) && !has_open_pr_for_branch(session, &git.branch) {
                        push_dir(per_pane.entry(pane.id).or_default(), pane.cwd.clone());
                    }
                }
            }
            _ => {}
        }
    }
    let mut out: Vec<PrVerify> = per_pane
        .into_iter()
        .filter(|(_, dirs)| !dirs.is_empty())
        .map(|(pane, dirs)| PrVerify::Branch { pane, dirs })
        .collect();
    out.extend(extra);
    out
}

/// One-shot startup backfill for live running panes: inspects every turn from
/// the last [`STARTUP_LOOKBACK_MS`] (48 hours) for moved `HEAD` commits
/// (`commits/{sha}/pulls`) and untracked turn-summary PR URLs (verified by
/// author + turn time window).
pub(crate) fn startup_backfill(model: &Model, now_ms: i64) -> Vec<PrVerify> {
    let cutoff = now_ms.saturating_sub(STARTUP_LOOKBACK_MS);
    let mut out = Vec::new();
    for pane in model.panes.values() {
        if !matches!(pane.status, PaneStatus::Running { .. }) {
            continue;
        }
        let Some(session) = model.sessions.get(&pane.session) else {
            continue;
        };
        let mut turns: Vec<&termada_proto::Turn> = model
            .turns
            .values()
            .filter(|t| t.session == session.id)
            .filter(|t| t.ended_ms.unwrap_or(t.started_ms) >= cutoff)
            .collect();
        turns.sort_unstable_by_key(|b| std::cmp::Reverse(b.number));
        let mut seen_commits: HashSet<(PathBuf, String)> = HashSet::new();
        let mut seen_urls: HashSet<String> = session
            .prs
            .iter()
            .filter(|pr| pr.state.is_some())
            .map(|pr| pr.url.clone())
            .collect();
        for turn in turns {
            for place in &turn.places {
                if let Some(sha) = moved_head(place)
                    && seen_commits.insert((place.top.clone(), sha.clone()))
                {
                    out.push(PrVerify::Commit {
                        pane: pane.id,
                        dir: place.top.clone(),
                        sha,
                    });
                }
            }
            if let Some(summary) = turn.summary.as_deref() {
                let window_end_ms = turn.ended_ms.unwrap_or(turn.started_ms);
                for pr in parse_github_pr_urls(summary, 0) {
                    if seen_urls.insert(pr.url.clone()) {
                        out.push(PrVerify::TurnUrl {
                            pane: pane.id,
                            url: pr.url,
                            window_start_ms: turn.started_ms,
                            window_end_ms,
                        });
                    }
                }
            }
        }
    }
    out
}

/// Recent commit-moving turns (within [`RECENT_COMMIT_RETRY_MS`]) for running
/// panes, so committing in Turn N and opening a PR in Turn N+1 still attaches
/// mid-turn on the next 45s tick.
fn recent_commit_candidates(model: &Model, now_ms: i64) -> Vec<PrVerify> {
    let mut out = Vec::new();
    let mut seen: HashSet<(PaneId, String)> = HashSet::new();
    for pane in model.panes.values() {
        if !matches!(pane.status, PaneStatus::Running { .. }) {
            continue;
        }
        let Some(session) = model.sessions.get(&pane.session) else {
            continue;
        };
        for turn in model.turns.values().filter(|t| t.session == session.id) {
            let Some(ended_ms) = turn.ended_ms else {
                continue;
            };
            if now_ms.saturating_sub(ended_ms) > RECENT_COMMIT_RETRY_MS {
                continue;
            }
            for place in &turn.places {
                if let Some(sha) = moved_head(place)
                    && seen.insert((pane.id, sha.clone()))
                {
                    out.push(PrVerify::Commit {
                        pane: pane.id,
                        dir: place.top.clone(),
                        sha,
                    });
                }
            }
        }
    }
    out
}

/// Returns `place.end.head` when `place` has a non-empty folder and its `HEAD`
/// commit moved during the turn (`start.head != end.head`).
fn moved_head(place: &termada_proto::TurnPlace) -> Option<String> {
    if place.top.as_os_str().is_empty() {
        return None;
    }
    let start = place.start.as_ref().and_then(|c| c.head.as_deref())?;
    let end = place.end.as_ref().and_then(|c| c.head.as_deref())?;
    (!end.is_empty() && start != end).then(|| end.to_owned())
}

/// True when `inspection` proves a turn-summary PR URL was authored by
/// `gh_user` and created or merged within the turn's time window.
pub(crate) fn turn_pr_matches(
    inspection: &PrInspection,
    gh_user: Option<&str>,
    window_start_ms: i64,
    window_end_ms: i64,
) -> bool {
    let Some(me) = gh_user.filter(|s| !s.is_empty()) else {
        return false;
    };
    if !inspection
        .author
        .as_deref()
        .is_some_and(|a| a.eq_ignore_ascii_case(me))
    {
        return false;
    }
    let lo = window_start_ms.saturating_sub(TURN_WINDOW_BEFORE_MS);
    let hi = window_end_ms.saturating_add(TURN_WINDOW_AFTER_MS);
    let in_window = |ts: Option<i64>| ts.is_some_and(|t| t >= lo && t <= hi);
    in_window(inspection.created_ms) || in_window(inspection.merged_ms)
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

fn discover_branch_bg(pane: PaneId, dir: PathBuf, bg: BgState) {
    let key = format!("branch:{pane}:{}", dir.display());
    {
        let mut guard = bg
            .in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.insert(key.clone()) {
            return;
        }
    }
    tokio::spawn(async move {
        let _permit = bg.limit.clone().acquire_owned().await.ok();
        let query_dir = dir.clone();
        let found = tokio::task::spawn_blocking(move || {
            discover_branch_pr(&query_dir, OsStr::new("gh"), BG_LIMIT)
                .ok()
                .flatten()
        })
        .await
        .ok()
        .flatten();
        if let Some(pr) = found {
            let _ = bg
                .core
                .submit(CommandId::new(), Command::SessionReportPr { pane, pr })
                .await
                .await;
        }
        bg.in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&key);
    });
}

fn discover_commit_bg(pane: PaneId, dir: PathBuf, sha: String, bg: BgState) {
    let key = format!("commit:{pane}:{sha}");
    {
        let mut guard = bg
            .in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.insert(key.clone()) {
            return;
        }
    }
    tokio::spawn(async move {
        let _permit = bg.limit.clone().acquire_owned().await.ok();
        let query_dir = dir.clone();
        let query_sha = sha.clone();
        let urls = tokio::task::spawn_blocking(move || {
            discover_commit_prs(&query_dir, &query_sha, OsStr::new("gh"), BG_LIMIT)
                .ok()
                .unwrap_or_default()
        })
        .await
        .unwrap_or_default();
        if !urls.is_empty() {
            bg.found_commits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert((pane, sha));
            for url in urls {
                refresh_url_bg(url, vec![pane], true, bg.clone());
            }
        }
        bg.in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&key);
    });
}

fn verify_turn_url_bg(
    pane: PaneId,
    url: String,
    window_start_ms: i64,
    window_end_ms: i64,
    bg: BgState,
) {
    let key = format!("turn-url:{pane}:{url}");
    {
        let mut guard = bg
            .in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.insert(key.clone()) {
            return;
        }
    }
    tokio::spawn(async move {
        let _permit = bg.limit.acquire_owned().await.ok();
        let cached_user = bg
            .gh_user
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let query_url = url.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            let user = cached_user.or_else(|| gh_login(OsStr::new("gh"), BG_LIMIT));
            let inspected = inspect_by_url(&query_url, OsStr::new("gh"), BG_LIMIT).ok();
            (user, inspected)
        })
        .await
        .ok();
        if let Some((user, inspected)) = outcome {
            if let Some(login) = &user {
                let mut guard = bg
                    .gh_user
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if guard.is_none() {
                    *guard = Some(login.clone());
                }
            }
            if let Some(info) = inspected
                && turn_pr_matches(&info, user.as_deref(), window_start_ms, window_end_ms)
            {
                let _ = bg
                    .core
                    .submit(
                        CommandId::new(),
                        Command::SessionReportPr { pane, pr: info.pr },
                    )
                    .await
                    .await;
            }
        }
        bg.in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&key);
    });
}

fn refresh_url_bg(url: String, panes: Vec<PaneId>, record_failure: bool, bg: BgState) {
    {
        let mut guard = bg
            .in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.insert(url.clone()) {
            return;
        }
    }
    tokio::spawn(async move {
        let _permit = bg.limit.acquire_owned().await.ok();
        let query_url = url.clone();
        let fetched = tokio::task::spawn_blocking(move || {
            refresh_by_url(&query_url, OsStr::new("gh"), BG_LIMIT)
        })
        .await
        .ok()
        .and_then(Result::ok);
        if let Some(updated) = fetched {
            for pane in panes {
                let _ = bg
                    .core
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
            bg.failed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(url.clone());
        }
        bg.in_flight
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
                PrVerify::Url { .. } | PrVerify::Commit { .. } | PrVerify::TurnUrl { .. } => None,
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
            }]
        );
    }

    #[test]
    fn turn_pr_matches_requires_signed_in_author_and_turn_time_window() {
        let base =
            termada_proto::TrackedPr::from_url("https://github.com/acme/app/pull/12", 0).unwrap();
        let make =
            |author: Option<&str>, created_ms: Option<i64>, merged_ms: Option<i64>| PrInspection {
                pr: base.clone(),
                author: author.map(ToOwned::to_owned),
                created_ms,
                merged_ms,
            };
        let start = 1_700_000_000_000i64;
        let end = start + 120_000;

        // Created inside the turn by the signed-in user: accepted.
        assert!(turn_pr_matches(
            &make(Some("me"), Some(start + 30_000), None),
            Some("me"),
            start,
            end
        ));
        // Merged 5 minutes before a recap turn started by the signed-in user: accepted.
        assert!(turn_pr_matches(
            &make(Some("me"), Some(start - 3_600_000), Some(start - 300_000)),
            Some("me"),
            start,
            end
        ));
        // Teammate's PR created inside the same turn: rejected.
        assert!(!turn_pr_matches(
            &make(Some("teammate"), Some(start + 30_000), None),
            Some("me"),
            start,
            end
        ));
        // User's own older PR referenced hours later: rejected.
        assert!(!turn_pr_matches(
            &make(Some("me"), Some(start - 7_200_000), Some(start - 3_600_000),),
            Some("me"),
            start,
            end
        ));
        // Unknown signed-in user: rejected.
        assert!(!turn_pr_matches(
            &make(Some("me"), Some(start + 30_000), None),
            None,
            start,
            end
        ));
    }

    #[test]
    fn startup_backfill_targets_each_sessions_own_commits_and_turn_urls_without_cross_leak() {
        let mut model = Model::default();
        let ws = WorkspaceId::new();
        let tab = TabId::new();
        let pane_a = PaneId::new();
        let pane_b = PaneId::new();
        let session_a = SessionId::new();
        let session_b = SessionId::new();
        let shared = PathBuf::from("/home/me/app");
        let worktree = PathBuf::from("/home/me/app-wt");

        model.workspaces.insert(
            ws,
            Workspace {
                id: ws,
                label: "app".into(),
                cwd: shared.clone(),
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
                layout: Layout::Pane(pane_a),
            },
        );
        let mk_pane = |id: PaneId, session: SessionId| Pane {
            id,
            tab,
            label: None,
            cwd: shared.clone(),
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
        model.panes.insert(pane_a, mk_pane(pane_a, session_a));
        model.panes.insert(pane_b, mk_pane(pane_b, session_b));
        model
            .sessions
            .insert(session_a, Session::new(session_a, pane_a, 0));
        model
            .sessions
            .insert(session_b, Session::new(session_b, pane_b, 0));

        let cp = |top: &Path, head: &str| termada_proto::Checkpoint {
            top: top.to_path_buf(),
            commit: "cp".into(),
            head: Some(head.into()),
            captured_ms: 100,
            skipped: Vec::new(),
            repo: None,
        };
        let now = 200_000_000_000i64;
        let old_turn_id = TurnId::new();
        model.turns.insert(
            old_turn_id,
            Turn {
                id: old_turn_id,
                session: session_a,
                number: 1,
                agent_turn_id: None,
                prompt: None,
                started_ms: now - STARTUP_LOOKBACK_MS - 10_000,
                ended_ms: Some(now - STARTUP_LOOKBACK_MS - 5_000),
                outcome: Some(TurnOutcome::Finished),
                summary: Some("Old https://github.com/acme/app/pull/1".into()),
                places: vec![TurnPlace {
                    top: worktree.clone(),
                    start: Some(cp(&worktree, "0000000")),
                    end: Some(cp(&worktree, "0000001")),
                    files: None,
                }],
                authored: Vec::new(),
                checks: Vec::new(),
                restored: None,
                source: Default::default(),
            },
        );
        let turn_id = TurnId::new();
        model.turns.insert(
            turn_id,
            Turn {
                id: turn_id,
                session: session_a,
                number: 2,
                agent_turn_id: None,
                prompt: None,
                started_ms: now - 2_000,
                ended_ms: Some(now - 1_000),
                outcome: Some(TurnOutcome::Finished),
                summary: Some("Merged https://github.com/acme/app/pull/42".into()),
                places: vec![TurnPlace {
                    top: worktree.clone(),
                    start: Some(cp(&worktree, "1111111")),
                    end: Some(cp(&worktree, "2222222")),
                    files: None,
                }],
                authored: Vec::new(),
                checks: Vec::new(),
                restored: None,
                source: Default::default(),
            },
        );

        let work = startup_backfill(&model, now);
        assert!(work.contains(&PrVerify::Commit {
            pane: pane_a,
            dir: worktree,
            sha: "2222222".into(),
        }));
        assert!(work.contains(&PrVerify::TurnUrl {
            pane: pane_a,
            url: "https://github.com/acme/app/pull/42".into(),
            window_start_ms: now - 2_000,
            window_end_ms: now - 1_000,
        }));
        // Turns older than 48 hours are skipped on startup.
        assert!(!work.iter().any(|w| matches!(
            w,
            PrVerify::Commit { sha, .. } if sha == "0000001"
        )));
        assert!(!work.iter().any(|w| matches!(
            w,
            PrVerify::TurnUrl { url, .. } if url.ends_with("/pull/1")
        )));
        // Pane B in the exact same folder receives none of Pane A's discovery work.
        assert!(work.iter().all(|w| match w {
            PrVerify::Url { pane, .. }
            | PrVerify::Branch { pane, .. }
            | PrVerify::Commit { pane, .. }
            | PrVerify::TurnUrl { pane, .. } => *pane == pane_a,
        }));
    }
}
