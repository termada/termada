//! The review panel's PR tab: the branch's pull request read through the
//! user's own `gh`, in the repository's top folder. Runs programs and
//! waits on them, so callers keep it off the core.

use std::ffi::OsStr;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;
use termada_proto::{
    PrCheck, PrCheckState, PrComment, PrMissing, PullRequest, PullRequestReply, TrackedPr,
};
use termada_review::git::GitError;

/// The fields `gh pr view` is asked for.
const VIEW_FIELDS: &str = "number,title,url,state,isDraft,baseRefName,headRefName,\
reviewDecision,statusCheckRollup,reviews,comments";

/// Lighter fields used when refreshing tracked PRs by URL (no comment bodies).
const TRACK_FIELDS: &str = "number,title,url,state,isDraft,baseRefName,headRefName,\
reviewDecision,statusCheckRollup";

/// What a branch with no pull request says.
const NO_PULL_REQUEST: &str = "no pull request for this branch";

/// What a `gh` that is not signed in says.
const SIGNED_OUT: &str = "gh is not signed in: run gh auth login";

/// What a machine without `gh` says.
const NO_GH: &str = "gh is not installed: install the GitHub CLI to see pull requests";

/// Inline comments read: the newest, one page of the API.
const INLINE_PAGE: usize = 100;

/// Lines of an inline comment's diff kept to show with it.
const HUNK_LINES: usize = 3;

/// The pull request of the branch checked out at `dir`, through `gh`,
/// giving up after `limit` in all.
pub fn pull_request(dir: &Path, gh: &OsStr, limit: Duration) -> PullRequestReply {
    let top = match termada_review::git::repo_root(dir) {
        Ok(top) => top,
        Err(GitError::NotARepo(d)) => {
            return problem(None, format!("{} is not in a git repository", d.display()));
        }
        Err(e) => return problem(None, e.to_string()),
    };
    match read(&top, gh, Instant::now() + limit, limit) {
        Ok(pr) => PullRequestReply {
            top: Some(top),
            pr: Some(pr),
            problem: None,
            missing: None,
        },
        Err(why) => problem(Some(top), why),
    }
}

/// True when the pull request of the branch checked out at `dir` merged,
/// through `gh`, giving up after `limit`, and the checkout holds nothing
/// past the commit it merged at: work that went on after the merge keeps
/// the session.
pub fn merged(dir: &Path, gh: &OsStr, limit: Duration) -> Result<bool, String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct State {
        state: String,
        head_ref_oid: String,
    }
    let top = termada_review::git::repo_root(dir).map_err(|e| e.to_string())?;
    let out = run(
        &top,
        gh,
        &["pr", "view", "--json", "state,headRefOid"],
        Instant::now() + limit,
        limit,
    )?;
    let pr = parse::<State>(&out)?;
    if pr.state != "MERGED" {
        return Ok(false);
    }
    termada_review::git::base::nothing_past(&top, &pr.head_ref_oid).map_err(|e| e.to_string())
}

fn problem(top: Option<PathBuf>, why: String) -> PullRequestReply {
    let missing = match why.as_str() {
        NO_PULL_REQUEST => Some(PrMissing::NoPullRequest),
        SIGNED_OUT => Some(PrMissing::SignedOut),
        NO_GH => Some(PrMissing::NoGh),
        _ => None,
    };
    PullRequestReply {
        top,
        pr: None,
        problem: Some(why),
        missing,
    }
}

/// Refreshes one tracked pull request directly by its canonical URL, without
/// requiring a git checkout in the current working directory.
pub fn refresh_by_url(url: &str, gh: &OsStr, limit: Duration) -> Result<TrackedPr, String> {
    let dir = std::env::temp_dir();
    let raw = run(
        &dir,
        gh,
        &["pr", "view", url, "--json", TRACK_FIELDS],
        Instant::now() + limit,
        limit,
    )?;
    let view: View = parse(&raw)?;
    let pr = assemble(view, Vec::new());
    Ok(TrackedPr::from_pull_request(&pr, termada_proto::now_ms()))
}

/// Discovers the pull request for the branch currently checked out at `dir`,
/// skipping non-git folders, detached `HEAD`, the repository's default branch,
/// and repositories with no git remote. Returns `Ok(None)` when no pull
/// request exists for the branch.
pub fn discover_branch_pr(
    dir: &Path,
    gh: &OsStr,
    limit: Duration,
) -> Result<Option<TrackedPr>, String> {
    let Ok(top) = termada_review::git::repo_root(dir) else {
        return Ok(None);
    };
    let Some(head) = current_branch(&top) else {
        return Ok(None);
    };
    if is_default_branch(&top, &head) {
        return Ok(None);
    }
    if termada_review::git::remote_url(&top).is_none() {
        return Ok(None);
    }
    let deadline = Instant::now() + limit;
    let raw = match run(
        &top,
        gh,
        &["pr", "view", "--json", TRACK_FIELDS],
        deadline,
        limit,
    ) {
        Ok(raw) => raw,
        Err(why) if why == NO_PULL_REQUEST => match fallback_branch_pr(&top, gh, deadline, limit) {
            Some(num) => run(
                &top,
                gh,
                &["pr", "view", &num.to_string(), "--json", TRACK_FIELDS],
                deadline,
                limit,
            )?,
            None => return Ok(None),
        },
        Err(why) => return Err(why),
    };
    let view: View = parse(&raw)?;
    let pr = assemble(view, Vec::new());
    Ok(Some(TrackedPr::from_pull_request(
        &pr,
        termada_proto::now_ms(),
    )))
}

fn current_branch(top: &Path) -> Option<String> {
    git_stdout(top, &["symbolic-ref", "--short", "-q", "HEAD"])
}

fn is_default_branch(top: &Path, head: &str) -> bool {
    if let Some(origin_head) = git_stdout(
        top,
        &["symbolic-ref", "--short", "-q", "refs/remotes/origin/HEAD"],
    ) {
        let default = origin_head
            .split_once('/')
            .map_or(origin_head.as_str(), |(_, branch)| branch);
        return head == default;
    }
    matches!(head, "main" | "master")
}

fn git_stdout(top: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(top)
        .args(termada_review::git::NO_REPO_PROGRAMS)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (out.status.success() && !text.is_empty()).then_some(text)
}

/// Work queued for the background pull-request refresher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PrVerify {
    /// An explicit PR URL waiting for GitHub verification before persistence.
    Url {
        pane: termada_proto::PaneId,
        url: String,
    },
    /// Discover any pull request for the branch checked out in `dirs` for
    /// `pane` (skipping default branches and repositories without a remote).
    Branch {
        pane: termada_proto::PaneId,
        dirs: Vec<PathBuf>,
    },
}

/// How often open tracked PRs are refreshed and active non-main branches are
/// checked in the background.
const REFRESH_EVERY: Duration = Duration::from_secs(45);
/// How long one background `gh pr view` call may take.
pub(crate) const BG_LIMIT: Duration = Duration::from_secs(12);

/// Verifies explicitly reported PR URLs against GitHub, discovers PRs for
/// active non-main branches across every agent and shell, and keeps open
/// tracked PRs up to date in the background.
pub(crate) fn spawn_refresher(
    store: crate::store::Store,
    core: crate::core::CoreHandle,
    mut verify_rx: tokio::sync::mpsc::UnboundedReceiver<PrVerify>,
) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(REFRESH_EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Consume the immediate first tick so startup stays quiet.
        tick.tick().await;
        let in_flight = std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashSet::<
            String,
        >::new()));
        let failed = std::sync::Arc::new(std::sync::Mutex::new(
            std::collections::HashSet::<String>::new(),
        ));
        let limit = std::sync::Arc::new(tokio::sync::Semaphore::new(4));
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
                        PrVerify::Branch { pane, dirs } => {
                            for dir in dirs {
                                discover_branch_bg(
                                    pane,
                                    dir,
                                    core.clone(),
                                    in_flight.clone(),
                                    limit.clone(),
                                );
                            }
                        }
                    }
                }
                _ = tick.tick() => {
                    let Ok(model) = store.model().await else { continue };
                    let now = termada_proto::now_ms();
                    let stale_ms = i64::try_from(REFRESH_EVERY.as_millis()).unwrap_or(45_000);
                    let mut by_url: std::collections::HashMap<
                        String,
                        (Vec<termada_proto::PaneId>, bool),
                    > = std::collections::HashMap::new();
                    let known_failed = failed
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone();
                    for pane in model.panes.values() {
                        if !matches!(pane.status, termada_proto::PaneStatus::Running { .. }) {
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
                                core.clone(),
                                in_flight.clone(),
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
pub(crate) fn active_branch_candidates(
    model: &termada_proto::Model,
) -> Vec<(termada_proto::PaneId, Vec<PathBuf>)> {
    let cwd_counts = running_cwd_counts(model);
    let open_places = open_turn_places(model);
    let mut out = Vec::new();
    for pane in model.panes.values() {
        if !matches!(pane.status, termada_proto::PaneStatus::Running { .. }) {
            continue;
        }
        let Some(session) = model.sessions.get(&pane.session) else {
            continue;
        };
        let open = open_places.get(&session.id);
        let active = session.activity == termada_proto::AgentState::Working || open.is_some();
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
/// - `TurnEnded`: always checks the turn's worktrees plus the pane's folder.
/// - `PaneGit` / `WorkspaceGit`: checks qualifying (active or sole-in-folder)
///   panes on non-main branches whose open PR is not already tracked.
pub(crate) fn branch_discovery_for_events(
    model: &termada_proto::Model,
    written: &[termada_proto::EventEnvelope],
) -> Vec<PrVerify> {
    let mut per_pane: std::collections::HashMap<termada_proto::PaneId, Vec<PathBuf>> =
        std::collections::HashMap::new();
    let mut push_dir = |pane: termada_proto::PaneId, dir: PathBuf| {
        if dir.as_os_str().is_empty() {
            return;
        }
        let entry = per_pane.entry(pane).or_default();
        if !entry.contains(&dir) {
            entry.push(dir);
        }
    };
    let cwd_counts = running_cwd_counts(model);
    let open_places = open_turn_places(model);
    for env in written {
        match &env.event {
            termada_proto::Event::TurnEnded { turn, .. } => {
                let Some(turn) = model.turns.get(turn) else {
                    continue;
                };
                let Some(session) = model.sessions.get(&turn.session) else {
                    continue;
                };
                let Some(pane) = model.panes.get(&session.pane) else {
                    continue;
                };
                for place in &turn.places {
                    push_dir(pane.id, place.top.clone());
                }
                push_dir(pane.id, pane.cwd.clone());
            }
            termada_proto::Event::PaneGit {
                pane: pane_id,
                branch: Some(branch),
            } => {
                let Some(pane) = model.panes.get(pane_id) else {
                    continue;
                };
                if !matches!(pane.status, termada_proto::PaneStatus::Running { .. }) {
                    continue;
                }
                let Some(session) = model.sessions.get(&pane.session) else {
                    continue;
                };
                let active = session.activity == termada_proto::AgentState::Working
                    || open_places.contains_key(&session.id);
                let sole = cwd_counts.get(pane.cwd.as_path()).copied().unwrap_or(0) == 1;
                if (active || sole) && !has_open_pr_for_branch(session, branch) {
                    push_dir(pane.id, pane.cwd.clone());
                }
            }
            termada_proto::Event::WorkspaceGit {
                id: workspace,
                git: Some(git),
            } if !matches!(git.branch.as_str(), "main" | "master") => {
                for pane in model.panes.values() {
                    if !matches!(pane.status, termada_proto::PaneStatus::Running { .. })
                        || model.workspace_of(pane.id) != Some(*workspace)
                        || model.pane_git.contains_key(&pane.id)
                    {
                        continue;
                    }
                    let Some(session) = model.sessions.get(&pane.session) else {
                        continue;
                    };
                    let active = session.activity == termada_proto::AgentState::Working
                        || open_places.contains_key(&session.id);
                    let sole = cwd_counts.get(pane.cwd.as_path()).copied().unwrap_or(0) == 1;
                    if (active || sole) && !has_open_pr_for_branch(session, &git.branch) {
                        push_dir(pane.id, pane.cwd.clone());
                    }
                }
            }
            _ => {}
        }
    }
    per_pane
        .into_iter()
        .map(|(pane, dirs)| PrVerify::Branch { pane, dirs })
        .collect()
}

fn running_cwd_counts(model: &termada_proto::Model) -> std::collections::HashMap<&Path, usize> {
    let mut counts = std::collections::HashMap::new();
    for pane in model.panes.values() {
        if matches!(pane.status, termada_proto::PaneStatus::Running { .. }) {
            *counts.entry(pane.cwd.as_path()).or_insert(0) += 1;
        }
    }
    counts
}

fn open_turn_places(
    model: &termada_proto::Model,
) -> std::collections::HashMap<termada_proto::SessionId, Vec<PathBuf>> {
    let mut places: std::collections::HashMap<termada_proto::SessionId, Vec<PathBuf>> =
        std::collections::HashMap::new();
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

fn has_open_pr_for_branch(session: &termada_proto::Session, branch: &str) -> bool {
    session
        .prs
        .iter()
        .any(|pr| pr.state.as_deref() == Some("OPEN") && pr.head.as_deref() == Some(branch))
}

/// True when `git_watch` already knows the pane is on its default branch, or
/// the session already tracks an `OPEN` PR for that branch (which the URL
/// refresh loop keeps up to date).
fn known_branch_needs_no_discovery(
    model: &termada_proto::Model,
    pane: &termada_proto::Pane,
    session: &termada_proto::Session,
) -> bool {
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
    pane: termada_proto::PaneId,
    dir: PathBuf,
    core: crate::core::CoreHandle,
    in_flight: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    limit: std::sync::Arc<tokio::sync::Semaphore>,
) {
    let key = format!("branch:{pane}:{}", dir.display());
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
        let found = tokio::task::spawn_blocking(move || {
            discover_branch_pr(&dir, OsStr::new("gh"), BG_LIMIT)
        })
        .await
        .ok()
        .and_then(Result::ok)
        .flatten();
        if let Some(pr) = found {
            let _ = core
                .submit(
                    termada_proto::CommandId::new(),
                    termada_proto::Command::SessionReportPr { pane, pr },
                )
                .await
                .await;
        }
        in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&key);
    });
}

fn refresh_url_bg(
    url: String,
    panes: Vec<termada_proto::PaneId>,
    record_failure: bool,
    core: crate::core::CoreHandle,
    in_flight: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    failed: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    limit: std::sync::Arc<tokio::sync::Semaphore>,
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
                        termada_proto::CommandId::new(),
                        termada_proto::Command::SessionReportPr {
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

/// Both `gh` calls, or the problem in words.
fn read(top: &Path, gh: &OsStr, deadline: Instant, limit: Duration) -> Result<PullRequest, String> {
    let view = match run(
        top,
        gh,
        &["pr", "view", "--json", VIEW_FIELDS],
        deadline,
        limit,
    ) {
        Ok(raw) => raw,
        Err(why) if why == NO_PULL_REQUEST => match fallback_branch_pr(top, gh, deadline, limit) {
            Some(num) => run(
                top,
                gh,
                &["pr", "view", &num.to_string(), "--json", VIEW_FIELDS],
                deadline,
                limit,
            )?,
            None => return Err(why),
        },
        Err(why) => return Err(why),
    };
    let view: View = parse(&view)?;
    let api = format!(
        "repos/{{owner}}/{{repo}}/pulls/{}/comments?per_page={INLINE_PAGE}&sort=created&direction=desc",
        view.number
    );
    let inline: Vec<Inline> = parse(&run(top, gh, &["api", &api], deadline, limit)?)?;
    Ok(assemble(view, inline))
}

/// Fallback when `gh pr view` finds no tracking PR for the checked-out branch
/// (e.g. fork/upstream setups or unpushed tracking refs): looks up the newest
/// PR whose head branch matches `HEAD`.
fn fallback_branch_pr(top: &Path, gh: &OsStr, deadline: Instant, limit: Duration) -> Option<u64> {
    #[derive(Deserialize)]
    struct Item {
        number: u64,
    }
    let branch = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(top)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .filter(|b| !b.is_empty() && b != "HEAD")?;
    let out = run(
        top,
        gh,
        &[
            "pr", "list", "--head", &branch, "--state", "all", "--limit", "1", "--json", "number",
        ],
        deadline,
        limit,
    )
    .ok()?;
    let items: Vec<Item> = serde_json::from_str(&out).ok()?;
    items.first().map(|i| i.number)
}

fn parse<T: for<'de> Deserialize<'de>>(text: &str) -> Result<T, String> {
    serde_json::from_str(text).map_err(|e| format!("gh gave an answer Termada cannot read: {e}"))
}

/// Runs `gh` with `args` in `top` and returns what it printed, killing it
/// at `deadline`.
fn run(
    top: &Path,
    gh: &OsStr,
    args: &[&str],
    deadline: Instant,
    limit: Duration,
) -> Result<String, String> {
    let mut child = Command::new(gh)
        .args(args)
        .current_dir(top)
        .env("GH_PROMPT_DISABLED", "1")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| match e.kind() {
            ErrorKind::NotFound => NO_GH.to_owned(),
            _ => format!("gh could not start: {e}"),
        })?;
    // Read while waiting, so a full pipe cannot stall gh.
    let stdout = child.stdout.take().map(drain);
    let stderr = child.stderr.take().map(drain);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "gh did not answer in {} s; press r to try again",
                    limit.as_secs_f64()
                ));
            }
            Err(e) => return Err(format!("gh failed: {e}")),
        }
    };
    let joined = |h: Option<std::thread::JoinHandle<String>>| {
        h.and_then(|h| h.join().ok()).unwrap_or_default()
    };
    let (out, err) = (joined(stdout), joined(stderr));
    if status.success() {
        return Ok(out);
    }
    Err(failure(status.code(), &err))
}

/// Reads a pipe to its end on its own thread.
fn drain(mut pipe: impl Read + Send + 'static) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

/// What a failed `gh` run means for the reader.
fn failure(code: Option<i32>, stderr: &str) -> String {
    if stderr.contains("no pull requests found") {
        return NO_PULL_REQUEST.to_owned();
    }
    if code == Some(4) || stderr.contains("gh auth login") {
        return SIGNED_OUT.to_owned();
    }
    match stderr.lines().map(str::trim).find(|l| !l.is_empty()) {
        Some(line) => format!("gh failed: {line}"),
        None => format!(
            "gh failed with exit {}",
            code.map_or("?".into(), |c| c.to_string())
        ),
    }
}

/// `gh pr view --json` output, the fields Termada reads.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct View {
    number: u64,
    title: String,
    url: String,
    state: String,
    is_draft: bool,
    base_ref_name: String,
    head_ref_name: String,
    #[serde(default)]
    review_decision: Option<String>,
    #[serde(default)]
    status_check_rollup: Vec<Rollup>,
    #[serde(default)]
    reviews: Vec<Review>,
    /// The conversation's comments, not on a line.
    #[serde(default)]
    comments: Vec<Talk>,
}

/// One entry of `statusCheckRollup`: a check run or a commit status.
#[derive(Deserialize)]
#[serde(tag = "__typename")]
enum Rollup {
    #[serde(rename_all = "camelCase")]
    CheckRun {
        name: String,
        #[serde(default)]
        status: Option<String>,
        #[serde(default)]
        conclusion: Option<String>,
        #[serde(default)]
        details_url: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    StatusContext {
        context: String,
        #[serde(default)]
        state: Option<String>,
        #[serde(default)]
        target_url: Option<String>,
    },
}

#[derive(Deserialize)]
struct Author {
    login: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Review {
    #[serde(default)]
    author: Option<Author>,
    #[serde(default)]
    body: String,
    #[serde(default)]
    submitted_at: Option<String>,
}

/// One comment in a pull request's conversation.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Talk {
    #[serde(default)]
    author: Option<Author>,
    #[serde(default)]
    body: String,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    url: Option<String>,
}

/// One inline review comment from the REST API.
#[derive(Deserialize)]
struct Inline {
    #[serde(default)]
    user: Option<Author>,
    #[serde(default)]
    body: String,
    path: PathBuf,
    #[serde(default)]
    line: Option<u32>,
    #[serde(default)]
    original_line: Option<u32>,
    #[serde(default)]
    diff_hunk: String,
    created_at: String,
    #[serde(default)]
    html_url: Option<String>,
}

/// The reply's pull request from the two answers.
fn assemble(view: View, inline: Vec<Inline>) -> PullRequest {
    let comments_capped = inline.len() >= INLINE_PAGE;
    let reviews = view
        .reviews
        .into_iter()
        .filter(|r| !r.body.trim().is_empty())
        .map(|r| PrComment {
            author: login(r.author),
            body: r.body,
            path: None,
            line: None,
            hunk: Vec::new(),
            at_ms: r.submitted_at.as_deref().map_or(0, millis),
            url: None,
        });
    let inline = inline.into_iter().map(|c| PrComment {
        author: login(c.user),
        hunk: last_lines(&c.diff_hunk),
        at_ms: millis(&c.created_at),
        body: c.body,
        path: Some(c.path),
        line: c.line.or(c.original_line),
        url: c.html_url.filter(|u| !u.is_empty()),
    });
    let talk = view.comments.into_iter().map(|c| PrComment {
        author: login(c.author),
        body: c.body,
        path: None,
        line: None,
        hunk: Vec::new(),
        at_ms: c.created_at.as_deref().map_or(0, millis),
        url: c.url.filter(|u| !u.is_empty()),
    });
    let mut comments: Vec<PrComment> = reviews.chain(talk).chain(inline.rev()).collect();
    comments.sort_by_key(|c| c.at_ms);
    PullRequest {
        number: view.number,
        title: view.title,
        url: view.url,
        state: view.state,
        draft: view.is_draft,
        base: view.base_ref_name,
        head: view.head_ref_name,
        review: view.review_decision.filter(|d| !d.is_empty()),
        checks: view.status_check_rollup.into_iter().map(check).collect(),
        comments,
        comments_capped,
    }
}

fn login(author: Option<Author>) -> String {
    author.map_or_else(|| "someone".to_owned(), |a| a.login)
}

/// The last [`HUNK_LINES`] lines of a diff hunk.
fn last_lines(hunk: &str) -> Vec<String> {
    let lines: Vec<&str> = hunk.lines().collect();
    let from = lines.len().saturating_sub(HUNK_LINES);
    lines[from..].iter().map(|l| (*l).to_owned()).collect()
}

/// An RFC 3339 time in Unix milliseconds; 0 when it does not read.
fn millis(at: &str) -> i64 {
    at.parse::<jiff::Timestamp>()
        .map_or(0, jiff::Timestamp::as_millisecond)
}

/// A rollup entry as a check.
fn check(entry: Rollup) -> PrCheck {
    let non_empty = |u: Option<String>| u.filter(|u| !u.is_empty());
    match entry {
        Rollup::CheckRun {
            name,
            status,
            conclusion,
            details_url,
        } => {
            let state = match (status.as_deref(), conclusion.as_deref()) {
                (Some("COMPLETED"), Some("SUCCESS" | "NEUTRAL")) => PrCheckState::Passed,
                (Some("COMPLETED"), Some("SKIPPED")) => PrCheckState::Skipped,
                (Some("COMPLETED"), _) => PrCheckState::Failed,
                _ => PrCheckState::Pending,
            };
            PrCheck {
                name,
                state,
                url: non_empty(details_url),
            }
        }
        Rollup::StatusContext {
            context,
            state,
            target_url,
        } => PrCheck {
            name: context,
            state: match state.as_deref() {
                Some("SUCCESS") => PrCheckState::Passed,
                Some("FAILURE" | "ERROR") => PrCheckState::Failed,
                _ => PrCheckState::Pending,
            },
            url: non_empty(target_url),
        },
    }
}

// These stand in for `gh` with shell scripts.
#[cfg(all(test, unix))]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::process::Command;

    use termada_proto::{PrCheckState, PullRequest};

    use super::*;

    const LIMIT: Duration = Duration::from_secs(10);

    const VIEW: &str = r#"{"number":12,"title":"Refactor the store",
"url":"https://example.com/pull/12","state":"OPEN","isDraft":true,
"baseRefName":"main","headRefName":"work","reviewDecision":"CHANGES_REQUESTED",
"statusCheckRollup":[
 {"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"FAILURE","detailsUrl":"https://ci.example.com/test"},
 {"__typename":"CheckRun","name":"deploy","status":"IN_PROGRESS","conclusion":"","detailsUrl":""},
 {"__typename":"CheckRun","name":"lint","status":"COMPLETED","conclusion":"SUCCESS","detailsUrl":"https://ci.example.com/lint"},
 {"__typename":"CheckRun","name":"docs","status":"COMPLETED","conclusion":"SKIPPED","detailsUrl":null}],
"reviews":[
 {"author":{"login":"rev"},"body":"Please split this.","submittedAt":"2026-10-19T10:00:00Z","state":"CHANGES_REQUESTED"},
 {"author":{"login":"rev"},"body":"","submittedAt":"2026-10-19T10:01:00Z","state":"COMMENTED"}]}"#;

    const COMMENTS: &str = r#"[{"user":{"login":"rev"},"body":"Off by one here.",
"path":"src/store.rs","line":12,
"diff_hunk":"@@ -10,4 +10,4 @@\n a\n b\n-c\n+d","created_at":"2026-10-19T10:05:00Z",
"html_url":"https://example.com/pull/12#discussion_r1"}]"#;

    /// A repository on branch `work`, and a folder for fake programs.
    struct Setup {
        repo: tempfile::TempDir,
        bin: tempfile::TempDir,
    }

    impl Setup {
        fn new() -> Self {
            let repo = tempfile::tempdir().unwrap();
            let ok = Command::new("git")
                .args(["init", "-q", "-b", "work"])
                .current_dir(repo.path())
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .status()
                .unwrap()
                .success();
            assert!(ok);
            Self {
                repo,
                bin: tempfile::tempdir().unwrap(),
            }
        }

        /// A fake `gh` that prints `view` for `pr view` and `comments` for
        /// `api`, or runs `body` when given.
        fn gh(&self, view: &str, comments: &str) -> PathBuf {
            std::fs::write(self.bin.path().join("view.json"), view).unwrap();
            std::fs::write(self.bin.path().join("comments.json"), comments).unwrap();
            let bin = self.bin.path().display();
            self.script(&format!(
                "case \"$1\" in pr) cat '{bin}/view.json' ;; api) cat '{bin}/comments.json' ;; esac"
            ))
        }

        fn script(&self, body: &str) -> PathBuf {
            let gh = self.bin.path().join("gh");
            std::fs::write(&gh, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
            gh
        }

        fn run(&self, gh: &Path, limit: Duration) -> PullRequestReply {
            pull_request(self.repo.path(), gh.as_os_str(), limit)
        }
    }

    fn pr(reply: PullRequestReply) -> PullRequest {
        assert_eq!(reply.problem, None);
        reply.pr.unwrap()
    }

    /// Regression: a comment in the conversation, the most common kind,
    /// was not read, so an agent watching the pull request never heard of it.
    #[test]
    fn reads_conversation_comments() {
        let s = Setup::new();
        let view = VIEW.replacen(
            r#""reviews":["#,
            r#""comments":[{"author":{"login":"sam"},"body":"Keep it sorted.",
"createdAt":"2026-10-19T10:03:00Z","url":"https://example.com/pull/12#issuecomment-1"}],
"reviews":["#,
            1,
        );
        let pr = pr(s.run(&s.gh(&view, COMMENTS), LIMIT));
        let said: Vec<(&str, &str)> = pr
            .comments
            .iter()
            .map(|c| (c.author.as_str(), c.body.as_str()))
            .collect();
        assert_eq!(
            said,
            [
                ("rev", "Please split this."),
                ("sam", "Keep it sorted."),
                ("rev", "Off by one here."),
            ]
        );
        assert_eq!(pr.comments[1].path, None);
    }

    #[test]
    fn parses_view_and_comments() {
        let s = Setup::new();
        let pr = pr(s.run(&s.gh(VIEW, COMMENTS), LIMIT));
        assert_eq!(pr.number, 12);
        assert_eq!(pr.title, "Refactor the store");
        assert!(pr.draft);
        assert_eq!((pr.base.as_str(), pr.head.as_str()), ("main", "work"));
        assert_eq!(pr.review.as_deref(), Some("CHANGES_REQUESTED"));
        let checks: Vec<(&str, PrCheckState)> = pr
            .checks
            .iter()
            .map(|c| (c.name.as_str(), c.state))
            .collect();
        assert_eq!(
            checks,
            [
                ("test", PrCheckState::Failed),
                ("deploy", PrCheckState::Pending),
                ("lint", PrCheckState::Passed),
                ("docs", PrCheckState::Skipped),
            ]
        );
        assert_eq!(
            pr.checks[0].url.as_deref(),
            Some("https://ci.example.com/test")
        );
        assert_eq!(pr.checks[1].url, None);
        assert_eq!(pr.comments.len(), 2);
        let review = &pr.comments[0];
        assert_eq!(review.body, "Please split this.");
        assert_eq!(review.path, None);
        let inline = &pr.comments[1];
        assert_eq!(inline.author, "rev");
        assert_eq!(inline.path.as_deref(), Some(Path::new("src/store.rs")));
        assert_eq!(inline.line, Some(12));
        assert_eq!(inline.hunk, [" b", "-c", "+d"]);
        assert!(inline.at_ms > review.at_ms);
        assert!(!pr.comments_capped);
    }

    #[test]
    fn status_contexts_map_states() {
        let s = Setup::new();
        let view = VIEW.replace(
            r#""statusCheckRollup":["#,
            r#""statusCheckRollup":[
 {"__typename":"StatusContext","context":"ci/ok","state":"SUCCESS","targetUrl":"https://ci.example.com/ok"},
 {"__typename":"StatusContext","context":"ci/bad","state":"FAILURE","targetUrl":null},
 {"__typename":"StatusContext","context":"ci/broke","state":"ERROR","targetUrl":null},
 {"__typename":"StatusContext","context":"ci/wait","state":"PENDING","targetUrl":null},"#,
        );
        let pr = pr(s.run(&s.gh(&view, "[]"), LIMIT));
        let checks: Vec<(&str, PrCheckState)> = pr
            .checks
            .iter()
            .take(4)
            .map(|c| (c.name.as_str(), c.state))
            .collect();
        assert_eq!(
            checks,
            [
                ("ci/ok", PrCheckState::Passed),
                ("ci/bad", PrCheckState::Failed),
                ("ci/broke", PrCheckState::Failed),
                ("ci/wait", PrCheckState::Pending),
            ]
        );
        assert_eq!(
            pr.checks[0].url.as_deref(),
            Some("https://ci.example.com/ok")
        );
    }

    #[test]
    fn pull_request_problems_are_named() {
        let s = Setup::new();
        let problem = |gh: &Path| s.run(gh, LIMIT).problem;
        assert_eq!(
            problem(&s.bin.path().join("no-such-gh")).as_deref(),
            Some("gh is not installed: install the GitHub CLI to see pull requests")
        );
        let none = s.script("echo 'no pull requests found for branch \"work\"' >&2; exit 1");
        assert_eq!(
            problem(&none).as_deref(),
            Some("no pull request for this branch")
        );
        let signed_out = s.script(
            "echo 'To get started with GitHub CLI, please run:  gh auth login' >&2; exit 4",
        );
        assert_eq!(
            problem(&signed_out).as_deref(),
            Some("gh is not signed in: run gh auth login")
        );
        let broken = s.script("echo 'HTTP 502: bad gateway' >&2; echo second >&2; exit 1");
        assert_eq!(
            problem(&broken).as_deref(),
            Some("gh failed: HTTP 502: bad gateway")
        );
        let outside = tempfile::tempdir().unwrap();
        let reply = pull_request(outside.path(), s.gh(VIEW, "[]").as_os_str(), LIMIT);
        assert_eq!(reply.top, None);
        assert_eq!(
            reply.problem,
            Some(format!(
                "{} is not in a git repository",
                outside.path().display()
            ))
        );
    }

    #[test]
    fn inline_comments_are_capped() {
        let s = Setup::new();
        let one = r#"{"user":{"login":"rev"},"body":"note","path":"a.rs","line":1,
"diff_hunk":"@@ -1 +1 @@\n+x","created_at":"2026-10-19T10:05:00Z","html_url":null}"#;
        let many = format!("[{}]", vec![one; 100].join(","));
        let pr = pr(s.run(&s.gh(VIEW, &many), LIMIT));
        assert!(pr.comments_capped);
        assert_eq!(pr.comments.len(), 101);
        let few = pr_of(&s, &format!("[{}]", vec![one; 99].join(",")));
        assert!(!few.comments_capped);
    }

    fn pr_of(s: &Setup, comments: &str) -> PullRequest {
        pr(s.run(&s.gh(VIEW, comments), LIMIT))
    }

    #[test]
    fn slow_gh_times_out() {
        let s = Setup::new();
        let slow = s.script("exec sleep 5");
        let start = std::time::Instant::now();
        let reply = s.run(&slow, Duration::from_millis(200));
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
        assert_eq!(
            reply.problem.as_deref(),
            Some("gh did not answer in 0.2 s; press r to try again")
        );
        assert_eq!(reply.pr, None);
    }

    #[test]
    fn branch_pr_discovery_checks_feature_branches_with_remotes_and_skips_main_or_local_repos() {
        let s = Setup::new();
        let must_not_run = s.script("echo 'gh should not be invoked' >&2; exit 99");
        // Local-only repository (no remote): returns Ok(None) without calling `gh`.
        assert_eq!(
            discover_branch_pr(s.repo.path(), must_not_run.as_os_str(), LIMIT).unwrap(),
            None
        );

        // Add a remote and an origin/main ref so `main` is recognised as the default branch.
        let git = |args: &[&str]| {
            let ok = Command::new("git")
                .args(args)
                .current_dir(s.repo.path())
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_AUTHOR_NAME", "Me")
                .env("GIT_AUTHOR_EMAIL", "me@example.com")
                .env("GIT_COMMITTER_NAME", "Me")
                .env("GIT_COMMITTER_EMAIL", "me@example.com")
                .status()
                .unwrap()
                .success();
            assert!(ok, "git {args:?}");
        };
        git(&["remote", "add", "origin", "https://github.com/acme/app.git"]);
        git(&["commit", "--allow-empty", "-m", "init"]);
        git(&["branch", "main"]);
        git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        git(&[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ]);

        // On a feature branch with a remote: discovers the branch's PR through `gh`.
        let found = discover_branch_pr(s.repo.path(), s.gh(VIEW, "[]").as_os_str(), LIMIT)
            .unwrap()
            .expect("expected PR on feature branch");
        assert_eq!(found.number, 12);
        assert_eq!(found.state.as_deref(), Some("OPEN"));
        assert_eq!(found.head.as_deref(), Some("work"));

        // On the default branch: returns Ok(None) without calling `gh`.
        git(&["checkout", "-q", "main"]);
        assert_eq!(
            discover_branch_pr(s.repo.path(), must_not_run.as_os_str(), LIMIT).unwrap(),
            None
        );
    }

    #[test]
    fn branch_discovery_targets_active_or_sole_panes_without_polluting_idle_neighbours() {
        use termada_proto::{
            AgentState, Event, EventEnvelope, Model, Pane, PaneId, PaneStatus, Session, SessionId,
            Tab, TabId, Turn, TurnId, TurnOutcome, TurnPlace, Workspace, WorkspaceGit, WorkspaceId,
        };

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
                layout: termada_proto::Layout::Pane(active_pane),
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
        let panes: std::collections::HashSet<_> = work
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

        // TurnEnded always checks the turn's worktrees plus the pane's folder.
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
}
