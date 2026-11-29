//! Pane contents and dividers.

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color as TuiColor, Modifier, Style as TuiStyle};
use termada_proto::{Color, PaneId, PaneStatus, Style, attr};
use unicode_width::UnicodeWidthStr;

use super::{dim, fill, put};
use crate::action::Action;
use crate::layout;
use crate::menu::{DragSource, PaneDrop};
use crate::theme::Palette;
use crate::view::{ClientView, MachineState, PaneView};

/// A button on a pane's top border.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BorderButton {
    /// Zooms the pane, or shows the whole tab again.
    Zoom,
    /// Opens the pane's menu.
    Menu,
    /// Closes the pane.
    Close,
}

/// The buttons, in order along the border.
const BUTTONS: [(BorderButton, &str); 3] = [
    (BorderButton::Zoom, "⤢"),
    (BorderButton::Menu, "⋯"),
    (BorderButton::Close, "×"),
];

/// Single-width ASCII fallback glyphs for terminals where `⤢` / `⋯` misalign.
const SAFE_BUTTONS: [(BorderButton, &str); 3] = [
    (BorderButton::Zoom, "+"),
    (BorderButton::Menu, ":"),
    (BorderButton::Close, "x"),
];

fn border_buttons(safe: bool) -> &'static [(BorderButton, &'static str); 3] {
    if safe { &SAFE_BUTTONS } else { &BUTTONS }
}

/// The columns the buttons take: a space, then each one and a space.
const BUTTONS_WIDTH: u16 = 7;

/// The narrowest box that shows its buttons beside a name.
const BUTTONS_MIN: u16 = 16;

/// Where the buttons start on `slot`'s top border, two columns before
/// its corner.
pub fn buttons_x(slot: Rect) -> u16 {
    slot.right() - 2 - BUTTONS_WIDTH
}

/// True when `pane`'s top row shows its buttons: it is focused or under
/// the mouse, framed, and wide enough.
pub fn shows_buttons(view: &ClientView, pane: PaneId, slot: Rect) -> bool {
    super::framing(view) != super::Framing::Bare
        && slot.width >= BUTTONS_MIN
        && (view.focused() == Some(pane) || view.hovered_pane == Some(pane))
}

/// The button of `pane`'s box under `at`, when it shows them; a click
/// takes a button's own column and the one after it.
pub fn button_at(
    view: &ClientView,
    pane: PaneId,
    slot: Rect,
    at: Position,
) -> Option<BorderButton> {
    if at.y != slot.y || !shows_buttons(view, pane, slot) {
        return None;
    }
    let i = at.x.checked_sub(buttons_x(slot) + 1)? / 2;
    BUTTONS.get(usize::from(i)).map(|(button, _)| *button)
}

/// Draws the shown panes; returns where the focused pane's cursor is and
/// whether the program shows it.
pub fn draw(buf: &mut Buffer, area: Rect, view: &ClientView) -> Option<(Position, bool)> {
    if view.tab().is_none() {
        let hint = super::bars::prefix_key(view, Action::NewChat).map_or_else(
            || "no projects yet".to_owned(),
            |key| {
                format!(
                    "no projects yet: {} then {key} starts a chat",
                    view.keymap.prefix_cap()
                )
            },
        );
        put(buf, area, 1, &hint, dim());
        return None;
    }
    let focused = view.focused();
    let float = super::floating(view).map(|f| f.pane);
    let slots = super::pane_slots(view, area);
    let mut cursor = None;
    for &(pane, slot) in slots.iter().filter(|(p, _)| Some(*p) != float) {
        cursor = pane_in(buf, view, (pane, slot), focused).or(cursor);
    }
    if super::framing(view) == super::Framing::Lined && !view.zoomed {
        lines(buf, area, view);
    }
    // A floating popup goes over the panes and their lines, on a clean
    // slot.
    if let Some(&(pane, slot)) = slots.iter().find(|(p, _)| Some(*p) == float) {
        for y in slot.top()..slot.bottom() {
            for x in slot.left()..slot.right() {
                buf[(x, y)].reset();
            }
        }
        cursor = pane_in(buf, view, (pane, slot), focused).or(cursor);
    }
    light_landing(buf, area, view);
    cursor
}

/// Draws `pane` in `slot`, frame included; returns where its cursor is and
/// whether the program shows it, when `pane` is `focused`.
fn pane_in(
    buf: &mut Buffer,
    view: &ClientView,
    (pane, slot): (PaneId, Rect),
    focused: Option<PaneId>,
) -> Option<(Position, bool)> {
    let framing = super::framing_of(view, pane);
    let mut rect = super::inner(framing, slot);
    let away = view.stale.get(&pane).copied().map(away_note);
    let framed = rect != slot;
    if framed && framing == super::Framing::Lined {
        name_row(
            buf,
            Rect { height: 1, ..slot },
            view,
            pane,
            (away, shows_buttons(view, pane, slot)),
        );
    } else if framed {
        frame(
            buf,
            slot,
            (&border_label(view, pane), away),
            view.palette,
            (
                Some(pane) == focused,
                shows_buttons(view, pane, slot),
                view.term_caps.safe_glyphs,
            ),
        );
    }
    let area = rect;
    let chat = super::strip_chat(view, pane, area);
    let track;
    (rect, track) = super::program(view, pane, area);
    let seen = chat.map(|c| {
        let seen = super::jumps::seen(view, pane, c, rect);
        super::jumps::strip(buf, area, c, &seen, &view.palette);
        seen
    });
    // Without a box, the pane's top row says its machine is away.
    let away_inside = away.filter(|_| !framed);
    let Some(screen) = view.screens.get(&pane) else {
        // A pane that ended before its screen came says how it ended;
        // one waiting on its first frame stays blank.
        if let Some(PaneStatus::Exited { code, reason }) =
            view.model.panes.get(&pane).map(|p| &p.status)
        {
            put(
                buf,
                rect,
                1,
                &crate::notify::exit_words(*code, *reason),
                dim(),
            );
        }
        if let Some(note) = away_inside {
            away_chip(buf, rect, note, view.palette);
        }
        return None;
    };
    // A press that has not moved yet selects nothing visible.
    let selection = view
        .selection
        .filter(|s| s.pane == pane && s.anchor != s.head);
    // A pane larger than its slot (a pinned size) shows the part
    // around its cursor.
    let (ox, oy) = super::pan(screen, rect);
    // In a split, the panes without the keys are dimmed.
    let faint = away.is_some()
        || (framing == super::Framing::Lined && !view.zoomed && Some(pane) != focused);
    for (y, row) in screen
        .rows
        .iter()
        .enumerate()
        .skip(usize::from(oy))
        .take(usize::from(rect.height))
    {
        let y = layout::cells(y);
        let mut x = 0u16;
        for cell in row {
            if x >= ox + rect.width {
                break;
            }
            if cell.width == 0 {
                // The second column of a wide character, already counted.
                continue;
            }
            let w = u16::from(cell.width.max(1));
            if x < ox {
                x += w;
                continue;
            }
            let col = x - ox;
            let pos = (rect.x + col, rect.y + y - oy);
            if cell.width == 2 && col + 1 >= rect.width {
                // A wide character that would cross the pane's edge.
                buf[pos].set_symbol(" ");
                break;
            }
            let symbol = if cell.text.is_empty() {
                " "
            } else {
                cell.text.as_str()
            };
            let mut cell_style = style_for(&cell.style, view.term_caps.color_depth);
            if faint {
                cell_style = cell_style.add_modifier(Modifier::DIM);
            }
            // Selection flips reverse video, so inverse text shows it too.
            if selection.is_some_and(|s| s.contains(x, y)) {
                cell_style = if cell_style.add_modifier.contains(Modifier::REVERSED) {
                    cell_style.remove_modifier(Modifier::REVERSED)
                } else {
                    cell_style.add_modifier(Modifier::REVERSED)
                };
            }
            buf[pos].set_symbol(symbol).set_style(cell_style);
            x += w;
        }
    }
    if held_smaller(view, pane, rect) {
        smaller_viewport_frame(buf, rect, screen.size, view.palette);
    }
    if let Some(track) = track {
        scrollbar(buf, track, screen, (view.palette, Some(pane) == focused));
    }
    if let (Some(c), Some(seen)) = (chat, &seen) {
        let nerd = view.effective_icons() == termada_config::Icons::Nerd;
        super::jumps::preview(buf, area, c, seen, &view.palette, nerd);
    }
    if let Some(note) = away_inside {
        away_chip(buf, rect, note, view.palette);
    }
    if let Some(code) = screen.exited {
        // Enter starts the shell in a pane of its own (the daemon's
        // `open_shell`), not in a temporary pane.
        let shell = view.model.panes.get(&pane).is_some_and(|p| !p.temporary);
        let text = if shell {
            format!(" exited (code {code}) · Enter for a shell ")
        } else {
            format!(" exited (code {code}) ")
        };
        let last = Rect {
            y: rect.bottom().saturating_sub(1),
            height: rect.height.min(1),
            ..rect
        };
        put(
            buf,
            last,
            0,
            &text,
            TuiStyle::new().fg(TuiColor::Black).bg(TuiColor::DarkGray),
        );
    } else if screen.scroll_offset > 0 {
        let text = format!(" ↑ {} lines ", screen.scroll_offset);
        let col = rect
            .width
            .saturating_sub(layout::cells(text.chars().count()));
        put(
            buf,
            rect,
            col,
            &text,
            TuiStyle::new().fg(TuiColor::Black).bg(TuiColor::Yellow),
        );
    }
    if Some(pane) == focused
        && let Some(c) = screen.cursor
        && screen.scroll_offset == 0
        && screen.exited.is_none()
        && let (Some(cx), Some(cy)) = (c.x.checked_sub(ox), c.y.checked_sub(oy))
        && cx < rect.width
        && cy < rect.height
    {
        return Some((Position::new(rect.x + cx, rect.y + cy), c.visible));
    }
    None
}

/// A pane's top row in a split: its state mark, name, and state word,
/// the focused pane's in the accent colour and bold; an `away` note and,
/// with `buttons`, the buttons at the right.
fn name_row(
    buf: &mut Buffer,
    row: Rect,
    view: &ClientView,
    pane: PaneId,
    (away, buttons): (Option<&str>, bool),
) {
    let p = view.palette;
    let focused = view.focused() == Some(pane);
    let mut room = row;
    if buttons && row.width >= BUTTONS_MIN {
        let strip: String = border_buttons(view.term_caps.safe_glyphs)
            .iter()
            .map(|(_, glyph)| format!(" {glyph}"))
            .collect();
        let at = buttons_x(row) + 1;
        put(buf, row, at - row.x, &strip, TuiStyle::new().fg(p.overlay1));
        room.width = at - row.x;
    }
    if let Some(note) = away {
        room.width = away_chip(buf, room, note, p);
    }
    let ui = &view.config.config.ui;
    let state = view
        .model
        .session_in(pane)
        .filter(|s| s.agent.is_some())
        .map(|s| {
            let status = crate::theme::session_status(s, view.now_ms);
            let mark =
                crate::theme::agent_icon(status, view.effective_icons(), ui.status_indicators);
            (mark, crate::theme::state_word(s, status), p.status(status))
        });
    let name_style = if focused {
        TuiStyle::new().fg(p.accent).add_modifier(Modifier::BOLD)
    } else {
        TuiStyle::new().fg(p.overlay0)
    };
    let mut x = 1;
    if let Some((mark, _, colour)) = &state {
        x = put(buf, room, x, mark, TuiStyle::new().fg(*colour)) + 1;
    }
    let name = view.pane_label(pane);
    let word = state.as_ref().map_or("", |(_, word, _)| word.as_str());
    let left = usize::from(room.width.saturating_sub(x + 1));
    let name = super::truncate(&name, left);
    x = put(buf, room, x, &name, name_style);
    if !word.is_empty() && room.width > x + 2 + layout::cols(word) {
        let colour = state.as_ref().map_or(p.overlay0, |(_, _, c)| *c);
        put(buf, room, x + 2, word, TuiStyle::new().fg(colour));
    }
}

/// The thin lines in the gaps between split panes, joined where they
/// meet; those along the focused pane's edges in the accent colour.
fn lines(buf: &mut Buffer, area: Rect, view: &ClientView) {
    let Some(tiled) = super::tiled(view) else {
        return;
    };
    let mut cells: std::collections::HashMap<(u16, u16), (bool, bool)> = Default::default();
    for d in layout::dividers(&tiled, area, true) {
        let upright = d.direction == termada_proto::SplitDirection::SideBySide;
        for y in d.grab.top()..d.grab.bottom() {
            for x in d.grab.left()..d.grab.right() {
                let cell = cells.entry((x, y)).or_default();
                if upright {
                    cell.0 = true;
                } else {
                    cell.1 = true;
                }
            }
        }
    }
    let focused = view.focused().and_then(|f| {
        super::pane_slots(view, area)
            .into_iter()
            .find(|(p, _)| *p == f)
            .map(|(_, slot)| slot)
    });
    let p = view.palette;
    for (&(x, y), &(v, h)) in &cells {
        let at = |dx: i32, dy: i32| {
            let x = u16::try_from(i32::from(x) + dx).ok()?;
            let y = u16::try_from(i32::from(y) + dy).ok()?;
            cells.get(&(x, y)).copied()
        };
        let joins = |n: Option<(bool, bool)>, upright: bool| {
            n.is_some_and(|(nv, nh)| if upright { v || nv } else { h || nh })
        };
        let glyph = match (
            joins(at(0, -1), true),
            joins(at(0, 1), true),
            joins(at(-1, 0), false),
            joins(at(1, 0), false),
        ) {
            (false, false, false, false) if !v => "─",
            (true, true, true, true) => "┼",
            (true, true, false, true) => "├",
            (true, true, true, false) => "┤",
            (false, true, true, true) => "┬",
            (true, false, true, true) => "┴",
            (false, true, false, true) => "┌",
            (false, true, true, false) => "┐",
            (true, false, false, true) => "└",
            (true, false, true, false) => "┘",
            (_, _, false, false) => "│",
            (false, false, _, _) => "─",
        };
        let edge = focused
            .is_some_and(|s| x + 1 >= s.x && x <= s.right() && y + 1 >= s.y && y <= s.bottom());
        let colour = if edge { p.accent } else { p.overlay0 };
        if buf.area.contains(Position::new(x, y)) {
            buf[(x, y)]
                .set_symbol(glyph)
                .set_style(TuiStyle::new().fg(colour));
        }
    }
}

/// Lights the part of the pane under a dragged pane that it would take
/// if dropped there.
fn light_landing(buf: &mut Buffer, area: Rect, view: &ClientView) {
    let Some((DragSource::Session(dragged), Some(at))) = view.drag.map(|d| (d.source, d.over))
    else {
        return;
    };
    let Some((onto, slot)) = super::slot_at(view, area, at) else {
        return;
    };
    let side = match crate::menu::pane_drop(view, dragged, onto, crate::layout::drop_zone(slot, at))
    {
        Some(PaneDrop::Swap) => None,
        Some(PaneDrop::Beside(side)) => Some(side),
        None => return,
    };
    buf.set_style(
        crate::layout::landing(slot, side).intersection(buf.area),
        TuiStyle::new().bg(view.palette.surface1),
    );
}

/// The name on a pane's box: its own name, else its agent's when
/// `show_agent_labels_on_pane_borders` is on.
fn border_label(view: &ClientView, pane: termada_proto::PaneId) -> String {
    let Some(p) = view.model.panes.get(&pane) else {
        return String::new();
    };
    let agent = || {
        view.config
            .config
            .ui
            .show_agent_labels_on_pane_borders
            .then(|| view.model.sessions.get(&p.session)?.agent.clone())
            .flatten()
    };
    p.label.clone().or_else(agent).unwrap_or_default()
}

/// What a pane says on its box while its machine is not connected.
fn away_note(state: MachineState) -> &'static str {
    match state {
        MachineState::Updating => "◌ updating",
        MachineState::Connecting => "◌ connecting",
        MachineState::Offline => "○ offline",
        MachineState::Reconnecting
        | MachineState::Online
        | MachineState::Attention
        | MachineState::Newer => "◌ reconnecting",
    }
}

/// True when another genuinely smaller window (such as a phone) currently
/// holds `pane`'s PTY smaller than this desktop slot and the pane is not
/// pinned. Never triggers on phone-width viewports or when a wider desktop
/// window simply has fewer rows than a tall portrait phone.
pub(crate) fn held_smaller(view: &ClientView, pane: PaneId, rect: Rect) -> bool {
    if view.width_class == crate::layout::WidthClass::Phone {
        return false;
    }
    let unpinned = view
        .model
        .panes
        .get(&pane)
        .is_none_or(|p| p.pinned_size.is_none());
    let Some(screen) = view.screens.get(&pane) else {
        return false;
    };
    let Some(want) = view.attached_sizes.get(&pane) else {
        return false;
    };
    let screen_area = u32::from(screen.size.cols) * u32::from(screen.size.rows);
    let want_area = u32::from(want.cols) * u32::from(want.rows);
    unpinned
        && screen_area < want_area
        && screen.size.cols <= rect.width
        && screen.size.rows <= rect.height
        && (screen.size.cols < want.cols || screen.size.rows < want.rows)
        && (screen.size.cols < rect.width || screen.size.rows < rect.height)
}

/// Frames the unused margin when another smaller window (such as a phone)
/// currently sizes this pane smaller than its slot, replacing bare dead space
/// with a subtle boundary and a click-to-fit hint.
fn smaller_viewport_frame(
    buf: &mut Buffer,
    rect: Rect,
    size: termada_proto::Size,
    palette: Palette,
) {
    let used_w = size.cols.min(rect.width);
    let used_h = size.rows.min(rect.height);
    let bg_style = TuiStyle::new().bg(palette.panel_bg);
    let border_style = TuiStyle::new().fg(palette.overlay0).bg(palette.panel_bg);

    // Fill unused right and bottom exterior with panel_bg.
    if used_w < rect.width {
        let right = Rect {
            x: rect.x + used_w,
            y: rect.y,
            width: rect.width - used_w,
            height: rect.height,
        };
        buf.set_style(right, bg_style);
    }
    if used_h < rect.height {
        let bottom = Rect {
            x: rect.x,
            y: rect.y + used_h,
            width: used_w,
            height: rect.height - used_h,
        };
        buf.set_style(bottom, bg_style);
    }

    // Draw subtle edge lines along the live PTY boundary.
    if used_w < rect.width {
        let bx = rect.x + used_w;
        for y in rect.y..rect.y + used_h {
            buf[(bx, y)].set_symbol("│").set_style(border_style);
        }
    }
    if used_h < rect.height {
        let by = rect.y + used_h;
        for x in rect.x..rect.x + used_w {
            buf[(x, by)].set_symbol("─").set_style(border_style);
        }
    }
    if used_w < rect.width && used_h < rect.height {
        buf[(rect.x + used_w, rect.y + used_h)]
            .set_symbol("┘")
            .set_style(border_style);
    }

    // Place a subtle hint in the unused bottom or right margin.
    let full_label = format!(
        " sized for smaller window ({}×{}) · click to fit ",
        size.cols, size.rows
    );
    let short_label = format!(" {}×{} · click to fit ", size.cols, size.rows);
    let hint_style = TuiStyle::new().fg(palette.overlay1).bg(palette.panel_bg);
    if used_h + 1 < rect.height {
        let row = Rect {
            x: rect.x,
            y: rect.y + used_h + 1,
            width: rect.width,
            height: 1,
        };
        let label = if layout::cols(&full_label) <= row.width {
            &full_label
        } else if layout::cols(&short_label) <= row.width {
            &short_label
        } else {
            return;
        };
        put(buf, row, 1, label, hint_style);
    } else if used_w + 2 < rect.width {
        let margin = Rect {
            x: rect.x + used_w + 1,
            y: rect.y,
            width: rect.width - used_w - 1,
            height: 1,
        };
        let label = if layout::cols(&full_label) <= margin.width {
            &full_label
        } else if layout::cols(&short_label) <= margin.width {
            &short_label
        } else {
            return;
        };
        put(buf, margin, 0, label, hint_style);
    }
}

/// `note` at the right end of `row`, in the colour of trouble Termada is
/// getting past; the columns left before it.
fn away_chip(buf: &mut Buffer, row: Rect, note: &str, palette: Palette) -> u16 {
    let text = format!(" {note} ");
    let width = u16::try_from(text.width()).unwrap_or(u16::MAX);
    if row.width < width + 4 {
        return row.width;
    }
    let col = row.width - width - 1;
    put(buf, row, col, &text, TuiStyle::new().fg(palette.yellow));
    col
}

/// Draws a pane's box, its name on the top edge: the
/// focused pane's in the accent colour with its name bold. An `away` note
/// sits at the right of the top edge. With `buttons`, the top edge ends in
/// them.
fn frame(
    buf: &mut Buffer,
    slot: Rect,
    (label, away): (&str, Option<&str>),
    palette: Palette,
    (focused, buttons, safe_glyphs): (bool, bool, bool),
) {
    if slot.width < 2 || slot.height < 2 {
        return;
    }
    let colour = if focused {
        palette.accent
    } else {
        palette.overlay0
    };
    let line = TuiStyle::new().fg(colour);
    let top = Rect { height: 1, ..slot };
    let bottom = Rect {
        y: slot.bottom() - 1,
        ..top
    };
    fill(buf, top, "─", line);
    fill(buf, bottom, "─", line);
    for x in [slot.x, slot.right() - 1] {
        fill(buf, Rect::new(x, slot.y, 1, slot.height), "│", line);
    }
    for (x, y, corner) in [
        (slot.x, slot.y, "┌"),
        (slot.right() - 1, slot.y, "┐"),
        (slot.x, slot.bottom() - 1, "└"),
        (slot.right() - 1, slot.bottom() - 1, "┘"),
    ] {
        fill(buf, Rect::new(x, y, 1, 1), corner, line);
    }
    let mut room = Rect {
        width: slot.width - 1,
        ..top
    };
    if buttons {
        let strip: String = border_buttons(safe_glyphs)
            .iter()
            .map(|(_, glyph)| format!(" {glyph}"))
            .collect();
        let at = Rect {
            x: buttons_x(slot),
            width: BUTTONS_WIDTH,
            ..top
        };
        put(buf, at, 0, &format!("{strip} "), line);
        room.width = at.x - slot.x;
    }
    if let Some(note) = away {
        room.width = away_chip(buf, room, note, palette);
    }
    let label = label.trim();
    if !label.is_empty() && room.width > 3 {
        let title = super::truncate(label, usize::from(room.width - 3));
        let style = if focused {
            line.add_modifier(Modifier::BOLD)
        } else {
            line
        };
        put(buf, room, 1, &format!(" {title} "), style);
    }
}

fn color(c: Color, depth: crate::term_caps::ColorDepth) -> TuiColor {
    let raw = match c {
        Color::Default => TuiColor::Reset,
        Color::Indexed(i) => TuiColor::Indexed(i),
        Color::Rgb(r, g, b) => TuiColor::Rgb(r, g, b),
    };
    crate::term_caps::quantize(raw, depth)
}

/// A terminal cell's style in ratatui terms at full colour depth.
pub fn style(s: &Style) -> TuiStyle {
    style_for(s, crate::term_caps::ColorDepth::Truecolor)
}

/// A terminal cell's style in ratatui terms, quantized to `depth`.
pub fn style_for(s: &Style, depth: crate::term_caps::ColorDepth) -> TuiStyle {
    let mods = [
        (attr::BOLD, Modifier::BOLD),
        (attr::ITALIC, Modifier::ITALIC),
        (attr::UNDERLINE, Modifier::UNDERLINED),
        (attr::DOUBLE_UNDERLINE, Modifier::UNDERLINED),
        (attr::CURLY_UNDERLINE, Modifier::UNDERLINED),
        (attr::STRIKETHROUGH, Modifier::CROSSED_OUT),
        (attr::INVERSE, Modifier::REVERSED),
        (attr::FAINT, Modifier::DIM),
        (attr::BLINK, Modifier::SLOW_BLINK),
        (attr::INVISIBLE, Modifier::HIDDEN),
    ]
    .into_iter()
    .filter(|(bit, _)| s.attrs & bit != 0)
    .fold(Modifier::empty(), |acc, (_, m)| acc | m);
    TuiStyle::new()
        .fg(color(s.fg, depth))
        .bg(color(s.bg, depth))
        .add_modifier(mods)
}

/// A pane's scrollbar down `track`, its thumb where the view is in the
/// history; nothing while all of it fits on the screen.
fn scrollbar(buf: &mut Buffer, track: Rect, screen: &PaneView, (p, focused): (Palette, bool)) {
    if screen.history == 0 {
        return;
    }
    let shown = usize::from(track.height);
    let history = screen.history as usize;
    let lit = super::thumb(
        shown,
        history + shown,
        history.saturating_sub(screen.scroll_offset as usize),
    );
    let (rail, thumb, mark) = if focused {
        (p.overlay0, p.overlay1, "▐")
    } else {
        (p.surface_dim, p.overlay0, "▕")
    };
    for i in 0..track.height {
        let (symbol, fg) = if lit.contains(&usize::from(i)) {
            (mark, thumb)
        } else {
            ("▕", rail)
        };
        buf[(track.x, track.y + i)]
            .set_symbol(symbol)
            .set_style(TuiStyle::new().fg(fg));
    }
}
