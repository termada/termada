//! What the review panel draws over itself: the key line at its foot, its
//! key list, and the scope menu, all inside the panel so the agent's pane
//! stays in sight.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use unicode_width::UnicodeWidthStr;

use super::bars::ListArea;
use super::{dim, popup, put, truncate};
use crate::action::Action;
use crate::control::menu_rows;
use crate::layout;
use crate::panel::{Panel, PanelRow, PanelTab};
use crate::view::{ClientView, ScopePage};

/// Keys every tab shares, last in its key list.
const SHARED: &[(&str, &str)] = &[
    ("tab 1-3", "next tab, a tab by number"),
    ("?", "this list"),
    ("esc", "back to the pane"),
    ("q", "close the panel"),
];

/// Every key of `tab` but the shared ones, for the panel's key list.
fn keys_of(tab: PanelTab) -> &'static [(&'static str, &'static str)] {
    match tab {
        PanelTab::Diff => &[
            ("j k ↓ ↑", "move a line"),
            ("n N", "next, previous file"),
            ("/", "filter files by path"),
            ("g G", "top, end"),
            ("pgdn pgup ^d ^u", "a page / half page"),
            ("← →", "scroll sideways"),
            ("⏎ o", "open or close the file"),
            ("⏎", "on ⋯ lines: show or hide the unchanged lines"),
            ("z", "open every file, or close them; kept"),
            ("v", "mark the file viewed, or unmark it"),
            ("s", "scope menu"),
            (
                "w",
                "worktree: follow the agent, or pick one or another agent",
            ),
            ("< >", "previous, next worktree"),
            ("t", "latest turn"),
            ("[ ]", "older, newer turn"),
            ("u", "uncommitted changes"),
            ("b", "changes vs base; again, pick the base"),
            ("d", "side by side, in every panel"),
            ("f", "cover the panes, or sit beside them"),
            ("l", "hide or show the list of files"),
            ("W", "wrap long lines of code, or cut them"),
            ("i", "hide or show whitespace changes"),
            ("e", "edit the file at the line"),
            ("V", "select lines"),
            ("c", "comment on the line, lines or file"),
            ("x", "delete the comment"),
            ("S", "send the comments to the agent"),
            ("space", "stage or unstage the file"),
            ("A", "stage every file"),
            ("C", "commit"),
            ("P", "push"),
            ("O", "open a pull request"),
            ("R", "restore the turn's files"),
            ("E", "restore, and put the turn's prompt back"),
            ("U", "undo the restore"),
            ("r", "refresh"),
        ],
        PanelTab::Files => &[
            ("j k ↓ ↑", "move"),
            ("⏎", "open the file, open or close the folder"),
            ("→ ←", "open, close the folder; ← to its folder"),
            ("/", "search every file"),
            ("n N", "next, previous file, in an open file"),
            ("z", "open every folder, or close them all"),
            ("c", "changed files only"),
            ("h", "history: branches and commits"),
            ("w", "back to the worktree"),
            ("t [ ]", "latest, older, newer turn"),
            ("e", "edit the file"),
            ("r", "refresh"),
        ],
        PanelTab::Processes => &[
            ("j k ↓ ↑", "move"),
            ("⏎ o", "open its page in the browser"),
            ("x", "stop the command"),
            ("r", "refresh"),
        ],
        PanelTab::PullRequest => &[
            ("h l ← →", "switch Summary / Timeline / Code"),
            ("[ ]", "previous, next PR"),
            ("j k ↓ ↑", "scroll or move"),
            ("pgdn pgup ^d ^u", "page / half page"),
            ("n N", "next, previous file (Code)"),
            ("/", "filter files by path (Code)"),
            ("W", "wrap or cut long lines (Code)"),
            ("z", "fold or unfold all files (Code)"),
            ("J K", "scroll comment detail (Timeline)"),
            ("space x", "toggle feedback item"),
            ("A", "toggle all visible items"),
            ("a", "show or hide resolved and bots"),
            ("e", "expand or collapse details"),
            (
                "s ⏎",
                "send selected feedback to agent (or fold file in Code)",
            ),
            ("Q", "queue selected feedback in Diff"),
            ("m", "primary action (merge / ready / conflicts)"),
            ("M", "pick merge method"),
            (".", "more pull request actions"),
            ("o", "open on GitHub"),
            ("r", "refresh"),
        ],
    }
}

/// The key line's entries, as (key, what it does). Without the keys the
/// panel names the key that gives them to it; with them, the tab's main
/// keys, then `esc`, `?` and `q`, the last two kept however narrow.
pub fn key_hints(view: &ClientView, panel: &Panel) -> Vec<(String, &'static str)> {
    if !panel.focused {
        return view
            .keymap
            .shown_for(Action::DiffPanel)
            .into_iter()
            .next()
            .map(|key| vec![(key, "review")])
            .unwrap_or_default();
    }
    let own: &[(&str, &'static str)] = match panel.tab {
        PanelTab::Files if panel.files.searching => {
            return vec![("⏎".into(), "open"), ("esc".into(), "done")];
        }
        PanelTab::Files if panel.files.open.is_some() => &[("n N", "next file"), ("e", "edit")],
        PanelTab::Files if panel.files.history.is_some() => &[("⏎", "browse")],
        PanelTab::Files if panel.files.opens_all() == Some(true) => &[
            ("⏎", "open"),
            ("/", "search"),
            ("z", "open all"),
            ("c", "changed"),
        ],
        PanelTab::Files if panel.files.opens_all() == Some(false) => &[
            ("⏎", "open"),
            ("/", "search"),
            ("z", "close all"),
            ("c", "changed"),
        ],
        PanelTab::Files => &[("⏎", "open"), ("/", "search"), ("c", "changed")],
        // The header's buttons show the scope, worktree, fold and layout;
        // with no files there is nothing to open, mark or comment on.
        PanelTab::Diff if panel.filtering => {
            return vec![("⏎".into(), "done"), ("esc".into(), "clear")];
        }
        PanelTab::Diff if panel.rows.is_empty() => &[],
        PanelTab::Diff
            if matches!(panel.rows.get(panel.cursor), Some(PanelRow::Comment { .. })) =>
        {
            &[("c", "edit"), ("x", "delete"), ("S", "send")]
        }
        PanelTab::Diff if panel.all_open => &[("⏎", "close"), ("v", "viewed"), ("c", "comment")],
        PanelTab::Diff => &[("⏎", "open"), ("v", "viewed"), ("c", "comment")],
        PanelTab::Processes => &[("⏎", "open"), ("x", "stop")],
        PanelTab::PullRequest if panel.pr.as_ref().is_some_and(|t| t.checks.is_some()) => &[
            ("↑↓", "step"),
            ("⏎", "log"),
            ("s", "send"),
            ("R", "rerun"),
            ("esc", "back"),
        ],
        PanelTab::PullRequest => match panel.pr.as_ref().map(|p| {
            (
                p.sub_tab,
                p.code.filtering,
                matches!(
                    p.confirm,
                    Some(crate::panel::PrConfirm::Merge {
                        auto_allowed: true,
                        ..
                    })
                ),
                p.confirm.is_some(),
            )
        }) {
            Some((_, _, true, true)) => {
                return vec![
                    ("⏎".into(), "confirm"),
                    ("a".into(), "auto-merge"),
                    ("esc".into(), "cancel"),
                ];
            }
            Some((_, _, false, true)) => {
                return vec![("⏎".into(), "confirm"), ("esc".into(), "cancel")];
            }
            Some((crate::panel::PrSubTab::Code, true, _, _)) => {
                return vec![("⏎".into(), "done"), ("esc".into(), "clear")];
            }
            Some((crate::panel::PrSubTab::Timeline, _, _, _)) => &[
                ("h/l", "tab"),
                ("c", "checks"),
                ("space", "toggle"),
                ("s", "send"),
                ("m", "merge"),
                ("o", "github"),
            ],
            Some((crate::panel::PrSubTab::Code, _, _, _)) => &[
                ("h/l", "tab"),
                ("n/N", "file"),
                ("/", "filter"),
                ("z", "fold all"),
                ("W", "wrap"),
            ],
            _ => &[
                ("h/l", "tab"),
                ("c", "checks"),
                ("m", "merge"),
                ("o", "github"),
                ("r", "refresh"),
            ],
        },
    };
    own.iter()
        .copied()
        .chain([("esc", "pane"), ("?", "keys"), ("q", "close")])
        .map(|(key, what)| (key.to_owned(), what))
        .collect()
}

/// Draws the key line in `area`, dropping entries before the last two
/// until it fits.
pub fn key_line(buf: &mut Buffer, area: Rect, view: &ClientView, panel: &Panel) {
    let mut hints = key_hints(view, panel);
    let width = |hints: &[(String, &str)]| -> usize {
        hints
            .iter()
            .map(|(key, what)| key.width() + 1 + what.width() + 2)
            .sum::<usize>()
    };
    while width(&hints) > usize::from(area.width) && hints.len() > 2 {
        hints.remove(hints.len() - 3);
    }
    let mut col = 1;
    for (key, what) in &hints {
        col = put(
            buf,
            area,
            col,
            key,
            Style::new().add_modifier(Modifier::BOLD),
        );
        col = put(buf, area, col + 1, what, dim());
        col += 2;
    }
}

/// The panel's key list for its tab, in a box inside `panel_area`.
pub fn keys_popup(buf: &mut Buffer, panel_area: Rect, view: &ClientView, panel: &Panel) {
    let rows: Vec<(&str, &str)> = keys_of(panel.tab).iter().chain(SHARED).copied().collect();
    let keys_width = rows.iter().map(|(k, _)| k.width()).max().unwrap_or(0);
    let width = panel_area.width.saturating_sub(2).min(60);
    let height = panel_area
        .height
        .saturating_sub(2)
        .min(layout::cells(rows.len() + 4));
    let rect = Rect {
        x: panel_area.x + (panel_area.width - width) / 2,
        y: panel_area.y + 1,
        width,
        height,
    };
    let Some(inner) = popup::frame(buf, rect, &view.palette) else {
        return;
    };
    let s = popup::styles(&view.palette);
    let line = |y: u16| Rect {
        y,
        height: 1,
        ..inner
    };
    let title = format!("{} keys", panel.tab.label());
    put(buf, line(inner.y), 1, &title, s.heading);
    let close = "any key closes";
    let at = inner.width.saturating_sub(layout::cells(close.width() + 1));
    put(buf, line(inner.y), at, close, s.dim);
    let room = usize::from(inner.height.saturating_sub(2));
    let shown = if rows.len() > room {
        room.saturating_sub(1)
    } else {
        rows.len()
    };
    let what_col = layout::cells(keys_width + 3);
    let what_room = usize::from(inner.width.saturating_sub(what_col + 1));
    for ((key, what), y) in rows.iter().take(shown).zip(inner.y + 2..) {
        put(buf, line(y), 1, key, s.key);
        put(buf, line(y), what_col, &truncate(what, what_room), s.base);
    }
    if shown < rows.len() {
        let more = format!("+{} more; make the window taller", rows.len() - shown);
        let y = inner.y + 2 + layout::cells(shown);
        put(buf, line(y), 1, &more, s.dim);
    }
}

/// Where the scope menu's `page` goes: a box inside the panel, under the
/// scope button, as tall as its rows allow, scrolled to keep `cursor` in
/// sight. `None` without a panel on screen.
pub fn scope_menu_area(
    view: &ClientView,
    screen: Rect,
    page: &ScopePage,
    cursor: usize,
) -> Option<ListArea> {
    let rect = super::regions(view, screen).panel?;
    let panel = view.panel()?;
    let header = super::panel::parts(view, panel, rect).header;
    let count = menu_rows(view, page).len();
    let top = header.bottom();
    let room = rect.bottom().saturating_sub(top + 1);
    let width = rect.width.saturating_sub(2).min(64);
    // The box's borders and the title row.
    let height = layout::cells(count + 3).min(room);
    let outer = Rect {
        x: rect.x + 1,
        y: top,
        width,
        height,
    };
    let rows = Rect {
        x: outer.x + 1,
        y: outer.y + 2,
        width: outer.width.saturating_sub(2),
        height: outer.height.saturating_sub(3),
    };
    let visible = usize::from(rows.height.max(1));
    let top = cursor
        .saturating_sub(visible - 1)
        .min(count.saturating_sub(visible));
    Some(ListArea {
        outer,
        rows,
        top,
        count,
    })
}

/// The scope menu's `page`, inside the panel.
pub fn scope_menu(
    buf: &mut Buffer,
    screen: Rect,
    view: &ClientView,
    page: &ScopePage,
    cursor: usize,
) {
    let Some(area) = scope_menu_area(view, screen, page, cursor) else {
        return;
    };
    if popup::frame(buf, area.outer, &view.palette).is_none() {
        return;
    }
    let s = popup::styles(&view.palette);
    let title_line = Rect {
        y: area.outer.y + 1,
        height: 1,
        ..area.rows
    };
    let (title, hint) = match page {
        ScopePage::Main => ("Show".to_owned(), "⏎ pick · esc close"),
        ScopePage::Turns => ("‹ Turns".to_owned(), "⏎ pick · ← back"),
        ScopePage::Worktrees => ("Worktree".to_owned(), "1–9 pick · esc close"),
        ScopePage::Bases { query, .. } if query.is_empty() => {
            ("‹ Base: type to filter".to_owned(), "⏎ pick · ← back")
        }
        ScopePage::Bases { query, .. } => (format!("‹ Base: {query}▏"), "⏎ pick · ← back"),
    };
    put(buf, title_line, 1, &title, s.heading);
    let at = title_line
        .width
        .saturating_sub(layout::cells(hint.width() + 1));
    if at > layout::cells(title.width() + 2) {
        put(buf, title_line, at, hint, s.dim);
    }
    let rows = menu_rows(view, page);
    // Details line up after the widest label, up to half the box.
    let widest = rows.iter().map(|r| r.label.width()).max().unwrap_or(0);
    let detail_col = layout::cells(widest + 4).min(area.rows.width / 2);
    for (i, row) in rows.iter().enumerate().skip(area.top) {
        let Some(y) = u16::try_from(i - area.top)
            .ok()
            .filter(|y| *y < area.rows.height)
        else {
            break;
        };
        let line = Rect {
            y: area.rows.y + y,
            height: 1,
            ..area.rows
        };
        let selected = i == cursor;
        let (text, detail) = if selected {
            (s.selected, s.selected)
        } else if row.unusable.is_some() {
            (s.dim, s.dim)
        } else {
            (s.base, s.dim)
        };
        super::fill(buf, line, " ", text);
        put(buf, line, 0, if row.current { "●" } else { " " }, text);
        let end = put(buf, line, 2, &row.label, text);
        let note = row.unusable.as_deref().unwrap_or(&row.detail);
        let col = detail_col.max(end + 2);
        let room = usize::from(line.width.saturating_sub(col + 1));
        if room > 3 && !note.is_empty() {
            put(buf, line, col, &truncate(note, room), detail);
        }
    }
}
