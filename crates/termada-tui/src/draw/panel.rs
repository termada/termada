//! The review panel: a tab line, scope chips, the turn card, the changed
//! file tree, and the diff body. Only the rows on screen are drawn.

use std::path::PathBuf;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use termada_proto::{
    CheckKind, CommentStatus, DiffFile, DiffLine, DiffReply, DiffScope, FileStatus, LineKind,
    Staged, Tone, ToneSpan, Turn, TurnOutcome, Withheld,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::{bars, dim, fill, popup, put, truncate};
use crate::control::comment_note;
use crate::layout;
use crate::navigator::shorten_middle;
use crate::panel::{DiffMode, Panel, PanelRow, PanelTab, gap_above};
use crate::theme::{DiffTints, Palette};
use crate::view::{ClientView, CommentTarget, Overlay};

mod diff;
pub use diff::*;

pub(crate) mod checks;
pub mod pr;
mod pr_code;
mod pr_format;
mod pr_header;

mod tree;
pub use tree::*;

mod toolbar;
pub use toolbar::*;

/// The file tree's width, divider included.
pub const TREE_WIDTH: u16 = 28;

/// The narrowest panel that shows the file tree; narrower panels head
/// each file inline only.
pub const TREE_MIN: u16 = 72;

/// Columns a tab advances to.
const TAB: u16 = 4;

/// Where each part of an open panel goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Parts {
    /// The tab line.
    pub tabs: Rect,
    /// The Diff tab's scope button and summary; no rows on other tabs.
    pub header: Rect,
    /// The file tree, when the panel is wide enough and has files.
    pub tree: Option<Rect>,
    /// The diff body, or where a problem or notice is centred.
    pub body: Rect,
    /// The left-out files, staged files and queued comments note.
    pub note: Option<Rect>,
    /// The key line, at the bottom of every tab.
    pub keys: Rect,
}

/// Draws a subtle 1-column scrollbar on the right edge of `area` when `total`
/// rows exceed `area.height`.
pub(super) fn draw_scrollbar(
    buf: &mut Buffer,
    area: Rect,
    total: usize,
    scroll: usize,
    p: &Palette,
) {
    let height = usize::from(area.height);
    if total <= height || height < 3 || area.width < 64 {
        return;
    }
    let thumb_h = (height * height / total).clamp(1, height);
    let max_scroll = total.saturating_sub(height).max(1);
    let max_top = height.saturating_sub(thumb_h);
    let thumb_top = (scroll.min(max_scroll) * max_top) / max_scroll;
    let x = area.right().saturating_sub(1);
    let style = Style::new().fg(p.overlay0);
    for dy in 0..thumb_h {
        let y = area.y + u16::try_from(thumb_top + dy).unwrap_or(0);
        if y < area.bottom() {
            buf[(x, y)].set_symbol("┃").set_style(style);
        }
    }
}

/// `height` rows off the top of `rest`.
fn top_rows(rest: &mut Rect, height: u16) -> Rect {
    let take = height.min(rest.height);
    let out = Rect {
        height: take,
        ..*rest
    };
    rest.y += take;
    rest.height -= take;
    out
}

/// `height` rows off the bottom of `rest`.
fn bottom_rows(rest: &mut Rect, height: u16) -> Rect {
    let take = height.min(rest.height);
    rest.height -= take;
    Rect {
        y: rest.bottom(),
        height: take,
        ..*rest
    }
}

/// Splits `area` for `panel`.
pub fn parts(view: &ClientView, panel: &Panel, area: Rect) -> Parts {
    let mut rest = area;
    let tabs = top_rows(&mut rest, 1);
    let keys = bottom_rows(&mut rest, 1);
    if panel.tab != PanelTab::Diff {
        return Parts {
            tabs,
            header: top_rows(&mut rest, 0),
            tree: None,
            body: rest,
            note: None,
            keys,
        };
    }
    let header = top_rows(&mut rest, 1);
    let files = panel
        .reply
        .as_ref()
        .filter(|r| r.problem.is_none() && !r.view.files.is_empty());
    let note = comment_note(panel).is_some();
    let note = files
        .filter(|r| note || !r.skipped.is_empty() || !r.staged.is_empty())
        .map(|_| bottom_rows(&mut rest, 1));
    let mut body = rest;
    let tree =
        (files.is_some() && !view.review_files_hidden && area.width >= TREE_MIN).then(|| {
            let tree = Rect {
                width: TREE_WIDTH - 1,
                ..body
            };
            body.x += TREE_WIDTH;
            body.width -= TREE_WIDTH;
            tree
        });
    Parts {
        tabs,
        header,
        tree,
        body,
        note,
        keys,
    }
}

/// Draws `panel` in `area`; `beside` adds the divider left of it.
pub fn draw(buf: &mut Buffer, area: Rect, view: &ClientView, panel: &Panel, beside: bool) {
    if beside && area.x > 0 {
        let line = Rect {
            x: area.x - 1,
            width: 1,
            ..area
        };
        // Lit while it is dragged to resize the panel.
        let style = if view.resizing_panel {
            Style::new().fg(Color::Cyan)
        } else {
            dim()
        };
        fill(buf, line, "│", style);
    }
    fill(buf, area, " ", Style::reset());
    let at = parts(view, panel, area);
    let p = &view.palette;
    let cursor = cursor_row(p, panel.focused);
    tab_line(buf, at.tabs, p, panel);
    super::panel_menu::key_line(buf, at.keys, view, panel);
    match panel.tab {
        PanelTab::Diff => {}
        PanelTab::Files => return super::files::draw(buf, at.body, panel, cursor, view.now_ms),
        PanelTab::Processes => {
            return super::processes::draw(buf, at.body, view, panel, cursor);
        }
        PanelTab::PullRequest => return pr::draw(buf, at.body, view, panel, cursor),
    }
    header(buf, at.header, view, panel);
    let reply = match &panel.reply {
        None => return centred(buf, at.body, "Loading changes…", dim()),
        Some(reply) => reply,
    };
    if let Some((text, hint)) = empty_state(view, panel, reply) {
        let style = if reply.problem.is_some() {
            Style::new().fg(Color::Yellow)
        } else {
            Style::new()
        };
        return centred_lines(buf, at.body, &[(&text, style), ("", dim()), (&hint, dim())]);
    }
    if let Some(rect) = at.note {
        let n = reply.skipped.len();
        let skipped =
            (n > 0).then(|| format!("{n} untracked file{} over 5 MB left out", plural(n)));
        let staged = (!reply.staged.is_empty()).then(|| format!("{} staged", reply.staged.len()));
        let note: Vec<String> = skipped
            .into_iter()
            .chain(staged)
            .chain(comment_note(panel))
            .collect();
        put(buf, rect, 0, &format!(" {}", note.join(" · ")), dim());
    }
    if let Some(rect) = at.tree {
        tree(buf, rect, reply, panel, cursor);
        let line = Rect {
            x: rect.right(),
            width: 1,
            ..rect
        };
        fill(buf, line, "│", dim());
    }
    let tints = crate::theme::diff_tints(view.host_colors, view.light_terminal)
        .quantized(view.term_caps.color_depth);
    let draft = match &view.overlay {
        Some(Overlay::Comment { target, text }) if panel.focused => Some(Draft { target, text }),
        _ => None,
    };
    diff_body(buf, at.body, reply, panel, tints, draft, &view.palette);
}

/// A list's cursor row: the selection colour while the panel has the
/// keys, bold otherwise. The panel draws every highlight in explicit
/// colours, never reverse video, which some terminals redraw wrongly.
fn cursor_row(p: &Palette, focused: bool) -> Style {
    if focused {
        Style::new().bg(p.selection_bg)
    } else {
        Style::new().add_modifier(Modifier::BOLD)
    }
}

/// The background of a whole added or removed row.
fn row_tint(line: &DiffLine, tints: DiffTints) -> Option<Color> {
    match line.kind {
        LineKind::Added => Some(tints.added),
        LineKind::Removed => Some(tints.removed),
        LineKind::Context => None,
    }
}

/// The words a changed line changed: a stronger shade of its row's
/// background, keeping their code colours.
fn changed_words(line: &DiffLine, tints: DiffTints) -> Style {
    match line.kind {
        LineKind::Removed => Style::new().bg(tints.removed_words),
        _ => Style::new().bg(tints.added_words),
    }
}

/// Paints `rect` in `line`'s row background, when it has one.
fn tint(buf: &mut Buffer, rect: Rect, line: &DiffLine, tints: DiffTints) {
    if let Some(bg) = row_tint(line, tints) {
        fill(buf, rect, " ", Style::new().bg(bg));
    }
}

/// What the body says instead of a diff: the problem, or that the scope
/// has no changes, then what to try instead. `None` when there are files.
pub fn empty_state(
    view: &ClientView,
    panel: &Panel,
    reply: &DiffReply,
) -> Option<(String, String)> {
    if reply.problem.is_none() && !reply.view.files.is_empty() {
        return None;
    }
    // Offered only where `t` has a turn to show.
    let latest = crate::control::latest_turn(view, panel.pane, panel.place.as_deref())
        .map(|_| "t latest turn");
    let base = branch_base(view, panel);
    let vs_base = format!("b changes vs {base}");
    let (text, try_instead): (String, Vec<&str>) = match (&reply.problem, panel.scope) {
        (Some(problem), DiffScope::Branch) if base_missing(reply) => (
            problem.clone(),
            ["b picks another base", "u uncommitted"]
                .into_iter()
                .chain(latest)
                .collect(),
        ),
        (Some(problem), DiffScope::Turn(_) | DiffScope::Session) => {
            (problem.clone(), vec!["u uncommitted", vs_base.as_str()])
        }
        (Some(problem), _) => (problem.clone(), Vec::new()),
        (None, DiffScope::Turn(id)) => {
            let number = view.model.turns.get(&id).map_or(0, |t| t.number);
            (
                format!("Turn {number} changed no files."),
                vec!["u uncommitted", vs_base.as_str()],
            )
        }
        (None, DiffScope::Session) => (
            "No changes across this agent's turns here.".into(),
            vec!["w another worktree", "u uncommitted"],
        ),
        (None, DiffScope::Uncommitted) => (
            "No uncommitted changes: the files match the last commit.".into(),
            latest.into_iter().chain([vs_base.as_str()]).collect(),
        ),
        (None, DiffScope::Branch) => (
            format!("No changes since {base}."),
            latest
                .into_iter()
                .chain(["u uncommitted", "b picks another base"])
                .collect(),
        ),
    };
    Some((text, try_instead.join(" · ")))
}

/// The branch scope's base by name: the last answer's, else the chosen
/// one, else `base`.
pub fn branch_base(view: &ClientView, panel: &Panel) -> String {
    let chosen = view
        .model
        .session_in(panel.pane)
        .and_then(|s| s.review_base.clone());
    panel
        .reply
        .as_ref()
        .filter(|_| panel.scope == DiffScope::Branch)
        .and_then(|r| r.base.clone())
        .or(chosen)
        .unwrap_or_else(|| "base".into())
}
