//! The review panel's PR tab: the branch's pull request as the user's own
//! `gh` reads it, with its checks and review comments.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// The answer to `Query::PullRequest`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestReply {
    /// The repository's top folder, when the pane is in one.
    pub top: Option<PathBuf>,
    /// The branch's pull request, when there is one.
    pub pr: Option<PullRequest>,
    /// Why there is no pull request to show, in words for the reader.
    pub problem: Option<String>,
    /// What kind of reason `problem` is, when it is one the reader can act
    /// on.
    #[serde(default)]
    pub missing: Option<PrMissing>,
}

/// A reason there is no pull request that the reader can act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrMissing {
    /// The branch has none yet.
    NoPullRequest,
    /// `gh` is installed but not signed in.
    SignedOut,
    /// `gh` is not installed.
    NoGh,
}

/// How a pull request is merged on GitHub.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrMergeMethod {
    /// Squash and merge all commits into one.
    Squash,
    /// Create a merge commit.
    Merge,
    /// Rebase and merge commits onto the base branch.
    Rebase,
}

impl PrMergeMethod {
    /// All merge methods in default display order.
    pub const ALL: [Self; 3] = [Self::Squash, Self::Merge, Self::Rebase];

    /// Display label for menus and prompts.
    pub fn label(self) -> &'static str {
        match self {
            Self::Squash => "Squash and merge",
            Self::Merge => "Merge commit",
            Self::Rebase => "Rebase and merge",
        }
    }

    /// Short lowercase name for status notices.
    pub fn short(self) -> &'static str {
        match self {
            Self::Squash => "squash",
            Self::Merge => "merge",
            Self::Rebase => "rebase",
        }
    }

    /// Parses a GitHub GraphQL/CLI `MergeMethod` string (`SQUASH`, `MERGE`, `REBASE`).
    pub fn from_github(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "SQUASH" => Some(Self::Squash),
            "MERGE" => Some(Self::Merge),
            "REBASE" => Some(Self::Rebase),
            _ => None,
        }
    }
}

/// A non-merge pull request lifecycle action executed via `gh` on the pane's machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrLifecycleAction {
    /// Mark a draft pull request ready for review (`gh pr ready`).
    Ready,
    /// Convert an open pull request back to draft (`gh pr ready --undo`).
    ConvertToDraft,
    /// Update the pull request branch from its base (`gh pr update-branch`).
    UpdateBranch,
    /// Disable GitHub auto-merge (`gh pr merge --disable-auto`).
    DisableAutoMerge,
    /// Close the pull request without merging (`gh pr close`).
    Close,
    /// Reopen a closed pull request (`gh pr reopen`).
    Reopen,
}

impl PrLifecycleAction {
    /// Short menu label for this action.
    pub fn label(self) -> &'static str {
        match self {
            Self::Ready => "Ready for review",
            Self::ConvertToDraft => "Convert to draft",
            Self::UpdateBranch => "Update branch",
            Self::DisableAutoMerge => "Disable auto-merge",
            Self::Close => "Close pull request",
            Self::Reopen => "Reopen pull request",
        }
    }
}

/// A pull request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    /// Its number.
    pub number: u64,
    /// Its title.
    pub title: String,
    /// Its page.
    pub url: String,
    /// `OPEN`, `CLOSED`, or `MERGED`.
    pub state: String,
    /// True for a draft.
    pub draft: bool,
    /// The branch it merges into.
    pub base: String,
    /// The branch it merges from.
    pub head: String,
    /// The review decision, such as `APPROVED` or `CHANGES_REQUESTED`.
    pub review: Option<String>,
    /// Its checks, as the host lists them.
    pub checks: Vec<PrCheck>,
    /// Review bodies and inline comments, oldest first.
    pub comments: Vec<PrComment>,
    /// True when only the newest inline comments were kept.
    pub comments_capped: bool,
    /// Its Markdown description body; empty when absent.
    #[serde(default)]
    pub body: String,
    /// GitHub login of the pull request's author, when reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// When the pull request was last updated (Unix milliseconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_ms: Option<i64>,
    /// Requested and participating reviewers (GitHub logins or team names).
    #[serde(default)]
    pub reviewers: Vec<String>,
    /// Label names on the pull request.
    #[serde(default)]
    pub labels: Vec<String>,
    /// Lines added across the pull request.
    #[serde(default)]
    pub additions: u32,
    /// Lines removed across the pull request.
    #[serde(default)]
    pub deletions: u32,
    /// Files changed by the pull request.
    #[serde(default)]
    pub changed_files: u32,
    /// Head commit SHA (`headRefOid`) when fetched, used to guard merges
    /// against late pushes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_oid: Option<String>,
    /// GitHub mergeability (`MERGEABLE`, `CONFLICTING`, `UNKNOWN`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mergeable: Option<String>,
    /// GitHub merge state (`CLEAN`, `BLOCKED`, `BEHIND`, `DIRTY`, `DRAFT`,
    /// `UNSTABLE`, `HAS_HOOKS`, `UNKNOWN`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_state: Option<String>,
    /// Armed auto-merge method, when GitHub auto-merge is enabled on this PR.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_merge: Option<PrMergeMethod>,
    /// Merge methods permitted by the repository; empty when unknown.
    #[serde(default)]
    pub allowed_merge_methods: Vec<PrMergeMethod>,
    /// True when the repository permits GitHub auto-merge.
    #[serde(default)]
    pub auto_merge_allowed: bool,
}

/// One check on a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrCheck {
    /// Its name.
    pub name: String,
    /// How it stands.
    pub state: PrCheckState,
    /// Its details page.
    pub url: Option<String>,
}

/// How a check stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrCheckState {
    /// It passed.
    Passed,
    /// It failed.
    Failed,
    /// It has not finished.
    Pending,
    /// It was skipped.
    Skipped,
}

/// A review body, conversation comment, or inline review comment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrComment {
    /// Who wrote it.
    pub author: String,
    /// What it says.
    pub body: String,
    /// The file it is on; `None` for a review body or conversation comment.
    pub path: Option<PathBuf>,
    /// The line it is on, in the file's new version.
    pub line: Option<u32>,
    /// The last lines of the diff it is on.
    pub hunk: Vec<String>,
    /// When it was written (Unix milliseconds).
    pub at_ms: i64,
    /// Its page.
    pub url: Option<String>,
    /// True when the review thread has been marked resolved on GitHub.
    #[serde(default)]
    pub resolved: bool,
    /// True when the inline comment's diff hunk is outdated on GitHub.
    #[serde(default)]
    pub outdated: bool,
    /// True for automated bot timeline notices or summary comments (e.g.
    /// linkbacks, walkthroughs) that are not inline review threads or
    /// change-request reviews.
    #[serde(default)]
    pub automated: bool,
}

impl PrComment {
    /// True while the comment is actionable and open (neither resolved,
    /// outdated, nor an automated bot summary).
    pub fn is_open(&self) -> bool {
        !self.resolved && !self.outdated && !self.automated
    }
}

/// A pull request tracked on a session, persisted across restarts so every PR
/// an agent creates or touches stays visible with its live state regardless of
/// branch switches, worktrees, or multiple PRs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackedPr {
    /// Canonical URL, e.g. `https://github.com/owner/repo/pull/123`.
    pub url: String,
    /// Repository slug (`owner/repo`), when parsed from the URL.
    #[serde(default)]
    pub repo: String,
    /// Pull request number.
    pub number: u64,
    /// Title, once fetched or reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// `OPEN`, `CLOSED`, or `MERGED`; `None` before the first live refresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// True when the PR is a draft.
    #[serde(default)]
    pub draft: bool,
    /// Review decision, such as `APPROVED` or `CHANGES_REQUESTED`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<String>,
    /// Number of passing checks.
    #[serde(default)]
    pub checks_passed: u16,
    /// Number of failing checks.
    #[serde(default)]
    pub checks_failed: u16,
    /// Number of pending/running checks.
    #[serde(default)]
    pub checks_pending: u16,
    /// Individual CI checks reported by GitHub, when available.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<PrCheck>,
    /// Head branch name, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// Last activity reported by GitHub, independent of local refresh time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_ms: Option<i64>,
    /// When this record was last updated (Unix milliseconds).
    #[serde(default)]
    pub updated_ms: i64,
}

impl TrackedPr {
    /// Parses one canonical GitHub PR URL (`https://github.com/<owner>/<repo>/pull/<n>`),
    /// stripping trailing subpaths (`/files`, `/commits`, query strings, fragments).
    pub fn from_url(raw: &str, now_ms: i64) -> Option<Self> {
        let trimmed = raw
            .trim()
            .trim_matches(|c: char| matches!(c, '<' | '>' | '"' | '\'' | '(' | ')' | '[' | ']'));
        let rest = trimmed
            .strip_prefix("https://github.com/")
            .or_else(|| trimmed.strip_prefix("http://github.com/"))?;
        let mut parts = rest.split('/');
        let owner = parts.next()?;
        let repo = parts.next()?;
        let kind = parts.next()?;
        let num_raw = parts.next()?;
        if owner.is_empty() || repo.is_empty() || kind != "pull" {
            return None;
        }
        let valid_slug = |s: &str| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        };
        if !valid_slug(owner) || !valid_slug(repo) {
            return None;
        }
        let digits: String = num_raw.chars().take_while(|c| c.is_ascii_digit()).collect();
        let number: u64 = digits.parse().ok()?;
        if number == 0 {
            return None;
        }
        let slug = format!("{owner}/{repo}");
        Some(Self {
            url: format!("https://github.com/{slug}/pull/{number}"),
            repo: slug,
            number,
            title: None,
            state: None,
            draft: false,
            review: None,
            checks_passed: 0,
            checks_failed: 0,
            checks_pending: 0,
            checks: Vec::new(),
            head: None,
            activity_ms: None,
            updated_ms: now_ms,
        })
    }

    /// Converts a live [`PullRequest`] into a [`TrackedPr`].
    pub fn from_pull_request(pr: &PullRequest, now_ms: i64) -> Self {
        let mut passed = 0u16;
        let mut failed = 0u16;
        let mut pending = 0u16;
        for c in &pr.checks {
            match c.state {
                PrCheckState::Passed => passed = passed.saturating_add(1),
                PrCheckState::Failed => failed = failed.saturating_add(1),
                PrCheckState::Pending => pending = pending.saturating_add(1),
                PrCheckState::Skipped => {}
            }
        }
        let parsed = Self::from_url(&pr.url, now_ms);
        let (url, repo) = match parsed {
            Some(p) => (p.url, p.repo),
            None => (pr.url.clone(), String::new()),
        };
        Self {
            url,
            repo,
            number: pr.number,
            title: Some(pr.title.clone()),
            state: Some(pr.state.clone()),
            draft: pr.draft,
            review: pr.review.clone(),
            checks_passed: passed,
            checks_failed: failed,
            checks_pending: pending,
            checks: pr.checks.clone(),
            head: Some(pr.head.clone()),
            activity_ms: pr.updated_ms,
            updated_ms: now_ms,
        }
    }

    /// Merges fresher fields from `newer` into `self` without clobbering
    /// already-fetched metadata when `newer` is a bare URL report.
    pub fn merge_from(&mut self, newer: &Self) {
        if !newer.repo.is_empty() {
            self.repo.clone_from(&newer.repo);
        }
        if newer.number != 0 {
            self.number = newer.number;
        }
        if newer.title.is_some() {
            self.title.clone_from(&newer.title);
        }
        if newer.state.is_some() {
            self.state.clone_from(&newer.state);
            self.draft = newer.draft;
            self.review.clone_from(&newer.review);
            self.checks_passed = newer.checks_passed;
            self.checks_failed = newer.checks_failed;
            self.checks_pending = newer.checks_pending;
            self.checks.clone_from(&newer.checks);
        }
        if newer.head.is_some() {
            self.head.clone_from(&newer.head);
        }
        if newer.activity_ms.is_some() {
            self.activity_ms = newer.activity_ms;
        }
        if newer.updated_ms > self.updated_ms {
            self.updated_ms = newer.updated_ms;
        }
    }
}

/// Extracts every distinct GitHub pull request URL in `text`, in order of first
/// appearance.
pub fn parse_github_pr_urls(text: &str, now_ms: i64) -> Vec<TrackedPr> {
    let mut out: Vec<TrackedPr> = Vec::new();
    let mut rest = text;
    while let Some(idx) = rest.find("github.com/") {
        let prefix_len = if rest[..idx].ends_with("https://") {
            "https://".len()
        } else if rest[..idx].ends_with("http://") {
            "http://".len()
        } else {
            rest = &rest[idx + "github.com/".len()..];
            continue;
        };
        let start = idx - prefix_len;
        let candidate = &rest[start..];
        let end = candidate
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | ']' | ',' | ';')
            })
            .unwrap_or(candidate.len());
        if let Some(pr) = TrackedPr::from_url(&candidate[..end], now_ms)
            && !out.iter().any(|known| known.url == pr.url)
        {
            out.push(pr);
        }
        rest = &candidate[end.max(1)..];
    }
    out
}

/// Extracts distinct pull request numbers referenced as `#N` or `PR N` in
/// `text`, in order of first appearance (ignoring `#` fragments inside URLs).
pub fn parse_pr_numbers(text: &str) -> Vec<u64> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let start = if bytes[i] == b'#' && !in_url(text, i) {
            Some(i + 1)
        } else if bytes.len().saturating_sub(i) >= 3
            && bytes[i..i + 2].eq_ignore_ascii_case(b"pr")
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
            && bytes[i + 2].is_ascii_whitespace()
        {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            Some(j)
        } else {
            None
        };
        let Some(s) = start else {
            i += 1;
            continue;
        };
        let mut end = s;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        let len = end - s;
        if (1..=7).contains(&len)
            && (end == bytes.len() || !bytes[end].is_ascii_alphanumeric())
            && let Ok(n) = text[s..end].parse::<u64>()
            && n > 0
            && !out.contains(&n)
        {
            out.push(n);
        }
        i = end.max(i + 1);
    }
    out
}

fn in_url(text: &str, hash_idx: usize) -> bool {
    let before = &text[..hash_idx];
    let token_start = before
        .rfind(|c: char| c.is_whitespace() || matches!(c, '(' | '[' | '"' | '\'' | '<' | '`'))
        .map_or(0, |p| p + 1);
    before[token_start..].contains("://")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_github_pr_urls_extracts_canonical_distinct_prs() {
        let text = "Created PR https://github.com/termada/termada/pull/42/files and \
                    also saw (https://github.com/termada/termada/pull/42#discussion) and \
                    https://github.com/acme/web-app/pull/7?w=1.";
        let prs = parse_github_pr_urls(text, 100);
        assert_eq!(prs.len(), 2);
        assert_eq!(prs[0].url, "https://github.com/termada/termada/pull/42");
        assert_eq!(prs[0].repo, "termada/termada");
        assert_eq!(prs[0].number, 42);
        assert_eq!(prs[1].url, "https://github.com/acme/web-app/pull/7");
        assert_eq!(prs[1].number, 7);
    }

    #[test]
    fn merge_from_preserves_fetched_state_when_bare_url_arrives_again() {
        let mut tracked = TrackedPr::from_url("https://github.com/a/b/pull/3", 10).unwrap();
        let mut live = tracked.clone();
        live.title = Some("Fix auth".into());
        live.state = Some("OPEN".into());
        live.checks_passed = 4;
        live.updated_ms = 20;
        tracked.merge_from(&live);
        let bare = TrackedPr::from_url("https://github.com/a/b/pull/3", 30).unwrap();
        tracked.merge_from(&bare);
        assert_eq!(tracked.title.as_deref(), Some("Fix auth"));
        assert_eq!(tracked.state.as_deref(), Some("OPEN"));
        assert_eq!(tracked.checks_passed, 4);
    }

    #[test]
    fn parse_pr_numbers_extracts_hash_and_pr_numbers_without_url_fragments() {
        assert_eq!(
            parse_pr_numbers(
                "Built web-services PR #156, PR 157, acme/portal#42, and merged (#159, #161)."
            ),
            vec![156, 157, 42, 159, 161]
        );
        assert!(
            parse_pr_numbers("See https://github.com/acme/app/pull/42#1234 and APR 2026.")
                .is_empty()
        );
    }
}
