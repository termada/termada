//! Drawing. Pure functions of the view: the same view always draws the same
//! screen, which the golden tests rely on.
//!
//! [`truncate`] is adapted from Herdr's `src/ui/text.rs` (`truncate_end`;
//! Copyright Herdr contributors, Apache-2.0; see NOTICE). Changed: one
//! function that walks the characters itself.

pub mod bars;
pub mod bell;
mod briefing;
pub mod card;
mod chooser;
mod copy;
pub mod custom;
pub(crate) mod files;
pub mod images;
pub mod jumps;
pub mod menu;
pub mod navigator;
pub mod new_chat;
mod palette;
pub mod panel;
mod panel_menu;
pub mod panes;
pub mod phone;
pub mod plugins;
pub(crate) mod popup;
pub(crate) mod processes;
pub mod prompt;
pub(crate) mod reflow;
mod reflow_table;
pub mod saving;
mod search;
pub mod settings;
mod storage;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use termada_proto::{Layout, PaneId};

use termada_config::{HostCursor, PaneBorders, PopupSize, TabBarPosition};

use crate::layout::{self, Regions, Shape, TabLine};
use crate::view::{ClientView, Floating, Overlay, PaneView};

/// How the shown panes are framed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Framing {
    /// Nothing around the panes; split panes keep a blank column or row
    /// between them.
    Bare,
    /// A thin line between split panes, the focused pane's edges in the
    /// accent colour, and a name row on top of each pane.
    Lined,
    /// A box around each pane, the boxes touching.
    Boxed,
}

/// How the view frames its panes: `auto` lines between the panes of a
/// tab with several, `always` a box around every pane, a lone one too,
/// `off` nothing. `pane_gaps` boxes split panes under `auto` too, and
/// without `pane_outer_borders` no box is drawn: lines between split
/// panes, nothing around a lone one. A zoomed pane keeps its name row and
/// its buttons.
pub fn framing(view: &ClientView) -> Framing {
    let ui = &view.config.config.ui;
    let several = tiled(view).is_some_and(|l| l.panes().len() > 1);
    let boxed = ui.pane_outer_borders.then_some(Framing::Boxed);
    match (ui.pane_borders, several) {
        (PaneBorders::Off, _) | (PaneBorders::Auto, false) => Framing::Bare,
        (PaneBorders::Always, false) => boxed.unwrap_or(Framing::Bare),
        (PaneBorders::Always, true) => boxed.unwrap_or(Framing::Lined),
        (PaneBorders::Auto, true) => boxed.filter(|_| ui.pane_gaps).unwrap_or(Framing::Lined),
    }
}

/// True when split panes keep a cell between them: for their line, or
/// between boxes with `pane_gaps`; boxes otherwise touch.
pub fn gapped(view: &ClientView) -> bool {
    framing(view) != Framing::Boxed || view.config.config.ui.pane_gaps
}

/// How `pane`'s slot is framed: a floating popup is always boxed.
pub fn framing_of(view: &ClientView, pane: PaneId) -> Framing {
    match floating(view) {
        Some(f) if f.pane == pane => Framing::Boxed,
        _ => framing(view),
    }
}

/// The popup floating over the shown tab, while it is in that tab.
pub fn floating(view: &ClientView) -> Option<Floating> {
    let tab = view.tab()?;
    view.floating.filter(|f| tab.layout.contains(f.pane))
}

/// The shown tab's layout without the popup floating over it.
pub fn tiled(view: &ClientView) -> Option<Layout> {
    let tab = view.tab()?;
    match floating(view) {
        Some(f) => tab.layout.without(f.pane),
        None => Some(tab.layout.clone()),
    }
}

/// The smallest popup, border included.
const FLOAT_MIN: (u16, u16) = (6, 4);

/// Where popup `f` floats in `area`: centred, at its size or half the
/// area's, at least [`FLOAT_MIN`] and at most the area.
fn float_slot(f: Floating, area: Rect) -> Rect {
    let size = |given: Option<PopupSize>, available: u16, least: u16| {
        given
            .map_or(available / 2, |s| s.of(available))
            .max(least)
            .min(available)
    };
    let width = size(f.width, area.width, FLOAT_MIN.0);
    let height = size(f.height, area.height, FLOAT_MIN.1);
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}

/// Each shown pane's slot, frame included; a floating popup's comes last,
/// over the others, so a lookup by position takes the last slot that
/// holds it.
pub fn pane_slots(view: &ClientView, area: Rect) -> Vec<(PaneId, Rect)> {
    if view.tab().is_none() {
        return Vec::new();
    }
    let float = floating(view);
    let mut slots = match view.focused() {
        Some(pane) if view.zoomed && float.is_none_or(|f| f.pane != pane) => {
            vec![(pane, area)]
        }
        _ => tiled(view).map_or_else(Vec::new, |l| layout::rects(&l, area, gapped(view))),
    };
    slots.extend(float.map(|f| (f.pane, float_slot(f, area))));
    slots
}

/// The shown pane whose slot holds `at`: a floating popup over the rest.
pub fn slot_at(view: &ClientView, area: Rect, at: Position) -> Option<(PaneId, Rect)> {
    pane_slots(view, area)
        .into_iter()
        .rev()
        .find(|(_, slot)| slot.contains(at))
}

/// The part of a slot the pane's program draws in.
pub fn inner(framing: Framing, slot: Rect) -> Rect {
    match framing {
        Framing::Boxed if slot.width > 2 && slot.height > 2 => Rect {
            x: slot.x + 1,
            y: slot.y + 1,
            width: slot.width - 2,
            height: slot.height - 2,
        },
        Framing::Lined if slot.height > 2 => Rect {
            y: slot.y + 1,
            height: slot.height - 1,
            ..slot
        },
        _ => slot,
    }
}

/// The panes shown and the part of each slot inside its frame, the
/// message strip included.
pub fn pane_areas(view: &ClientView, area: Rect) -> Vec<(PaneId, Rect)> {
    pane_slots(view, area)
        .into_iter()
        .map(|(pane, slot)| (pane, inner(framing_of(view, pane), slot)))
        .collect()
}

/// The chat whose message strip `pane` shows when drawn in `area`.
/// Hidden on phone layouts, which have no pointer hover and use the
/// switcher's `This chat` tab instead.
pub fn strip_chat(view: &ClientView, pane: PaneId, area: Rect) -> Option<&crate::view::Chat> {
    if view.width_class == layout::WidthClass::Phone {
        return None;
    }
    view.chats.get(&pane).filter(|c| jumps::shows(c, area))
}

/// The panes shown and where their programs draw, beside any message
/// strip.
pub fn pane_rects(view: &ClientView, area: Rect) -> Vec<(PaneId, Rect)> {
    pane_areas(view, area)
        .into_iter()
        .map(|(pane, rect)| (pane, program(view, pane, rect).0))
        .collect()
}

/// The panes in sight and the room each program is given. A chat keeps the
/// room it has without the side panel and wraps beside it, since an agent
/// draws its whole conversation again at a new width.
pub fn program_sizes(view: &ClientView, area: Rect) -> Vec<(PaneId, Rect)> {
    let mut shown = pane_rects(view, regions(view, area).panes);
    shown.retain(|(_, r)| r.width > 0 && r.height > 0);
    if view.panel().is_some() {
        let alone = pane_rects(view, regions_beside(view, area, None).panes);
        for (pane, rect) in &mut shown {
            if wraps_chat(view, *pane)
                && let Some((_, full)) = alone.iter().find(|(p, _)| p == pane)
            {
                *rect = *full;
            }
        }
    }
    shown
}

/// Whether `pane` shows a chat this window can wrap.
fn wraps_chat(view: &ClientView, pane: PaneId) -> bool {
    let agent = view.model.session_in(pane).and_then(|s| s.agent.as_ref());
    let screen = view.screens.get(&pane);
    agent.is_some() && screen.is_some_and(|s| !s.alt_screen || s.reflow_alt)
}

/// Each shown pane's scrollbar column, while `[ui] pane_scrollbars` keeps
/// one.
pub fn scrollbars(view: &ClientView, area: Rect) -> Vec<(PaneId, Rect)> {
    pane_areas(view, area)
        .into_iter()
        .filter_map(|(pane, rect)| program(view, pane, rect).1.map(|track| (pane, track)))
        .collect()
}

/// The part of a pane's `area` (inside its frame) its program draws in,
/// and the column kept for its scrollbar: below any message strip, down
/// the right edge, on the normal screen only, since the alternate one
/// has no history.
pub fn program(view: &ClientView, pane: PaneId, area: Rect) -> (Rect, Option<Rect>) {
    let rect = match strip_chat(view, pane, area) {
        Some(_) => jumps::program(area),
        None => area,
    };
    let kept = view.config.config.ui.pane_scrollbars
        && rect.width > 4
        && !view.screens.get(&pane).is_some_and(|s| s.alt_screen);
    if !kept {
        return (rect, None);
    }
    let track = Rect {
        x: rect.right() - 1,
        width: 1,
        ..rect
    };
    (
        Rect {
            width: rect.width - 1,
            ..rect
        },
        Some(track),
    )
}

/// How far a pane larger than its slot is panned, in columns and rows:
/// just enough to keep the cursor in view. Zero when it fits.
pub fn pan(screen: &PaneView, rect: Rect) -> (u16, u16) {
    let (cx, cy) = screen.cursor.map_or((0, 0), |c| (c.x, c.y));
    let axis = |cursor: u16, size: u16, len: u16| {
        if size <= len {
            0
        } else {
            (cursor + 1).saturating_sub(len).min(size - len)
        }
    };
    (
        axis(cx, screen.size.cols, rect.width),
        axis(cy, screen.size.rows, rect.height),
    )
}

/// [`pan`] for `pane`, zero when its screen is unknown.
pub fn pane_pan(view: &ClientView, pane: PaneId, rect: Rect) -> (u16, u16) {
    view.screens.get(&pane).map_or((0, 0), |s| pan(s, rect))
}

/// Canonical `(col, row)` in `pane`'s screen shown at viewport offset
/// `(vis_x, vis_y)`, accounting for local reflow when narrower than the PTY.
pub fn pane_cell(
    view: &ClientView,
    pane: PaneId,
    rect: Rect,
    vis_x: u16,
    vis_y: u16,
) -> Option<(u16, u16)> {
    let screen = view.screens.get(&pane)?;
    if reflow::should_reflow(screen, rect) {
        reflow::layout(screen, rect).source_cell(vis_x, vis_y)
    } else {
        let (ox, oy) = pan(screen, rect);
        let (x, y) = (vis_x.saturating_add(ox), vis_y.saturating_add(oy));
        (x < screen.size.cols && y < screen.size.rows).then_some((x, y))
    }
}

/// Where the tab line goes: nowhere unless the window shows tabs.
pub fn tab_line(view: &ClientView) -> TabLine {
    let ui = &view.config.config.ui;
    if custom::replaces_tabs(view)
        || !view.tab_bar
        || (ui.hide_tab_bar_when_single_tab && view.tabs().len() <= 1)
    {
        TabLine::Hidden
    } else {
        match ui.tab_bar_position {
            TabBarPosition::Top => TabLine::Top,
            TabBarPosition::Bottom => TabLine::Bottom,
        }
    }
}

/// The sidebar's width on a screen `cols` wide: as dragged, else as
/// configured, within the configured bounds.
pub fn sidebar_width(view: &ClientView, cols: u16) -> u16 {
    let ui = &view.config.config.ui;
    let (min, max) = layout::sidebar_bounds(ui.sidebar_min_width, ui.sidebar_max_width, cols);
    view.sidebar_width
        .unwrap_or(ui.sidebar_width)
        .clamp(min, max)
}

/// The client's regions for the view's width class and settings.
pub fn regions(view: &ClientView, area: Rect) -> Regions {
    regions_beside(view, area, view.panel())
}

/// The regions with `panel` open, or with none.
fn regions_beside(view: &ClientView, area: Rect, panel: Option<&crate::panel::Panel>) -> Regions {
    let area = custom::docks(view, area).1;
    let tabs = tab_line(view);
    let r = layout::regions(
        area,
        Shape {
            class: view.width_class,
            sidebar: view.sidebar,
            sidebar_width: sidebar_width(view, area.width),
            tabs,
        },
    );
    let mut r = match panel {
        Some(panel) => layout::with_panel(
            r,
            view.width_class,
            panel.focused,
            view.panel_share,
            view.review_full,
        ),
        None => r,
    };
    if let Some(header) = r.header {
        r.card_button = card::button_in_header(view, header);
    } else if bell::on_tab_line(view, r.tabs, area) {
        r.tabs.width = r.tabs.width.saturating_sub(bell::WIDTH);
        r.card_button = card::button_on_tabs(view, r.tabs);
        if let Some(button) = r.card_button {
            r.tabs.width -= button.width;
        }
    } else {
        r.card_button = card::button_on_panes(view, &r);
    }
    r
}

/// Draws the whole client. Returns where to park the host cursor while it
/// stays hidden: at the focused pane's cursor even when the program hides
/// it, so input-method popups (CJK) open there.
pub fn frame(f: &mut Frame<'_>, view: &ClientView) -> Option<Position> {
    let area = f.area();
    let r = regions(view, area);
    let buf = f.buffer_mut();
    for placed in custom::docks(view, area).0 {
        custom::draw_placed(buf, &placed, view);
    }
    if let Some(side) = r.sidebar {
        match custom::sidebar_view(view) {
            Some(name) => custom::draw_dock(buf, side, view, name, termada_config::Side::Left),
            None => navigator::draw(buf, side, view),
        }
    }
    if let Some(header) = r.header {
        phone::header(buf, header, view);
    }
    if r.tabs.height > 0 {
        bars::tabs(buf, r.tabs, view);
    }
    let cursor = panes::draw(buf, r.panes, view);
    if let Some(state) = &view.copy
        && let Some((_, rect)) = pane_rects(view, r.panes)
            .into_iter()
            .find(|(p, _)| *p == state.pane)
    {
        copy::draw(buf, rect, state);
    }
    if let (Some(rect), Some(state)) = (r.panel, view.panel()) {
        panel::draw(buf, rect, view, state, rect.x > r.panes.x);
    }
    if bars::status_shown(view) {
        bars::status(buf, r.status, view);
    }
    if let Some(button) = r.card_button {
        card::draw_button(buf, button, view);
    }
    bell::draw_button(buf, area, view);
    popup::toast(buf, r.panes, view);
    if phone::shows(view) {
        phone::switcher(buf, area, view);
    }
    match &view.overlay {
        Some(Overlay::Picker(i)) => bars::picker(buf, area, view, *i),
        Some(Overlay::TabPicker(i)) => bars::tab_picker(buf, area, view, *i),
        Some(Overlay::SplitChooser {
            direction,
            agents,
            cursor,
        }) => chooser::draw(buf, area, view, (*direction, *agents, *cursor)),
        Some(Overlay::Menu { target, at, cursor }) => {
            menu::draw(buf, area, view, *target, *at, cursor);
        }
        Some(Overlay::Palette { query, cursor }) => palette::draw(buf, area, view, query, *cursor),
        Some(Overlay::Bell { cursor }) => bell::draw_list(buf, area, view, *cursor),
        Some(Overlay::Card { .. }) => card::draw(buf, area, view),
        Some(Overlay::Settings(page)) => settings::draw(buf, area, view, page),
        Some(Overlay::Briefing {
            briefing, cursor, ..
        }) => {
            briefing::draw(buf, area, view, briefing, *cursor);
        }
        Some(Overlay::Found(found)) => search::draw(buf, area, view, found),
        Some(Overlay::NewChat(nc)) => new_chat::draw(buf, area, view, nc),
        Some(Overlay::Plugins(page)) => plugins::draw(buf, area, view, page),
        Some(Overlay::Storage { cursor }) => storage::list(buf, area, view, *cursor),
        Some(Overlay::StoreForm(form)) => storage::form(buf, area, form, &view.palette),
        Some(Overlay::ScopeMenu { page, cursor }) => {
            panel_menu::scope_menu(buf, area, view, page, *cursor);
        }
        Some(Overlay::PanelKeys) => {
            if let (Some(rect), Some(state)) = (r.panel, view.panel()) {
                panel_menu::keys_popup(buf, rect, view, state);
            }
        }
        Some(Overlay::Comment { target, text }) => {
            panel::comment_box(buf, area, view, target, text);
        }
        Some(Overlay::RecoveryKey { key, .. }) => bars::recovery_key(buf, area, key, &view.palette),
        Some(Overlay::Navigator) | None => {}
    }
    prompt::draw(buf, area, view);
    let (pos, visible) = cursor?;
    if view.prompt.is_some()
        || view.overlay.is_some()
        || view.copy.is_some()
        || view.panel().is_some_and(|p| p.focused)
        || r.panel.is_some_and(|p| p.contains(pos))
    {
        return None;
    }
    let drawn = match view.config.config.ui.host_cursor {
        HostCursor::Native => false,
        HostCursor::Drawn => true,
        HostCursor::Auto => view.wsl,
    };
    match (visible, drawn) {
        (true, false) => {
            f.set_cursor_position(pos);
            None
        }
        (true, true) => {
            if let Some(cell) = f.buffer_mut().cell_mut(pos) {
                let style = cell.style();
                cell.set_style(if style.add_modifier.contains(Modifier::REVERSED) {
                    style.remove_modifier(Modifier::REVERSED)
                } else {
                    style.add_modifier(Modifier::REVERSED)
                });
            }
            Some(pos)
        }
        (false, _) => Some(pos),
    }
}

/// Where `at` lands on the popup `overlay` draws on `screen`, for the
/// popups that take clicks; `None` for forms, which keep to the keys. A
/// popup any click closes reports [`bars::PopupHit::Outside`].
pub fn popup_hit(
    view: &ClientView,
    screen: Rect,
    overlay: &Overlay,
    at: Position,
) -> Option<bars::PopupHit> {
    match overlay {
        Overlay::Picker(selected) => Some(bars::picker_area(view, screen, *selected).hit(at)),
        Overlay::TabPicker(selected) => {
            Some(bars::tab_picker_area(view, screen, *selected).hit(at))
        }
        Overlay::SplitChooser { agents, cursor, .. } => {
            Some(chooser::area(view, screen, *agents, *cursor).hit(at))
        }
        Overlay::Palette { query, cursor } => {
            Some(palette::area(view, screen, query, *cursor).hit(at))
        }
        Overlay::Briefing {
            briefing, cursor, ..
        } => Some(briefing::hit(view, screen, briefing, *cursor, at)),
        Overlay::Found(found) => Some(search::area(screen, found).hit(at)),
        Overlay::NewChat(nc) => Some(new_chat::layout(view, screen, nc).hit(at)),
        Overlay::Plugins(page) => Some(plugins::area(view, screen, page).hit(at)),
        Overlay::Bell { cursor } => Some(bell::layout(view, screen, *cursor).hit(at)),
        Overlay::PanelKeys => Some(bars::PopupHit::Outside),
        Overlay::Settings(page) => {
            Some(if settings::layout(view, screen, page).outer.contains(at) {
                bars::PopupHit::Inside
            } else {
                bars::PopupHit::Outside
            })
        }
        Overlay::ScopeMenu { page, cursor } => {
            panel_menu::scope_menu_area(view, screen, page, *cursor).map(|a| a.hit(at))
        }
        // The card takes its clicks before the popups do.
        Overlay::Navigator
        | Overlay::Card { .. }
        | Overlay::Menu { .. }
        | Overlay::Storage { .. }
        | Overlay::StoreForm(_)
        | Overlay::Comment { .. }
        | Overlay::RecoveryKey { .. } => None,
    }
}

fn dim() -> Style {
    Style::new().fg(Color::DarkGray)
}

/// Where a scrollbar's thumb lies down a track `shown` lines long, for
/// `total` lines scrolled `offset` down, its length rounded to the
/// nearest line. Empty when everything fits.
pub fn thumb(shown: usize, total: usize, offset: usize) -> std::ops::Range<usize> {
    if total <= shown || shown == 0 {
        return 0..0;
    }
    let len = ((shown * shown + total / 2) / total).clamp(1, shown);
    let room = total - shown;
    let start = ((offset * (shown - len) + room / 2) / room).min(shown - len);
    start..start + len
}

/// The offset from the top of `total` lines that puts a thumb's start at
/// `start` down a track `shown` lines long: [`thumb`] turned round.
pub fn thumb_offset(shown: usize, total: usize, start: usize) -> usize {
    let len = thumb(shown, total, 0).len();
    let (Some(room), Some(free)) = (total.checked_sub(shown), shown.checked_sub(len)) else {
        return 0;
    };
    if free == 0 {
        return 0;
    }
    (start.min(free) * room + free / 2) / free
}

/// The words of `text` in lines at most `width` columns wide; a word
/// wider than that gets a line of its own. No words give no lines.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    use unicode_width::UnicodeWidthStr;
    let mut out: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty() && line.width() + 1 + word.width() > width {
            out.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

/// `text` cut to `width` columns, ending in `…` when cut.
pub fn truncate(text: &str, width: usize) -> String {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
    if text.width() <= width {
        return text.to_owned();
    }
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let w = ch.width().unwrap_or(0);
        if used + w > width - 1 {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}

fn fill(buf: &mut Buffer, area: Rect, symbol: &str, style: Style) {
    let area = area.intersection(buf.area);
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            buf[(x, y)].set_symbol(symbol).set_style(style);
        }
    }
}

/// Writes `text` at column `col` of the first row of `area`, clipped.
/// Returns the column after the text.
fn put(buf: &mut Buffer, area: Rect, col: u16, text: &str, style: Style) -> u16 {
    let area = area.intersection(buf.area);
    if area.height == 0 || col >= area.width {
        return col;
    }
    let (end, _) = buf.set_stringn(
        area.x + col,
        area.y,
        text,
        usize::from(area.width - col),
        style,
    );
    end - area.x
}
