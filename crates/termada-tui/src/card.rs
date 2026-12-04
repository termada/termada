//! The chat card: what a chat's branch, pull request and commands say, as
//! a button at the top right and a card under it, and the next git step.
//! Pure: drawing and the keys read these.

use std::collections::HashMap;

use termada_proto::{
    BranchReply, BranchStatus, PrCheckState, PrMissing, ProcessesReply, PullRequest,
    PullRequestReply,
};

/// One answer the card keeps: the last reply and when it was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched<T> {
    /// The daemon's last answer.
    pub reply: Option<T>,
    /// True while a question is out.
    pub loading: bool,
    /// When it last asked (Unix milliseconds).
    pub asked_ms: i64,
}

impl<T> Default for Fetched<T> {
    fn default() -> Self {
        Self {
            reply: None,
            loading: false,
            asked_ms: 0,
        }
    }
}

impl<T> Fetched<T> {
    /// True when nothing is out and the last ask is `every` old.
    pub fn due(&self, now_ms: i64, every: i64) -> bool {
        !self.loading && now_ms - self.asked_ms >= every
    }
}

/// What the card knows about one chat.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatFacts {
    /// Where its branch stands.
    pub branch: Fetched<BranchReply>,
    /// Its branch's pull request.
    pub pull_request: Fetched<PullRequestReply>,
    /// Full pull-request details fetched by URL for open tracked PRs outside
    /// the pane's current checkout (e.g. worktrees or sibling repos).
    pub tracked_prs: HashMap<String, Fetched<PullRequestReply>>,
    /// The commands running in it.
    pub processes: Fetched<ProcessesReply>,
}

impl ChatFacts {
    /// Where the branch stands, when the chat is in a repository.
    pub fn status(&self) -> Option<&BranchStatus> {
        self.branch.reply.as_ref()?.status.as_ref()
    }

    /// The branch's pull request, when it has one.
    pub fn pr(&self) -> Option<&PullRequest> {
        self.pull_request.reply.as_ref()?.pr.as_ref()
    }

    /// Full pull request details for one tracked PR URL, when loaded.
    pub fn tracked_pr(&self, url: &str) -> Option<&PullRequest> {
        self.tracked_prs.get(url)?.reply.as_ref()?.pr.as_ref()
    }

    /// False when `gh` cannot open a pull request: it is signed out or
    /// missing.
    pub fn gh_ready(&self) -> bool {
        let missing = self.pull_request.reply.as_ref().and_then(|r| r.missing);
        !matches!(missing, Some(PrMissing::SignedOut | PrMissing::NoGh))
    }

    /// True when the branch has an open pull request.
    pub fn pr_open(&self) -> bool {
        self.pr().is_some_and(|pr| pr.state == "OPEN")
    }
}

/// Something the git button does, in the user's own git and `gh`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitAction {
    /// Commit; everything when nothing is staged.
    Commit,
    /// Commit, then push.
    CommitPush,
    /// Commit, push, and open a pull request.
    CommitPushPr,
    /// Push.
    Push,
    /// Push and open a pull request.
    PushPr,
    /// Open a pull request.
    CreatePr,
    /// Pull, fast-forward only.
    Pull,
    /// Make a private GitHub repository for it and push.
    Publish,
}

impl GitAction {
    /// The button's words.
    pub fn label(self) -> &'static str {
        match self {
            Self::Commit => "Commit",
            Self::CommitPush => "Commit & push",
            Self::CommitPushPr => "Commit, push & create PR",
            Self::Push => "Push",
            Self::PushPr => "Push & create PR",
            Self::CreatePr => "Create PR",
            Self::Pull => "Pull",
            Self::Publish => "Publish repository",
        }
    }

    /// True when it starts by committing, so it asks for a message.
    pub fn commits(self) -> bool {
        matches!(self, Self::Commit | Self::CommitPush | Self::CommitPushPr)
    }
}

/// What the git button offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// A step to run.
    Run(GitAction),
    /// Nothing to do, and why.
    Idle(&'static str),
    /// Nothing the button can do: the user must, and what.
    Stuck(&'static str),
}

/// The next step for a branch standing at `s`, with or without an open
/// pull request, and with or without a `gh` that can open one: commit
/// what is changed, push what is committed, open a pull request for what
/// is pushed, pull what the remote has.
pub fn next_step(s: &BranchStatus, pr_open: bool, gh: bool) -> Step {
    use GitAction as A;
    if s.branch.is_none() {
        return Step::Stuck("No branch checked out");
    }
    let shared = pr_open || s.on_base || !gh;
    if s.changed > 0 {
        return Step::Run(if s.behind > 0 || (s.upstream.is_none() && !s.has_remote) {
            A::Commit
        } else if shared {
            A::CommitPush
        } else {
            A::CommitPushPr
        });
    }
    if s.upstream.is_none() {
        return if !s.has_remote {
            Step::Run(A::Publish)
        } else if s.past_base == 0 {
            Step::Idle("Nothing to push")
        } else if shared {
            Step::Run(A::Push)
        } else {
            Step::Run(A::PushPr)
        };
    }
    match (s.ahead > 0, s.behind > 0) {
        (true, true) => Step::Stuck("Diverged: rebase or merge first"),
        (false, true) => Step::Run(A::Pull),
        (true, false) if shared => Step::Run(A::Push),
        (true, false) => Step::Run(A::PushPr),
        (false, false) if !shared && s.past_base > 0 => Step::Run(A::CreatePr),
        (false, false) => Step::Idle("Up to date"),
    }
}

/// The single steps the button's `▾` lists, beside the one it offers.
pub fn other_steps(s: &BranchStatus, pr_open: bool, gh: bool, offered: Step) -> Vec<GitAction> {
    use GitAction as A;
    let pushable = s.ahead > 0 || (s.upstream.is_none() && s.has_remote && s.past_base > 0);
    let can_pr = gh && s.has_remote && !pr_open && !s.on_base && s.branch.is_some();
    [
        (A::Commit, s.changed > 0),
        (A::Push, pushable && s.behind == 0),
        (A::CreatePr, can_pr && s.upstream.is_some() && s.ahead == 0),
        // A fast-forward cannot take a branch with commits of its own.
        (
            A::Pull,
            s.upstream.is_some() && s.behind > 0 && s.ahead == 0,
        ),
        (A::Publish, !s.has_remote),
    ]
    .into_iter()
    .filter(|(action, ok)| *ok && offered != Step::Run(*action))
    .map(|(action, _)| action)
    .collect()
}

/// `n` and the word for it, plural when `n` is not one.
pub fn count(n: u32, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// What the branch has done, in a few words: changed files, commits not
/// pushed, commits the remote has.
pub fn done_words(s: &BranchStatus) -> String {
    let mut parts = Vec::new();
    if s.changed > 0 {
        let mut changed = format!("{} changed", count(s.changed, "file"));
        if s.staged > 0 && s.staged < s.changed {
            changed.push_str(&format!(" ({} staged)", s.staged));
        }
        parts.push(changed);
    }
    let unpushed = match &s.upstream {
        Some(_) => s.ahead,
        None if s.has_remote => s.past_base,
        None => 0,
    };
    if unpushed > 0 {
        parts.push(format!("{} not pushed", count(unpushed, "commit")));
    }
    if s.behind > 0 {
        parts.push(format!("{} to pull", count(s.behind, "commit")));
    }
    if !s.has_remote {
        parts.push("no remote".into());
    }
    if parts.is_empty() {
        return match &s.upstream {
            Some(up) => format!("Clean, up to date with {up}"),
            None => "Clean".into(),
        };
    }
    parts.join(" · ")
}

/// How a pull request's checks stand, worst first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checks {
    /// One or more failed.
    Failing(usize, usize),
    /// None failed, some still run.
    Running(usize),
    /// All that ran passed.
    Passed(usize),
    /// It has none.
    None,
}

/// How `pr`'s checks stand.
pub fn checks(pr: &PullRequest) -> Checks {
    let of = |state| pr.checks.iter().filter(|c| c.state == state).count();
    let (failed, pending, passed) = (
        of(PrCheckState::Failed),
        of(PrCheckState::Pending),
        of(PrCheckState::Passed),
    );
    if failed > 0 {
        Checks::Failing(failed, pr.checks.len())
    } else if pending > 0 {
        Checks::Running(pending)
    } else if passed > 0 {
        Checks::Passed(passed)
    } else {
        Checks::None
    }
}

/// What to say when there is no pull request, or `None` to say nothing.
pub fn no_pr_words(reply: &PullRequestReply) -> Option<&str> {
    match reply.missing {
        Some(PrMissing::NoPullRequest) => Some("No pull request yet"),
        Some(PrMissing::SignedOut) => Some("GitHub CLI is not signed in"),
        Some(PrMissing::NoGh) => Some("Install the GitHub CLI (gh) to see pull requests"),
        None => reply.problem.as_deref(),
    }
}
