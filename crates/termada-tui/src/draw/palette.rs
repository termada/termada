//! The command palette over the panes.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::{bars, fill, popup, put};
use crate::layout;
use crate::palette;
use crate::view::ClientView;

const TITLE: &str = "Chats, projects and commands (enter opens, esc closes)";

/// The palette's content size for `count` matching entries on `screen`.
fn size(screen: Rect, count: usize) -> (u16, u16) {
    let rows = layout::cells(count).clamp(1, screen.height.saturating_sub(8).max(1));
    (72, rows + 5)
}

/// The palette's list: the matching entries, scrolled so `cursor` shows.
pub fn area(view: &ClientView, screen: Rect, query: &str, cursor: usize) -> bars::ListArea {
    let all = palette::entries(view);
    let count = palette::filter(&all, query).len();
    let outer = bars::popup_rect(screen, size(screen, count));
    let inner = bars::popup_content(outer);
    let rows = Rect {
        y: inner.y + 2,
        height: inner.height.saturating_sub(2),
        ..inner
    };
    bars::ListArea {
        outer,
        rows,
        top: cursor.saturating_sub(usize::from(rows.height).saturating_sub(1)),
        count,
    }
}

/// Draws the palette: what was typed, then the matching entries with their
/// keys, the highlighted one kept in view.
pub fn draw(buf: &mut Buffer, screen: Rect, view: &ClientView, query: &str, cursor: usize) {
    let all = palette::entries(view);
    let found = palette::filter(&all, query);
    let at = area(view, screen, query, cursor);
    let inner = bars::boxed(buf, screen, size(screen, found.len()), TITLE, &view.palette);
    let s = popup::styles(&view.palette);
    let base = s.base;
    let typed = Rect { height: 1, ..inner };
    let col = put(buf, typed, 1, "> ", s.heading);
    let col = put(buf, typed, col, query, base);
    put(buf, typed, col, "█", base);
    let list = at.rows;
    if found.is_empty() {
        put(buf, list, 1, "no matches", s.dim);
        return;
    }
    let shown = usize::from(list.height);
    for (y, (i, entry)) in found
        .iter()
        .enumerate()
        .skip(at.top)
        .take(shown)
        .enumerate()
    {
        let line = Rect {
            y: list.y + layout::cells(y),
            height: 1,
            ..list
        };
        let (style, hint) = if i == cursor {
            (s.selected, s.selected)
        } else {
            (base, s.dim)
        };
        fill(buf, line, " ", style);
        put(buf, line, 1, &entry.title, style);
        let keys = entry.hint.join(" · ");
        let x = line.width.saturating_sub(layout::cols(&keys) + 1);
        put(buf, line, x, &keys, hint);
    }
}
