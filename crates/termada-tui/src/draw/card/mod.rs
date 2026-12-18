//! The chat card: an icon button in the window's top-right corner, and
//! the card it drops down for the focused chat: its changes and the next
//! git step, its pull requests (with a hover CI popover on desktop), and the
//! commands running beside it.

mod hover;
mod sections;

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Clear, Widget};
use termada_config::Icons;
use termada_proto::{PaneId, Port};

use super::{fill, popup, put, truncate};
use crate::card::{ChatFacts, Checks, GitAction, checks, count};
use crate::layout::{self, Regions, WidthClass};
use crate::theme::Palette;
use crate::view::{ClientView, Overlay};

/// The card's widest.
const CARD_WIDTH: u16 = 54;

/// The button's width: its icon with a space each side.
pub const BUTTON_WIDTH: u16 = 3;

/// The columns between the card's edge and its text, its border included.
const MARGIN: u16 = 3;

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
    pub(super) fn style(self, p: &Palette) -> Style {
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
    /// Opens the pull request's page on GitHub.
    OpenPr,
    /// Opens a tracked pull request's page on GitHub by URL.
    OpenUrl(String),
    /// Detach this tracked URL from the chat, leaving GitHub alone.
    RemovePr(String),
    /// Opens the PR Preview panel (`None` for the branch-local PR, `Some(url)`
    /// for a tracked PR) on Summary.
    PreviewPr(Option<String>),
    /// Opens the PR Preview panel on Timeline for a pull request's failing
    /// checks and comments (`None` for the branch-local PR, `Some(url)` for a
    /// tracked PR).
    ReviewFeedback(Option<String>),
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

/// Pull-request detail shown in the desktop hover popover beside the card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrDetail {
    /// The branch's live pull request, including individual CI checks.
    Branch,
    /// A session-tracked pull request identified by canonical URL.
    Tracked(String),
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
    /// Optional separate action when clicking the right-hand label (e.g. `↗`).
    pub right_act: Option<Act>,
    /// True for the line between two sections.
    pub divider: bool,
    /// Optional pull-request detail for the hover popover.
    pub detail: Option<PrDetail>,
}

impl Row {
    pub(super) fn text(spans: Vec<(String, Tone)>) -> Self {
        Self {
            spans,
            ..Self::default()
        }
    }

    pub(super) fn acting(
        spans: Vec<(String, Tone)>,
        right: Option<(&str, Tone)>,
        act: Act,
    ) -> Self {
        Self {
            spans,
            right: right.map(|(t, tone)| (t.to_owned(), tone)),
            act: Some(act),
            right_act: None,
            divider: false,
            detail: None,
        }
    }

    /// A section's heading, with what sits at its right and what that does.
    pub(super) fn heading(title: &str, right: Option<(&str, Tone)>, act: Option<Act>) -> Self {
        Self {
            spans: vec![(title.to_owned(), Tone::Heading)],
            right: right.map(|(t, tone)| (t.to_owned(), tone)),
            act,
            right_act: None,
            divider: false,
            detail: None,
        }
    }

    /// An item: its icon, its words, and what it does.
    pub(super) fn item(
        icon: &str,
        words: String,
        tone: Tone,
        right: Option<(&str, Tone)>,
        act: Act,
    ) -> Self {
        Self::acting(
            vec![(format!("{icon}  "), Tone::Dim), (words, tone)],
            right,
            act,
        )
    }

    pub(super) fn with_detail(mut self, detail: PrDetail) -> Self {
        self.detail = Some(detail);
        self
    }

    pub(super) fn with_right_act(mut self, act: Act) -> Self {
        self.right_act = Some(act);
        self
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
pub(super) enum Icon {
    List,
    Branch,
    Commit,
    Up,
    Down,
    PullRequest,
    Message,
    Page,
    Command,
    More,
    Key,
}

impl Icon {
    pub(super) fn get(self, view: &ClientView) -> &'static str {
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
pub(super) fn step_icon(action: GitAction) -> Icon {
    match action {
        GitAction::Commit | GitAction::CommitPush | GitAction::CommitPushPr => Icon::Commit,
        GitAction::Push | GitAction::Publish => Icon::Up,
        GitAction::PushPr | GitAction::CreatePr => Icon::PullRequest,
        GitAction::Pull => Icon::Down,
    }
}

/// The facts the card has about `pane`, or none yet.
pub(super) fn facts(view: &ClientView, pane: PaneId) -> ChatFacts {
    view.facts.get(&pane).cloned().unwrap_or_default()
}

pub(super) fn count_usize(n: usize, word: &str) -> String {
    count(u32::try_from(n).unwrap_or(u32::MAX), word)
}

/// `text` with its first letter capital.
pub(super) fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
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

/// The button's place in a phone's `header`, left of the bell and `switch`.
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
    rows.extend(sections::changes(view, &f, more));
    if f.status().is_some_and(|s| s.has_remote) || has_tracked_prs {
        rows.extend(divider());
        rows.extend(sections::pull_request(view, pane, &f, settled_prs));
    }
    rows.extend(divider());
    rows.extend(sections::running(view, &f));
    rows.push(Row::default());
    rows
}

/// A row's line widened to the card's border, where its highlight goes.
fn widened(line: Rect) -> Rect {
    Rect {
        x: line.x - (MARGIN - 1),
        width: line.width + 2 * (MARGIN - 1),
        ..line
    }
}

/// One laid-out row inside the card.
#[derive(Debug)]
pub struct CardLine {
    /// Its inner text rectangle.
    pub rect: Rect,
    /// The row's content and action.
    pub row: Row,
    /// Its index among all rows returned by [`rows`].
    pub row_index: usize,
    /// Its place among acting rows, if this row acts.
    pub act_index: Option<usize>,
}

/// Where the open card sits, and where each of its visible rows sits.
#[derive(Debug)]
pub struct Layout {
    /// The card, its rounded box included.
    pub outer: Rect,
    /// Each visible row's line, content, and indices.
    pub lines: Vec<CardLine>,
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
    let indexed: Vec<(usize, Row, Option<usize>)> = rows
        .into_iter()
        .enumerate()
        .map(|(row_index, row)| {
            let act_index = row.act.is_some().then(|| {
                acting += 1;
                acting - 1
            });
            (row_index, row, act_index)
        })
        .collect();
    let capacity = usize::from(inner.height);
    let start = if capacity == 0 || indexed.len() <= capacity {
        0
    } else {
        let cursor_row = indexed
            .iter()
            .position(|(_, _, at)| *at == Some(cursor))
            .unwrap_or(0);
        let max_start = indexed.len().saturating_sub(capacity);
        cursor_row
            .saturating_sub(capacity.saturating_sub(2))
            .min(max_start)
    };
    let lines = (inner.y..inner.bottom())
        .zip(indexed.into_iter().skip(start))
        .map(|(y, (row_index, row, act_index))| CardLine {
            rect: Rect {
                y,
                height: 1,
                ..inner
            },
            row,
            row_index,
            act_index,
        })
        .collect();
    Layout { outer, lines }
}

const REMOVE: &str = "Remove";

impl CardLine {
    fn right_width(&self) -> u16 {
        self.row
            .right
            .as_ref()
            .map_or(0, |(text, _)| layout::cols(text) + 1)
    }

    /// Reserve a separate target before the state and browser link. Only
    /// session PRs have a URL here. The branch row is always live.
    fn remove_button(&self) -> Option<(Rect, &str)> {
        let Act::PreviewPr(Some(url)) = self.row.act.as_ref()? else {
            return None;
        };
        let width = layout::cols(REMOVE);
        let offset = self.rect.width.checked_sub(self.right_width() + width)?;
        (offset >= 12).then(|| {
            (
                Rect::new(self.rect.x + offset, self.rect.y, width, 1),
                url.as_str(),
            )
        })
    }
}

/// Draws the open card and, on desktop, the CI/PR hover popover beside it.
pub fn draw(buf: &mut Buffer, screen: Rect, view: &ClientView) {
    let Some(Overlay::Card {
        pane,
        cursor,
        hover,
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
    for line in &l.lines {
        if line.row.divider {
            fill(
                buf,
                line.rect,
                "─",
                Style::new().fg(p.surface1).bg(p.panel_bg),
            );
            continue;
        }
        // The chosen row sits on a quiet bar, its quiet words in full.
        let chosen = line.act_index == Some(cursor);
        let hovered = !chosen && hover == Some(line.row_index) && line.row.detail.is_some();
        if chosen || hovered {
            fill(buf, widened(line.rect), " ", Style::new().bg(p.surface0));
        }
        let highlighted = chosen || hovered;
        let style = |tone: Tone| match (highlighted, tone) {
            (false, _) => tone.style(&p),
            (true, Tone::Dim | Tone::Heading) => Tone::Text.style(&p).bg(p.surface0),
            (true, _) => tone.style(&p).bg(p.surface0),
        };
        let mut room = line.rect.width.saturating_sub(line.right_width());
        if let Some((button, _)) = line.remove_button() {
            put(buf, button, 0, REMOVE, style(Tone::Dim));
            room = button.x - line.rect.x - 1;
        }
        let mut x = 0;
        for (text, tone) in &line.row.spans {
            let left = usize::from(room.saturating_sub(x));
            x = put(buf, line.rect, x, &truncate(text, left), style(*tone));
        }
        if let Some((text, tone)) = &line.row.right {
            let at = line.rect.width.saturating_sub(layout::cols(text));
            put(buf, line.rect, at, text, style(*tone));
        }
    }
    hover::draw_popover(buf, screen, view, pane, &l, cursor, hover);
}

/// The card row index under `at`, or `None` when `at` is outside the card or
/// not on a row.
pub fn hover_row(view: &ClientView, screen: Rect, at: Position) -> Option<usize> {
    let Some(Overlay::Card {
        pane,
        cursor,
        more,
        settled_prs,
        ..
    }) = view.overlay
    else {
        return None;
    };
    let l = layout(view, screen, pane, cursor, more, settled_prs);
    if !l.outer.contains(at) {
        return None;
    }
    l.lines
        .into_iter()
        .find(|line| widened(line.rect).contains(at))
        .map(|line| line.row_index)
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
        ..
    }) = view.overlay
    else {
        return None;
    };
    let l = layout(view, screen, pane, cursor, more, settled_prs);
    if !l.outer.contains(at) {
        return None;
    }
    Some(l.lines.into_iter().find_map(|line| {
        if !widened(line.rect).contains(at) {
            return None;
        }
        if let Some((button, url)) = line.remove_button()
            && button.contains(at)
        {
            return line.act_index.zip(Some(Act::RemovePr(url.to_owned())));
        }
        let act = if let (Some((text, _)), Some(right_act)) = (&line.row.right, &line.row.right_act)
        {
            let right_start = line
                .rect
                .x
                .saturating_add(line.rect.width.saturating_sub(layout::cols(text)));
            if at.x >= right_start {
                Some(right_act.clone())
            } else {
                line.row.act
            }
        } else {
            line.row.act
        };
        line.act_index.zip(act)
    }))
}
