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

/// How often open tracked PRs are refreshed in the background.
const REFRESH_EVERY: Duration = Duration::from_secs(45);
/// How long one background `gh pr view <url>` call may take.
pub(crate) const BG_LIMIT: Duration = Duration::from_secs(12);

/// Verifies hook-reported PR URLs against GitHub before persisting them and
/// keeps active tracked PRs up to date in the background. Settled PRs with
/// no running checks are not re-polled, and unverified URLs that fail lookup
/// are remembered in memory so they are never retried repeatedly.
pub(crate) fn spawn_refresher(
    store: crate::store::Store,
    core: crate::core::CoreHandle,
    mut verify_rx: tokio::sync::mpsc::UnboundedReceiver<(termada_proto::PaneId, String)>,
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
                Some((pane, url)) = verify_rx.recv() => {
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
                }
            }
        }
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
}
