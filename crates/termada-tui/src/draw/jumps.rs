//! The strip down an agent pane's left edge, one short bar per message you
//! sent, and the card a hovered bar shows: your message and the agent's
//! reply.
//!
//! Evenly spaced bars in a cluster centred down the edge, one row apart,
//! bars on screen brighter, bars near the pointer wider, previous and next
//! arrows, and a borderless card.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use termada_proto::PaneId;

use super::{fill, put, truncate, wrap};
use crate::theme::Palette;
use crate::view::{Chat, ClientView};

/// Columns the strip keeps: a gap, the bars at their widest, a gap.
pub const WIDTH: u16 = 4;

/// Narrower panes keep every column for the program.
pub const MIN_PANE_WIDTH: u16 = 60;

/// The card's widest, padding included.
const CARD_WIDTH: u16 = 52;

/// True when a pane drawn in `area` shows the strip for `chat`: two or
/// more messages.
pub fn shows(chat: &Chat, area: Rect) -> bool {
    chat.messages.len() >= 2 && area.width >= MIN_PANE_WIDTH && area.height >= 6
}

/// The part of `area` left to the program beside the strip.
pub fn program(area: Rect) -> Rect {
    Rect {
        x: area.x + WIDTH,
        width: area.width.saturating_sub(WIDTH),
        ..area
    }
}

/// The row each of `n` messages' bars sits on: one row apart, the cluster
/// centred in a strip `height` tall, squeezed (bars sharing rows) when
/// there are more messages than rows. The arrows keep a row above and
/// below.
pub fn tick_rows(n: usize, height: u16) -> Vec<u16> {
    let room = usize::from(height.saturating_sub(2)).max(1);
    let span = n.min(room);
    let top = (usize::from(height) - span) / 2;
    (0..n)
        .map(|i| {
            let step = if n > 1 {
                (i * (span - 1) + (n - 1) / 2) / (n - 1)
            } else {
                0
            };
            u16::try_from(top + step).unwrap_or(0)
        })
        .collect()
}

/// The rows of the previous and next arrows in a strip `height` tall, when
/// there is room for them.
pub fn arrow_rows(n: usize, height: u16) -> (Option<u16>, Option<u16>) {
    let rows = tick_rows(n, height);
    let first = rows.first().copied().unwrap_or(0);
    let last = rows.last().copied().unwrap_or(0);
    (
        first.checked_sub(1),
        (last + 1 < height).then_some(last + 1),
    )
}

/// The messages `pane` shows in `program` (its part beside the strip) and
/// their rows there.
pub fn seen(view: &ClientView, pane: PaneId, chat: &Chat, program: Rect) -> Vec<(usize, u16)> {
    let Some(screen) = view.screens.get(&pane) else {
        return Vec::new();
    };
    let (_, oy) = super::pan(screen, program);
    let prompts = crate::jumps::prompts(screen, oy, program.height);
    crate::jumps::seen(&chat.keys, &prompts, chat.current)
}

/// A bar by its distance from the hovered one: full, two thirds and a
/// third, in half cells; dashed for a message from before a compaction.
fn bar(distance: Option<usize>, compacted: bool) -> &'static str {
    match (distance, compacted) {
        (Some(0), false) => "━━",
        (Some(1), false) => "━╸",
        (_, false) => "━",
        (Some(0), true) => "╍╍",
        (_, true) => "╍",
    }
}

/// The card's last line for a message from before a compaction.
const COMPACTED_NOTE: &str = "Before the chat was compacted: no longer on screen";

/// Draws the strip down the left of `area`, the bars of the messages in
/// `seen` brighter.
pub fn strip(buf: &mut Buffer, area: Rect, chat: &Chat, seen: &[(usize, u16)], p: &Palette) {
    fill(
        buf,
        Rect {
            width: WIDTH,
            ..area
        },
        " ",
        Style::new(),
    );
    let rows = tick_rows(chat.messages.len(), area.height);
    let row_rect = |row: u16| Rect {
        x: area.x + 1,
        y: area.y + row,
        width: area.width.saturating_sub(1),
        height: 1,
    };
    // Bars far from the pointer first, so a wider bar sharing a row wins.
    let mut order: Vec<usize> = (0..rows.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(chat.hover.map(|a| a.abs_diff(i))));
    for i in order {
        let distance = chat.hover.map(|a| a.abs_diff(i));
        let fg = if distance == Some(0) {
            p.subtext0
        } else if seen.iter().any(|s| s.0 == i) {
            p.overlay1
        } else {
            p.surface1
        };
        let compacted = chat.messages.get(i).is_some_and(|m| m.compacted);
        put(
            buf,
            row_rect(rows[i]),
            0,
            bar(distance, compacted),
            Style::new().fg(fg),
        );
    }
}

/// The card for message `i` beside its bar in a pane drawn in `area`
/// (strip included), with the reply lines it shows; `None` when the pane
/// has no room for one.
pub fn card(area: Rect, chat: &Chat, i: usize) -> Option<(Rect, Vec<String>)> {
    let m = chat.messages.get(i)?;
    let rows = tick_rows(chat.messages.len(), area.height);
    let width = area.width.saturating_sub(WIDTH + 2).min(CARD_WIDTH);
    if width < 20 {
        return None;
    }
    let mut reply = wrap(&m.reply, usize::from(width - 4));
    if reply.len() > 3 {
        reply.truncate(3);
        if let Some(last) = reply.last_mut() {
            *last = truncate(&format!("{last} …"), usize::from(width - 4));
        }
    }
    if m.compacted {
        reply.push(truncate(COMPACTED_NOTE, usize::from(width - 4)));
    }
    // A half-row pad above and below, your message, the reply.
    let height = 3 + u16::try_from(reply.len()).unwrap_or(0);
    if area.height < height {
        return None;
    }
    let y = area.y + rows[i].saturating_sub(height / 2).min(area.height - height);
    let rect = Rect {
        x: area.x + WIDTH,
        y,
        width,
        height,
    };
    Some((rect, reply))
}

/// While the pointer is on the strip: the previous and next arrows above
/// and below the cluster, and the hovered message's card beside its bar.
/// `area` is the whole pane, strip included.
pub fn preview(
    buf: &mut Buffer,
    area: Rect,
    chat: &Chat,
    seen: &[(usize, u16)],
    p: &Palette,
    nerd: bool,
) {
    let Some(i) = chat.hover else { return };
    let Some(m) = chat.messages.get(i) else {
        return;
    };
    let n = chat.messages.len();
    let cur = crate::jumps::current(seen, chat.current, n);
    let mut arrow = |row: u16, glyph: &str, live: bool| {
        let line = Rect {
            x: area.x + 1,
            y: area.y + row,
            width: 1,
            height: 1,
        };
        put(
            buf,
            line,
            0,
            glyph,
            Style::new().fg(if live { p.overlay1 } else { p.surface1 }),
        );
    };
    let (up, down) = if nerd {
        ("\u{f077}", "\u{f078}")
    } else {
        ("▴", "▾")
    };
    let (above, below) = arrow_rows(n, area.height);
    if let Some(row) = above {
        arrow(row, up, cur > 0);
    }
    if let Some(row) = below {
        arrow(row, down, cur + 1 < n);
    }

    let Some((card, reply)) = card(area, chat, i) else {
        return;
    };
    let width = card.width;
    let inner = usize::from(width - 4);
    let line = |n: u16| Rect {
        y: card.y + n,
        height: 1,
        ..card
    };
    let body = Style::new().bg(p.surface0);
    let edge = Style::new().fg(p.surface0);
    // Quarter-cell notches round the corners.
    let rule =
        |l: &str, mid: &str, r: &str| format!("{l}{}{r}", mid.repeat(usize::from(width - 2)));
    put(buf, line(0), 0, &rule("▗", "▄", "▖"), edge);
    for n in 1..card.height - 1 {
        fill(buf, line(n), " ", body);
    }
    put(buf, line(card.height - 1), 0, &rule("▝", "▀", "▘"), edge);
    put(
        buf,
        line(1),
        2,
        &truncate(
            &m.prompt.split_whitespace().collect::<Vec<_>>().join(" "),
            inner,
        ),
        body.fg(p.text).add_modifier(Modifier::BOLD),
    );
    for (n, text) in (2u16..).zip(&reply) {
        put(buf, line(n), 2, text, body.fg(p.subtext0));
    }
}
