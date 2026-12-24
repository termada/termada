//! The Phone class: a two-line header with a `switch` button, and the
//! switcher that button opens over the whole screen. The switcher is the
//! sidebar, drawn and worked as on a wide screen, with one more tab:
//! `This chat` lists the messages of the chat on screen.
//!
//! Adapted from Herdr 0.9.3 (`src/client/shell/mobile.rs`; Apache-2.0).
//! Changed: the switcher shows the sidebar in place of Herdr's own list,
//! and lists the chat on screen.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Clear, Widget};
use termada_config::StatusIndicators;
use termada_proto::WorkspaceId;
use unicode_width::UnicodeWidthStr;

use super::navigator::Tab;
use super::{bars, fill, put, truncate};
use crate::layout::{self, WidthClass};
use crate::navigator::workspace_status;
use crate::theme::{Status, session_status, status_icon};
use crate::view::{Chat, ClientView, Overlay};

/// The `switch` and `close` buttons' width.
pub const BUTTON_WIDTH: u16 = 10;
const UPDATE_WIDTH: u16 = 9;
/// The least the workspace's name and the agents' summary need.
const MIN_STATUS_WIDTH: u16 = 20;

/// What a tap in the chat's list does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchTarget {
    /// Open one of the tabs.
    Tab(Tab),
    /// Scroll the chat on screen to a message, by its place in the chat.
    Message(usize),
}

/// One line of a message row: its pieces of text and their styles.
type Pieces = Vec<(String, Style)>;

/// One message row: its lines, its background, and what it opens.
#[derive(Debug)]
struct Item {
    lines: Vec<Pieces>,
    background: Color,
    target: SwitchTarget,
}

/// The `switch` button at the right of the header `area`.
pub fn switch_button(area: Rect) -> Rect {
    let width = BUTTON_WIDTH.min(area.width);
    Rect {
        x: area.right() - width,
        width,
        ..area
    }
}

/// The `update` button left of `switch`, while a newer build is offered
/// and the header has room for it beside the agents' summary.
pub fn update_button(view: &ClientView, area: Rect) -> Option<Rect> {
    let switch = switch_button(area);
    (bars::shows_update(view) && switch.x >= area.x + UPDATE_WIDTH + MIN_STATUS_WIDTH).then(|| {
        Rect {
            x: switch.x - UPDATE_WIDTH,
            width: UPDATE_WIDTH,
            ..area
        }
    })
}

/// The first column taken by the header's buttons.
pub fn buttons_x(view: &ClientView, area: Rect) -> u16 {
    update_button(view, area)
        .unwrap_or_else(|| switch_button(area))
        .x
}

/// True while the switcher covers the screen: open, or under a menu
/// opened from it.
pub fn shows(view: &ClientView) -> bool {
    view.width_class == WidthClass::Phone
        && match view.overlay {
            Some(Overlay::Navigator) => true,
            Some(Overlay::Menu { .. }) => view.nav.menu_over,
            _ => false,
        }
}

/// The header's place on `screen`.
pub fn header_area(screen: Rect) -> Rect {
    Rect {
        height: screen.height.min(2),
        ..screen
    }
}

/// Under the header: the sidebar, or the chat's messages.
fn body(screen: Rect) -> Rect {
    let header = screen.height.min(2);
    Rect {
        y: screen.y + header,
        height: screen.height - header,
        ..screen
    }
}

/// Where the sidebar is while the switcher shows it.
pub fn list(view: &ClientView, screen: Rect) -> Option<Rect> {
    (shows(view) && open_chat(view).is_none()).then(|| body(screen))
}

/// The header's tab line: `tab 2`, or `tab 2 · 2/3`; with tabs hidden,
/// the screen's name alone.
fn tab_status(view: &ClientView, workspace: WorkspaceId) -> String {
    let Some(ws) = view.model.workspaces.get(&workspace) else {
        return "tab 1".into();
    };
    let shown = if view.workspace == Some(workspace) {
        view.tab().map(|t| t.id)
    } else {
        None
    }
    .or_else(|| ws.tabs.first().copied());
    let at = ws.tabs.iter().position(|t| Some(*t) == shown).unwrap_or(0);
    let label = shown
        .and_then(|t| view.model.tabs.get(&t))
        .map_or_else(|| "1".into(), |t| view.tab_label(t));
    if !view.tab_bar {
        return label;
    }
    if ws.tabs.len() <= 1 {
        format!("tab {label}")
    } else {
        format!("tab {label} · {}/{}", at + 1, ws.tabs.len())
    }
}

/// The header's tab name on `area`, when the shown workspace has tabs to
/// go to: a tap there lists them.
pub fn tab_spot(view: &ClientView, area: Rect) -> Option<Rect> {
    let ws = view.workspace.and_then(|w| view.model.workspaces.get(&w))?;
    if ws.tabs.len() < 2 {
        return None;
    }
    let width = buttons_x(view, area).saturating_sub(area.x + 1);
    let tab_width = (layout::cols(&tab_status(view, ws.id)) + 1).min(width);
    Some(Rect {
        x: area.x + width - tab_width,
        width: tab_width,
        height: 1,
        ..area
    })
}

/// The header: the shown workspace and its tab, the agents' states, and
/// the `switch` button, which reads `close` while the switcher shows.
pub fn header(buf: &mut Buffer, area: Rect, view: &ClientView) {
    let p = view.palette;
    let panel = Style::new().bg(p.panel_bg);
    fill(buf, area, " ", panel);
    let button = switch_button(area);
    let status = Rect {
        width: buttons_x(view, area).saturating_sub(area.x + 1),
        ..area
    };
    let row = |y: u16, r: Rect| Rect {
        y: r.y + y,
        height: 1,
        ..r
    };
    match view.workspace.and_then(|w| view.model.workspaces.get(&w)) {
        None => {
            put(buf, row(0, status), 0, " no project", panel.fg(p.text));
        }
        Some(ws) => {
            let tabs = tab_status(view, ws.id);
            let tab_width = (layout::cols(&tabs) + 1).min(status.width);
            let name_width = status.width.saturating_sub(tab_width);
            let state = workspace_status(view, ws.id, view.now_ms);
            let top = row(0, status);
            put(
                buf,
                Rect {
                    width: name_width.min(3),
                    ..top
                },
                0,
                &format!(" {} ", status_icon(state, indicators(view))),
                panel.fg(p.status(state)),
            );
            put(
                buf,
                Rect {
                    width: name_width,
                    ..top
                },
                3,
                &truncate(&ws.label, usize::from(name_width.saturating_sub(4))),
                panel.fg(p.text).add_modifier(Modifier::BOLD),
            );
            put(
                buf,
                top,
                status.width.saturating_sub(tab_width) + 1,
                &tabs,
                panel.fg(p.overlay1),
            );
        }
    }
    if area.height > 1 {
        // The chat's card button and the bell sit left of `switch` on this line.
        let end = super::card::button_in_header(view, area)
            .or_else(|| super::bell::button_in_header(view, area))
            .map_or(status.right(), |button| button.x);
        let line = Rect {
            width: end.saturating_sub(area.x),
            ..row(1, status)
        };
        summary(buf, line, view);
    }
    if let Some(update) = update_button(view, area) {
        let style = Style::new()
            .fg(p.surface_dim)
            .bg(p.green)
            .add_modifier(Modifier::BOLD);
        fill(buf, update, " ", style);
        put(
            buf,
            row(update.height.saturating_sub(1).min(1), update),
            1,
            "update",
            style,
        );
    }
    // The button.
    fill(buf, button, " ", Style::new().bg(p.surface0));
    for y in 0..button.height {
        put(
            buf,
            row(y, button),
            0,
            "│",
            Style::new().fg(p.surface_dim).bg(p.surface0),
        );
    }
    // Open, the switcher closes from the same place.
    let label = if shows(view) { "× close" } else { "switch" };
    let label_row = row(button.height.saturating_sub(1).min(1), button);
    put(
        buf,
        label_row,
        1 + button.width.saturating_sub(1 + layout::cols(label)) / 2,
        label,
        Style::new()
            .fg(p.text)
            .bg(p.surface0)
            .add_modifier(Modifier::BOLD),
    );
}

fn indicators(view: &ClientView) -> StatusIndicators {
    view.config.config.ui.status_indicators
}

/// The agent summary: `no agents`, `all idle`, or the counts of
/// agents that need you, failed, finished, and work, the first in its
/// state's colour. Without room for every label, the last ones
/// are a symbol and a number.
fn summary(buf: &mut Buffer, line: Rect, view: &ClientView) {
    let p = view.palette;
    let panel = Style::new().bg(p.panel_bg);
    let states: Vec<Status> = view
        .model
        .sessions
        .values()
        .filter(|s| {
            s.agent.is_some()
                && !view
                    .model
                    .panes
                    .get(&s.pane)
                    .is_some_and(|p| p.waits_to_resume())
        })
        .map(|s| session_status(s, view.now_ms))
        .collect();
    let count = |keep: fn(Status) -> bool| states.iter().filter(|s| keep(**s)).count();
    let counts = [
        (Status::NeedsYou, "needs you", count(Status::needs_you)),
        (Status::Failed, "failed", count(|s| s == Status::Failed)),
        (Status::Done, "done", count(|s| s == Status::Done)),
        (Status::Working, "working", count(|s| s == Status::Working)),
    ];
    if states.is_empty() {
        put(buf, line, 0, " no agents", panel.fg(p.overlay1));
        return;
    }
    if counts.iter().all(|(_, _, n)| *n == 0) {
        put(buf, line, 0, " all idle", panel.fg(p.overlay1));
        return;
    }
    let dots = indicators(view) == StatusIndicators::Dots;
    let texts = |labels: usize| -> Vec<(Status, String)> {
        counts
            .into_iter()
            .filter(|(_, _, n)| *n > 0)
            .enumerate()
            .map(|(i, (status, label, n))| {
                let text = match (dots, status) {
                    _ if i >= labels => {
                        let symbol = status_icon(status, StatusIndicators::Symbols);
                        format!("{symbol} {n}")
                    }
                    (true, Status::NeedsYou) => format!("◉ {n} {label}"),
                    (true, Status::Working) => format!("{n} {label}"),
                    (true, _) => format!("● {n} {label}"),
                    (false, _) => {
                        format!("{} {n} {label}", status_icon(status, indicators(view)))
                    }
                };
                (status, text)
            })
            .collect()
    };
    let sep = " · ";
    let room = line.width.saturating_sub(1);
    let fits = |texts: &[(Status, String)]| {
        let gaps = sep.width() * texts.len().saturating_sub(1);
        layout::cells(gaps + texts.iter().map(|(_, t)| t.width()).sum::<usize>()) <= room
    };
    let texts = (1..=counts.len())
        .rev()
        .map(texts)
        .find(|t| fits(t))
        .unwrap_or_else(|| texts(1));
    // Room for the mark that says some are left out.
    let more = " …";
    let end = if fits(&texts) {
        line.width
    } else {
        line.width.saturating_sub(layout::cols(more))
    };
    let mut col = 1;
    for (i, (status, text)) in texts.iter().enumerate() {
        let sep = if i == 0 { "" } else { sep };
        if end.saturating_sub(col) < layout::cells(sep.width() + text.width()) {
            put(buf, line, col, more, panel.fg(p.overlay0));
            break;
        }
        col = put(buf, line, col, sep, panel.fg(p.overlay0));
        let style = if i == 0 {
            panel.fg(p.status(*status)).add_modifier(Modifier::BOLD)
        } else {
            panel.fg(p.overlay1)
        };
        col = put(buf, line, col, text, style);
    }
}

/// The chat of the pane on screen, when it has two or more messages to
/// list.
pub fn chat(view: &ClientView) -> Option<&Chat> {
    view.focused()
        .and_then(|pane| view.chats.get(&pane))
        .filter(|c| c.messages.len() >= 2)
}

/// The chat the switcher lists in place of the agents, when that tab is
/// chosen.
pub fn open_chat(view: &ClientView) -> Option<&Chat> {
    chat(view).filter(|_| view.nav.chat)
}

/// The chat's message rows, `width` columns of text wide.
fn items(view: &ClientView, width: u16) -> Vec<Item> {
    let Some(c) = open_chat(view) else {
        return Vec::new();
    };
    let p = view.palette;
    let width = usize::from(width);
    let cursor = view.nav.cursor;
    let current = c.current.unwrap_or(c.messages.len().saturating_sub(1));
    let one_line = |text: &str, room: usize| {
        truncate(&text.split_whitespace().collect::<Vec<_>>().join(" "), room)
    };
    let room = width.saturating_sub(2);
    c.messages
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let bg = if i == cursor {
                if p.surface0 == Color::Reset {
                    p.active_row_bg
                } else {
                    p.surface0
                }
            } else {
                p.panel_bg
            };
            let mark = if i == current {
                ("▎".to_owned(), Style::new().fg(p.accent).bg(bg))
            } else {
                (" ".to_owned(), Style::new().bg(bg))
            };
            // A message from before a compaction is no longer on screen.
            let prompt = if m.compacted {
                Style::new().fg(p.overlay1).bg(bg)
            } else {
                Style::new().fg(p.text).bg(bg).add_modifier(Modifier::BOLD)
            };
            Item {
                lines: vec![
                    vec![
                        mark.clone(),
                        (format!(" {}", one_line(&m.prompt, room)), prompt),
                    ],
                    vec![
                        mark,
                        (
                            format!(" {}", one_line(&m.reply, room)),
                            Style::new().fg(p.subtext0).bg(bg),
                        ),
                    ],
                    vec![(String::new(), Style::new().bg(p.panel_bg))],
                ],
                background: bg,
                target: SwitchTarget::Message(i),
            }
        })
        .collect()
}

/// The chat's rows that open something, in order: what the cursor moves
/// over. Empty while the switcher lists the agents.
pub fn targets(view: &ClientView) -> Vec<SwitchTarget> {
    open_chat(view).map_or_else(Vec::new, |c| {
        (0..c.messages.len()).map(SwitchTarget::Message).collect()
    })
}

/// The chat's list laid out on `screen`: each shown row's place and what
/// it opens.
#[derive(Debug)]
pub struct Switcher {
    /// Rows and tabs that open something, where they are drawn.
    pub hits: Vec<(Rect, SwitchTarget)>,
    rows: Vec<(u16, Pieces, Color)>,
    tabs: Rect,
    viewport: Rect,
    total: usize,
    scroll: usize,
}

/// The chat's messages on `screen`: under the header and the tabs.
fn viewport(screen: Rect) -> Rect {
    let body = body(screen);
    Rect {
        y: body.y + 1,
        height: body.height.saturating_sub(1),
        ..body
    }
}

/// The lines each message row takes, and the furthest the list scrolls.
fn extent(view: &ClientView, screen: Rect) -> (Vec<(usize, SwitchTarget)>, usize) {
    let viewport = viewport(screen);
    let rows: Vec<(usize, SwitchTarget)> = items(view, viewport.width.saturating_sub(1))
        .into_iter()
        .map(|i| (i.lines.len(), i.target))
        .collect();
    let total: usize = rows.iter().map(|(n, _)| n).sum();
    (rows, total.saturating_sub(usize::from(viewport.height)))
}

/// The furthest the chat's list on `screen` scrolls.
pub fn max_scroll(view: &ClientView, screen: Rect) -> usize {
    extent(view, screen).1
}

/// The scroll that brings the cursor's message into view moving the
/// list as little as it can.
pub fn reveal(view: &ClientView, screen: Rect) -> usize {
    let height = usize::from(viewport(screen).height);
    let (rows, max) = extent(view, screen);
    let scroll = view.nav.scroll.min(max);
    let cursor = targets(view).get(view.nav.cursor).copied();
    let mut start = 0;
    for (lines, target) in rows {
        let end = start + lines;
        if Some(target) == cursor {
            return if start < scroll {
                start
            } else if end > scroll + height {
                (end - height).min(max)
            } else {
                scroll
            };
        }
        start = end;
    }
    scroll
}

/// Lays the chat's list out on `screen`, scrolled by `view.nav.scroll`.
pub fn layout(view: &ClientView, screen: Rect) -> Switcher {
    let viewport = viewport(screen);
    let tabs = Rect {
        y: viewport.y.saturating_sub(1),
        height: 1,
        ..viewport
    };
    // The scrollbar takes the last column.
    let content = Rect {
        width: viewport.width.saturating_sub(1),
        ..viewport
    };
    let items = items(view, content.width.saturating_sub(1));
    let total: usize = items.iter().map(|i| i.lines.len()).sum();
    let height = usize::from(viewport.height);
    let scroll = view.nav.scroll.min(total.saturating_sub(height));
    let mut out = Switcher {
        hits: super::navigator::tabs(view)
            .into_iter()
            .map(|tab| {
                let rect = Rect {
                    x: tabs.x + tab.start,
                    width: tab.end - tab.start,
                    ..tabs
                };
                (rect, SwitchTarget::Tab(tab.target))
            })
            .collect(),
        rows: Vec::new(),
        tabs,
        viewport,
        total,
        scroll,
    };
    let mut row = 0;
    for item in items {
        let first = row;
        for line in item.lines {
            if row >= scroll && row < scroll + height {
                out.rows.push((
                    content.y + layout::cells(row - scroll),
                    line,
                    item.background,
                ));
            }
            row += 1;
        }
        let top = first.max(scroll);
        let bottom = row.min(scroll + height);
        if top < bottom {
            out.hits.push((
                Rect {
                    y: content.y + layout::cells(top - scroll),
                    height: layout::cells(bottom - top),
                    ..content
                },
                item.target,
            ));
        }
    }
    out
}

/// Draws the switcher over the whole `screen`: the header, then the
/// sidebar or the chat's messages.
pub fn switcher(buf: &mut Buffer, screen: Rect, view: &ClientView) {
    let p = view.palette;
    let panel = Style::new().bg(p.panel_bg);
    // Clear what was under it first.
    Clear.render(screen, buf);
    fill(buf, screen, " ", panel);
    header(buf, header_area(screen), view);
    super::bell::draw_button(buf, screen, view);
    if let Some(list) = list(view, screen) {
        super::navigator::draw(buf, list, view);
        return;
    }
    let s = layout(view, screen);
    super::navigator::draw_tabs(buf, s.tabs, view);
    for (y, pieces, background) in &s.rows {
        let line = Rect {
            y: *y,
            height: 1,
            width: s.viewport.width.saturating_sub(1),
            ..s.viewport
        };
        fill(buf, line, " ", Style::new().bg(*background));
        let mut col = 0;
        for (text, style) in pieces {
            col = put(buf, line, col, text, *style);
        }
    }
    // The scrollbar down the last column, when the rows do not all fit.
    let height = usize::from(s.viewport.height);
    if s.total > height {
        let lit = super::thumb(height, s.total, s.scroll);
        for i in 0..height {
            let line = Rect {
                y: s.viewport.y + layout::cells(i),
                height: 1,
                ..s.viewport
            };
            let (text, fg) = if lit.contains(&i) {
                ("▐", p.accent)
            } else {
                ("│", p.surface_dim)
            };
            put(buf, line, s.viewport.width - 1, text, panel.fg(fg));
        }
    }
}
