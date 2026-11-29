//! The Plugins page: lines about what it shows, then its rows, scrolled
//! to keep the highlighted one in view, then the highlighted listing's
//! description and the keys. Drawing and the mouse share [`area`].

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use unicode_width::UnicodeWidthStr;

use super::bars::{ListArea, boxed, popup_content, popup_rect};
use super::{fill, popup, put, wrap};
use crate::layout;
use crate::plugins_page::{self, Row, Tone};
use crate::view::{ClientView, PluginsAt, PluginsPage};

/// The box's width with room to spare; a phone gets its own width.
const WIDTH: u16 = 72;

/// Most lines a listing's description takes.
const DESCRIPTION_LINES: usize = 2;

/// What the page draws, wrapped to the box.
struct Shape {
    above: Vec<(String, Tone)>,
    rows: Vec<Row>,
    below: Vec<String>,
}

fn shape(view: &ClientView, page: &PluginsPage, screen: Rect) -> Shape {
    let width = usize::from(popup_rect(screen, (WIDTH, 0)).width.saturating_sub(4)).max(1);
    let above = plugins_page::header(view, page)
        .into_iter()
        .flat_map(|(text, tone)| wrap(&text, width).into_iter().map(move |l| (l, tone)))
        .collect();
    let keys = match page.at {
        PluginsAt::List => "enter open · esc close",
        PluginsAt::Plugin(_) => "enter choose · esc back",
        PluginsAt::Browse => "enter install · esc back",
    };
    let below = plugins_page::description(page)
        .map(|d| wrap(d, width))
        .unwrap_or_default()
        .into_iter()
        .take(DESCRIPTION_LINES)
        .chain(std::iter::once(keys.to_owned()))
        .collect();
    Shape {
        above,
        rows: plugins_page::rows(view, page),
        below,
    }
}

/// The content height `shape` asks for: the lines above and a blank one
/// when there are any, the rows, a blank line, and the lines below.
fn height(s: &Shape) -> usize {
    let gap = usize::from(!s.above.is_empty());
    s.above.len() + gap + s.rows.len().max(1) + 1 + s.below.len()
}

/// The box and where its rows show, scrolled so the highlighted row does.
pub fn area(view: &ClientView, screen: Rect, page: &PluginsPage) -> ListArea {
    let s = shape(view, page, screen);
    rows_area(screen, page, &s)
}

fn rows_area(screen: Rect, page: &PluginsPage, s: &Shape) -> ListArea {
    let outer = popup_rect(screen, (WIDTH, layout::cells(height(s)).saturating_add(3)));
    let content = popup_content(outer);
    let above = layout::cells(s.above.len() + usize::from(!s.above.is_empty()));
    let below = layout::cells(s.below.len() + 1);
    let rows = Rect {
        y: content.y + above.min(content.height),
        height: content.height.saturating_sub(above + below).max(1),
        ..content
    };
    ListArea {
        outer,
        rows,
        top: page
            .cursor
            .saturating_sub(usize::from(rows.height).saturating_sub(1)),
        count: s.rows.len(),
    }
}

/// Draws the page.
pub fn draw(buf: &mut Buffer, screen: Rect, view: &ClientView, page: &PluginsPage) {
    let s = shape(view, page, screen);
    let at = rows_area(screen, page, &s);
    let title = plugins_page::title(view, page);
    let content = boxed(
        buf,
        screen,
        (WIDTH, layout::cells(height(&s)).saturating_add(3)),
        &title,
        &view.palette,
    );
    let st = popup::styles(&view.palette);
    let line = |y: u16| Rect {
        y,
        height: 1,
        ..content
    };
    for (y, (text, tone)) in s.above.iter().enumerate() {
        let y = content.y + layout::cells(y);
        if y >= at.rows.y {
            break;
        }
        let style = match tone {
            Tone::Plain => st.base,
            Tone::Dim => st.dim,
            Tone::Error => st.error,
        };
        put(buf, line(y), 0, text, style);
    }
    for (y, (i, row)) in s
        .rows
        .iter()
        .enumerate()
        .skip(at.top)
        .take(usize::from(at.rows.height))
        .enumerate()
    {
        let r = line(at.rows.y + layout::cells(y));
        let selected = i == page.cursor;
        let style = if selected { st.selected } else { st.base };
        fill(buf, r, " ", style);
        let hint_cols = u16::try_from(row.hint.width()).unwrap_or(u16::MAX);
        let hint_at = r.width.saturating_sub(hint_cols.saturating_add(1));
        // The label gives way to the hint, which says the row's state.
        let label_room = Rect {
            width: hint_at.saturating_sub(1).max(1),
            ..r
        };
        put(buf, label_room, 1, &row.label, style);
        if !row.hint.is_empty() && hint_at > 1 {
            put(
                buf,
                r,
                hint_at,
                &row.hint,
                if selected { style } else { st.dim },
            );
        }
    }
    let bottom = content.y + content.height;
    let first = bottom.saturating_sub(layout::cells(s.below.len()));
    for (y, text) in s.below.iter().enumerate() {
        let y = first + layout::cells(y);
        if y >= at.rows.y + at.rows.height {
            put(buf, line(y), 0, text, st.dim);
        }
    }
}
