//! Section row builders for the chat card: Changes, Pull requests, and Running.

use termada_proto::PaneId;

use super::{Act, Icon, PrDetail, Row, Tone, capital, count_usize, step_icon};
use crate::card::{
    ChatFacts, Checks, GitAction, Step, checks, done_words, next_step, no_pr_words, other_steps,
};
use crate::view::ClientView;

/// The most commands the card lists before "View all".
const RUNNING_SHOWN: usize = 3;

/// Recent settled (merged or closed) pull requests shown by default when no
/// open pull request is active.
const RECENT_SETTLED_PRS: usize = 2;

/// The Changes section: the branch, what is changed, and the next git
/// step, with the others under "More git steps".
pub(super) fn changes(view: &ClientView, f: &ChatFacts, more: bool) -> Vec<Row> {
    let mut rows = vec![Row::heading(
        "Changes",
        Some(("Review ›", Tone::Dim)),
        Some(Act::Review),
    )];
    let s = match (f.status(), &f.branch.reply) {
        (Some(s), _) => s,
        (None, Some(reply)) => {
            let why = reply
                .problem
                .as_deref()
                .unwrap_or("not in a git repository");
            rows.push(Row::text(vec![(capital(why), Tone::Dim)]));
            return rows;
        }
        (None, None) => {
            rows.push(Row::text(vec![("Reading the branch…".into(), Tone::Dim)]));
            return rows;
        }
    };
    let branch = s.branch.as_deref().unwrap_or("detached");
    rows.push(Row::text(vec![
        (format!("{}  ", Icon::Branch.get(view)), Tone::Dim),
        (branch.to_owned(), Tone::Text),
    ]));
    let pr_open = f.pr_open();
    let gh = f.gh_ready();
    let step = next_step(s, pr_open, gh);
    match step {
        Step::Idle(_) => {
            rows.push(Row::text(vec![(
                format!("✓  {}", done_words(s)),
                Tone::Good,
            )]));
        }
        Step::Run(action) => {
            rows.push(Row::text(vec![(done_words(s), Tone::Dim)]));
            rows.push(Row::item(
                step_icon(action).get(view),
                action.label().to_owned(),
                Tone::Link,
                None,
                Act::Git(action),
            ));
        }
        Step::Stuck(why) => {
            rows.push(Row::text(vec![(done_words(s), Tone::Dim)]));
            rows.push(Row::text(vec![(format!("!  {why}"), Tone::Warn)]));
        }
    }
    let others = other_steps(s, pr_open, gh, step);
    if !others.is_empty() {
        let words = if more {
            "Fewer git steps"
        } else {
            "More git steps"
        };
        rows.push(Row::item(
            Icon::More.get(view),
            words.into(),
            Tone::Dim,
            None,
            Act::More,
        ));
    }
    if more {
        rows.extend(others.into_iter().map(|action| {
            Row::item(
                step_icon(action).get(view),
                action.label().to_owned(),
                Tone::Text,
                None,
                Act::Git(action),
            )
        }));
    }
    rows
}

/// The git step that opens a pull request now, if one does.
fn opens_pr(f: &ChatFacts) -> Option<GitAction> {
    let s = f.status()?;
    let (pr_open, gh) = (f.pr_open(), f.gh_ready());
    let step = next_step(s, pr_open, gh);
    let first = match step {
        Step::Run(action) => Some(action),
        Step::Idle(_) | Step::Stuck(_) => None,
    };
    first
        .into_iter()
        .chain(other_steps(s, pr_open, gh, step))
        .find(|a| {
            matches!(
                a,
                GitAction::CreatePr | GitAction::PushPr | GitAction::CommitPushPr
            )
        })
}

/// The Pull request(s) section: the branch's PR plus every verified PR tracked
/// on the session (across worktrees, switched branches, or multiple PRs), or a
/// way to open one, or why there is none.
pub(super) fn pull_request(
    view: &ClientView,
    pane: PaneId,
    f: &ChatFacts,
    settled_prs: bool,
) -> Vec<Row> {
    let create = opens_pr(f);
    let tracked = view
        .model
        .session_in(pane)
        .map_or(&[][..], |s| s.prs.as_slice());
    let branch_url = f.pr().map(|pr| {
        termada_proto::TrackedPr::from_url(&pr.url, 0).map_or_else(|| pr.url.clone(), |t| t.url)
    });
    let mut open_extra: Vec<&termada_proto::TrackedPr> = Vec::new();
    let mut settled_extra: Vec<&termada_proto::TrackedPr> = Vec::new();
    for pr in tracked {
        if pr.state.is_none() || branch_url.as_deref() == Some(pr.url.as_str()) {
            continue;
        }
        if pr.state.as_deref() == Some("OPEN") {
            open_extra.push(pr);
        } else {
            settled_extra.push(pr);
        }
    }
    let newest_first = |a: &&termada_proto::TrackedPr, b: &&termada_proto::TrackedPr| {
        b.updated_ms
            .cmp(&a.updated_ms)
            .then_with(|| b.number.cmp(&a.number))
    };
    open_extra.sort_by(newest_first);
    settled_extra.sort_by(newest_first);
    let has_open = f.pr().is_some_and(|pr| pr.state == "OPEN") || !open_extra.is_empty();
    let total_prs = usize::from(f.pr().is_some()) + open_extra.len() + settled_extra.len();
    let heading = if total_prs > 1 {
        "Pull requests"
    } else {
        "Pull request"
    };
    let mut rows = vec![match create.filter(|_| f.pr().is_none()) {
        Some(action) => Row::heading(heading, Some(("+", Tone::Dim)), Some(Act::Git(action))),
        None => Row::heading(heading, None, None),
    }];
    if f.pr().is_some() || !open_extra.is_empty() || !settled_extra.is_empty() {
        if f.pr().is_some() {
            rows.extend(pr_rows(view, f));
        }
        for pr in open_extra {
            rows.extend(tracked_pr_rows(view, pr, f.tracked_pr(&pr.url)));
        }
        // Never replace a single settled PR with a one-line toggle.
        let default_shown = if settled_extra.len() <= 1 {
            settled_extra.len()
        } else if has_open {
            0
        } else {
            RECENT_SETTLED_PRS.min(settled_extra.len())
        };
        let collapsible = settled_extra.len() > default_shown;
        let visible = if settled_prs || !collapsible {
            settled_extra.as_slice()
        } else {
            &settled_extra[..default_shown]
        };
        for pr in visible {
            rows.extend(tracked_pr_rows(view, pr, None));
        }
        if collapsible {
            let hidden = settled_extra.len() - default_shown;
            let kind = if has_open { "past" } else { "older" };
            let label = if settled_prs {
                format!("▾  Hide {kind} pull requests")
            } else {
                let noun = if hidden == 1 {
                    "pull request"
                } else {
                    "pull requests"
                };
                format!("▸  {hidden} {kind} {noun}")
            };
            rows.push(Row::acting(
                vec![(label, Tone::Dim)],
                None,
                Act::ToggleSettledPrs,
            ));
        }
    } else {
        match (&f.pull_request.reply, create) {
            (Some(reply), Some(action)) if reply.pr.is_none() => rows.push(Row::acting(
                vec![("Create a pull request".into(), Tone::Dim)],
                None,
                Act::Git(action),
            )),
            _ => rows.extend(pr_rows(view, f)),
        }
    }
    rows
}

/// Shared one-line representation for a merged or closed pull request (both
/// branch-local and session-tracked), keeping settled rows compact and free of
/// stale check counts.
fn settled_pr_row(
    view: &ClientView,
    number: u64,
    title: String,
    merged: bool,
    act: Act,
    right_act: Act,
    detail: PrDetail,
) -> Row {
    let right = if merged {
        ("Merged ↗", Tone::Merged)
    } else {
        ("Closed ↗", Tone::Dim)
    };
    Row::acting(
        vec![
            (format!("{}  ", Icon::PullRequest.get(view)), Tone::Dim),
            (format!("#{number} "), Tone::Bold),
            (title, Tone::Text),
        ],
        Some(right),
        act,
    )
    .with_right_act(right_act)
    .with_detail(detail)
}

/// Rows for one session-tracked pull request: full live state, check summary,
/// review decision, and feedback triage row (when loaded) for open/draft PRs;
/// a compact single line for settled (merged/closed) PRs.
fn tracked_pr_rows(
    view: &ClientView,
    pr: &termada_proto::TrackedPr,
    loaded: Option<&termada_proto::PullRequest>,
) -> Vec<Row> {
    let label = pr
        .title
        .as_deref()
        .filter(|t| !t.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            if pr.repo.is_empty() {
                pr.url.clone()
            } else {
                pr.repo.clone()
            }
        });
    let detail = PrDetail::Tracked(pr.url.clone());
    let state = pr.state.as_deref();
    if matches!(state, Some("MERGED" | "CLOSED")) {
        return vec![settled_pr_row(
            view,
            pr.number,
            label,
            state == Some("MERGED"),
            Act::PreviewPr(Some(pr.url.clone())),
            Act::OpenUrl(pr.url.clone()),
            detail,
        )];
    }
    let mut rows = vec![
        Row::acting(
            vec![
                (format!("{}  ", Icon::PullRequest.get(view)), Tone::Dim),
                (format!("#{} ", pr.number), Tone::Bold),
                (label, Tone::Text),
            ],
            Some(("↗", Tone::Link)),
            Act::PreviewPr(Some(pr.url.clone())),
        )
        .with_right_act(Act::OpenUrl(pr.url.clone()))
        .with_detail(detail.clone()),
    ];
    let mut line = Vec::new();
    match state {
        Some(_) if pr.draft => line.push(("Draft".into(), Tone::Dim)),
        Some("OPEN") => line.push(("Open".into(), Tone::Good)),
        Some(other) => line.push((other.to_owned(), Tone::Dim)),
        None => {}
    }
    let total_checks = usize::from(pr.checks_passed)
        + usize::from(pr.checks_failed)
        + usize::from(pr.checks_pending);
    if pr.checks_failed > 0 {
        line.push((
            format!("✗ {} of {total_checks} failing", pr.checks_failed),
            Tone::Bad,
        ));
    } else if pr.checks_pending > 0 {
        line.push((
            format!(
                "● {} running",
                count_usize(usize::from(pr.checks_pending), "check")
            ),
            Tone::Warn,
        ));
    } else if pr.checks_passed > 0 {
        line.push((
            format!(
                "✓ {} passed",
                count_usize(usize::from(pr.checks_passed), "check")
            ),
            Tone::Good,
        ));
    }
    match pr.review.as_deref() {
        Some("APPROVED") => line.push(("approved".into(), Tone::Good)),
        Some("CHANGES_REQUESTED") => line.push(("changes requested".into(), Tone::Warn)),
        _ => {}
    }
    let open_comments = loaded.map_or(0, |full| {
        full.comments.iter().filter(|c| c.is_open()).count()
    });
    if open_comments > 0 {
        line.push((count_usize(open_comments, "comment"), Tone::Dim));
    }
    if !line.is_empty() {
        let mut spans = Vec::new();
        for (i, piece) in line.into_iter().enumerate() {
            if i > 0 {
                spans.push((" · ".into(), Tone::Dim));
            }
            spans.push(piece);
        }
        rows.push(Row::text(spans).with_detail(detail));
    }
    if let Some(full) = loaded
        && let Some(row) = feedback_row(view, full, Some(pr.url.clone()))
    {
        rows.push(row);
    }
    rows
}

/// Shared `Review feedback (N) ›` row when an open PR has failing checks or
/// open review comments.
fn feedback_row(
    view: &ClientView,
    pr: &termada_proto::PullRequest,
    url: Option<String>,
) -> Option<Row> {
    if pr.state != "OPEN" {
        return None;
    }
    let failing = pr
        .checks
        .iter()
        .filter(|c| c.state == termada_proto::PrCheckState::Failed)
        .count();
    let open_comments = pr.comments.iter().filter(|c| c.is_open()).count();
    let feedback_count = failing + open_comments;
    (feedback_count > 0).then(|| {
        Row::item(
            Icon::Message.get(view),
            format!("Review feedback ({feedback_count})"),
            Tone::Link,
            Some(("›", Tone::Dim)),
            Act::ReviewFeedback(url),
        )
    })
}

/// The branch pull request's rows: its number and title, how its checks and
/// reviews stand, and reviewing its feedback; or why there is none.
fn pr_rows(view: &ClientView, f: &ChatFacts) -> Vec<Row> {
    let Some(reply) = &f.pull_request.reply else {
        return vec![Row::text(vec![(
            "Looking for a pull request…".into(),
            Tone::Dim,
        )])];
    };
    let Some(pr) = &reply.pr else {
        let mut rows: Vec<Row> = no_pr_words(reply)
            .map(|w| Row::text(vec![(capital(w), Tone::Dim)]))
            .into_iter()
            .collect();
        if reply.missing == Some(termada_proto::PrMissing::SignedOut) {
            rows.push(Row::item(
                Icon::Key.get(view),
                "Sign in to GitHub".into(),
                Tone::Link,
                None,
                Act::SignIn,
            ));
        }
        return rows;
    };
    if matches!(pr.state.as_str(), "MERGED" | "CLOSED") {
        return vec![settled_pr_row(
            view,
            pr.number,
            pr.title.clone(),
            pr.state == "MERGED",
            Act::PreviewPr(None),
            Act::OpenPr,
            PrDetail::Branch,
        )];
    }
    let mut rows = vec![
        Row::acting(
            vec![
                (format!("{}  ", Icon::PullRequest.get(view)), Tone::Dim),
                (format!("#{} ", pr.number), Tone::Bold),
                (pr.title.clone(), Tone::Text),
            ],
            Some(("↗", Tone::Link)),
            Act::PreviewPr(None),
        )
        .with_right_act(Act::OpenPr)
        .with_detail(PrDetail::Branch),
    ];
    let mut line = Vec::new();
    if pr.draft {
        line.push(("Draft".into(), Tone::Dim));
    } else if pr.state == "OPEN" {
        line.push(("Open".into(), Tone::Good));
    }
    let (words, tone) = match checks(pr) {
        Checks::Failing(n, of) => (format!("✗ {n} of {of} checks failing"), Tone::Bad),
        Checks::Running(n) => (format!("● {} running", count_usize(n, "check")), Tone::Warn),
        Checks::Passed(n) => (format!("✓ {} passed", count_usize(n, "check")), Tone::Good),
        Checks::None => (String::new(), Tone::Dim),
    };
    if !words.is_empty() {
        line.push((words, tone));
    }
    match pr.review.as_deref() {
        Some("APPROVED") => line.push(("approved".into(), Tone::Good)),
        Some("CHANGES_REQUESTED") => line.push(("changes requested".into(), Tone::Warn)),
        _ => {}
    }
    let open_comments = pr.comments.iter().filter(|c| c.is_open()).count();
    if open_comments > 0 {
        line.push((count_usize(open_comments, "comment"), Tone::Dim));
    }
    if !line.is_empty() {
        let mut spans = Vec::new();
        for (i, piece) in line.into_iter().enumerate() {
            if i > 0 {
                spans.push((" · ".into(), Tone::Dim));
            }
            spans.push(piece);
        }
        rows.push(Row::text(spans).with_detail(PrDetail::Branch));
    }
    if let Some(row) = feedback_row(view, pr, None) {
        rows.push(row);
    }
    rows
}

/// The Running section: the commands beside the agent, a page's address
/// on its right, and "View all" for the Processes tab.
pub(super) fn running(view: &ClientView, f: &ChatFacts) -> Vec<Row> {
    let mut rows = vec![Row::heading("Running", None, None)];
    let Some(reply) = &f.processes.reply else {
        rows.push(Row::text(vec![("Looking…".into(), Tone::Dim)]));
        return rows;
    };
    if reply.processes.is_empty() {
        rows.push(Row::text(vec![("Nothing running".into(), Tone::Dim)]));
        return rows;
    }
    for proc in reply.processes.iter().take(RUNNING_SHOWN) {
        rows.push(match proc.pages().next() {
            Some(port) => {
                let address = format!(":{} ↗", port.port);
                let mut row = Row::item(
                    Icon::Page.get(view),
                    proc.program.clone(),
                    Tone::Text,
                    None,
                    Act::OpenPage(port.clone()),
                );
                row.right = Some((address, Tone::Link));
                row
            }
            None => Row::item(
                Icon::Command.get(view),
                proc.program.clone(),
                Tone::Text,
                None,
                Act::Processes,
            ),
        });
    }
    rows.push(Row::item(
        Icon::More.get(view),
        "View all".into(),
        Tone::Dim,
        None,
        Act::Processes,
    ));
    rows
}
