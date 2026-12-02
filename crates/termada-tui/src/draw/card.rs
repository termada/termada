//! The chat card: an icon button in the window's top-right corner, and
//! the card it drops down for the focused chat: its changes and the next
//! git step, its pull request, and the commands running beside it.

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Clear, Widget};
use termada_config::Icons;
use termada_proto::{PaneId, Port};

use super::{fill, popup, put, truncate};
use crate::card::{
    ChatFacts, Checks, GitAction, Step, checks, count, done_words, next_step, no_pr_words,
    other_steps,
};
use crate::layout::{self, Regions, WidthClass};
use crate::theme::Palette;
use crate::view::{ClientView, Overlay};

/// The card's widest.
const CARD_WIDTH: u16 = 54;

/// The button's width: its icon with a space each side.
pub const BUTTON_WIDTH: u16 = 3;

/// The most commands the card lists before "View all".
const RUNNING_SHOWN: usize = 3;

/// How a piece of the card's text looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Plain.
    Text,
    /// Notes, placeholders and quiet parts.
    Dim,
    /// A section's heading.
    Heading,
    /// A pull request's number.
    Bold,
    /// All is well.
    Good,
    /// Something failed.
    Bad,
    /// Something to look at.
    Warn,
    /// Something to click.
    Link,
    /// The colour of a merged pull request.
    Merged,
}

impl Tone {
    fn style(self, p: &Palette) -> Style {
        let base = Style::new().bg(p.panel_bg);
        match self {
            Self::Text => base.fg(p.text),
            Self::Dim => base.fg(p.overlay0),
            Self::Heading => base.fg(p.subtext0),
            Self::Bold => base.fg(p.text).add_modifier(Modifier::BOLD),
            Self::Good => base.fg(p.green),
            Self::Bad => base.fg(p.red),
            Self::Warn => base.fg(p.yellow),
            Self::Link => base.fg(p.blue),
            Self::Merged => base.fg(p.mauve),
        }
    }
}

/// What a row of the card does when chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    /// Shows or hides the other git steps.
    More,
    /// Expands or collapses older merged/closed pull requests.
    ToggleSettledPrs,
    /// Opens the pull request's page.
    OpenPr,
    /// Opens a tracked pull request's page by URL.
    OpenUrl(String),
    /// Sends the pull request's failing checks and comments to the agent.
    SendFeedback,
    /// Signs `gh` in, in a pane.
    SignIn,
    /// Runs a git step.
    Git(GitAction),
    /// Opens a page a command serves.
    OpenPage(Port),
    /// Opens the review panel's Diff tab.
    Review,
    /// Opens the review panel's Processes tab.
    Processes,
}

/// One row of the card: its pieces of text, what sits at its right, and
/// what it does; or a divider between two sections.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Row {
    /// Its text, in pieces.
    pub spans: Vec<(String, Tone)>,
    /// Text at its right end.
    pub right: Option<(String, Tone)>,
    /// What it does when chosen; `None` for text alone.
    pub act: Option<Act>,
    /// True for the line between two sections.
    pub divider: bool,
}

impl Row {
    fn text(spans: Vec<(String, Tone)>) -> Self {
        Self {
            spans,
            ..Self::default()
        }
    }

    fn acting(spans: Vec<(String, Tone)>, right: Option<(&str, Tone)>, act: Act) -> Self {
        Self {
            spans,
            right: right.map(|(t, tone)| (t.to_owned(), tone)),
            act: Some(act),
            divider: false,
        }
    }

    /// A section's heading, with what sits at its right and what that
    /// does.
    fn heading(title: &str, right: Option<(&str, Tone)>, act: Option<Act>) -> Self {
        Self {
            spans: vec![(title.to_owned(), Tone::Heading)],
            right: right.map(|(t, tone)| (t.to_owned(), tone)),
            act,
            divider: false,
        }
    }

    /// An item: its icon, its words, and what it does.
    fn item(icon: &str, words: String, tone: Tone, right: Option<(&str, Tone)>, act: Act) -> Self {
        Self::acting(
            vec![(format!("{icon}  "), Tone::Dim), (words, tone)],
            right,
            act,
        )
    }
}

/// The space and line between two sections.
fn divider() -> [Row; 3] {
    [
        Row::default(),
        Row {
            divider: true,
            ..Row::default()
        },
        Row::default(),
    ]
}

/// An icon drawn with Nerd Font when the user has it, else plain text.
#[derive(Debug, Clone, Copy)]
enum Icon {
    /// The button's list.
    List,
    /// A branch.
    Branch,
    /// A commit.
    Commit,
    /// Something sent up to the remote.
    Up,
    /// Something brought down from the remote.
    Down,
    /// A pull request.
    PullRequest,
    /// Words sent to the agent.
    Message,
    /// A page a command serves.
    Page,
    /// A command with no page.
    Command,
    /// More of a list.
    More,
    /// Signing in.
    Key,
}

impl Icon {
    fn get(self, view: &ClientView) -> &'static str {
        let nerd = view.effective_icons() == Icons::Nerd;
        match (self, nerd) {
            (Self::List, true) => "\u{f0ca}",
            (Self::List, false) => "≡",
            (Self::Branch, true) => "\u{f418}",
            (Self::Branch, false) => "⎇",
            (Self::Commit, true) => "\u{f417}",
            (Self::Commit, false) => "●",
            (Self::Up, true) => "\u{f062}",
            (Self::Up, false) => "↑",
            (Self::Down, true) => "\u{f063}",
            (Self::Down, false) => "↓",
            (Self::PullRequest, true) => "\u{f407}",
            (Self::PullRequest, false) => "⇄",
            (Self::Message, true) => "\u{f075}",
            (Self::Message, false) => "›",
            (Self::Page, true) => "\u{f0ac}",
            (Self::Page, false) => "◎",
            (Self::Command, true) => "\u{f120}",
            (Self::Command, false) => "$",
            (Self::More, true) => "\u{f141}",
            (Self::More, false) => "…",
            (Self::Key, true) => "\u{f084}",
            (Self::Key, false) => "›",
        }
    }
}

/// The icon for git step `action`.
fn step_icon(action: GitAction) -> Icon {
    match action {
        GitAction::Commit | GitAction::CommitPush | GitAction::CommitPushPr => Icon::Commit,
        GitAction::Push | GitAction::Publish => Icon::Up,
        GitAction::PushPr | GitAction::CreatePr => Icon::PullRequest,
        GitAction::Pull => Icon::Down,
    }
}

/// The facts the card has about `pane`, or none yet.
fn facts(view: &ClientView, pane: PaneId) -> ChatFacts {
    view.facts.get(&pane).cloned().unwrap_or_default()
}

/// The button's place at the right end of a top tab line `tabs` wide,
/// left of the bell; `None` with no chat focused.
pub fn button_on_tabs(view: &ClientView, tabs: Rect) -> Option<Rect> {
    view.focused()?;
    (tabs.width > BUTTON_WIDTH).then(|| Rect {
        x: tabs.right() - BUTTON_WIDTH,
        width: BUTTON_WIDTH,
        ..tabs
    })
}

/// The button's place in a phone's `header`, left of the bell and
/// `switch`.
pub fn button_in_header(view: &ClientView, header: Rect) -> Option<Rect> {
    view.focused()?;
    let bell = super::bell::button_in_header(view, header)?;
    (bell.x >= header.x + BUTTON_WIDTH + 12).then(|| Rect {
        x: bell.x - BUTTON_WIDTH,
        width: BUTTON_WIDTH,
        ..bell
    })
}

/// The button's place with no tab line: the top-right corner of the
/// panes, on the first row of the pane there, left of that pane's
/// buttons and of the bell when the bell sits over the panes too.
pub fn button_on_panes(view: &ClientView, r: &Regions) -> Option<Rect> {
    view.focused()?;
    let corner = Position {
        x: r.panes.right().checked_sub(1)?,
        y: r.panes.y,
    };
    let (pane, slot) = super::slot_at(view, r.panes, corner)?;
    let mut right = if super::panes::shows_buttons(view, pane, slot) {
        super::panes::buttons_x(slot)
    } else if super::framing(view) == super::Framing::Bare {
        slot.right()
    } else {
        slot.right().saturating_sub(1)
    };
    if r.sidebar.is_none() {
        right = right.min(r.panes.right().saturating_sub(super::bell::WIDTH));
    }
    (right >= slot.x + BUTTON_WIDTH).then(|| Rect {
        x: right - BUTTON_WIDTH,
        y: slot.y,
        width: BUTTON_WIDTH,
        height: 1,
    })
}

/// What the button's dot says about the focused chat: red for failing
/// checks, yellow for changes to commit, push or pull; `None` for
/// nothing to do.
fn dot(f: &ChatFacts) -> Option<Tone> {
    if f.pr()
        .is_some_and(|pr| matches!(checks(pr), Checks::Failing(..)))
    {
        return Some(Tone::Bad);
    }
    let s = f.status()?;
    let unpushed = match &s.upstream {
        Some(_) => s.ahead,
        None if s.has_remote => s.past_base,
        None => 0,
    };
    (s.changed > 0 || unpushed > 0 || s.behind > 0).then_some(Tone::Warn)
}

/// Draws the button in `rect`: the list icon on a soft square, brighter
/// while its card is open, with a dot when there is something to do.
pub fn draw_button(buf: &mut Buffer, rect: Rect, view: &ClientView) {
    let Some(pane) = view.focused() else {
        return;
    };
    let p = view.palette;
    let open = matches!(view.overlay, Some(Overlay::Card { pane: open, .. }) if open == pane);
    let bg = if open { p.surface1 } else { p.surface0 };
    fill(buf, rect, " ", Style::new().bg(bg));
    put(
        buf,
        rect,
        1,
        Icon::List.get(view),
        Style::new().fg(p.text).bg(bg),
    );
    if let Some(tone) = dot(&facts(view, pane)) {
        put(buf, rect, 2, "•", tone.style(&p).bg(bg));
    }
}

/// True when `at` is on the button.
pub fn on_button(view: &ClientView, screen: Rect, at: Position) -> bool {
    super::regions(view, screen)
        .card_button
        .is_some_and(|b| b.contains(at))
}

/// The card's rows for `pane`, with the other git steps when `more` and
/// collapsed settled pull requests when `settled_prs`.
pub fn rows(view: &ClientView, pane: PaneId, more: bool, settled_prs: bool) -> Vec<Row> {
    let f = facts(view, pane);
    let has_tracked_prs = view
        .model
        .session_in(pane)
        .is_some_and(|s| s.prs.iter().any(|pr| pr.state.is_some()));
    let mut rows = vec![Row::default()];
    rows.extend(changes(view, &f, more));
    if f.status().is_some_and(|s| s.has_remote) || has_tracked_prs {
        rows.extend(divider());
        rows.extend(pull_request(view, pane, &f, settled_prs));
    }
    rows.extend(divider());
    rows.extend(running(view, &f));
    rows.push(Row::default());
    rows
}

/// The Changes section: the branch, what is changed, and the next git
/// step, with the others under "More git steps".
fn changes(view: &ClientView, f: &ChatFacts, more: bool) -> Vec<Row> {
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

/// Recent settled (merged or closed) pull requests shown by default when no
/// open pull request is active.
const RECENT_SETTLED_PRS: usize = 2;

/// The Pull request(s) section: the branch's PR plus every verified PR tracked
/// on the session (across worktrees, switched branches, or multiple PRs), or a
/// way to open one, or why there is none.
fn pull_request(view: &ClientView, pane: PaneId, f: &ChatFacts, settled_prs: bool) -> Vec<Row> {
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
            rows.extend(pr_rows(view, pane, f));
        }
        for pr in open_extra {
            rows.extend(tracked_pr_rows(view, pr));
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
            rows.extend(tracked_pr_rows(view, pr));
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
            _ => rows.extend(pr_rows(view, pane, f)),
        }
    }
    rows
}

/// Rows for one session-tracked pull request: full live state, check summary,
/// and review decision for open/draft PRs; a compact single line for settled
/// (merged/closed) PRs without stale check counts.
fn tracked_pr_rows(view: &ClientView, pr: &termada_proto::TrackedPr) -> Vec<Row> {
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
    let state = pr.state.as_deref();
    if matches!(state, Some("MERGED" | "CLOSED")) {
        let right = if state == Some("MERGED") {
            ("Merged ↗", Tone::Merged)
        } else {
            ("Closed ↗", Tone::Dim)
        };
        return vec![Row::acting(
            vec![
                (format!("{}  ", Icon::PullRequest.get(view)), Tone::Dim),
                (format!("#{} ", pr.number), Tone::Bold),
                (label, Tone::Text),
            ],
            Some(right),
            Act::OpenUrl(pr.url.clone()),
        )];
    }
    let mut rows = vec![Row::acting(
        vec![
            (format!("{}  ", Icon::PullRequest.get(view)), Tone::Dim),
            (format!("#{} ", pr.number), Tone::Bold),
            (label, Tone::Text),
        ],
        Some(("↗", Tone::Link)),
        Act::OpenUrl(pr.url.clone()),
    )];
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
    if !line.is_empty() {
        let mut spans = Vec::new();
        for (i, piece) in line.into_iter().enumerate() {
            if i > 0 {
                spans.push((" · ".into(), Tone::Dim));
            }
            spans.push(piece);
        }
        rows.push(Row::text(spans));
    }
    rows
}

/// The Running section: the commands beside the agent, a page's address
/// on its right, and "View all" for the Processes tab.
fn running(view: &ClientView, f: &ChatFacts) -> Vec<Row> {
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

/// The pull request's rows: its number and title, how its checks and
/// reviews stand, and sending its feedback; or why there is none.
fn pr_rows(view: &ClientView, pane: PaneId, f: &ChatFacts) -> Vec<Row> {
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
        let right = if pr.state == "MERGED" {
            ("Merged ↗", Tone::Merged)
        } else {
            ("Closed ↗", Tone::Dim)
        };
        return vec![Row::acting(
            vec![
                (format!("{}  ", Icon::PullRequest.get(view)), Tone::Dim),
                (format!("#{} ", pr.number), Tone::Bold),
                (pr.title.clone(), Tone::Text),
            ],
            Some(right),
            Act::OpenPr,
        )];
    }
    let mut rows = vec![Row::acting(
        vec![
            (format!("{}  ", Icon::PullRequest.get(view)), Tone::Dim),
            (format!("#{} ", pr.number), Tone::Bold),
            (pr.title.clone(), Tone::Text),
        ],
        Some(("↗", Tone::Link)),
        Act::OpenPr,
    )];
    let mut line = Vec::new();
    if pr.draft {
        line.push(("Draft".into(), Tone::Dim));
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
    if !pr.comments.is_empty() {
        line.push((count_usize(pr.comments.len(), "comment"), Tone::Dim));
    }
    if !line.is_empty() {
        let mut spans = Vec::new();
        for (i, piece) in line.into_iter().enumerate() {
            if i > 0 {
                spans.push((" · ".into(), Tone::Dim));
            }
            spans.push(piece);
        }
        rows.push(Row::text(spans));
    }
    let failing = matches!(checks(pr), Checks::Failing(..));
    let agent = view
        .model
        .session_in(pane)
        .is_some_and(|s| s.agent.is_some());
    if agent && pr.state == "OPEN" && (failing || !pr.comments.is_empty()) {
        rows.push(Row::item(
            Icon::Message.get(view),
            "Send the feedback to the agent".into(),
            Tone::Link,
            None,
            Act::SendFeedback,
        ));
    }
    rows
}

fn count_usize(n: usize, word: &str) -> String {
    count(u32::try_from(n).unwrap_or(u32::MAX), word)
}

/// `text` with its first letter capital.
fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// The columns between the card's edge and its text, its border
/// included.
const MARGIN: u16 = 3;

/// A row's line widened to the card's border, where its highlight goes.
fn widened(line: Rect) -> Rect {
    Rect {
        x: line.x - (MARGIN - 1),
        width: line.width + 2 * (MARGIN - 1),
        ..line
    }
}

/// Where the open card sits, and where each of its rows does.
#[derive(Debug)]
pub struct Layout {
    /// The card, its rounded box included.
    pub outer: Rect,
    /// Each row's line, with its place among the rows that act.
    pub lines: Vec<(Rect, Row, Option<usize>)>,
}

/// The open card of `pane` on `screen`: under the button at its right
/// edge, or over the panes' top right; a phone's fills the width under
/// its header.
pub fn layout(
    view: &ClientView,
    screen: Rect,
    pane: PaneId,
    cursor: usize,
    more: bool,
    settled_prs: bool,
) -> Layout {
    let r = super::regions(view, screen);
    let rows = rows(view, pane, more, settled_prs);
    let height = layout::cells(rows.len()) + 2;
    let outer = if view.width_class == WidthClass::Phone {
        let top = r.header.map_or(screen.y, |h| h.bottom());
        Rect {
            x: screen.x,
            y: top,
            width: screen.width,
            height: height.min(screen.bottom().saturating_sub(top)),
        }
    } else {
        let width = CARD_WIDTH.min(screen.width.saturating_sub(2));
        let (right, top) = match r.card_button {
            Some(button) => (button.right(), button.bottom()),
            None => (r.panes.right(), r.panes.y),
        };
        Rect {
            x: right.saturating_sub(width).max(screen.x),
            y: top,
            width,
            height: height.min(screen.bottom().saturating_sub(top)),
        }
    };
    let inner = Rect {
        x: outer.x + MARGIN,
        y: outer.y + 1,
        width: outer.width.saturating_sub(2 * MARGIN),
        height: outer.height.saturating_sub(2),
    };
    let mut acting = 0;
    let indexed: Vec<(Row, Option<usize>)> = rows
        .into_iter()
        .map(|row| {
            let at = row.act.is_some().then(|| {
                acting += 1;
                acting - 1
            });
            (row, at)
        })
        .collect();
    let capacity = usize::from(inner.height);
    let start = if capacity == 0 || indexed.len() <= capacity {
        0
    } else {
        let cursor_row = indexed
            .iter()
            .position(|(_, at)| *at == Some(cursor))
            .unwrap_or(0);
        let max_start = indexed.len().saturating_sub(capacity);
        cursor_row
            .saturating_sub(capacity.saturating_sub(2))
            .min(max_start)
    };
    let lines = (inner.y..inner.bottom())
        .zip(indexed.into_iter().skip(start))
        .map(|(y, (row, at))| {
            (
                Rect {
                    y,
                    height: 1,
                    ..inner
                },
                row,
                at,
            )
        })
        .collect();
    Layout { outer, lines }
}

/// Draws the open card.
pub fn draw(buf: &mut Buffer, screen: Rect, view: &ClientView) {
    let Some(Overlay::Card {
        pane,
        cursor,
        more,
        settled_prs,
    }) = view.overlay
    else {
        return;
    };
    let l = layout(view, screen, pane, cursor, more, settled_prs);
    let p = view.palette;
    Clear.render(l.outer, buf);
    if popup::card(buf, l.outer, &p).is_none() {
        return;
    }
    for (line, row, at) in &l.lines {
        if row.divider {
            fill(buf, *line, "─", Style::new().fg(p.surface1).bg(p.panel_bg));
            continue;
        }
        // The chosen row sits on a quiet bar, its quiet words in full.
        let chosen = *at == Some(cursor);
        if chosen {
            fill(buf, widened(*line), " ", Style::new().bg(p.surface0));
        }
        let style = |tone: Tone| match (chosen, tone) {
            (false, _) => tone.style(&p),
            (true, Tone::Dim | Tone::Heading) => Tone::Text.style(&p).bg(p.surface0),
            (true, _) => tone.style(&p).bg(p.surface0),
        };
        let right_width = row.right.as_ref().map_or(0, |(t, _)| layout::cols(t) + 1);
        let room = line.width.saturating_sub(right_width);
        let mut x = 0;
        for (text, tone) in &row.spans {
            let left = usize::from(room.saturating_sub(x));
            x = put(buf, *line, x, &truncate(text, left), style(*tone));
        }
        if let Some((text, tone)) = &row.right {
            let at = line.width.saturating_sub(layout::cols(text));
            put(buf, *line, at, text, style(*tone));
        }
    }
}

/// What a click at `at` lands on while the card is open: the row's act
/// and its place among the acting rows, `Some(None)` inside the card off
/// any act, `None` outside it.
pub fn hit(view: &ClientView, screen: Rect, at: Position) -> Option<Option<(usize, Act)>> {
    let Some(Overlay::Card {
        pane,
        cursor,
        more,
        settled_prs,
    }) = view.overlay
    else {
        return None;
    };
    let l = layout(view, screen, pane, cursor, more, settled_prs);
    if !l.outer.contains(at) {
        return None;
    }
    Some(l.lines.into_iter().find_map(|(line, row, place)| {
        (widened(line).contains(at))
            .then_some(place.zip(row.act))
            .flatten()
    }))
}
