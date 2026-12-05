//! Pull request feedback triage overlay: inspect failing checks and review
//! comments, toggle which items to include, and send or queue them in Diff.

mod format;

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Clear, Widget};

use super::{fill, popup, put, truncate};
use crate::layout::{self, WidthClass};
use crate::theme::Palette;
use crate::view::{ClientView, FeedbackItem, FeedbackKind, PrFeedbackState};
use format::{detail_heading, detail_lines, format_loc, single_line};

/// Desktop modal widest size.
const MAX_WIDTH: u16 = 118;

/// Desktop modal tallest size.
const MAX_HEIGHT: u16 = 44;

/// What a mouse click inside the PR feedback overlay hits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    /// Clicked outside the overlay box.
    Outside,
    /// Clicked inside the overlay box, off any interactive target.
    Inside,
    /// Clicked directly on the checkbox of visible row `usize`.
    Checkbox(usize),
    /// Clicked on visible row `usize` (outside its checkbox).
    Row(usize),
    /// Clicked the Send button.
    Send,
    /// Clicked the Queue in Diff button.
    Queue,
    /// Clicked the Open in browser button.
    Open,
    /// Clicked the show/hide resolved toggle.
    ToggleAll,
}

/// Which region of the overlay a mouse scroll targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollTarget {
    /// Scroll the item list cursor.
    List,
    /// Scroll the selected item's detail preview.
    Detail,
}

/// One laid-out visible row in the list pane.
#[derive(Debug, Clone, Copy)]
struct ListRow {
    visible_index: usize,
    item_index: usize,
    rect: Rect,
    checkbox: Rect,
}

/// Clickable button rectangles in the action bar.
#[derive(Debug, Clone, Copy, Default)]
struct Buttons {
    send: Option<Rect>,
    queue: Option<Rect>,
    open: Option<Rect>,
    toggle_all: Option<Rect>,
}

/// Geometry of the open PR feedback overlay.
#[derive(Debug)]
pub struct Layout {
    pub outer: Rect,
    narrow: bool,
    pad: u16,
    header: Rect,
    sep1: Rect,
    list: Rect,
    sep2: Rect,
    detail: Rect,
    sep3: Rect,
    actions: Rect,
    hints: Rect,
    rows: Vec<ListRow>,
    buttons: Buttons,
    has_agent: bool,
}

/// True when `pane` currently hosts an agent session that can receive comments.
pub fn pane_has_agent(view: &ClientView, state: &PrFeedbackState) -> bool {
    view.model
        .session_in(state.pane)
        .is_some_and(|s| s.agent.is_some())
}

/// Computes the overlay geometry and interactive hitboxes for `screen`.
pub fn layout(view: &ClientView, screen: Rect, state: &PrFeedbackState) -> Layout {
    let visible = state.visible_indices();
    let narrow = view.width_class == WidthClass::Phone || screen.width < 76;
    let outer = if narrow {
        let top = super::regions(view, screen)
            .header
            .map_or(screen.y, |h| h.bottom());
        Rect {
            x: screen.x,
            y: top,
            width: screen.width,
            height: screen.bottom().saturating_sub(top),
        }
    } else {
        let width = screen
            .width
            .saturating_sub(6)
            .clamp(40, MAX_WIDTH)
            .min(screen.width);
        let height = screen
            .height
            .saturating_sub(4)
            .clamp(16, MAX_HEIGHT)
            .min(screen.height);
        Rect {
            x: screen.x + (screen.width.saturating_sub(width)) / 2,
            y: screen.y + (screen.height.saturating_sub(height)) / 2,
            width,
            height,
        }
    };
    let pad = if narrow { 1 } else { 2 };
    let inner = Rect {
        x: outer.x.saturating_add(1 + pad),
        y: outer.y.saturating_add(1),
        width: outer.width.saturating_sub(2 + 2 * pad),
        height: outer.height.saturating_sub(2),
    };
    let row_at = |offset: u16| Rect {
        x: inner.x,
        y: inner.y.saturating_add(offset),
        width: inner.width,
        height: u16::from(offset < inner.height),
    };
    let header = row_at(0);
    let sep1 = row_at(1);
    let hints = if inner.height >= 1 {
        row_at(inner.height.saturating_sub(1))
    } else {
        Rect::default()
    };
    let actions = if inner.height >= 2 {
        row_at(inner.height.saturating_sub(2))
    } else {
        Rect::default()
    };
    let sep3 = if inner.height >= 3 {
        row_at(inner.height.saturating_sub(3))
    } else {
        Rect::default()
    };

    let chrome = 6u16; // header + sep1 + sep2 + sep3 + actions + hints
    let rem = inner.height.saturating_sub(chrome);
    let list_h = if rem <= 4 {
        rem / 2
    } else {
        let max_list = (rem / 3).clamp(3, 10);
        let desired = layout::cells(visible.len()).clamp(2, max_list);
        desired.min(rem.saturating_sub(4))
    };
    let detail_h = rem.saturating_sub(list_h);

    let list = Rect {
        x: inner.x,
        y: inner.y.saturating_add(2),
        width: inner.width,
        height: list_h,
    };
    let sep2 = Rect {
        x: inner.x,
        y: list.bottom(),
        width: inner.width,
        height: u16::from(list.bottom() < sep3.y),
    };
    let detail = Rect {
        x: inner.x,
        y: sep2.bottom(),
        width: inner.width,
        height: detail_h,
    };

    let capacity = usize::from(list.height);
    let cursor = state.cursor.min(visible.len().saturating_sub(1));
    let start = if capacity == 0 || visible.len() <= capacity {
        0
    } else {
        let max_start = visible.len().saturating_sub(capacity);
        cursor
            .saturating_sub(capacity.saturating_sub(2))
            .min(max_start)
    };
    let rows = (0..capacity)
        .zip(visible.into_iter().enumerate().skip(start))
        .map(|(dy, (visible_index, item_index))| {
            let rect = Rect {
                x: list.x,
                y: list.y.saturating_add(layout::cells(dy)),
                width: list.width,
                height: 1,
            };
            let checkbox = Rect {
                width: 4.min(rect.width),
                ..rect
            };
            ListRow {
                visible_index,
                item_index,
                rect,
                checkbox,
            }
        })
        .collect();

    let has_agent = pane_has_agent(view, state);
    let buttons = place_buttons(actions, state, narrow, has_agent);

    Layout {
        outer,
        narrow,
        pad,
        header,
        sep1,
        list,
        sep2,
        detail,
        sep3,
        actions,
        hints,
        rows,
        buttons,
        has_agent,
    }
}

/// Returns `(max_scroll, page_step)` for the currently selected item's detail
/// pane on `screen`, so keyboard and mouse scrolling stay clamped to real bounds.
pub fn detail_scroll_bounds(
    view: &ClientView,
    screen: Rect,
    state: &PrFeedbackState,
) -> (usize, usize) {
    let l = layout(view, screen, state);
    let height = usize::from(l.detail.height);
    let Some(item) = state.current() else {
        return (0, 4);
    };
    let lines = detail_lines(
        item,
        view.now_ms,
        usize::from(l.detail.width),
        state.expand_details,
        &view.palette,
    );
    let max_scroll = lines.len().saturating_sub(height);
    let page = (height / 2).max(4);
    (max_scroll, page)
}

/// Decides whether a mouse scroll at `at` scrolls the list or the detail pane.
pub fn scroll_target(
    view: &ClientView,
    screen: Rect,
    state: &PrFeedbackState,
    at: Position,
) -> ScrollTarget {
    let l = layout(view, screen, state);
    let list_band = Rect {
        x: l.outer.x,
        y: l.list.y,
        width: l.outer.width,
        height: l.list.height,
    };
    if list_band.contains(at) && state.visible_indices().len() > 1 {
        ScrollTarget::List
    } else {
        ScrollTarget::Detail
    }
}

fn button_labels(state: &PrFeedbackState, narrow: bool) -> (String, &'static str, &'static str) {
    let n = state.checked_visible_count();
    if narrow {
        (format!("[ Send {n} ]"), "[ Queue ]", "[ Open ]")
    } else {
        (
            format!("[ Send {n} to agent ]"),
            "[ Queue in Diff ]",
            "[ Open ]",
        )
    }
}

fn all_toggle_label(state: &PrFeedbackState) -> Option<String> {
    let settled = state.settled_count();
    if settled == 0 {
        return None;
    }
    let automated = state.has_automated_hidden();
    Some(if state.show_all {
        if automated {
            "[ Hide extra ]".to_owned()
        } else {
            "[ Hide resolved ]".to_owned()
        }
    } else if automated {
        format!("[ +{settled} hidden ]")
    } else {
        format!("[ +{settled} resolved ]")
    })
}

fn place_buttons(area: Rect, state: &PrFeedbackState, narrow: bool, has_agent: bool) -> Buttons {
    if area.height == 0 || area.width == 0 {
        return Buttons::default();
    }
    let (send_lbl, queue_lbl, open_lbl) = button_labels(state, narrow);
    let mut x = area.x;
    let right = area.right();
    let mut place = |label: &str| -> Option<Rect> {
        let w = layout::cols(label);
        if x.saturating_add(w) > right {
            return None;
        }
        let rect = Rect {
            x,
            y: area.y,
            width: w,
            height: 1,
        };
        x = x.saturating_add(w + 2);
        Some(rect)
    };
    let send = has_agent.then(|| place(&send_lbl)).flatten();
    let queue = has_agent.then(|| place(queue_lbl)).flatten();
    let open = place(open_lbl);
    let toggle_all = if !narrow {
        all_toggle_label(state).and_then(|lbl| {
            let w = layout::cols(&lbl);
            let at = right.saturating_sub(w);
            (at >= x).then_some(Rect {
                x: at,
                y: area.y,
                width: w,
                height: 1,
            })
        })
    } else {
        None
    };
    Buttons {
        send,
        queue,
        open,
        toggle_all,
    }
}

/// Hit-tests `at` against the open PR feedback overlay.
pub fn hit(view: &ClientView, screen: Rect, state: &PrFeedbackState, at: Position) -> Hit {
    let l = layout(view, screen, state);
    if !l.outer.contains(at) {
        return Hit::Outside;
    }
    if l.buttons.send.is_some_and(|r| r.contains(at)) {
        return Hit::Send;
    }
    if l.buttons.queue.is_some_and(|r| r.contains(at)) {
        return Hit::Queue;
    }
    if l.buttons.open.is_some_and(|r| r.contains(at)) {
        return Hit::Open;
    }
    if l.buttons.toggle_all.is_some_and(|r| r.contains(at)) {
        return Hit::ToggleAll;
    }
    for row in &l.rows {
        let wide = widen(row.rect, l.pad);
        if wide.contains(at) {
            if row.checkbox.contains(at) {
                return Hit::Checkbox(row.visible_index);
            }
            return Hit::Row(row.visible_index);
        }
    }
    Hit::Inside
}

fn widen(row: Rect, pad: u16) -> Rect {
    let extra = pad.saturating_sub(1);
    Rect {
        x: row.x.saturating_sub(extra),
        width: row.width.saturating_add(2 * extra),
        ..row
    }
}

/// Draws the PR feedback triage overlay.
pub fn draw(buf: &mut Buffer, screen: Rect, view: &ClientView, state: &PrFeedbackState) {
    let l = layout(view, screen, state);
    let p = view.palette;
    Clear.render(l.outer, buf);
    if popup::card(buf, l.outer, &p).is_none() {
        return;
    }
    let bg = Style::new().bg(p.panel_bg);
    let text = bg.fg(p.text);
    let bold = text.add_modifier(Modifier::BOLD);
    let dim = bg.fg(p.overlay0);
    let sep_style = bg.fg(p.surface1);

    // Header row.
    let visible_total = state.visible_indices().len();
    let checked = state.checked_visible_count();
    let right_text = if l.narrow {
        format!("{checked}/{visible_total}")
    } else {
        format!("{checked}/{visible_total} selected")
    };
    let right_w = layout::cols(&right_text);
    let title_room = usize::from(l.header.width.saturating_sub(right_w + 2));
    let title = if l.narrow {
        format!("#{} {}", state.pr_number, state.pr_title)
    } else {
        format!("PR #{} · {}", state.pr_number, state.pr_title)
    };
    put(buf, l.header, 0, &truncate(&title, title_room), bold);
    let right_x = l.header.width.saturating_sub(right_w);
    put(buf, l.header, right_x, &right_text, dim);

    // Top divider.
    fill(buf, l.sep1, "─", sep_style);

    // List rows.
    let cursor = state.cursor.min(visible_total.saturating_sub(1));
    if l.rows.is_empty() {
        let empty = if state.settled_count() > 0 && !state.show_all {
            "No open feedback (press a to show resolved)"
        } else {
            "No feedback items"
        };
        put(
            buf,
            l.list,
            0,
            &truncate(empty, usize::from(l.list.width)),
            dim,
        );
    } else {
        for row in &l.rows {
            let Some(item) = state.items.get(row.item_index) else {
                continue;
            };
            let selected = row.visible_index == cursor;
            draw_list_row(buf, row.rect, l.pad, item, selected, l.narrow, &p);
        }
    }

    // Middle divider + selected item caption.
    fill(buf, l.sep2, "─", sep_style);
    if let Some(item) = state.current() {
        let caption = format!(" {} ", detail_heading(item, l.narrow));
        let max = usize::from(l.sep2.width.saturating_sub(2));
        put(buf, l.sep2, 1, &truncate(&caption, max), bg.fg(p.subtext0));
    }

    // Detail preview pane.
    if let Some(item) = state.current() {
        let lines = detail_lines(
            item,
            view.now_ms,
            usize::from(l.detail.width),
            state.expand_details,
            &p,
        );
        let visible_h = usize::from(l.detail.height);
        let max_scroll = lines.len().saturating_sub(visible_h);
        let scroll = state.detail_scroll.min(max_scroll);
        for (dy, spans) in lines.iter().skip(scroll).take(visible_h).enumerate() {
            let row = Rect {
                y: l.detail.y.saturating_add(layout::cells(dy)),
                height: 1,
                ..l.detail
            };
            let mut x = 0u16;
            for (seg, style) in spans {
                let room = usize::from(row.width.saturating_sub(x));
                if room == 0 {
                    break;
                }
                x = put(buf, row, x, &truncate(seg, room), *style);
            }
        }
        if max_scroll > 0 && visible_h > 0 {
            let from = scroll + 1;
            let to = (scroll + visible_h).min(lines.len());
            let scroll_hint = if l.narrow {
                format!(" {from}-{to}/{} ", lines.len())
            } else {
                format!(" {from}–{to} / {} · PgUp/PgDn ", lines.len())
            };
            let w = layout::cols(&scroll_hint);
            if l.sep2.width > w + 4 {
                put(buf, l.sep2, l.sep2.width - w - 1, &scroll_hint, dim);
            }
        }
    }

    // Footer divider & buttons.
    fill(buf, l.sep3, "─", sep_style);
    draw_buttons(buf, &l, state, &p);

    // Hint bar.
    let hints = if l.has_agent {
        if l.narrow {
            "Space ✓ · s send · q queue · a all · Esc"
        } else {
            "↑↓ move · Space toggle · A all · e details · Enter/s send · q queue · o open · a hidden · Esc"
        }
    } else if l.narrow {
        "↑↓ move · o open · a all · Esc close"
    } else {
        "↑↓ move · e details · o open in browser · a hidden · Esc close"
    };
    put(
        buf,
        l.hints,
        0,
        &truncate(hints, usize::from(l.hints.width)),
        dim,
    );
}

fn draw_list_row(
    buf: &mut Buffer,
    rect: Rect,
    pad: u16,
    item: &FeedbackItem,
    selected: bool,
    narrow: bool,
    p: &Palette,
) {
    let row_bg = if selected { p.surface0 } else { p.panel_bg };
    if selected {
        fill(buf, widen(rect, pad), " ", Style::new().bg(row_bg));
    }
    let base = Style::new().bg(row_bg);
    let box_str = if item.checked { "[✓]" } else { "[ ]" };
    let box_style = if item.checked {
        base.fg(p.accent).add_modifier(Modifier::BOLD)
    } else {
        base.fg(p.overlay0)
    };
    let mut x = put(buf, rect, 0, box_str, box_style);
    x = put(buf, rect, x, " ", base);
    let room = |x: u16| usize::from(rect.width.saturating_sub(x));

    match &item.kind {
        FeedbackKind::Check { name } => {
            x = put(buf, rect, x, "✗ ", base.fg(p.red));
            x = put(
                buf,
                rect,
                x,
                &truncate(name, room(x)),
                base.fg(p.text).add_modifier(Modifier::BOLD),
            );
            if !narrow && room(x) > 4 {
                put(
                    buf,
                    rect,
                    x,
                    &truncate("  failing check", room(x)),
                    base.fg(p.overlay0),
                );
            }
        }
        FeedbackKind::Inline {
            author,
            path,
            line,
            resolved,
            outdated,
            ..
        } => {
            let loc = format_loc(path, *line, narrow);
            let author_style = if *resolved || *outdated {
                base.fg(p.overlay0)
            } else {
                base.fg(p.text).add_modifier(Modifier::BOLD)
            };
            x = put(buf, rect, x, &truncate(author, room(x)), author_style);
            x = put(buf, rect, x, " · ", base.fg(p.overlay0));
            let loc_style = if *resolved || *outdated {
                base.fg(p.overlay0)
            } else {
                base.fg(p.blue)
            };
            x = put(buf, rect, x, &truncate(&loc, room(x)), loc_style);
            if *resolved && room(x) > 3 {
                x = put(
                    buf,
                    rect,
                    x,
                    &truncate(" [resolved]", room(x)),
                    base.fg(p.overlay0),
                );
            } else if *outdated && room(x) > 3 {
                x = put(
                    buf,
                    rect,
                    x,
                    &truncate(" [outdated]", room(x)),
                    base.fg(p.overlay0),
                );
            }
            if !narrow && room(x) > 6 {
                let snippet = single_line(&item.body);
                if !snippet.is_empty() {
                    put(
                        buf,
                        rect,
                        x,
                        &truncate(&format!("  {snippet}"), room(x)),
                        base.fg(if selected { p.text } else { p.subtext0 }),
                    );
                }
            }
        }
        FeedbackKind::Conversation { author, automated } => {
            let author_style = if *automated {
                base.fg(p.overlay0)
            } else {
                base.fg(p.text).add_modifier(Modifier::BOLD)
            };
            x = put(buf, rect, x, &truncate(author, room(x)), author_style);
            if *automated && room(x) > 5 {
                x = put(
                    buf,
                    rect,
                    x,
                    &truncate(" [bot]", room(x)),
                    base.fg(p.overlay0),
                );
            }
            x = put(buf, rect, x, " · ", base.fg(p.overlay0));
            let snippet = single_line(&item.body);
            put(
                buf,
                rect,
                x,
                &truncate(&snippet, room(x)),
                base.fg(if selected { p.text } else { p.subtext0 }),
            );
        }
    }
}

fn draw_buttons(buf: &mut Buffer, l: &Layout, state: &PrFeedbackState, p: &Palette) {
    let (send_lbl, queue_lbl, open_lbl) = button_labels(state, l.narrow);
    let checked = state.checked_visible_count();
    let active_send = if checked > 0 {
        Style::new()
            .fg(p.on_accent())
            .bg(p.accent)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::new().fg(p.overlay0).bg(p.surface0)
    };
    let secondary = Style::new().fg(p.text).bg(p.surface0);
    let disabled = Style::new().fg(p.overlay0).bg(p.surface0);

    if let Some(rect) = l.buttons.send {
        put(buf, rect, 0, &send_lbl, active_send);
    }
    if let Some(rect) = l.buttons.queue {
        put(
            buf,
            rect,
            0,
            queue_lbl,
            if checked > 0 { secondary } else { disabled },
        );
    }
    if let Some(rect) = l.buttons.open {
        put(buf, rect, 0, open_lbl, secondary);
    }
    if let (Some(rect), Some(lbl)) = (l.buttons.toggle_all, all_toggle_label(state)) {
        put(
            buf,
            rect,
            0,
            &lbl,
            Style::new().fg(p.subtext0).bg(p.panel_bg),
        );
    }
    if !l.has_agent
        && let Some(open_rect) = l.buttons.open
    {
        let after = open_rect.right().saturating_add(2);
        if after < l.actions.right() {
            let note_area = Rect {
                x: after,
                y: l.actions.y,
                width: l.actions.right().saturating_sub(after),
                height: 1,
            };
            put(
                buf,
                note_area,
                0,
                &truncate("no agent in this pane", usize::from(note_area.width)),
                Style::new().fg(p.overlay0).bg(p.panel_bg),
            );
        }
    }
}
