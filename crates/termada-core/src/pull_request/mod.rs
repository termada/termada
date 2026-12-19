//! The review panel's PR tab: the branch's pull request read through the
//! user's own `gh`, in the repository's top folder. Runs programs and
//! waits on them, so callers keep it off the core.

mod created;
mod discover;
mod watch;

pub(crate) use discover::{PrVerify, branch_discovery_for_events};
pub(crate) use watch::{BG_LIMIT, spawn_refresher};

use std::ffi::OsStr;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;
use termada_proto::{
    PrCheck, PrCheckState, PrComment, PrLifecycleAction, PrMergeMethod, PrMissing, PullRequest,
    PullRequestReply, TrackedPr,
};
use termada_review::git::GitError;

/// The fields `gh pr view` is asked for.
const VIEW_FIELDS: &str = "number,title,url,state,isDraft,baseRefName,headRefName,\
reviewDecision,statusCheckRollup,reviews,comments,body,author,updatedAt,\
reviewRequests,labels,additions,deletions,changedFiles,\
headRefOid,mergeable,mergeStateStatus,autoMergeRequest";

/// Lighter fields used when refreshing tracked PRs by URL (no comment bodies).
const TRACK_FIELDS: &str = "number,title,url,state,isDraft,baseRefName,headRefName,\
reviewDecision,statusCheckRollup,updatedAt";

/// Fields used when verifying whether a PR URL mentioned in a turn belongs to
/// that turn (adds author and create/merge timestamps).
const INSPECT_FIELDS: &str = "number,title,url,state,isDraft,baseRefName,headRefName,\
reviewDecision,statusCheckRollup,author,createdAt,mergedAt,updatedAt";

/// What a branch with no pull request says.
const NO_PULL_REQUEST: &str = "no pull request for this branch";

/// What a `gh` that is not signed in says.
const SIGNED_OUT: &str = "gh is not signed in: run gh auth login";

/// What a machine without `gh` says.
const NO_GH: &str = "gh is not installed: install the GitHub CLI to see pull requests";

/// Inline review threads read: the newest, one page of the GraphQL API.
const INLINE_PAGE: usize = 100;

/// GraphQL query for a pull request's inline review threads (including
/// resolved and outdated status), timeline author types (so bot summaries can
/// be separated from code review feedback), and the repository's allowed merge
/// methods / auto-merge setting — all in one round trip.
const REVIEW_THREADS_QUERY: &str = "query($owner: String!, $name: String!, $number: Int!) { \
repository(owner: $owner, name: $name) { \
mergeCommitAllowed squashMergeAllowed rebaseMergeAllowed autoMergeAllowed \
pullRequest(number: $number) { \
reviewThreads(last: 100) { \
pageInfo { hasPreviousPage } \
nodes { isResolved isOutdated path line originalLine \
comments(last: 20) { nodes { author { login } body diffHunk createdAt url } } } } \
comments(last: 100) { nodes { author { __typename login } } } \
reviews(last: 100) { nodes { author { __typename login } } } } } }";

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

/// The pull request at `url`, through `gh`, giving up after `limit` in all.
/// Uses `top` as the associated repository/worktree for Diff and comment actions.
pub fn pull_request_by_url(
    url: &str,
    top: Option<PathBuf>,
    gh: &OsStr,
    limit: Duration,
) -> PullRequestReply {
    let dir = top
        .as_deref()
        .filter(|p| p.is_dir())
        .map(Path::to_path_buf)
        .unwrap_or_else(std::env::temp_dir);
    let deadline = Instant::now() + limit;
    match read_url(&dir, url, gh, deadline, limit) {
        Ok(pr) => PullRequestReply {
            top,
            pr: Some(pr),
            problem: None,
            missing: None,
        },
        Err(why) => problem(top, why),
    }
}

/// Maximum diff bytes read from `gh pr diff` before cutting cleanly on a file
/// boundary so a huge PR never exceeds protocol frame limits (`MAX_FRAME`).
const PR_DIFF_MAX_BYTES: usize = 1 << 20;

/// Validates and canonicalizes a GitHub pull request URL before forwarding it
/// to `gh` argv so leading-dash or non-PR strings are never passed to `gh`.
fn canonical_pr(url: &str) -> Result<TrackedPr, String> {
    TrackedPr::from_url(url, 0).ok_or_else(|| format!("invalid pull request URL: {url}"))
}

/// Slices `raw` to at most `max_bytes` on a `diff --git ` file boundary (or a
/// UTF-8 line boundary if the first file alone exceeds `max_bytes`).
fn truncate_diff_at_file_boundary(raw: &str, max_bytes: usize) -> (&[u8], bool) {
    if raw.len() <= max_bytes {
        return (raw.as_bytes(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    let prefix = &raw[..end];
    if let Some(pos) = prefix.rfind("\ndiff --git ") {
        return (&raw.as_bytes()[..pos + 1], true);
    }
    if let Some(pos) = prefix.rfind('\n') {
        return (&raw.as_bytes()[..pos + 1], true);
    }
    (&raw.as_bytes()[..end], true)
}

/// Fetches and parses a pull request's unified diff via `gh pr diff <url>`.
/// Works even for cross-repo or merged PRs whose local worktree is gone.
pub fn pull_request_diff(
    dir: &Path,
    url: &str,
    gh: &OsStr,
    limit: Duration,
) -> termada_proto::DiffReply {
    let tracked = match canonical_pr(url) {
        Ok(t) => t,
        Err(why) => {
            return termada_proto::DiffReply {
                problem: Some(why),
                ..Default::default()
            };
        }
    };
    let dir = if dir.is_dir() {
        dir.to_path_buf()
    } else {
        std::env::temp_dir()
    };
    let raw = match run(
        &dir,
        gh,
        &["pr", "diff", &tracked.url],
        Instant::now() + limit,
        limit,
    ) {
        Ok(out) => out,
        Err(why) => {
            return termada_proto::DiffReply {
                problem: Some(why),
                ..Default::default()
            };
        }
    };
    let (bytes, truncated) = truncate_diff_at_file_boundary(&raw, PR_DIFF_MAX_BYTES);
    let view = termada_review::diff::parse(bytes);
    termada_proto::DiffReply {
        view,
        truncated,
        ..Default::default()
    }
}

/// Merges (or arms auto-merge on) the pull request at `url` through
/// `gh pr merge`, giving up after `limit`. When `expected_head_oid` is given,
/// passes `--match-head-commit` so a late push cannot be silently merged.
pub fn merge_pull_request(
    dir: &Path,
    url: &str,
    method: PrMergeMethod,
    auto: bool,
    expected_head_oid: Option<&str>,
    gh: &OsStr,
    limit: Duration,
) -> Result<String, String> {
    let tracked = canonical_pr(url)?;
    let dir = if dir.is_dir() {
        dir.to_path_buf()
    } else {
        std::env::temp_dir()
    };
    let (flag, verb) = match method {
        PrMergeMethod::Squash => ("--squash", "squash-merged"),
        PrMergeMethod::Merge => ("--merge", "merged"),
        PrMergeMethod::Rebase => ("--rebase", "rebased and merged"),
    };
    let mut args = vec!["pr", "merge", tracked.url.as_str(), flag];
    if auto {
        args.push("--auto");
    }
    if let Some(oid) = expected_head_oid.filter(|s| !s.is_empty()) {
        args.push("--match-head-commit");
        args.push(oid);
    }
    run(&dir, gh, &args, Instant::now() + limit, limit)?;
    let n = tracked.number;
    Ok(if auto {
        format!(
            "enabled auto-merge ({}) on pull request #{n}",
            method.short()
        )
    } else {
        format!("{verb} pull request #{n}")
    })
}

/// Runs a non-merge pull request lifecycle action via `gh` and returns a short
/// notice for the user.
pub fn run_pr_action(
    dir: &Path,
    url: &str,
    action: PrLifecycleAction,
    gh: &OsStr,
    limit: Duration,
) -> Result<String, String> {
    let tracked = canonical_pr(url)?;
    let dir = if dir.is_dir() {
        dir.to_path_buf()
    } else {
        std::env::temp_dir()
    };
    let u = tracked.url.as_str();
    let args: Vec<&str> = match action {
        PrLifecycleAction::Ready => vec!["pr", "ready", u],
        PrLifecycleAction::ConvertToDraft => vec!["pr", "ready", "--undo", u],
        PrLifecycleAction::UpdateBranch => vec!["pr", "update-branch", u],
        PrLifecycleAction::DisableAutoMerge => vec!["pr", "merge", u, "--disable-auto"],
        PrLifecycleAction::Close => vec!["pr", "close", u],
        PrLifecycleAction::Reopen => vec!["pr", "reopen", u],
    };
    run(&dir, gh, &args, Instant::now() + limit, limit)?;
    let subject = format!("pull request #{}", tracked.number);
    Ok(match action {
        PrLifecycleAction::Ready => format!("marked {subject} ready for review"),
        PrLifecycleAction::ConvertToDraft => format!("converted {subject} to draft"),
        PrLifecycleAction::UpdateBranch => format!("updated branch on {subject}"),
        PrLifecycleAction::DisableAutoMerge => format!("disabled auto-merge on {subject}"),
        PrLifecycleAction::Close => format!("closed {subject}"),
        PrLifecycleAction::Reopen => format!("reopened {subject}"),
    })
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
    let out = view_branch_pr(&top, "state,headRefOid", gh, Instant::now() + limit, limit)?;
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

/// Live PR metadata plus author and lifecycle timestamps for turn verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrInspection {
    /// Tracked pull request record ready for persistence.
    pub pr: TrackedPr,
    /// GitHub login of the pull request's author, when reported.
    pub author: Option<String>,
    /// When the pull request was created (Unix milliseconds).
    pub created_ms: Option<i64>,
    /// When the pull request was merged (Unix milliseconds).
    pub merged_ms: Option<i64>,
}

/// Classify diagnostics without logging repository URLs, command text or raw stderr.
fn lookup_error(error: &str) -> &'static str {
    match error {
        SIGNED_OUT => "GitHub authentication required",
        NO_GH => "GitHub CLI unavailable",
        NO_PULL_REQUEST => "no matching pull request",
        e if e.contains("rate limit") => "GitHub rate limit reached",
        e if e.starts_with("gh did not answer") => "GitHub CLI timed out",
        e if transient(e) => "GitHub temporarily unavailable",
        _ => "GitHub lookup failed",
    }
}

fn transient(error: &str) -> bool {
    error.starts_with("gh did not answer")
        || ["HTTP 502", "HTTP 503", "HTTP 504"]
            .iter()
            .any(|code| error.contains(code))
}

/// Retry a read once on timeout or temporary service failure. Never replay a mutation.
fn lookup<T>(read: impl Fn() -> Result<T, String>) -> Result<T, &'static str> {
    let result = read();
    if let Err(error) = &result
        && transient(error)
    {
        tracing::warn!(
            reason = lookup_error(error),
            "retrying pull request lookup once"
        );
        std::thread::sleep(Duration::from_millis(500));
        return read().map_err(|error| lookup_error(&error));
    }
    result.map_err(|error| lookup_error(&error))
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
    let pr = assemble(view, GraphqlRepo::default());
    Ok(TrackedPr::from_pull_request(&pr, termada_proto::now_ms()))
}

/// Inspects one pull request by canonical URL, returning its tracked record
/// along with author login and creation/merge timestamps.
pub fn inspect_by_url(url: &str, gh: &OsStr, limit: Duration) -> Result<PrInspection, String> {
    let dir = std::env::temp_dir();
    let raw = run(
        &dir,
        gh,
        &["pr", "view", url, "--json", INSPECT_FIELDS],
        Instant::now() + limit,
        limit,
    )?;
    inspection(&raw)
}

fn inspection(raw: &str) -> Result<PrInspection, String> {
    let view: View = parse(raw)?;
    let author = view
        .author
        .as_ref()
        .map(|a| a.login.clone())
        .filter(|s| !s.is_empty());
    let created_ms = view.created_at.as_deref().map(millis).filter(|&ms| ms > 0);
    let merged_ms = view.merged_at.as_deref().map(millis).filter(|&ms| ms > 0);
    let pr = assemble(view, GraphqlRepo::default());
    Ok(PrInspection {
        pr: TrackedPr::from_pull_request(&pr, termada_proto::now_ms()),
        author,
        created_ms,
        merged_ms,
    })
}

/// Returns the GitHub login signed into `gh`, or `None` when unavailable.
pub fn gh_login(gh: &OsStr, limit: Duration) -> Option<String> {
    let dir = std::env::temp_dir();
    let raw = run(
        &dir,
        gh,
        &["api", "user", "--jq", ".login"],
        Instant::now() + limit,
        limit,
    )
    .ok()?;
    let login = raw.trim().to_owned();
    (!login.is_empty()).then_some(login)
}

/// Summary of a pull request authored by the signed-in GitHub viewer, used to
/// resolve short PR numbers (`#156`, `PR 156`) mentioned in a turn summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewerPr {
    /// Pull request number.
    pub number: u64,
    /// Canonical `https://github.com/owner/repo/pull/N` URL.
    pub url: String,
    /// Creation timestamp (Unix milliseconds).
    pub created_ms: Option<i64>,
    /// Merge timestamp (Unix milliseconds), if merged.
    pub merged_ms: Option<i64>,
}

const VIEWER_PRS_QUERY: &str = "query { \
    viewer { \
        created: pullRequests(first: 30, orderBy: {field: CREATED_AT, direction: DESC}) { \
            nodes { number url createdAt mergedAt } \
        } \
        updated: pullRequests(first: 30, orderBy: {field: UPDATED_AT, direction: DESC}) { \
            nodes { number url createdAt mergedAt } \
        } \
    } \
}";

/// Lists recent pull requests authored by the signed-in GitHub user across all
/// accessible repositories (combining recently created and recently updated).
pub fn viewer_recent_prs(gh: &OsStr, limit: Duration) -> Result<Vec<ViewerPr>, String> {
    let dir = std::env::temp_dir();
    let raw = run(
        &dir,
        gh,
        &["api", "graphql", "-f", &format!("query={VIEWER_PRS_QUERY}")],
        Instant::now() + limit,
        limit,
    )?;
    parse_viewer_prs(&raw)
}

fn parse_viewer_prs(raw: &str) -> Result<Vec<ViewerPr>, String> {
    let reply: ViewerPrsReply = serde_json::from_str(raw)
        .map_err(|e| format!("reading viewer pull requests failed: {e}"))?;
    let Some(viewer) = reply.data.and_then(|d| d.viewer) else {
        return Ok(Vec::new());
    };
    let mut out: Vec<ViewerPr> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for node in viewer
        .created
        .nodes
        .into_iter()
        .chain(viewer.updated.nodes)
        .flatten()
    {
        let Some(canonical) = TrackedPr::from_url(&node.url, 0) else {
            continue;
        };
        if !seen.insert(canonical.url.clone()) {
            continue;
        }
        out.push(ViewerPr {
            number: node.number,
            url: canonical.url,
            created_ms: node.created_at.as_deref().map(millis).filter(|&ms| ms > 0),
            merged_ms: node.merged_at.as_deref().map(millis).filter(|&ms| ms > 0),
        });
    }
    Ok(out)
}

/// Maximum number of first-parent commits inspected for one turn when `HEAD`
/// moved across multiple commits.
const MAX_TURN_COMMITS: usize = 20;

/// Pull request URLs discovered from a turn's `start_sha..end_sha` commit
/// range: `tip` belongs to `end_sha` itself; `extra` belongs to earlier
/// commits landed in the same turn and must be verified against the signed-in
/// GitHub author and the turn's time window.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct CommitRangePrs {
    pub tip: Vec<String>,
    pub extra: Vec<String>,
}

/// Lists canonical GitHub pull request URLs for commits landed between
/// `start_sha` and `end_sha` within a shared `limit` budget.
pub(crate) fn discover_commit_range_prs(
    dir: &Path,
    start_sha: &str,
    end_sha: &str,
    gh: &OsStr,
    limit: Duration,
) -> CommitRangePrs {
    if !is_commit_sha(end_sha) {
        return CommitRangePrs::default();
    }
    let Ok(top) = termada_review::git::repo_root(dir) else {
        return CommitRangePrs::default();
    };
    let Some(remote) = termada_review::git::remote_url(&top) else {
        return CommitRangePrs::default();
    };
    let commits = turn_commit_range(&top, start_sha, end_sha);
    let deadline = Instant::now() + limit;
    let mut out = CommitRangePrs::default();
    for (idx, sha) in commits.iter().enumerate() {
        if Instant::now() >= deadline {
            break;
        }
        let Ok(urls) = commit_prs_at(&top, &remote, sha, gh, deadline, limit) else {
            continue;
        };
        for url in urls {
            if idx == 0 {
                if !out.tip.contains(&url) {
                    out.tip.push(url);
                }
            } else if !out.tip.contains(&url) && !out.extra.contains(&url) {
                out.extra.push(url);
            }
        }
    }
    out
}

fn commit_prs_at(
    top: &Path,
    remote: &str,
    sha: &str,
    gh: &OsStr,
    deadline: Instant,
    limit: Duration,
) -> Result<Vec<String>, String> {
    #[derive(Deserialize)]
    struct CommitPr {
        #[serde(default)]
        html_url: String,
    }
    let endpoint = match github_owner_repo(remote) {
        Some((owner, repo)) => format!("repos/{owner}/{repo}/commits/{sha}/pulls"),
        None => format!("repos/{{owner}}/{{repo}}/commits/{sha}/pulls"),
    };
    let raw = run(top, gh, &["api", &endpoint], deadline, limit)?;
    let items: Vec<CommitPr> = parse(&raw)?;
    let mut out = Vec::new();
    for item in items {
        if let Some(pr) = TrackedPr::from_url(&item.html_url, 0)
            && !out.contains(&pr.url)
        {
            out.push(pr.url);
        }
    }
    Ok(out)
}

fn is_commit_sha(sha: &str) -> bool {
    sha.len() >= 7 && sha.bytes().all(|b| b.is_ascii_hexdigit())
}

fn turn_commit_range(top: &Path, start_sha: &str, end_sha: &str) -> Vec<String> {
    if !is_commit_sha(end_sha) {
        return Vec::new();
    }
    if !is_commit_sha(start_sha) || start_sha == end_sha {
        return vec![end_sha.to_owned()];
    }
    let range = format!("{start_sha}..{end_sha}");
    let max = MAX_TURN_COMMITS.to_string();
    let Some(raw) = git_stdout(
        top,
        &["rev-list", "--first-parent", "--max-count", &max, &range],
    ) else {
        return vec![end_sha.to_owned()];
    };
    let mut commits: Vec<String> = raw
        .lines()
        .map(str::trim)
        .filter(|s| is_commit_sha(s))
        .map(ToOwned::to_owned)
        .collect();
    let tip_matches = commits
        .first()
        .is_some_and(|first| first.starts_with(end_sha) || end_sha.starts_with(first.as_str()));
    if !tip_matches {
        commits.insert(0, end_sha.to_owned());
    }
    commits
}

/// Extracts `(owner, repo)` from a GitHub HTTPS or SSH remote URL.
fn github_owner_repo(remote: &str) -> Option<(&str, &str)> {
    let trimmed = remote.trim().trim_end_matches('/');
    let path = trimmed
        .strip_prefix("https://github.com/")
        .or_else(|| trimmed.strip_prefix("http://github.com/"))
        .or_else(|| trimmed.strip_prefix("git@github.com:"))
        .or_else(|| trimmed.strip_prefix("ssh://git@github.com/"))?;
    let mut parts = path.split('/');
    let owner = parts.next()?;
    let raw_repo = parts.next()?;
    let repo = raw_repo.strip_suffix(".git").unwrap_or(raw_repo);
    if owner.is_empty() || repo.is_empty() {
        return None;
    }
    Some((owner, repo))
}

/// Discovers the pull request for the checked-out `HEAD` branch in `dir`,
/// skipping non-git folders, detached `HEAD`, default branches, and
/// repositories with no git remote.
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
    let raw = match view_branch_pr(&top, TRACK_FIELDS, gh, deadline, limit) {
        Ok(raw) => raw,
        Err(why) if why == NO_PULL_REQUEST => return Ok(None),
        Err(why) => return Err(why),
    };
    let view: View = parse(&raw)?;
    let pr = assemble(view, GraphqlRepo::default());
    Ok(Some(TrackedPr::from_pull_request(
        &pr,
        termada_proto::now_ms(),
    )))
}

pub(crate) fn current_branch(top: &Path) -> Option<String> {
    git_stdout(top, &["symbolic-ref", "--short", "-q", "HEAD"])
}

pub(super) fn is_default_branch(top: &Path, head: &str) -> bool {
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

/// Both `gh` calls for a branch checkout, or the problem in words.
fn read(top: &Path, gh: &OsStr, deadline: Instant, limit: Duration) -> Result<PullRequest, String> {
    let view = view_branch_pr(top, VIEW_FIELDS, gh, deadline, limit)?;
    let view: View = parse(&view)?;
    let gql = read_graphql(top, &view, gh, deadline, limit)?;
    Ok(assemble(view, gql))
}

/// Runs `gh pr view --json <fields>` for `top`'s checked-out branch, falling
/// back to `gh pr list --head <branch>` when `gh` finds no tracking PR and to
/// `origin`'s `--repo owner/repo` when a repository has multiple remotes
/// without `gh repo set-default`.
fn view_branch_pr(
    top: &Path,
    fields: &str,
    gh: &OsStr,
    deadline: Instant,
    limit: Duration,
) -> Result<String, String> {
    match run(top, gh, &["pr", "view", "--json", fields], deadline, limit) {
        Ok(raw) => Ok(raw),
        Err(why) if why == NO_PULL_REQUEST => {
            match fallback_branch_pr(top, None, gh, deadline, limit) {
                Some(num) => run(
                    top,
                    gh,
                    &["pr", "view", &num.to_string(), "--json", fields],
                    deadline,
                    limit,
                ),
                None => Err(why),
            }
        }
        Err(why) if is_no_default_repo(&why) => {
            let (Some(repo), Some(branch)) = (origin_github_repo(top), current_branch(top)) else {
                return Err(why);
            };
            match run(
                top,
                gh,
                &["pr", "view", &branch, "--repo", &repo, "--json", fields],
                deadline,
                limit,
            ) {
                Ok(raw) => Ok(raw),
                Err(no_pr) if no_pr == NO_PULL_REQUEST => {
                    match fallback_branch_pr(top, Some(&repo), gh, deadline, limit) {
                        Some(num) => run(
                            top,
                            gh,
                            &[
                                "pr",
                                "view",
                                &num.to_string(),
                                "--repo",
                                &repo,
                                "--json",
                                fields,
                            ],
                            deadline,
                            limit,
                        ),
                        None => Err(no_pr),
                    }
                }
                Err(other) => Err(other),
            }
        }
        Err(why) => Err(why),
    }
}

fn is_no_default_repo(why: &str) -> bool {
    why.contains("No default remote repository") || why.contains("gh repo set-default")
}

fn origin_github_repo(top: &Path) -> Option<String> {
    let remote = termada_review::git::remote_url(top)?;
    let (owner, repo) = github_owner_repo(&remote)?;
    Some(format!("{owner}/{repo}"))
}

/// Both `gh` calls for a specific pull request URL, or the problem in words.
fn read_url(
    dir: &Path,
    url: &str,
    gh: &OsStr,
    deadline: Instant,
    limit: Duration,
) -> Result<PullRequest, String> {
    let raw = run(
        dir,
        gh,
        &["pr", "view", url, "--json", VIEW_FIELDS],
        deadline,
        limit,
    )?;
    let view: View = parse(&raw)?;
    let gql = read_graphql(dir, &view, gh, deadline, limit)?;
    Ok(assemble(view, gql))
}

/// Fetches inline review threads (with resolved/outdated state), timeline
/// author types (`Bot` vs `User`), and repository merge settings for `view`.
fn read_graphql(
    dir: &Path,
    view: &View,
    gh: &OsStr,
    deadline: Instant,
    limit: Duration,
) -> Result<GraphqlRepo, String> {
    let (owner_flag, owner_arg, name_flag, name_arg) = match pr_owner_repo(&view.url) {
        Some((owner, repo)) => ("-f", format!("owner={owner}"), "-f", format!("name={repo}")),
        None => (
            "-F",
            "owner={owner}".to_owned(),
            "-F",
            "name={repo}".to_owned(),
        ),
    };
    let number_arg = format!("number={}", view.number);
    let query_arg = format!("query={REVIEW_THREADS_QUERY}");
    let threads_raw = run(
        dir,
        gh,
        &[
            "api",
            "graphql",
            owner_flag,
            &owner_arg,
            name_flag,
            &name_arg,
            "-F",
            &number_arg,
            "-f",
            &query_arg,
        ],
        deadline,
        limit,
    )?;
    Ok(parse::<GraphqlThreads>(&threads_raw)?
        .data
        .and_then(|d| d.repository)
        .unwrap_or_default())
}

/// Extracts `(owner, repo)` from a pull request URL like
/// `https://github.com/owner/repo/pull/12` (or an Enterprise host).
fn pr_owner_repo(url: &str) -> Option<(&str, &str)> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let mut parts = rest.split('/');
    let _host = parts.next()?;
    let owner = parts.next()?;
    let repo = parts.next()?;
    let kind = parts.next()?;
    if owner.is_empty() || repo.is_empty() || kind != "pull" {
        return None;
    }
    Some((owner, repo))
}

/// Fallback when `gh pr view` finds no tracking PR for the branch
/// (e.g. fork/upstream setups or unpushed tracking refs): looks up the newest
/// PR whose head branch matches `HEAD`.
fn fallback_branch_pr(
    top: &Path,
    repo: Option<&str>,
    gh: &OsStr,
    deadline: Instant,
    limit: Duration,
) -> Option<u64> {
    #[derive(Deserialize)]
    struct Item {
        number: u64,
    }
    let branch = current_branch(top)?;
    let mut args = vec![
        "pr", "list", "--head", &branch, "--state", "all", "--limit", "1", "--json", "number",
    ];
    if let Some(repo) = repo {
        args.push("--repo");
        args.push(repo);
    }
    let out = run(top, gh, &args, deadline, limit).ok()?;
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
    body: String,
    #[serde(default)]
    review_decision: Option<String>,
    #[serde(default)]
    author: Option<Author>,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
    #[serde(default)]
    merged_at: Option<String>,
    #[serde(default)]
    review_requests: Vec<ReviewRequest>,
    #[serde(default)]
    labels: Vec<Label>,
    #[serde(default)]
    additions: u32,
    #[serde(default)]
    deletions: u32,
    #[serde(default)]
    changed_files: u32,
    #[serde(default)]
    head_ref_oid: Option<String>,
    #[serde(default)]
    mergeable: Option<String>,
    #[serde(default)]
    merge_state_status: Option<String>,
    #[serde(default)]
    auto_merge_request: Option<AutoMergeRequest>,
    #[serde(default)]
    status_check_rollup: Vec<Rollup>,
    #[serde(default)]
    reviews: Vec<Review>,
    /// The conversation's comments, not on a line.
    #[serde(default)]
    comments: Vec<Talk>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AutoMergeRequest {
    #[serde(default)]
    merge_method: Option<String>,
}

#[derive(Deserialize)]
struct ReviewRequest {
    #[serde(default)]
    login: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    slug: Option<String>,
}

impl ReviewRequest {
    fn display_name(&self) -> Option<String> {
        self.login
            .as_deref()
            .or(self.name.as_deref())
            .or(self.slug.as_deref())
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    }
}

#[derive(Deserialize)]
struct Label {
    #[serde(default)]
    name: String,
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
    state: Option<String>,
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

/// GraphQL envelope for `reviewThreads` and timeline author types.
#[derive(Deserialize, Default)]
struct GraphqlThreads {
    #[serde(default)]
    data: Option<GraphqlData>,
}

#[derive(Deserialize, Default)]
struct GraphqlData {
    #[serde(default)]
    repository: Option<GraphqlRepo>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct GraphqlRepo {
    #[serde(default)]
    merge_commit_allowed: Option<bool>,
    #[serde(default)]
    squash_merge_allowed: Option<bool>,
    #[serde(default)]
    rebase_merge_allowed: Option<bool>,
    #[serde(default)]
    auto_merge_allowed: Option<bool>,
    #[serde(default)]
    pull_request: Option<GraphqlPr>,
}

#[derive(Deserialize, Default)]
struct GraphqlPr {
    #[serde(rename = "reviewThreads", default)]
    review_threads: ThreadConnection,
    #[serde(default)]
    comments: AuthorConnection,
    #[serde(default)]
    reviews: AuthorConnection,
}

#[derive(Deserialize, Default)]
struct AuthorConnection {
    #[serde(default)]
    nodes: Vec<Option<AuthorNode>>,
}

#[derive(Deserialize)]
struct AuthorNode {
    #[serde(default)]
    author: Option<TypedAuthor>,
}

#[derive(Deserialize)]
struct TypedAuthor {
    #[serde(rename = "__typename", default)]
    typename: String,
    #[serde(default)]
    login: String,
}

#[derive(Deserialize)]
struct ViewerPrsReply {
    #[serde(default)]
    data: Option<ViewerPrsData>,
}

#[derive(Deserialize)]
struct ViewerPrsData {
    #[serde(default)]
    viewer: Option<ViewerPrsViewer>,
}

#[derive(Deserialize, Default)]
struct ViewerPrsViewer {
    #[serde(default)]
    created: ViewerPrConnection,
    #[serde(default)]
    updated: ViewerPrConnection,
}

#[derive(Deserialize, Default)]
struct ViewerPrConnection {
    #[serde(default)]
    nodes: Vec<Option<ViewerPrNode>>,
}

#[derive(Deserialize)]
struct ViewerPrNode {
    number: u64,
    url: String,
    #[serde(rename = "createdAt", default)]
    created_at: Option<String>,
    #[serde(rename = "mergedAt", default)]
    merged_at: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ThreadConnection {
    #[serde(default)]
    page_info: PageInfo,
    #[serde(default)]
    nodes: Vec<Option<ReviewThread>>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    #[serde(default)]
    has_previous_page: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewThread {
    #[serde(default)]
    is_resolved: bool,
    #[serde(default)]
    is_outdated: bool,
    path: PathBuf,
    #[serde(default)]
    line: Option<u32>,
    #[serde(default)]
    original_line: Option<u32>,
    #[serde(default)]
    comments: ThreadComments,
}

#[derive(Deserialize, Default)]
struct ThreadComments {
    #[serde(default)]
    nodes: Vec<Option<ThreadComment>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadComment {
    #[serde(default)]
    author: Option<Author>,
    #[serde(default)]
    body: String,
    #[serde(default)]
    diff_hunk: String,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    url: Option<String>,
}

/// The reply's pull request from the two answers.
fn assemble(view: View, repo: GraphqlRepo) -> PullRequest {
    let mut allowed_merge_methods = Vec::new();
    if repo.squash_merge_allowed == Some(true) {
        allowed_merge_methods.push(PrMergeMethod::Squash);
    }
    if repo.merge_commit_allowed == Some(true) {
        allowed_merge_methods.push(PrMergeMethod::Merge);
    }
    if repo.rebase_merge_allowed == Some(true) {
        allowed_merge_methods.push(PrMergeMethod::Rebase);
    }
    let auto_merge_allowed = repo.auto_merge_allowed == Some(true);
    let gql = repo.pull_request.unwrap_or_default();
    let threads = gql.review_threads;
    let bot_logins: std::collections::HashSet<String> = gql
        .comments
        .nodes
        .into_iter()
        .chain(gql.reviews.nodes)
        .flatten()
        .filter_map(|node| node.author)
        .filter(|a| a.typename == "Bot" && !a.login.is_empty())
        .map(|a| a.login.to_ascii_lowercase())
        .collect();
    let is_bot_summary = |author: &str, body: &str| {
        bot_logins.contains(&author.to_ascii_lowercase()) || body.trim_start().starts_with("<!--")
    };
    let comments_capped = threads.page_info.has_previous_page || threads.nodes.len() >= INLINE_PAGE;
    let mut reviewers: Vec<String> = Vec::new();
    let mut push_reviewer = |name: String| {
        if !name.is_empty() && !reviewers.iter().any(|r| r.eq_ignore_ascii_case(&name)) {
            reviewers.push(name);
        }
    };
    for req in &view.review_requests {
        if let Some(name) = req.display_name() {
            push_reviewer(name);
        }
    }
    let author_login = view
        .author
        .as_ref()
        .map(|a| a.login.as_str())
        .filter(|s| !s.is_empty());
    for rev in &view.reviews {
        if let Some(a) = &rev.author
            && !a.login.is_empty()
            && Some(a.login.as_str()) != author_login
            && !bot_logins.contains(&a.login.to_ascii_lowercase())
        {
            push_reviewer(a.login.clone());
        }
    }
    let labels: Vec<String> = view
        .labels
        .into_iter()
        .map(|l| l.name)
        .filter(|n| !n.is_empty())
        .collect();
    let author = view.author.map(|a| a.login).filter(|s| !s.is_empty());
    let updated_ms = view.updated_at.as_deref().map(millis).filter(|&ms| ms > 0);
    let reviews = view
        .reviews
        .into_iter()
        .filter(|r| !r.body.trim().is_empty())
        .map(|r| {
            let author = login(r.author);
            let automated =
                r.state.as_deref() != Some("CHANGES_REQUESTED") && is_bot_summary(&author, &r.body);
            PrComment {
                author,
                body: r.body,
                path: None,
                line: None,
                hunk: Vec::new(),
                at_ms: r.submitted_at.as_deref().map_or(0, millis),
                url: None,
                resolved: false,
                outdated: false,
                automated,
            }
        });
    let inline = threads.nodes.into_iter().flatten().flat_map(|thread| {
        let path = thread.path;
        let line = thread.line.or(thread.original_line);
        let resolved = thread.is_resolved;
        let outdated = thread.is_outdated;
        thread
            .comments
            .nodes
            .into_iter()
            .flatten()
            .filter(|c| !c.body.trim().is_empty())
            .map(move |c| PrComment {
                author: login(c.author),
                hunk: last_lines(&c.diff_hunk),
                at_ms: millis(&c.created_at),
                body: c.body,
                path: Some(path.clone()),
                line,
                url: c.url.filter(|u| !u.is_empty()),
                resolved,
                outdated,
                automated: false,
            })
    });
    let talk = view
        .comments
        .into_iter()
        .filter(|c| !c.body.trim().is_empty())
        .map(|c| {
            let author = login(c.author);
            let automated = is_bot_summary(&author, &c.body);
            PrComment {
                author,
                body: c.body,
                path: None,
                line: None,
                hunk: Vec::new(),
                at_ms: c.created_at.as_deref().map_or(0, millis),
                url: c.url.filter(|u| !u.is_empty()),
                resolved: false,
                outdated: false,
                automated,
            }
        });
    let mut comments: Vec<PrComment> = reviews.chain(talk).chain(inline).collect();
    comments.sort_by_key(|c| c.at_ms);
    let head_oid = view.head_ref_oid.filter(|s| !s.is_empty());
    let mergeable = view.mergeable.filter(|s| !s.is_empty());
    let merge_state = view.merge_state_status.filter(|s| !s.is_empty());
    let auto_merge = view
        .auto_merge_request
        .and_then(|r| r.merge_method)
        .and_then(|m| PrMergeMethod::from_github(&m));
    PullRequest {
        number: view.number,
        title: view.title,
        url: view.url,
        state: view.state,
        draft: view.is_draft,
        base: view.base_ref_name,
        head: view.head_ref_name,
        review: view.review_decision.filter(|d| !d.is_empty()),
        checks: view
            .status_check_rollup
            .into_iter()
            .filter_map(check)
            .collect(),
        comments,
        comments_capped,
        body: view.body,
        author,
        updated_ms,
        reviewers,
        labels,
        additions: view.additions,
        deletions: view.deletions,
        changed_files: view.changed_files,
        head_oid,
        mergeable,
        merge_state,
        auto_merge,
        allowed_merge_methods,
        auto_merge_allowed,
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

/// GitHub can return cancelled jobs alongside their replacements. They
/// have no result and must not count towards either pass or failure totals.
fn check(entry: Rollup) -> Option<PrCheck> {
    let non_empty = |u: Option<String>| u.filter(|u| !u.is_empty());
    Some(match entry {
        Rollup::CheckRun {
            name,
            status,
            conclusion,
            details_url,
        } => {
            let state = match (status.as_deref(), conclusion.as_deref()) {
                (Some("COMPLETED"), Some("SUCCESS" | "NEUTRAL")) => PrCheckState::Passed,
                (Some("COMPLETED"), Some("CANCELLED")) => return None,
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
    })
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

    const EMPTY_THREADS: &str = r#"{"data":{"repository":{"pullRequest":{"reviewThreads":{"pageInfo":{"hasPreviousPage":false},"nodes":[]}}}}}"#;

    const COMMENTS: &str = r#"{"data":{"repository":{"pullRequest":{"reviewThreads":{"pageInfo":{"hasPreviousPage":false},"nodes":[
{"isResolved":false,"isOutdated":false,"path":"src/store.rs","line":12,"originalLine":12,
 "comments":{"nodes":[{"author":{"login":"rev"},"body":"Off by one here.",
 "diffHunk":"@@ -10,4 +10,4 @@\n a\n b\n-c\n+d","createdAt":"2026-10-19T10:05:00Z",
 "url":"https://example.com/pull/12#discussion_r1"}]}}]}}}}}"#;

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
    fn cancelled_runs_do_not_count_as_failures_or_passes() {
        let mut view: serde_json::Value = serde_json::from_str(VIEW).unwrap();
        view["statusCheckRollup"] = serde_json::json!([
            {"__typename":"CheckRun","name":"lint","status":"COMPLETED","conclusion":"CANCELLED"},
            {"__typename":"CheckRun","name":"lint","status":"COMPLETED","conclusion":"SUCCESS"},
            {"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"FAILURE"},
            {"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"CANCELLED"},
            {"__typename":"CheckRun","name":"build","status":"IN_PROGRESS"}
        ]);
        let pr = inspection(&view.to_string()).unwrap().pr;
        assert_eq!(
            (pr.checks_failed, pr.checks_passed, pr.checks_pending),
            (1, 1, 1)
        );
        assert_eq!(pr.checks.len(), 3);
        let failures: Vec<_> = pr
            .checks
            .iter()
            .filter(|c| c.state == PrCheckState::Failed)
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(failures, ["test"]);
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
        let pr = pr(s.run(&s.gh(&view, EMPTY_THREADS), LIMIT));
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
        let reply = pull_request(outside.path(), s.gh(VIEW, EMPTY_THREADS).as_os_str(), LIMIT);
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
        let one = r#"{"isResolved":false,"isOutdated":false,"path":"a.rs","line":1,"originalLine":1,
"comments":{"nodes":[{"author":{"login":"rev"},"body":"note","diffHunk":"@@ -1 +1 @@\n+x",
"createdAt":"2026-10-19T10:05:00Z","url":null}]}}"#;
        let wrap = |has_prev: bool, nodes: &str| {
            format!(
                r#"{{"data":{{"repository":{{"pullRequest":{{"reviewThreads":{{"pageInfo":{{"hasPreviousPage":{has_prev}}},"nodes":[{nodes}]}}}}}}}}}}"#
            )
        };
        let many = wrap(false, &vec![one; 100].join(","));
        let pr = pr(s.run(&s.gh(VIEW, &many), LIMIT));
        assert!(pr.comments_capped);
        assert_eq!(pr.comments.len(), 101);
        let few = pr_of(&s, &wrap(false, &vec![one; 99].join(",")));
        assert!(!few.comments_capped);
        let paged = pr_of(&s, &wrap(true, one));
        assert!(paged.comments_capped);
    }

    #[test]
    fn inline_review_threads_preserve_resolved_and_outdated_state() {
        let s = Setup::new();
        let threads = r#"{"data":{"repository":{"pullRequest":{"reviewThreads":{"pageInfo":{"hasPreviousPage":false},"nodes":[
{"isResolved":false,"isOutdated":false,"path":"src/a.rs","line":10,"originalLine":10,
 "comments":{"nodes":[{"author":{"login":"alice"},"body":"Open comment","diffHunk":"@@ -9 +9 @@\n+a","createdAt":"2026-10-19T10:02:00Z","url":"https://example.com/pull/12#r1"}]}},
{"isResolved":true,"isOutdated":false,"path":"src/b.rs","line":20,"originalLine":20,
 "comments":{"nodes":[{"author":{"login":"bob"},"body":"Resolved comment","diffHunk":"@@ -19 +19 @@\n+b","createdAt":"2026-10-19T10:03:00Z","url":"https://example.com/pull/12#r2"}]}},
{"isResolved":false,"isOutdated":true,"path":"src/c.rs","line":null,"originalLine":30,
 "comments":{"nodes":[{"author":{"login":"carol"},"body":"Outdated comment","diffHunk":"@@ -29 +29 @@\n+c","createdAt":"2026-10-19T10:04:00Z","url":"https://example.com/pull/12#r3"}]}}
]}}}}}"#;
        let pr = pr_of(&s, threads);
        let open = pr
            .comments
            .iter()
            .find(|c| c.body == "Open comment")
            .unwrap();
        assert!(open.is_open());
        assert!(!open.resolved && !open.outdated);
        let resolved = pr
            .comments
            .iter()
            .find(|c| c.body == "Resolved comment")
            .unwrap();
        assert!(!resolved.is_open());
        assert!(resolved.resolved && !resolved.outdated);
        let outdated = pr
            .comments
            .iter()
            .find(|c| c.body == "Outdated comment")
            .unwrap();
        assert!(!outdated.is_open());
        assert!(!outdated.resolved && outdated.outdated);
        assert_eq!(outdated.line, Some(30));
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
    fn branch_pr_lookup_falls_back_to_origin_repo_when_no_default_remote_is_set() {
        let s = Setup::new();
        let git = |args: &[&str]| {
            let ok = Command::new("git")
                .args(args)
                .current_dir(s.repo.path())
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .status()
                .unwrap()
                .success();
            assert!(ok, "git {args:?}");
        };
        git(&["remote", "add", "origin", "https://github.com/acme/app.git"]);
        git(&[
            "remote",
            "add",
            "archive",
            "https://github.com/acme/app-archive.git",
        ]);

        let view_file = s.bin.path().join("multi-remote-view.json");
        let threads_file = s.bin.path().join("multi-remote-threads.json");
        std::fs::write(&view_file, VIEW).unwrap();
        std::fs::write(&threads_file, EMPTY_THREADS).unwrap();
        let gh = s.script(&format!(
            r#"if [ "$1" = "api" ]; then
  cat "{}"
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "view" ]; then
  if [ "$3" = "work" ] && [ "$4" = "--repo" ] && [ "$5" = "acme/app" ]; then
    cat "{}"
    exit 0
  fi
  echo 'No default remote repository has been set. To learn more about the default repository, run: gh repo set-default --help' >&2
  exit 1
fi
exit 1"#,
            threads_file.display(),
            view_file.display()
        ));

        let found = discover_branch_pr(s.repo.path(), gh.as_os_str(), LIMIT)
            .unwrap()
            .expect("expected PR via origin --repo fallback");
        assert_eq!(found.number, 12);
        assert_eq!(found.head.as_deref(), Some("work"));

        let reply = pull_request(s.repo.path(), gh.as_os_str(), LIMIT);
        assert_eq!(reply.problem, None);
        assert_eq!(reply.pr.expect("expected review PR").number, 12);
    }

    #[test]
    fn discover_commit_prs_queries_github_commit_pulls_for_https_and_ssh_remotes() {
        assert_eq!(
            github_owner_repo("https://github.com/acme/app.git"),
            Some(("acme", "app"))
        );
        assert_eq!(
            github_owner_repo("git@github.com:acme/app.git"),
            Some(("acme", "app"))
        );
        let s = Setup::new();
        let ok = Command::new("git")
            .args(["remote", "add", "origin", "git@github.com:acme/app.git"])
            .current_dir(s.repo.path())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let gh = s.script(
            r#"if [ "$1" = "api" ] && [ "$2" = "repos/acme/app/commits/abcdef12/pulls" ]; then
  echo '[{"html_url":"https://github.com/acme/app/pull/42"}]'
fi"#,
        );
        let found = discover_commit_range_prs(s.repo.path(), "", "abcdef12", gh.as_os_str(), LIMIT);
        assert_eq!(found.tip, vec!["https://github.com/acme/app/pull/42"]);
        assert!(found.extra.is_empty());
    }

    #[test]
    fn discover_commit_range_prs_finds_intermediate_turn_commits_and_falls_back_when_start_missing()
    {
        let s = Setup::new();
        let git = |args: &[&str]| -> String {
            let out = Command::new("git")
                .args(args)
                .current_dir(s.repo.path())
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_AUTHOR_NAME", "Me")
                .env("GIT_AUTHOR_EMAIL", "me@example.com")
                .env("GIT_COMMITTER_NAME", "Me")
                .env("GIT_COMMITTER_EMAIL", "me@example.com")
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        git(&["remote", "add", "origin", "https://github.com/acme/app.git"]);
        git(&["commit", "--allow-empty", "-m", "base"]);
        let base = git(&["rev-parse", "HEAD"]);
        // Start of turn: a feature branch commit branched from `base`.
        git(&["checkout", "-q", "-b", "feat/second"]);
        git(&["commit", "--allow-empty", "-m", "branch tip"]);
        let start = git(&["rev-parse", "HEAD"]);
        // End of turn: back on main after squash-merging two PRs onto `base`.
        git(&["checkout", "-q", &base]);
        git(&["commit", "--allow-empty", "-m", "first PR (#16)"]);
        let first_pr_commit = git(&["rev-parse", "HEAD"]);
        git(&["commit", "--allow-empty", "-m", "second PR (#17)"]);
        let second_pr_commit = git(&["rev-parse", "HEAD"]);

        let gh = s.script(&format!(
            r#"if [ "$1" = "api" ] && [ "$2" = "repos/acme/app/commits/{second_pr_commit}/pulls" ]; then
  echo '[{{"html_url":"https://github.com/acme/app/pull/17"}}]'
elif [ "$1" = "api" ] && [ "$2" = "repos/acme/app/commits/{first_pr_commit}/pulls" ]; then
  echo '[{{"html_url":"https://github.com/acme/app/pull/16"}}]'
elif [ "$1" = "api" ] && [ "$2" = "repos/acme/app/commits/{base}/pulls" ]; then
  echo '[{{"html_url":"https://github.com/acme/app/pull/1"}}]'
else
  echo '[]'
fi"#
        ));

        let range = discover_commit_range_prs(
            s.repo.path(),
            &start,
            &second_pr_commit,
            gh.as_os_str(),
            LIMIT,
        );
        assert_eq!(range.tip, vec!["https://github.com/acme/app/pull/17"]);
        assert_eq!(range.extra, vec!["https://github.com/acme/app/pull/16"]);

        // Missing/garbage-collected start SHA still inspects the ending commit.
        let fallback = discover_commit_range_prs(
            s.repo.path(),
            "deadbeef",
            &second_pr_commit,
            gh.as_os_str(),
            LIMIT,
        );
        assert_eq!(fallback.tip, vec!["https://github.com/acme/app/pull/17"]);
        assert!(fallback.extra.is_empty());
    }

    #[test]
    fn bot_timeline_comments_mark_automated_while_bot_inline_threads_stay_open() {
        let s = Setup::new();
        let view = r#"{
            "number": 12,
            "title": "Fix check",
            "url": "https://github.com/acme/app/pull/12",
            "state": "OPEN",
            "isDraft": false,
            "baseRefName": "main",
            "headRefName": "fix/check",
            "reviewDecision": "",
            "statusCheckRollup": [],
            "reviews": [
                {"author": {"login": "review-bot"}, "state": "COMMENTED", "body": "Summary table", "submittedAt": "2026-01-01T00:00:01Z"},
                {"author": {"login": "teammate"}, "state": "CHANGES_REQUESTED", "body": "Split this helper", "submittedAt": "2026-01-01T00:00:02Z"}
            ],
            "comments": [
                {"author": {"login": "issue-bot"}, "body": "Linked ticket", "createdAt": "2026-01-01T00:00:00Z", "url": "https://github.com/acme/app/pull/12#c1"}
            ]
        }"#;
        let graphql = r#"{
            "data": {
                "repository": {
                    "pullRequest": {
                        "reviewThreads": {
                            "pageInfo": {"hasPreviousPage": false},
                            "nodes": [{
                                "isResolved": false,
                                "isOutdated": false,
                                "path": "src/check.rs",
                                "line": 26,
                                "originalLine": 26,
                                "comments": {"nodes": [{
                                    "author": {"login": "review-bot"},
                                    "body": "Guard empty input.",
                                    "diffHunk": "+check(x)",
                                    "createdAt": "2026-01-01T00:00:03Z",
                                    "url": "https://github.com/acme/app/pull/12#r1"
                                }]}
                            }]
                        },
                        "comments": {"nodes": [{"author": {"__typename": "Bot", "login": "issue-bot"}}]},
                        "reviews": {"nodes": [
                            {"author": {"__typename": "Bot", "login": "review-bot"}},
                            {"author": {"__typename": "User", "login": "teammate"}}
                        ]}
                    }
                }
            }
        }"#;
        let pr = pr(s.run(&s.gh(view, graphql), LIMIT));
        let open: Vec<&str> = pr
            .comments
            .iter()
            .filter(|c| c.is_open())
            .map(|c| c.body.as_str())
            .collect();
        assert_eq!(open, vec!["Split this helper", "Guard empty input."]);
        let automated: Vec<&str> = pr
            .comments
            .iter()
            .filter(|c| c.automated)
            .map(|c| c.body.as_str())
            .collect();
        assert_eq!(automated, vec!["Linked ticket", "Summary table"]);
    }

    #[test]
    fn parse_viewer_prs_merges_created_and_updated_without_duplicates() {
        let raw = r#"{
            "data": {
                "viewer": {
                    "created": {
                        "nodes": [
                            {
                                "number": 156,
                                "url": "https://github.com/acme/services/pull/156",
                                "createdAt": "2026-01-01T00:00:00Z",
                                "mergedAt": null,
                                "repository": {"nameWithOwner": "acme/services"}
                            }
                        ]
                    },
                    "updated": {
                        "nodes": [
                            {
                                "number": 156,
                                "url": "https://github.com/acme/services/pull/156",
                                "createdAt": "2026-01-01T00:00:00Z",
                                "mergedAt": null,
                                "repository": {"nameWithOwner": "acme/services"}
                            },
                            {
                                "number": 161,
                                "url": "https://github.com/acme/services/pull/161",
                                "createdAt": "2025-12-30T00:00:00Z",
                                "mergedAt": "2026-01-01T00:05:00Z",
                                "repository": {"nameWithOwner": "acme/services"}
                            }
                        ]
                    }
                }
            }
        }"#;
        let prs = parse_viewer_prs(raw).unwrap();
        assert_eq!(prs.len(), 2);
        assert_eq!(prs[0].number, 156);
        assert!(prs[0].created_ms.is_some());
        assert_eq!(prs[0].merged_ms, None);
        assert_eq!(prs[1].number, 161);
        assert!(prs[1].merged_ms.is_some());
    }

    #[test]
    fn pr_preview_metadata_fields_parse_from_view() {
        let s = Setup::new();
        let view = r###"{
            "number": 42,
            "title": "Add PR preview",
            "url": "https://github.com/acme/app/pull/42",
            "state": "OPEN",
            "isDraft": false,
            "baseRefName": "main",
            "headRefName": "feat/preview",
            "body": "## Summary\n\nPreview PRs inline.",
            "author": {"login": "alice"},
            "updatedAt": "2026-01-02T03:04:05Z",
            "reviewRequests": [
                {"login": "bob"},
                {"name": "core-team"}
            ],
            "labels": [
                {"name": "ui"},
                {"name": "enhancement"}
            ],
            "additions": 120,
            "deletions": 14,
            "changedFiles": 5,
            "headRefOid": "abc123def456",
            "mergeable": "MERGEABLE",
            "mergeStateStatus": "CLEAN",
            "autoMergeRequest": {"mergeMethod": "SQUASH"},
            "reviewDecision": "APPROVED",
            "statusCheckRollup": [],
            "reviews": [
                {"author": {"login": "carol"}, "state": "APPROVED", "body": "", "submittedAt": "2026-01-02T02:00:00Z"}
            ],
            "comments": []
        }"###;
        let graphql = r#"{"data":{"repository":{"mergeCommitAllowed":false,"squashMergeAllowed":true,"rebaseMergeAllowed":true,"autoMergeAllowed":true,"pullRequest":{"reviewThreads":{"pageInfo":{"hasPreviousPage":false},"nodes":[]},"comments":{"nodes":[]},"reviews":{"nodes":[]}}}}}"#;
        let pr = pr(s.run(&s.gh(view, graphql), LIMIT));
        assert_eq!(pr.body, "## Summary\n\nPreview PRs inline.");
        assert_eq!(pr.author.as_deref(), Some("alice"));
        assert!(pr.updated_ms.is_some());
        assert_eq!(pr.reviewers, vec!["bob", "core-team", "carol"]);
        assert_eq!(pr.labels, vec!["ui", "enhancement"]);
        assert_eq!(pr.additions, 120);
        assert_eq!(pr.deletions, 14);
        assert_eq!(pr.changed_files, 5);
        assert_eq!(pr.head_oid.as_deref(), Some("abc123def456"));
        assert_eq!(pr.mergeable.as_deref(), Some("MERGEABLE"));
        assert_eq!(pr.merge_state.as_deref(), Some("CLEAN"));
        assert_eq!(pr.auto_merge, Some(PrMergeMethod::Squash));
        assert_eq!(
            pr.allowed_merge_methods,
            vec![PrMergeMethod::Squash, PrMergeMethod::Rebase]
        );
        assert!(pr.auto_merge_allowed);
    }

    #[test]
    fn merge_and_lifecycle_actions_invoke_gh_with_expected_flags() {
        let s = Setup::new();
        let script = s.bin.path().join("fake-gh");
        let log = s.bin.path().join("args.txt");
        std::fs::write(
            &script,
            format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{}\"\n", log.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perm = std::fs::metadata(&script).unwrap().permissions();
            perm.set_mode(0o755);
            std::fs::set_permissions(&script, perm).unwrap();
        }
        let notice = merge_pull_request(
            s.repo.path(),
            "https://github.com/acme/app/pull/42",
            PrMergeMethod::Squash,
            false,
            Some("deadbeef"),
            script.as_os_str(),
            LIMIT,
        )
        .unwrap();
        assert_eq!(notice, "squash-merged pull request #42");
        let recorded = std::fs::read_to_string(&log).unwrap();
        let args: Vec<&str> = recorded.lines().collect();
        assert_eq!(
            args,
            vec![
                "pr",
                "merge",
                "https://github.com/acme/app/pull/42",
                "--squash",
                "--match-head-commit",
                "deadbeef",
            ]
        );

        let notice = merge_pull_request(
            s.repo.path(),
            "https://github.com/acme/app/pull/42",
            PrMergeMethod::Rebase,
            true,
            Some("deadbeef"),
            script.as_os_str(),
            LIMIT,
        )
        .unwrap();
        assert_eq!(notice, "enabled auto-merge (rebase) on pull request #42");
        let recorded = std::fs::read_to_string(&log).unwrap();
        let args: Vec<&str> = recorded.lines().collect();
        assert_eq!(
            args,
            vec![
                "pr",
                "merge",
                "https://github.com/acme/app/pull/42",
                "--rebase",
                "--auto",
                "--match-head-commit",
                "deadbeef",
            ]
        );

        let url = "https://github.com/acme/app/pull/42";
        for (action, want_notice, want_args) in [
            (
                PrLifecycleAction::Ready,
                "marked pull request #42 ready for review",
                vec!["pr", "ready", url],
            ),
            (
                PrLifecycleAction::ConvertToDraft,
                "converted pull request #42 to draft",
                vec!["pr", "ready", "--undo", url],
            ),
            (
                PrLifecycleAction::UpdateBranch,
                "updated branch on pull request #42",
                vec!["pr", "update-branch", url],
            ),
            (
                PrLifecycleAction::DisableAutoMerge,
                "disabled auto-merge on pull request #42",
                vec!["pr", "merge", url, "--disable-auto"],
            ),
            (
                PrLifecycleAction::Close,
                "closed pull request #42",
                vec!["pr", "close", url],
            ),
            (
                PrLifecycleAction::Reopen,
                "reopened pull request #42",
                vec!["pr", "reopen", url],
            ),
        ] {
            let notice =
                run_pr_action(s.repo.path(), url, action, script.as_os_str(), LIMIT).unwrap();
            assert_eq!(notice, want_notice);
            let recorded = std::fs::read_to_string(&log).unwrap();
            assert_eq!(recorded.lines().collect::<Vec<_>>(), want_args);
        }
    }

    #[test]
    fn pull_request_diff_parses_unified_diff_output() {
        let s = Setup::new();
        let script = s.bin.path().join("fake-gh-diff");
        std::fs::write(
            &script,
            "#!/bin/sh\ncat <<'EOF'\ndiff --git a/src/lib.rs b/src/lib.rs\nindex 1111111..2222222 100644\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,3 @@\n pub fn limit() -> usize {\n-    100\n+    250\n }\nEOF\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perm = std::fs::metadata(&script).unwrap().permissions();
            perm.set_mode(0o755);
            std::fs::set_permissions(&script, perm).unwrap();
        }
        let reply = pull_request_diff(
            s.repo.path(),
            "https://github.com/acme/app/pull/42",
            script.as_os_str(),
            LIMIT,
        );
        assert!(reply.problem.is_none(), "{:?}", reply.problem);
        assert_eq!(reply.view.files.len(), 1);
        assert_eq!(reply.view.files[0].path, PathBuf::from("src/lib.rs"));
        assert_eq!(reply.view.files[0].added, 1);
        assert_eq!(reply.view.files[0].removed, 1);
        assert!(!reply.truncated);
    }

    #[test]
    fn pr_gh_helpers_reject_non_pr_or_flag_like_urls() {
        let s = Setup::new();
        let fake = s.bin.path().join("never-run");
        for bad in ["--help", "-R", "not-a-url", "https://example.com/foo/bar"] {
            let diff = pull_request_diff(s.repo.path(), bad, fake.as_os_str(), LIMIT);
            assert!(diff.problem.is_some(), "expected error for {bad}");
            assert!(
                merge_pull_request(
                    s.repo.path(),
                    bad,
                    PrMergeMethod::Squash,
                    false,
                    None,
                    fake.as_os_str(),
                    LIMIT,
                )
                .is_err()
            );
            assert!(
                run_pr_action(
                    s.repo.path(),
                    bad,
                    PrLifecycleAction::Close,
                    fake.as_os_str(),
                    LIMIT,
                )
                .is_err()
            );
        }
    }

    #[test]
    fn truncate_diff_cuts_cleanly_at_file_boundary() {
        let a = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-old\n+new\n";
        let b = "diff --git a/b.rs b/b.rs\n--- a/b.rs\n+++ b/b.rs\n@@ -1 +1 @@\n-x\n+y\n";
        let combined = format!("{a}{b}");
        let (cut, truncated) = truncate_diff_at_file_boundary(&combined, a.len() + 10);
        assert!(truncated);
        assert_eq!(std::str::from_utf8(cut).unwrap(), a);
    }
}
