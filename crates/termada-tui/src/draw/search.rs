//! A search's results over the panes: what is still awaited or left
//! out, then each matching line under its pane, the highlighted one
//! reversed.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::bars::{ListArea, boxed, popup_content, popup_rect};
use super::{fill, popup, put};
use crate::layout;
use crate::view::{ClientView, Found};

const WIDTH: u16 = 112;
const FOOTER: &str = "Enter copy mode there · Esc close";

/// The notes above the lines.
fn notes(found: &Found) -> Vec<String> {
    let mut out = Vec::new();
    if !found.waiting.is_empty() {
        out.push(format!("searching {}…", found.waiting.join(", ")));
    }
    if !found.unreached.is_empty() {
        out.push(format!("not reached: {}", found.unreached.join(", ")));
    }
    if found.waiting.is_empty() && found.lines.is_empty() {
        out.push("no lines match".into());
    }
    if found.more {
        out.push("more lines matched than are shown".into());
    }
    out
}

/// Where a line is: its machine when more than one was asked, its
/// workspace, and its pane.
fn place(view: &ClientView, found: &Found, machine: &str, pane: termada_proto::PaneId) -> String {
    let workspace = view
        .model
        .panes
        .get(&pane)
        .and_then(|p| view.model.tabs.get(&p.tab))
        .and_then(|t| view.model.workspaces.get(&t.workspace))
        .map_or("?", |w| w.label.as_str());
    let label = view.pane_label(pane);
    if found.machines > 1 {
        format!("{machine} › {workspace} › {label}")
    } else {
        format!("{workspace} › {label}")
    }
}

/// The box's content size for `found`.
fn size(found: &Found) -> (u16, u16) {
    let notes = notes(found);
    let body = notes.len() + usize::from(!notes.is_empty()) + found.lines.len();
    (WIDTH, layout::cells(body).saturating_add(5))
}

/// The found lines' area, under the notes and scrolled so the highlighted
/// line shows.
pub fn area(screen: Rect, found: &Found) -> ListArea {
    let notes = notes(found);
    let outer = popup_rect(screen, size(found));
    let inner = popup_content(outer);
    let above = layout::cells(notes.len() + usize::from(!notes.is_empty()));
    let rows = Rect {
        y: inner.y + above,
        height: inner.height.saturating_sub(2).saturating_sub(above),
        ..inner
    };
    ListArea {
        outer,
        rows,
        top: (found.cursor + 1).saturating_sub(usize::from(rows.height)),
        count: found.lines.len(),
    }
}

/// The results over the panes, scrolled so the highlighted line shows.
pub fn draw(buf: &mut Buffer, screen: Rect, view: &ClientView, found: &Found) {
    let notes = notes(found);
    let title = format!("Search: {}", found.query);
    let inner = boxed(buf, screen, size(found), &title, &view.palette);
    let s = popup::styles(&view.palette);
    let base = s.base;
    let row_at = |y: u16| Rect {
        y: inner.y + y,
        height: 1,
        ..inner
    };
    let mut y = 0u16;
    for note in &notes {
        put(buf, row_at(y), 0, note, s.dim);
        y += 1;
    }
    if !notes.is_empty() {
        y += 1;
    }
    let list = area(screen, found);
    let (rows, skip) = (usize::from(list.rows.height), list.top);
    for (i, (machine, line)) in found.lines.iter().enumerate().skip(skip).take(rows) {
        let row = row_at(y);
        let (style, place_style) = if i == found.cursor {
            (s.selected, s.selected)
        } else {
            (base, s.key)
        };
        fill(buf, row, " ", style);
        let col = put(
            buf,
            row,
            0,
            &place(view, found, machine, line.pane),
            place_style,
        );
        put(buf, row, col + 2, line.line.trim_start(), style);
        y += 1;
    }
    let footer = row_at(inner.height.saturating_sub(1));
    put(buf, footer, 0, FOOTER, s.dim);
}
