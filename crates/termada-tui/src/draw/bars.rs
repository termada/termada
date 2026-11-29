//! The header, tab line, status line, and overlays.
//!
//! The tab scrolling is adapted from Herdr's `src/client/shell/tabs.rs`
//! (`centered_tab_scroll`, `max_tab_scroll`; Copyright Herdr contributors,
//! Apache-2.0; see NOTICE). Changed: names, and widths are read as slices.

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};

use termada_config::TabBarEntry;
use termada_proto::{StatusItem, TabId};

use super::{fill, popup, put};
use crate::action::Action;
use crate::keymap::PrefixState;
use crate::layout;
use crate::theme::Palette;
use crate::view::{ClientView, Overlay, Trouble, UpdateNotice, UpdateStage};

/// A clickable label on a one-line bar: its columns and what it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chip<T> {
    /// First column.
    pub start: u16,
    /// Column after the last.
    pub end: u16,
    /// The text drawn.
    pub text: String,
    /// What a click selects.
    pub target: T,
}

/// The narrowest tab chip.
const MIN_TAB_WIDTH: u16 = 8;

/// The new-tab button: ` + `.
const NEW_TAB: &str = " + ";

/// Each scroll button: ` < ` and ` > `.
const SCROLL_WIDTH: u16 = 3;

/// The tab line's layout, columns from its left edge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabStrip {
    /// The tabs shown, each label centred in its chip.
    pub tabs: Vec<Chip<TabId>>,
    /// ` < ` and ` > `, when the tabs do not all fit.
    pub scroll: Option<(Chip<()>, Chip<()>)>,
    /// ` + `, when the mouse is Termada's.
    pub new_tab: Option<Chip<()>>,
    /// `…` before the first chip, when tabs are hidden on the left.
    pub more_left: Option<u16>,
    /// `…` after the last chip, when tabs are hidden on the right.
    pub more_right: Option<u16>,
    /// Where `[ui] tab_bar_right`'s entries start, when they fit beside
    /// every tab.
    pub status: Option<u16>,
}

fn chip_label(view: &ClientView, tab: &termada_proto::Tab) -> String {
    let label = view.tab_label(tab);
    if view.zoomed && view.tab().is_some_and(|t| t.id == tab.id) {
        format!("{label} Z")
    } else {
        label
    }
}

/// The first tab shown so the focused one sits nearest the middle of
/// `room` columns.
fn centred_scroll(focused: usize, widths: &[u16], room: u16) -> usize {
    let mut best = focused;
    let mut best_distance = u16::MAX;
    for start in 0..=focused {
        let before = widths[start..focused]
            .iter()
            .fold(0u16, |w, t| w.saturating_add(t + 1));
        if before >= room {
            continue;
        }
        let width = widths[focused].min(room - before);
        let distance = (before * 2 + width).abs_diff(room);
        if distance <= best_distance {
            best_distance = distance;
            best = start;
        }
    }
    best
}

/// The last first-tab that still fills `room` with whole tabs.
fn max_scroll(widths: &[u16], room: u16) -> usize {
    let Some((&last, before)) = widths.split_last() else {
        return 0;
    };
    let mut start = before.len();
    let mut used = u32::from(last);
    for w in before.iter().rev() {
        let need = used + 1 + u32::from(*w);
        if need > u32::from(room) {
            break;
        }
        used = need;
        start -= 1;
    }
    start
}

/// The tab line `cols` wide: chips `max(label + 4, 8)` wide one column
/// apart, then ` + `; when they do not fit, ` < ` and ` > ` around the
/// chips scrolled to centre the shown tab, with `…` where tabs are hidden.
/// `[ui] tab_bar_right`'s entries go at the right end when every tab and
/// ` + ` still fit beside them, a column apart; otherwise they give way.
pub fn tab_strip(view: &ClientView, cols: u16) -> TabStrip {
    let width = status_width(view);
    let (_, _, total) = tab_widths(view);
    let fits = width > 0 && total.saturating_add(width + 1) <= cols;
    let mut strip = tabs_in(view, if fits { cols - width - 1 } else { cols });
    strip.status = fits.then(|| cols - width);
    strip
}

/// Each tab's chip label and width, and the columns all of them and
/// ` + ` take.
fn tab_widths(view: &ClientView) -> (Vec<String>, Vec<u16>, u16) {
    let tabs = view.tabs();
    let labels: Vec<String> = tabs.iter().map(|t| chip_label(view, t)).collect();
    let widths: Vec<u16> = labels
        .iter()
        .map(|l| (layout::cols(l) + 4).max(MIN_TAB_WIDTH))
        .collect();
    let plus = if view.mouse_capture {
        layout::cols(NEW_TAB)
    } else {
        0
    };
    let total = widths.iter().fold(0u16, |a, w| a.saturating_add(*w))
        + layout::cells(tabs.len().saturating_sub(1))
        + plus;
    (labels, widths, total)
}

/// `[ui] tab_bar_right`'s entries that have a value, in order: text, and
/// whether it is the zoom pill.
pub fn status_entries(view: &ClientView) -> Vec<(String, bool)> {
    let ui = &view.config.config.ui;
    let machine: Vec<&StatusItem> = ui
        .tab_bar_right
        .iter()
        .filter_map(|e| match e {
            TabBarEntry::Machine(item) => Some(item),
            _ => None,
        })
        .collect();
    // What the machine said, while it answered for these items.
    let values = view
        .tab_status
        .as_ref()
        .filter(|(asked, _)| asked.iter().eq(machine.iter().copied()))
        .map(|(_, values)| values.as_slice())
        .unwrap_or_default();
    let mut values = values.iter();
    ui.tab_bar_right
        .iter()
        .filter_map(|e| match e {
            TabBarEntry::Zoom => view.zoomed.then(|| (" ZOOM ".to_owned(), true)),
            TabBarEntry::Text(text) => Some((text.clone(), false)),
            TabBarEntry::Machine(_) => values.next().cloned().flatten().map(|v| (v, false)),
            TabBarEntry::Branch => branch(view).map(|b| (b, false)),
            TabBarEntry::View(key) => first_row(view, key).map(|t| (t, false)),
        })
        .filter(|(text, _)| !text.is_empty())
        .collect()
}

fn branch(view: &ClientView) -> Option<String> {
    view.model
        .git
        .get(&view.workspace?)
        .map(|git| git.branch.clone())
}

fn first_row(view: &ClientView, key: &str) -> Option<String> {
    let row = view.plugin_views.get(key)?.rows.first()?;
    Some(
        row.iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>()
            .join(" "),
    )
}

/// The columns [`status_entries`] take with their separators.
fn status_width(view: &ClientView) -> u16 {
    let entries = status_entries(view);
    let separator = layout::cols(&view.config.config.ui.tab_bar_right_separator);
    entries
        .iter()
        .fold(0u16, |w, (text, _)| w.saturating_add(layout::cols(text)))
        .saturating_add(separator.saturating_mul(layout::cells(entries.len().saturating_sub(1))))
}

/// The tabs on a line `cols` wide.
fn tabs_in(view: &ClientView, cols: u16) -> TabStrip {
    let tabs = view.tabs();
    let (labels, widths, total) = tab_widths(view);
    let mouse = view.mouse_capture;
    let plus = if mouse { layout::cols(NEW_TAB) } else { 0 };
    let strip_min = MIN_TAB_WIDTH + layout::cols(NEW_TAB) + SCROLL_WIDTH * 2;
    let overflow = total > cols && (!mouse || cols >= strip_min);
    let buttons = overflow && mouse;
    let room = if buttons {
        cols.saturating_sub(layout::cols(NEW_TAB) + SCROLL_WIDTH * 2)
    } else {
        cols.saturating_sub(plus)
    };
    let current = view.tab().map(|t| t.id);
    let focused = tabs.iter().position(|t| Some(t.id) == current).unwrap_or(0);
    let first = if overflow {
        centred_scroll(focused, &widths, room).min(max_scroll(&widths, room))
    } else {
        0
    };
    let mut x = if buttons { SCROLL_WIDTH } else { 0 };
    let right = if buttons {
        cols.saturating_sub(layout::cols(NEW_TAB) + SCROLL_WIDTH)
    } else {
        cols.saturating_sub(plus)
    };
    let mut shown = Vec::new();
    for (i, tab) in tabs.iter().enumerate().skip(first) {
        let w = widths[i].min(right.saturating_sub(x));
        if w == 0 {
            break;
        }
        let pad = w.saturating_sub(layout::cols(&labels[i]));
        let left = pad / 2;
        let text = format!(
            "{}{}{}",
            " ".repeat(usize::from(left)),
            labels[i],
            " ".repeat(usize::from(pad - left))
        );
        shown.push(Chip {
            start: x,
            end: x + w,
            text,
            target: tab.id,
        });
        x += w + 1;
        if w < widths[i] {
            break;
        }
    }
    let scroll = buttons.then(|| {
        (
            Chip {
                start: 0,
                end: SCROLL_WIDTH,
                text: " < ".into(),
                target: (),
            },
            Chip {
                start: right,
                end: right + SCROLL_WIDTH,
                text: " > ".into(),
                target: (),
            },
        )
    });
    let new_at = if buttons {
        right + SCROLL_WIDTH
    } else {
        x.min(cols)
    };
    let new_tab = mouse.then(|| Chip {
        start: new_at,
        end: (new_at + layout::cols(NEW_TAB)).min(cols),
        text: NEW_TAB.into(),
        target: (),
    });
    let shown_first = shown.first().map(|c| c.target);
    let shown_last = shown.last().map(|c| c.target);
    let more_left = (shown_first.is_some() && shown_first != tabs.first().map(|t| t.id))
        .then_some(if buttons { SCROLL_WIDTH } else { 0 });
    let more_right = (shown_last.is_some() && shown_last != tabs.last().map(|t| t.id)).then(|| {
        if buttons {
            right.saturating_sub(1)
        } else {
            cols.saturating_sub(1)
        }
    });
    TabStrip {
        tabs: shown,
        scroll,
        new_tab,
        more_left,
        more_right,
        status: None,
    }
}

/// The tab chips shown on a tab line `cols` wide.
pub fn tab_chips(view: &ClientView, cols: u16) -> Vec<Chip<TabId>> {
    tab_strip(view, cols).tabs
}

/// The ` + ` that opens a new tab.
pub fn new_tab_chip(view: &ClientView, cols: u16) -> Option<Chip<()>> {
    tab_strip(view, cols).new_tab
}

/// The tabs of the shown workspace: the line on the panel colour, the
/// shown tab's chip in the accent colour.
pub fn tabs(buf: &mut Buffer, area: Rect, view: &ClientView) {
    let p = view.palette;
    fill(buf, area, " ", Style::new().bg(p.panel_bg));
    let strip = tab_strip(view, area.width);
    let current = view.tab().map(|t| t.id);
    let named = |id: TabId| view.model.tabs.get(&id).is_some_and(|t| t.label.is_some());
    for chip in &strip.tabs {
        let style = if Some(chip.target) == current {
            let base = Style::new().fg(p.on_accent()).bg(p.accent);
            if named(chip.target) {
                base.add_modifier(Modifier::BOLD)
            } else {
                base
            }
        } else if named(chip.target) {
            Style::new().fg(p.overlay1).bg(p.surface0)
        } else {
            Style::new().fg(p.overlay0).bg(p.surface0)
        };
        put(buf, area, chip.start, &chip.text, style);
    }
    if let Some((back, on)) = &strip.scroll {
        let first = strip.tabs.first().map(|c| c.target);
        let last = strip.tabs.last().map(|c| c.target);
        let all = view.tabs();
        for (chip, more) in [
            (back, first != all.first().map(|t| t.id)),
            (on, last != all.last().map(|t| t.id)),
        ] {
            let fg = if more { p.overlay1 } else { p.overlay0 };
            put(
                buf,
                area,
                chip.start,
                &chip.text,
                Style::new().fg(fg).bg(p.surface0),
            );
        }
    }
    if let Some(chip) = &strip.new_tab {
        put(
            buf,
            area,
            chip.start,
            &chip.text,
            Style::new().fg(p.overlay1).bg(p.panel_bg),
        );
    }
    for col in [strip.more_left, strip.more_right].into_iter().flatten() {
        put(buf, area, col, "…", Style::new().fg(p.overlay0));
    }
    if let Some(mut x) = strip.status {
        let separator = &view.config.config.ui.tab_bar_right_separator;
        for (i, (text, pill)) in status_entries(view).iter().enumerate() {
            if i > 0 {
                put(
                    buf,
                    area,
                    x,
                    separator,
                    Style::new().fg(p.overlay0).bg(p.panel_bg),
                );
                x += layout::cols(separator);
            }
            let style = if *pill {
                Style::new()
                    .fg(p.on_accent())
                    .bg(p.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(p.overlay1).bg(p.panel_bg)
            };
            put(buf, area, x, text, style);
            x += layout::cols(text);
        }
    }
}

/// True while the bar over the panes' last row has something to say: a
/// lost machine, a mode, a prompt, a drag, an undo notice, a message, or
/// Termada's builds.
pub fn status_shown(view: &ClientView) -> bool {
    holds_bar(view) || view.update.is_some() || view.connecting.is_some()
}

/// True while something more pressing than the update notice has the bar.
fn holds_bar(view: &ClientView) -> bool {
    view.banner.is_some() || in_use(view)
}

/// True while the bar is the user's for something they are doing or were
/// just told: a mode, a prompt, a drag, an undo notice, or a message.
fn in_use(view: &ClientView) -> bool {
    view.copy.is_some()
        || view.keys != PrefixState::Normal
        || view.overlay == Some(Overlay::Navigator)
        || view.drag.is_some_and(|d| d.over.is_some())
        || view.undo.is_some()
        || view.message.is_some()
        || view.note.is_some()
}

/// The update notice, while nothing more pressing has the bar. A newer
/// build to switch to shows through a machine's trouble, which the update
/// may be what clears, so trouble never keeps the user from updating.
fn update_shown(view: &ClientView) -> Option<&UpdateNotice> {
    view.update
        .as_ref()
        .filter(|u| !in_use(view) && (view.banner.is_none() || u.stage == UpdateStage::Available))
}

/// True while the bar offers a newer build: a click there updates.
pub fn shows_update(view: &ClientView) -> bool {
    update_shown(view).is_some_and(|u| u.stage == UpdateStage::Available)
}

/// The key bound to `action` after the prefix: `?` for `prefix ?`.
pub(super) fn prefix_key(view: &ClientView, action: Action) -> Option<String> {
    let prefix = view.keymap.prefix_cap();
    view.keymap
        .caps_for(action)
        .into_iter()
        .find_map(|caps| match caps.as_slice() {
            [first, key] if *first == prefix => Some(key.clone()),
            _ => None,
        })
}

/// [`prefix_key`], as the prefix mode bar names it.
fn after_prefix(view: &ClientView, action: Action) -> String {
    prefix_key(view, action).unwrap_or_else(|| "unset".into())
}

/// The bar's pieces in the current mode.
fn mode_segments(
    view: &ClientView,
    width: u16,
    (base, key, mode): (Style, Style, Style),
) -> Vec<(String, Style)> {
    let p = view.palette;
    let seg = |pieces: &[(&str, Style)]| -> Vec<(String, Style)> {
        pieces.iter().map(|(t, s)| ((*t).to_owned(), *s)).collect()
    };
    let trouble = match &view.banner {
        Some(Trouble::Error(text)) => vec![(" ERROR ".into(), mode), (format!(" {text}"), base)],
        // Trouble Termada is getting past needs nothing from the user.
        Some(Trouble::Waiting(text)) => vec![(format!(" ◌ {text}"), base.fg(p.yellow))],
        None => Vec::new(),
    };
    if !trouble.is_empty() {
        let Some(update) = update_shown(view) else {
            return trouble;
        };
        let mut out = update_segments(view, update, width, (base, key, mode));
        out.push(("   ".into(), base));
        out.extend(trouble);
        return out;
    }
    if let Some(copy) = &view.copy {
        if let Some(search) = copy.search.as_ref().filter(|s| s.typing) {
            let marker = if search.backward { "?" } else { "/" };
            let text_style = Style::new().fg(p.text).bg(p.panel_bg);
            return vec![
                (" COPY ".into(), mode),
                (" ".into(), base),
                (marker.into(), key),
                (search.query.clone(), text_style),
                ("█".into(), text_style),
            ];
        }
        let select = if copy.anchor.is_some() {
            " selecting  "
        } else {
            " select  "
        };
        // The count after n/N: ` 2/7`, or ` 0/0` with no match.
        let repeat = copy.match_status().map_or_else(
            || " repeat  ".to_owned(),
            |(at, total)| format!(" repeat {at}/{total}  "),
        );
        return seg(&[
            (" COPY ", mode),
            (" ", base),
            ("h/j/k/l w/b/e { }", key),
            (" move  ", base),
            ("/ ?", key),
            (" search  ", base),
            ("n/N", key),
            (&repeat, base),
            ("v/space", key),
            (select, base),
            ("y/enter", key),
            (" copy  ", base),
            ("q/esc", key),
            (" exit", base),
        ]);
    }
    if view.overlay == Some(Overlay::Navigator) {
        if view.nav.typing {
            return seg(&[
                (" NAVIGATE ", mode),
                (" type to search  ", base),
                ("enter", key),
                (" done  ", base),
                ("esc", key),
                (" clear", base),
            ]);
        }
        return seg(&[
            (" NAVIGATE ", mode),
            (" esc back  ", base),
            ("↑/↓", key),
            (" move  ", base),
            ("tab", key),
            (" section  ", base),
            ("enter", key),
            (" open  ", base),
            ("/", key),
            (" search  ", base),
            ("m", key),
            (" menu", base),
        ]);
    }
    match view.keys {
        PrefixState::Prefix => {
            return vec![
                (" PREFIX ".into(), mode),
                (" ".into(), base),
                ("esc".into(), key),
                (" cancel  ".into(), base),
                (view.keymap.prefix_name(), key),
                (" send prefix  ".into(), base),
                (after_prefix(view, Action::OpenNavigator), key),
                (" project nav  ".into(), base),
                (after_prefix(view, Action::Help), key),
                (" keybinds".into(), base),
            ];
        }
        PrefixState::Resize => {
            return seg(&[
                (" RESIZE ", mode.bg(p.mauve)),
                ("  ", base),
                ("h/l", key),
                (" width  ", base),
                ("j/k", key),
                (" height  ", base),
                ("esc", key),
                (" done", base),
            ]);
        }
        PrefixState::Arrange => {
            return seg(&[
                (" ARRANGE ", mode.bg(p.mauve)),
                ("  ", base),
                ("arrows", key),
                (" move pane  ", base),
                ("shift+arrows", key),
                (" size  ", base),
                ("=", key),
                (" even out  ", base),
                ("esc", key),
                (" done", base),
            ]);
        }
        PrefixState::Normal => {}
    }
    if let Some(drag) = view.drag.filter(|d| d.over.is_some()) {
        let what = match drag.source {
            crate::menu::DragSource::Session(_) => "move to a pane, tab or project",
            crate::menu::DragSource::Tab(_) => "move tab to a place or project",
            crate::menu::DragSource::Workspace(_) => "move project to a place",
        };
        return vec![(format!(" {what}"), key)];
    }
    let mut out = Vec::new();
    if let Some(undo) = &view.undo {
        let keys = key_text(view, Action::Undo);
        let text = crate::control::undo_text(undo, view.now_ms, keys.as_deref());
        out.push((
            format!(" {text}  "),
            Style::new().fg(p.yellow).bg(p.panel_bg),
        ));
    }
    if let Some(message) = &view.message {
        out.push((format!(" {message}"), Style::new().fg(p.red).bg(p.panel_bg)));
    } else if let Some(note) = &view.note {
        out.push((format!(" {note}"), Style::new().fg(p.text).bg(p.panel_bg)));
    }
    if let Some(update) = update_shown(view) {
        return update_segments(view, update, width, (base, key, mode));
    }
    // Reaching a machine is not trouble: plain words, when nothing else
    // has the bar.
    if out.is_empty()
        && let Some(text) = &view.connecting
    {
        out.push((format!(" {text}"), base));
    }
    out
}

/// The bar's pieces for the update notice: Available, then Updating, then
/// Updated, as an app's own update goes, in a few words. A chip asks for
/// something: a click to update, or a build still to install where
/// machines differ.
fn update_segments(
    view: &ClientView,
    update: &UpdateNotice,
    width: u16,
    (base, key, mode): (Style, Style, Style),
) -> Vec<(String, Style)> {
    const CHIP: &str = " UPDATE ";
    const ACTION: &str = "Update now";
    let p = view.palette;
    let text = Style::new().fg(p.text).bg(p.panel_bg);
    let chip = |words: String, colour| {
        vec![
            (CHIP.to_owned(), mode.bg(colour)),
            (format!(" {words}"), text),
        ]
    };
    match update.stage {
        UpdateStage::Available => {
            let room = usize::from(width).saturating_sub(CHIP.len() + 1 + 2 + ACTION.len());
            let mut segments = chip(super::truncate(&update.text, room), p.green);
            segments.extend([("  ".to_owned(), base), (ACTION.to_owned(), key)]);
            segments
        }
        UpdateStage::Differs => chip(update.text.clone(), p.yellow),
        UpdateStage::Updating => vec![(
            format!(" {} {}", super::bell::spinner(view.now_ms), update.text),
            base.fg(p.accent),
        )],
        UpdateStage::Updated => vec![(format!(" ✓ {}", update.text), base.fg(p.green))],
    }
}

/// The mode bar over the panes' last row: the mode in the accent
/// colour, then its keys; prompts, messages, and the undo notice show
/// there too while they last.
pub fn status(buf: &mut Buffer, area: Rect, view: &ClientView) {
    let p = view.palette;
    let base = Style::reset().fg(p.overlay0).bg(p.panel_bg);
    fill(buf, area, " ", base);
    let key = Style::new()
        .fg(p.accent)
        .bg(p.panel_bg)
        .add_modifier(Modifier::BOLD);
    let mode = Style::new()
        .fg(if p.panel_bg == Color::Reset {
            p.surface_dim
        } else {
            p.panel_bg
        })
        .bg(p.accent)
        .add_modifier(Modifier::BOLD);
    let mut col = 0;
    for (text, style) in mode_segments(view, area.width, (base, key, mode)) {
        if col >= area.width {
            break;
        }
        col = put(buf, area, col, &text, style);
    }
}

/// The first key bound to `action`, with the prefix spelled out: `ctrl b u`.
fn key_text(view: &ClientView, action: Action) -> Option<String> {
    view.keymap.shown_for(action).into_iter().next()
}

/// Where a click lands on a popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupHit {
    /// Off the popup.
    Outside,
    /// On the popup, off its rows.
    Inside,
    /// On row `i` of its list.
    Row(usize),
}

/// A popup's list: the box, where its rows show, the first row shown,
/// and how many rows there are. Drawing and the mouse share it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListArea {
    /// The whole box.
    pub outer: Rect,
    /// Where the rows show.
    pub rows: Rect,
    /// The index of the first row shown.
    pub top: usize,
    /// How many rows the list has.
    pub count: usize,
}

impl ListArea {
    /// Where `at` lands.
    pub fn hit(&self, at: Position) -> PopupHit {
        if !self.outer.contains(at) {
            return PopupHit::Outside;
        }
        if !self.rows.contains(at) {
            return PopupHit::Inside;
        }
        let i = self.top + usize::from(at.y - self.rows.y);
        if i < self.count {
            PopupHit::Row(i)
        } else {
            PopupHit::Inside
        }
    }
}

/// The box `boxed` draws for content `width` by `height`, centred on
/// `screen`.
pub fn popup_rect(screen: Rect, (width, height): (u16, u16)) -> Rect {
    let width = width.saturating_add(2).min(screen.width.saturating_sub(2));
    let height = height
        .saturating_add(1)
        .min(screen.height.saturating_sub(2));
    Rect {
        x: screen.x + (screen.width - width) / 2,
        y: screen.y + (screen.height - height) / 2,
        width,
        height,
    }
}

/// Where `boxed` puts the content of the box `area`: inside its border
/// and under its title and a blank line.
pub fn popup_content(area: Rect) -> Rect {
    Rect {
        x: area.x + 2,
        y: area.y + 3,
        width: area.width.saturating_sub(4),
        height: area.height.saturating_sub(4),
    }
}

/// A popup `width` by `height` centred on `screen`: the accent box with
/// `title` in bold on its first line. Returns where the content goes,
/// `width - 2` by `height - 3`, under a blank line.
pub(crate) fn boxed(
    buf: &mut Buffer,
    screen: Rect,
    size: (u16, u16),
    title: &str,
    p: &Palette,
) -> Rect {
    let area = popup_rect(screen, size);
    let Some(inner) = popup::frame(buf, area, p) else {
        return Rect {
            width: 0,
            height: 0,
            ..area
        };
    };
    put(
        buf,
        inner,
        1,
        title,
        popup::styles(p).base.add_modifier(Modifier::BOLD),
    );
    popup_content(area)
}

/// The archive's recovery key, until the user says it is written down.
pub fn recovery_key(buf: &mut Buffer, screen: Rect, key: &str, p: &Palette) {
    let s = popup::styles(p);
    let mut lines: Vec<(&str, Style)> = vec![
        (
            "Write this recovery key down and keep it safe. It opens every",
            s.base,
        ),
        (
            "session archived on this machine, here or on another one.",
            s.base,
        ),
        ("", s.base),
    ];
    let strong = s.base.add_modifier(Modifier::BOLD);
    lines.extend(key.lines().map(|l| (l, strong)));
    lines.extend([("", s.base), ("y saved it · esc later", s.dim)]);
    let height = layout::cells(lines.len()).saturating_add(3);
    let inner = boxed(buf, screen, (68, height), "Archive recovery key", p);
    for (y, (text, style)) in lines.iter().enumerate() {
        let Ok(y) = u16::try_from(y) else { break };
        if y >= inner.height {
            break;
        }
        let line = Rect {
            y: inner.y + y,
            height: 1,
            ..inner
        };
        put(buf, line, 0, text, *style);
    }
}

/// The workspace list's labels.
fn workspace_labels(view: &ClientView) -> Vec<String> {
    view.model
        .workspace_order
        .iter()
        .filter_map(|id| view.model.workspaces.get(id))
        .map(|ws| ws.label.clone())
        .collect()
}

/// The shown workspace's tabs' labels.
fn tab_labels(view: &ClientView) -> Vec<String> {
    view.tabs()
        .into_iter()
        .enumerate()
        .map(|(i, tab)| match view.tab_name(tab) {
            Some(name) => format!("{} {name}", i + 1),
            None => (i + 1).to_string(),
        })
        .collect()
}

/// The workspace list with row `selected` highlighted.
pub fn picker(buf: &mut Buffer, screen: Rect, view: &ClientView, selected: usize) {
    list(
        buf,
        screen,
        ("Projects (enter opens, esc closes)", &view.palette),
        &workspace_labels(view),
        selected,
    );
}

/// The workspace list's area, scrolled so row `selected` shows.
pub fn picker_area(view: &ClientView, screen: Rect, selected: usize) -> ListArea {
    list_area(screen, workspace_labels(view).len(), selected)
}

/// The shown workspace's tabs with row `selected` highlighted.
pub fn tab_picker(buf: &mut Buffer, screen: Rect, view: &ClientView, selected: usize) {
    list(
        buf,
        screen,
        ("Tabs (enter opens, esc closes)", &view.palette),
        &tab_labels(view),
        selected,
    );
}

/// The tab list's area, scrolled so row `selected` shows.
pub fn tab_picker_area(view: &ClientView, screen: Rect, selected: usize) -> ListArea {
    list_area(screen, tab_labels(view).len(), selected)
}

/// The size of a box listing `count` labels.
fn list_size(count: usize) -> (u16, u16) {
    (40, layout::cells(count).saturating_add(4))
}

/// The area of a list of `count` labels, scrolled so row `selected`
/// shows.
pub(super) fn list_area(screen: Rect, count: usize, selected: usize) -> ListArea {
    let outer = popup_rect(screen, list_size(count));
    let rows = popup_content(outer);
    ListArea {
        outer,
        rows,
        top: selected.saturating_sub(usize::from(rows.height).saturating_sub(1)),
        count,
    }
}

/// Draws a list of `labels` with row `selected` highlighted and kept in
/// view.
pub(super) fn list(
    buf: &mut Buffer,
    screen: Rect,
    (title, p): (&str, &Palette),
    labels: &[String],
    selected: usize,
) {
    let at = list_area(screen, labels.len(), selected);
    boxed(buf, screen, list_size(labels.len()), title, p);
    let s = popup::styles(p);
    let shown = usize::from(at.rows.height);
    for (y, (i, label)) in labels
        .iter()
        .enumerate()
        .skip(at.top)
        .take(shown)
        .enumerate()
    {
        let line = Rect {
            y: at.rows.y + layout::cells(y),
            height: 1,
            ..at.rows
        };
        let style = if i == selected { s.selected } else { s.base };
        fill(buf, line, " ", style);
        put(buf, line, 1, label, style);
    }
}
