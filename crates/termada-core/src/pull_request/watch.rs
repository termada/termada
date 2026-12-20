//! Background pull-request verification, discovery workers, and refresh loop.
//!
//! Runs off the core task so `gh` calls never stall events or panes.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use termada_proto::{Command, CommandId, Model, PaneId, PaneStatus};
use tokio::sync::{Semaphore, mpsc, oneshot};

use super::discover::{BranchDirs, PrVerify, branch_targets, startup_backfill, turn_pr_matches};
use super::{
    PushedBranch, current_branch, discover_branch_pr, discover_commit_range_prs, gh_login,
    inspect_by_url, refresh_by_url,
};

/// How often open tracked PRs are refreshed and active non-main branches are
/// checked in the background.
const REFRESH_EVERY: Duration = Duration::from_secs(45);

/// How long one background `gh` call may take.
pub(crate) const BG_LIMIT: Duration = Duration::from_secs(12);

/// One verified link per current checkout owner. The persisted PR has
/// the base repository and branch name, but no source repository.
type BranchLinks = HashMap<(PaneId, PathBuf), BranchLink>;

#[derive(Clone)]
struct BranchLink {
    source: PushedBranch,
    url: String,
}

/// Shared state for background PR refresher tasks.
#[derive(Clone)]
struct BgState {
    core: crate::core::CoreHandle,
    branches: Arc<Mutex<BranchLinks>>,
    in_flight: Arc<Mutex<HashSet<String>>>,
    recipients: Arc<Mutex<HashMap<String, HashSet<PaneId>>>>,
    // Only suppress periodic retries of unresolved records. Fresh evidence gets a new lookup.
    failed: Arc<Mutex<HashSet<String>>>,
    gh_user: Arc<Mutex<Option<String>>>,
    limit: Arc<Semaphore>,
}

impl BgState {
    fn new(core: crate::core::CoreHandle) -> Self {
        Self {
            core,
            branches: Arc::new(Mutex::new(BranchLinks::new())),
            in_flight: Arc::new(Mutex::new(HashSet::new())),
            recipients: Arc::new(Mutex::new(HashMap::new())),
            failed: Arc::new(Mutex::new(HashSet::new())),
            gh_user: Arc::new(Mutex::new(None)),
            limit: Arc::new(Semaphore::new(4)),
        }
    }
}

/// Verifies reported PR URLs against GitHub, runs one-shot startup backfill
/// once `recovery_done` resolves, and keeps open tracked PRs up to date in the
/// background.
pub(crate) fn spawn_refresher(
    store: crate::store::Store,
    core: crate::core::CoreHandle,
    chats: Arc<crate::chat::Chats>,
    mut verify_rx: mpsc::UnboundedReceiver<PrVerify>,
    mut recovery_done: oneshot::Receiver<()>,
) {
    let bg = BgState::new(core);
    if crate::panes::settings().terminal.track_cli_prs {
        let store = store.clone();
        let bg = bg.clone();
        tokio::spawn(async move {
            let mut seen = HashSet::new();
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                let Ok(model) = store.model().await else {
                    continue;
                };
                let chats = chats.clone();
                let Ok((next, work)) = tokio::task::spawn_blocking(move || {
                    super::created::recorded(&model, &chats, seen)
                })
                .await
                else {
                    tracing::warn!("pull request transcript reader stopped");
                    return;
                };
                seen = next;
                for item in work {
                    dispatch_verify(&store, &bg, item).await;
                }
            }
        });
    }
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(REFRESH_EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Consume the immediate first tick so startup stays quiet.
        tick.tick().await;
        let mut startup_done = false;
        loop {
            tokio::select! {
                _ = &mut recovery_done, if !startup_done => {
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
                    discover_branches_bg(model, None, bg.clone());
                }
            }
        }
    });
}

/// Retain the original evidence through brief outages, even after the
/// turn ends. Release the lookup slot before waiting. Never retry a write.
async fn verify_created(
    bg: &BgState,
    pane: PaneId,
    candidate: termada_proto::PrCandidate,
    cwd: PathBuf,
    reported_ms: i64,
) -> Option<termada_proto::TrackedPr> {
    let mut delays = [500, 2_000, 10_000, 45_000].into_iter();
    loop {
        let permit = bg.limit.acquire().await.ok()?;
        let evidence = candidate.clone();
        let dir = cwd.clone();
        let result = tokio::task::spawn_blocking(move || {
            super::created::verify(&evidence, &dir, reported_ms)
        })
        .await;
        drop(permit);
        match result {
            Ok(Ok(pr)) => return pr,
            Ok(Err(error)) => {
                let reason = super::lookup_error(&error);
                if super::transient(&error)
                    && let Some(delay_ms) = delays.next()
                {
                    tracing::warn!(%pane, reason, delay_ms, "retrying pull request verification");
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                } else {
                    tracing::warn!(%pane, reason, "could not verify created pull request");
                    return None;
                }
            }
            Err(error) => {
                tracing::warn!(%pane, %error, "pull request lookup stopped");
                return None;
            }
        }
    }
}

async fn dispatch_verify(store: &crate::store::Store, bg: &BgState, work: PrVerify) {
    match work {
        PrVerify::Created {
            pane,
            candidate,
            reported_ms,
        } => {
            let Ok(model) = store.model().await else {
                return;
            };
            let Some(owner) = model.panes.get(&pane) else {
                return;
            };
            if let termada_proto::PrCandidate::Url { url, .. } = &candidate
                && model
                    .session_in(pane)
                    .is_some_and(|s| s.prs.iter().any(|p| &p.url == url && p.state.is_some()))
            {
                return;
            }
            let cwd = owner.cwd.clone();
            let session = owner.session;
            let store = store.clone();
            let bg = bg.clone();
            tokio::spawn(async move {
                let Some(pr) = verify_created(&bg, pane, candidate, cwd, reported_ms).await else {
                    return;
                };
                let Ok(model) = store.model().await else {
                    return;
                };
                let Some(current) = model.session_in(pane) else {
                    return;
                };
                if current.id != session
                    || current
                        .prs
                        .iter()
                        .any(|p| p.url == pr.url && p.state.is_some())
                {
                    return;
                }
                if bg
                    .core
                    .submit(
                        CommandId::new(),
                        Command::SessionDiscoverPr {
                            pane,
                            pr: Box::new(pr),
                        },
                    )
                    .await
                    .await
                    .is_err()
                {
                    tracing::warn!(%pane, "could not attach verified pull request");
                }
            });
        }
        PrVerify::Url { pane, url } => {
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
        PrVerify::Branches(dirs) => {
            if let Ok(model) = store.model().await {
                discover_branches_bg(model, Some(dirs), bg.clone());
            }
        }
        PrVerify::Commit {
            pane,
            dir,
            start_sha,
            sha,
            window_start_ms,
            window_end_ms,
        } => {
            discover_commit_bg(
                pane,
                dir,
                start_sha,
                sha,
                window_start_ms,
                window_end_ms,
                bg.clone(),
            );
        }
    }
}

fn discover_branches_bg(model: Arc<Model>, changed: Option<BranchDirs>, bg: BgState) {
    tokio::task::spawn_blocking(move || {
        // Resolve links before walking up: a link can name a subfolder.
        // The checkout root keeps linked worktrees distinct.
        let targets = branch_targets(&model, changed.as_ref(), |dir| {
            termada_review::git::top_of(&termada_support::fs::canonical(dir).ok()?)
        });
        let known = if changed.is_none() {
            let mut links = bg
                .branches
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            links.retain(|target, _| targets.contains(target));
            links.clone()
        } else {
            BranchLinks::new()
        };
        for target in targets {
            let (pane, dir) = &target;
            let Some(session) = model.session_in(*pane) else {
                continue;
            };
            // Pin the branch while choosing its owner, before queuing for GitHub.
            let Some(head) = current_branch(dir) else {
                continue;
            };
            let source = known
                .get(&target)
                .filter(|link| {
                    session.prs.iter().any(|pr| {
                        pr.url == link.url
                            && pr.state.as_deref() == Some("OPEN")
                            && pr.head.as_ref() == Some(&link.source.head)
                    })
                })
                .map(|link| link.source.clone());
            discover_branch_bg(target, head, source, bg.clone());
        }
    });
}

fn discover_branch_bg(
    target: (PaneId, PathBuf),
    head: String,
    confirmed_source: Option<PushedBranch>,
    bg: BgState,
) {
    let (pane, dir) = target.clone();
    let key = format!("branch:{pane}:{}:{head}", dir.display());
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
        let found = tokio::task::spawn_blocking(move || {
            discover_branch_pr(&dir, &head, confirmed_source.as_ref(), OsStr::new("gh"), BG_LIMIT)
                .unwrap_or_else(|error| {
                    tracing::warn!(%pane, reason = super::lookup_error(&error), "branch PR lookup failed");
                    None
                })
        })
        .await
        .ok()
        .flatten();
        if let Some((source, pr)) = found {
            let url = pr.url.clone();
            let saved = bg
                .core
                .submit(
                    CommandId::new(),
                    Command::SessionDiscoverPr {
                        pane,
                        pr: Box::new(pr),
                    },
                )
                .await
                .await;
            if saved.is_ok() {
                bg.branches
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(target, BranchLink { source, url });
            }
        }
        bg.in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&key);
    });
}

fn discover_commit_bg(
    pane: PaneId,
    dir: PathBuf,
    start_sha: String,
    sha: String,
    window_start_ms: i64,
    window_end_ms: i64,
    bg: BgState,
) {
    let key = format!("commit:{pane}:{start_sha}..{sha}");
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
        let query_start = start_sha.clone();
        let query_sha = sha.clone();
        let found = tokio::task::spawn_blocking(move || {
            discover_commit_range_prs(
                &query_dir,
                &query_start,
                &query_sha,
                OsStr::new("gh"),
                BG_LIMIT,
            )
        })
        .await
        .unwrap_or_default();
        for url in found.tip {
            refresh_url_bg(url, vec![pane], true, bg.clone());
        }
        for url in found.extra {
            verify_turn_url_bg(pane, url, window_start_ms, window_end_ms, bg.clone());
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
                        Command::SessionDiscoverPr {
                            pane,
                            pr: Box::new(info.pr),
                        },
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
    // Share the lookup, including with reports arriving while gh is running.
    {
        let mut pending = bg
            .recipients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let recipients = pending.entry(url.clone()).or_default();
        let running = !recipients.is_empty();
        recipients.extend(panes);
        if running {
            return;
        }
    }
    tokio::spawn(async move {
        let _permit = bg.limit.acquire_owned().await.ok();
        let query_url = url.clone();
        let fetched = tokio::task::spawn_blocking(move || {
            super::lookup(|| refresh_by_url(&query_url, OsStr::new("gh"), BG_LIMIT))
        })
        .await;
        let panes = bg
            .recipients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&url)
            .unwrap_or_default();
        let updated = match fetched {
            Ok(Ok(pr)) => Some(pr),
            Ok(Err(reason)) => {
                tracing::warn!(reason, "pull request refresh failed");
                None
            }
            Err(error) => {
                tracing::warn!(%error, "pull request refresh stopped");
                None
            }
        };
        if let Some(updated) = updated {
            bg.failed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&url);
            for pane in panes {
                let cmd = if updated.url != url {
                    Command::SessionPrRedirected {
                        pane,
                        from_url: url.clone(),
                        pr: Box::new(updated.clone()),
                    }
                } else {
                    Command::SessionDiscoverPr {
                        pane,
                        pr: Box::new(updated.clone()),
                    }
                };
                let _ = bg.core.submit(CommandId::new(), cmd).await.await;
            }
        } else if record_failure {
            bg.failed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(url.clone());
        }
    });
}
