//! The Settings page: the areas on the left and the highlighted one's rows
//! on the right, or on a narrow window the areas and then one area's rows;
//! under them what the highlighted row does and the keys. Drawing and the
//! mouse share [`layout`].

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::Style;
use unicode_width::UnicodeWidthStr;

use super::bars::boxed;
use super::{fill, popup, put, wrap};
use crate::control::settings::Hit;
use crate::layout::cells;
use crate::settings::{self, Item, Row};
use crate::view::{ClientView, SettingsMode, SettingsPage};
use termada_config::catalog;

/// The widest the box goes.
const WIDTH: u16 = 100;
/// The tallest the box goes: the areas, and the help and keys under
/// them; longer lists scroll.
const HEIGHT: u16 = 24;
/// The areas' column, beside the rows on a wide window.
const AREAS: u16 = 16;
/// The narrowest content that has both columns.
const BOTH: u16 = 64;
/// Most lines the highlighted row's help takes.
const ABOUT: usize = 3;

/// Where the page's parts go.
#[derive(Debug, Clone)]
pub struct Layout {
    /// The whole box.
    pub outer: Rect,
    /// The areas' column, when shown.
    pub areas: Option<Rect>,
    /// Where the rows, or the choices, show.
    pub rows: Option<Rect>,
    /// Lines over the rows: the search, the file's state.
    pub above: Vec<(String, bool)>,
    /// The first row, or choice, shown.
    pub top: usize,
    /// Lines under the rows.
    pub below: Vec<(String, bool)>,
}

impl Layout {
    /// Where `at` lands.
    pub fn hit(&self, page: &SettingsPage, at: Position) -> Option<Hit> {
        if let Some(r) = self.areas
            && r.contains(at)
        {
            let i = usize::from(at.y - r.y);
            return (i < settings::areas().len()).then_some(Hit::Area(i));
        }
        let r = self.rows?;
        if !r.contains(at) {
            return None;
        }
        let i = self.top + usize::from(at.y - r.y);
        Some(match page.mode {
            SettingsMode::Pick { .. } => Hit::Choice(i),
            _ => Hit::Row(i),
        })
    }
}

fn title(page: &SettingsPage, narrow: bool) -> String {
    let area = settings::areas().get(page.area).map_or("", |a| a.title());
    let searching = page.search.as_deref().is_some_and(|q| !q.trim().is_empty());
    match (searching, page.keys_first, narrow && page.on_rows) {
        (true, _, _) => "Settings · search".to_owned(),
        (false, true, _) => "Keys".to_owned(),
        (false, false, true) => format!("Settings · {area}"),
        (false, false, false) => "Settings".to_owned(),
    }
}

/// Where everything goes on `screen`.
pub fn layout(view: &ClientView, screen: Rect, page: &SettingsPage) -> Layout {
    let outer = super::bars::popup_rect(screen, (WIDTH, HEIGHT));
    let content = super::bars::popup_content(outer);
    let narrow = content.width < BOTH;
    let width = usize::from(if narrow {
        content.width
    } else {
        content.width.saturating_sub(AREAS + 2)
    })
    .max(1);
    let rows = settings::rows(view, page);
    let cursor = settings::landed(&rows, page.cursor);
    let row = rows.get(cursor);
    let mut above = Vec::new();
    if let Some(query) = &page.search {
        let caret = if page.typing { "▏" } else { "" };
        above.push(if query.is_empty() {
            (format!("/ {caret}type to find a key or setting"), false)
        } else {
            (format!("/ {query}{caret}"), false)
        });
        if rows.is_empty() && !query.trim().is_empty() {
            above.push(("nothing matches".to_owned(), true));
        }
    } else if settings::areas().get(page.area) == Some(&settings::Area::File) {
        for (line, warn) in settings::file_lines(view) {
            above.extend(wrap(&line, width).into_iter().map(|l| (l, warn)));
        }
    }
    if !above.is_empty() {
        above.push((String::new(), false));
    }
    let below = below(view, page, row, width);
    let show_rows = !narrow || page.on_rows || page.search.is_some();
    let areas = (!narrow || !show_rows).then_some(Rect {
        width: if narrow { content.width } else { AREAS },
        ..content
    });
    let x = if narrow {
        content.x
    } else {
        content.x + AREAS + 2
    };
    let top_y = content.y + cells(above.len()).min(content.height);
    let bottom = content.y + content.height;
    let rows_height = bottom
        .saturating_sub(cells(below.len() + 1))
        .saturating_sub(top_y)
        .max(1);
    let rows_rect = show_rows.then_some(Rect {
        x,
        y: top_y,
        width: cells(width),
        height: rows_height,
    });
    let at = match page.mode {
        SettingsMode::Pick { cursor } => cursor,
        _ => cursor,
    };
    let top = at.saturating_sub(usize::from(rows_height).saturating_sub(1));
    Layout {
        outer,
        areas,
        rows: rows_rect,
        above,
        top,
        below,
    }
}

/// The help of the highlighted row, what is being typed or recorded, and
/// the keys.
fn below(
    view: &ClientView,
    page: &SettingsPage,
    row: Option<&Row>,
    width: usize,
) -> Vec<(String, bool)> {
    let mut lines: Vec<(String, bool)> = Vec::new();
    let on_rows = page.on_rows || page.search.is_some();
    if on_rows && let Some(row) = row {
        let about: Vec<String> = settings::about(view, row.item)
            .iter()
            .flat_map(|l| wrap(l, width))
            .collect();
        let keep = about.len().min(ABOUT);
        lines.extend(about.into_iter().take(keep).map(|l| (l, false)));
    }
    // A key being recorded, or asked about, shows in its row.
    if let (SettingsMode::Type { text }, Some(row)) = (&page.mode, row) {
        let doing = format!("{}: {text}▏", row.label);
        lines.extend(wrap(&doing, width).into_iter().map(|l| (l, true)));
    }
    let esc = if page.keys_first {
        "esc close"
    } else {
        "esc back"
    };
    let keys = match (&page.mode, row.map(|r| r.item)) {
        (SettingsMode::Pick { .. }, _) => "enter choose · esc cancel".to_owned(),
        (SettingsMode::Type { .. }, _) => "enter save · ctrl+u clear · esc cancel".to_owned(),
        (SettingsMode::Record { .. }, _) => "press the new keys · esc cancels".to_owned(),
        (SettingsMode::Take { .. }, _) => "enter moves it here · esc keeps it".to_owned(),
        (SettingsMode::Browse, _) if page.typing => {
            format!("type to find · ↑↓ move · enter change · tab more · {esc}")
        }
        (SettingsMode::Browse, _) if !on_rows => {
            "enter open · / search · e edit the file · esc close".to_owned()
        }
        (SettingsMode::Browse, Some(Item::Key(_))) => {
            let find = if page.search.is_some() {
                "tab find"
            } else {
                "/ find"
            };
            format!("enter change · a add · x clear · ⌫ default · {find} · {esc}")
        }
        (SettingsMode::Browse, Some(Item::File(_))) => "enter choose · esc back".to_owned(),
        (SettingsMode::Browse, _) => format!("enter change · ⌫ default · / search · {esc}"),
    };
    let keys = keys.as_str();
    lines.extend(wrap(keys, width).into_iter().map(|l| (l, false)));
    lines
}

/// Draws the page.
pub fn draw(buf: &mut Buffer, screen: Rect, view: &ClientView, page: &SettingsPage) {
    let l = layout(view, screen, page);
    let narrow = super::bars::popup_content(l.outer).width < BOTH;
    let content = boxed(
        buf,
        screen,
        (WIDTH, HEIGHT),
        &title(page, narrow),
        &view.palette,
    );
    let st = popup::styles(&view.palette);
    let line = |r: Rect, y: u16| Rect {
        y: r.y + y,
        height: 1,
        ..r
    };
    if let Some(r) = l.areas {
        for (i, area) in settings::areas().into_iter().enumerate() {
            let Ok(y) = u16::try_from(i) else { break };
            if y >= r.height {
                break;
            }
            let searching = page.search.as_deref().is_some_and(|q| !q.trim().is_empty());
            let here = i == page.area && !searching;
            let style = match (here, page.on_rows || page.search.is_some()) {
                (true, false) => st.selected,
                (true, true) => st.heading,
                _ => st.base,
            };
            fill(buf, line(r, y), " ", style);
            put(buf, line(r, y), 1, area.title(), style);
        }
    }
    if let Some(r) = l.rows {
        let above = Rect {
            y: r.y.saturating_sub(cells(l.above.len())),
            height: cells(l.above.len()),
            ..r
        };
        for (y, (text, warn)) in l.above.iter().enumerate() {
            let style = if *warn { st.warn } else { st.dim };
            put(buf, line(above, cells(y)), 0, text, style);
        }
        match page.mode {
            SettingsMode::Pick { cursor } => {
                let key = match settings::rows(view, page).get(page.cursor).map(|r| r.item) {
                    Some(Item::Setting(key)) => key,
                    _ => "",
                };
                let choices = settings::choices(key);
                let now = catalog::find(key)
                    .map(|s| s.value(&view.config.config))
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default();
                for (y, (i, name)) in choices
                    .iter()
                    .enumerate()
                    .skip(l.top)
                    .take(usize::from(r.height))
                    .enumerate()
                {
                    let style = if i == cursor { st.selected } else { st.base };
                    let at = line(r, cells(y));
                    fill(buf, at, " ", style);
                    let mark = if *name == now { "✓ " } else { "  " };
                    let label = format!("{mark}{}", settings::choice_label(key, name));
                    put(buf, at, 1, &label, style);
                }
            }
            _ => {
                let rows = settings::rows(view, page);
                let cursor = settings::landed(&rows, page.cursor);
                let focused = page.on_rows || page.search.is_some();
                for (y, (i, row)) in rows
                    .iter()
                    .enumerate()
                    .skip(l.top)
                    .take(usize::from(r.height))
                    .enumerate()
                {
                    let selected = focused && i == cursor;
                    let doing = selected.then_some(&page.mode);
                    draw_row(buf, line(r, cells(y)), view, row, (selected, doing), &st);
                }
            }
        }
    }
    let bottom = content.y + content.height;
    let first = bottom.saturating_sub(cells(l.below.len()));
    let full = Rect {
        height: 1,
        ..content
    };
    for (y, (text, strong)) in l.below.iter().enumerate() {
        let style: Style = if *strong { st.heading } else { st.dim };
        put(
            buf,
            Rect {
                y: first + cells(y),
                ..full
            },
            0,
            text,
            style,
        );
    }
}

/// One row: a mark when the file changes it, its name, and its value on
/// the right, which gives way to the name only past half the width. An
/// action's keys show as chips, or what recording them asks for; a
/// heading shows only its name.
fn draw_row(
    buf: &mut Buffer,
    r: Rect,
    view: &ClientView,
    row: &Row,
    (selected, doing): (bool, Option<&SettingsMode>),
    st: &popup::Styles,
) {
    if row.item == Item::Heading {
        fill(buf, r, " ", st.base);
        put(buf, r, 0, &row.label, st.heading);
        return;
    }
    let style = if selected { st.selected } else { st.base };
    fill(buf, r, " ", style);
    if row.changed {
        put(buf, r, 0, "•", if selected { style } else { st.heading });
    }
    if matches!(row.item, Item::Key(_) | Item::Prefix) {
        let chip = Style::new().fg(view.palette.text).bg(view.palette.surface1);
        let quiet = if selected { style } else { st.dim };
        let right: Vec<(String, Style)> = match doing {
            Some(SettingsMode::Record { after_prefix, .. }) => {
                if *after_prefix {
                    vec![
                        (format!(" {} ", view.keymap.prefix_cap()), chip),
                        (" then a key…".to_owned(), style),
                    ]
                } else {
                    vec![("press keys…".to_owned(), style)]
                }
            }
            Some(SettingsMode::Take { key, from, .. }) => {
                let other = crate::keymap::names()
                    .into_iter()
                    .find(|n| n.name == *from)
                    .map_or_else(|| (*from).to_owned(), |n| n.title);
                let mut out = chips(&[view.keymap.caps(key)], chip, style);
                out.push((format!("  is {other}'s"), style));
                out
            }
            _ if row.keys.is_empty() => vec![("none".to_owned(), quiet)],
            _ => fitting(&row.keys, usize::from(r.width) * 3 / 5, chip, style, quiet),
        };
        let cols: usize = right.iter().map(|(t, _)| t.width()).sum();
        let at = r.width.saturating_sub(cells(cols).saturating_add(1));
        put(
            buf,
            Rect {
                width: at.saturating_sub(1).max(1),
                ..r
            },
            2,
            &row.label,
            style,
        );
        let mut x = at;
        for (text, s) in &right {
            x = put(buf, r, x, text, *s);
        }
        return;
    }
    let room = usize::from(r.width / 2).max(1);
    let value = clip(&row.value, room);
    let value_cols = cells(value.width());
    let value_at = r.width.saturating_sub(value_cols.saturating_add(1));
    let label_room = Rect {
        width: value_at.saturating_sub(1).max(1),
        ..r
    };
    put(buf, label_room, 2, &row.label, style);
    if !value.is_empty() {
        put(
            buf,
            r,
            value_at,
            &value,
            if selected { style } else { st.dim },
        );
    }
}

/// Key chips: each binding's chips a space apart, bindings two apart.
fn chips(keys: &[Vec<String>], chip: Style, gap: Style) -> Vec<(String, Style)> {
    let mut out = Vec::new();
    for (i, binding) in keys.iter().enumerate() {
        if i > 0 {
            out.push(("  ".to_owned(), gap));
        }
        for (j, cap) in binding.iter().enumerate() {
            if j > 0 {
                out.push((" ".to_owned(), gap));
            }
            out.push((format!(" {cap} "), chip));
        }
    }
    out
}

/// As many of `keys`' bindings as fit in `room` columns, then how many
/// more there are; the first always shows.
fn fitting(
    keys: &[Vec<String>],
    room: usize,
    chip: Style,
    gap: Style,
    quiet: Style,
) -> Vec<(String, Style)> {
    let width = |n: usize| -> usize {
        chips(&keys[..n], chip, gap)
            .iter()
            .map(|(t, _)| t.width())
            .sum()
    };
    let more = |n: usize| if n < keys.len() { 4 } else { 0 };
    let shown = (1..=keys.len())
        .rev()
        .find(|n| width(*n) + more(*n) <= room)
        .unwrap_or(1);
    let mut out = chips(&keys[..shown], chip, gap);
    if shown < keys.len() {
        out.push((format!(" +{}", keys.len() - shown), quiet));
    }
    out
}

/// `text` cut to `cols` columns, with `…` when cut.
fn clip(text: &str, cols: usize) -> String {
    if text.width() <= cols {
        return text.to_owned();
    }
    let mut out = String::new();
    for c in text.chars() {
        if out.width() + 2 > cols {
            break;
        }
        out.push(c);
    }
    out.push('…');
    out
}
