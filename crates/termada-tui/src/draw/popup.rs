//! Popups: a square box in the accent colour on the
//! panel colour, with the highlighted row in the accent colour.
//!
//! Adapted from Herdr 0.9.3 (`src/client/shell/overlays.rs`, `panel` and
//! the menu and help colours; Apache-2.0). Changed: one set of styles
//! shared by every Termada popup.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

use crate::layout;
use crate::theme::Palette;

/// The styles a popup draws with.
#[derive(Debug, Clone, Copy)]
pub struct Styles {
    /// Plain text on the panel colour.
    pub base: Style,
    /// Hints and notes.
    pub dim: Style,
    /// Keys, in a key list.
    pub key: Style,
    /// Group headings and the typed-text marker.
    pub heading: Style,
    /// The highlighted row.
    pub selected: Style,
    /// Something still going on.
    pub warn: Style,
    /// Something that failed.
    pub error: Style,
}

/// The popup styles of palette `p`.
pub fn styles(p: &Palette) -> Styles {
    let base = Style::new().fg(p.text).bg(p.panel_bg);
    Styles {
        base,
        dim: base.fg(p.overlay0),
        key: base.fg(p.mauve).add_modifier(Modifier::BOLD),
        heading: base.fg(p.accent).add_modifier(Modifier::BOLD),
        selected: Style::new()
            .fg(p.on_accent())
            .bg(p.accent)
            .add_modifier(Modifier::BOLD),
        warn: base.fg(p.yellow),
        error: base.fg(p.red),
    }
}

/// Fills `area` with the panel colour inside an accent box and returns
/// what the box encloses; `None` when `area` is too small for a box.
pub fn frame(buf: &mut Buffer, area: Rect, p: &Palette) -> Option<Rect> {
    boxed(buf, area, p, p.accent, ["┌", "┐", "└", "┘"])
}

/// Fills `area` with the panel colour inside a quiet rounded box, for a
/// card that drops down from a button, and returns what the box encloses;
/// `None` when `area` is too small for a box.
pub fn card(buf: &mut Buffer, area: Rect, p: &Palette) -> Option<Rect> {
    boxed(buf, area, p, p.surface1, ["╭", "╮", "╰", "╯"])
}

/// The last part of the copy box's time, drawn dimmed, in milliseconds.
const TOAST_FADE_MS: i64 = 400;

/// Where the toast shows over the panes in `area`, while one does.
pub fn toast_rect(area: Rect, view: &crate::view::ClientView) -> Option<Rect> {
    use unicode_width::UnicodeWidthStr;
    let (text, since) = view.toast.as_ref()?;
    let age = view.now_ms - since;
    if !(0..crate::view::TOAST_MS).contains(&age) || area.height < 4 {
        return None;
    }
    let width = layout::cells(format!(" ✓ {text} ").width() + 2).min(area.width);
    Some(Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + area.height - 4,
        width,
        height: 3,
    })
}

/// The copy box: what was just copied, in a rounded accent box at the
/// bottom centre of `area`, dimmed for its last moments.
pub fn toast(buf: &mut Buffer, area: Rect, view: &crate::view::ClientView) {
    let (Some((text, since)), Some(rect)) = (&view.toast, toast_rect(area, view)) else {
        return;
    };
    let age = view.now_ms - since;
    let p = &view.palette;
    let fading = age >= crate::view::TOAST_MS - TOAST_FADE_MS;
    let line = format!(" ✓ {text} ");
    let colour = if fading { p.surface1 } else { p.accent };
    let Some(inner) = boxed(buf, rect, p, colour, ["╭", "╮", "╰", "╯"]) else {
        return;
    };
    let style = Style::new()
        .fg(if fading { p.overlay0 } else { p.text })
        .bg(p.panel_bg);
    buf.set_stringn(inner.x, inner.y, &line, usize::from(inner.width), style);
}

/// A box in `colour` with `corners` (top left, top right, bottom left,
/// bottom right) around the panel colour.
fn boxed(
    buf: &mut Buffer,
    area: Rect,
    p: &Palette,
    colour: Color,
    [top_left, top_right, bottom_left, bottom_right]: [&str; 4],
) -> Option<Rect> {
    let area = area.intersection(buf.area);
    if area.width < 2 || area.height < 2 {
        return None;
    }
    let background = Style::new().bg(p.panel_bg);
    let border = Style::new().fg(colour).bg(p.panel_bg);
    // Reset, not restyled: a style only adds to a cell, so bold, faint or
    // underlined text under the box would show through it.
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            buf[(x, y)].reset();
            buf[(x, y)].set_style(background);
        }
    }
    let (right, bottom) = (area.right() - 1, area.bottom() - 1);
    for x in area.left()..area.right() {
        let (top, low) = match x {
            _ if x == area.x => (top_left, bottom_left),
            _ if x == right => (top_right, bottom_right),
            _ => ("─", "─"),
        };
        buf[(x, area.y)].set_symbol(top).set_style(border);
        buf[(x, bottom)].set_symbol(low).set_style(border);
    }
    for y in area.y + 1..bottom {
        buf[(area.x, y)].set_symbol("│").set_style(border);
        buf[(right, y)].set_symbol("│").set_style(border);
    }
    Some(Rect {
        x: area.x + 1,
        y: area.y + 1,
        width: area.width - 2,
        height: area.height - 2,
    })
}
