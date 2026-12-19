//! The bell in the top-right corner at every width, and its list: a card
//! under it on a desktop, the whole screen on a phone. The bell takes the
//! colour of the most urgent unread item, with a small raised count; the
//! list groups items by kind, each with a dot until read.

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Clear, Widget};
use termada_config::Icons;

use super::bars::PopupHit;
use super::{fill, phone, popup, put, truncate};
use crate::bell::{self, BellItem, BellKind};
use crate::layout::{self, WidthClass};
use crate::navigator::age;
use crate::theme::{agent_icon, status_word};
use crate::view::{ClientView, ConnectOffer, OfferKind, UpdateStage};

/// The bell, a two-digit badge and the current build's mark.
pub const WIDTH: u16 = 6;

/// The desktop card's widest.
const LIST_WIDTH: u16 = 64;

const MARK_ALL: &str = "Mark all read";
const FOOTER: &str = "↑↓ move · enter open · e settle · s snooze · r read · esc";
/// The keys while an offer to connect agents is selected.
const CONNECT_FOOTER: &str = "↑↓ move · enter connect · x not now · esc close";
/// The keys while an offer to update agents is selected.
const UPDATE_OFFER_FOOTER: &str = "↑↓ move · enter update · x not now · esc close";
/// The keys while a Termada update item is selected.
const SYSTEM_UPDATE_FOOTER: &str = "↑↓ move · enter update · esc close";
const NOT_NOW: &str = "[ Not now ]";
const UPDATE_NOW: &str = "[ Update now ]";

/// Animated spinner frame derived from `now_ms`.
pub(crate) fn spinner(now_ms: i64) -> &'static str {
    const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    let step = usize::try_from(now_ms.max(0) / 100).unwrap_or(0);
    FRAMES[step % FRAMES.len()]
}

/// Where the bell button sits on `screen`: in a phone's header left of
/// `switch`, on its label's line, else at the right end of a top tab
/// line, else at the right of the sidebar's first line, else over the
/// panes' top-right corner.
pub fn button(view: &ClientView, screen: Rect) -> Option<Rect> {
    let r = super::regions(view, screen);
    let screen = super::custom::docks(view, screen).1;
    let at = |x: u16, y: u16| Rect {
        x,
        y,
        width: WIDTH,
        height: 1,
    };
    if let Some(header) = r.header {
        return button_in_header(view, header);
    }
    if on_tab_line(view, r.tabs, screen) {
        let x = r.card_button.map_or(r.tabs.right(), |b| b.right());
        return Some(at(x, r.tabs.y));
    }
    if let Some(side) = r.sidebar {
        return (side.width > WIDTH + 10).then(|| at(side.right() - 1 - WIDTH, side.y));
    }
    (r.panes.width > WIDTH && r.panes.height > 0).then(|| at(r.panes.right() - WIDTH, r.panes.y))
}

/// Where the bell sits in a phone's `header`: left of its buttons, on
/// their labels' line, when there is room.
pub fn button_in_header(view: &ClientView, header: Rect) -> Option<Rect> {
    let buttons = phone::buttons_x(view, header);
    let y = header.y + header.height.saturating_sub(1).min(1);
    (buttons >= header.x + WIDTH + 12).then(|| Rect {
        x: buttons - WIDTH,
        y,
        width: WIDTH,
        height: 1,
    })
}

/// True when the bell takes the right end of `tabs`, a tab line at the
/// top of `screen`; the tab line is drawn that much narrower.
pub fn on_tab_line(view: &ClientView, tabs: Rect, screen: Rect) -> bool {
    view.width_class == WidthClass::Docked && tabs.height > 0 && tabs.y == screen.y
}

/// True when the bell sits at the right of the docked sidebar's first
/// line, with no tab line at the top to hold it.
pub fn on_sidebar(view: &ClientView) -> bool {
    view.width_class == WidthClass::Docked && super::tab_line(view) != layout::TabLine::Top
}

/// An item's mark and its colour: the state's icon, as the sidebar's
/// rows draw it, `+` for agents to connect, or `!` for a machine.
fn mark(view: &ClientView, item: &BellItem) -> (&'static str, Color) {
    let p = view.palette;
    let ui = &view.config.config.ui;
    match (item.status, item.kind) {
        (Some(status), _) => (
            agent_icon(status, view.effective_icons(), ui.status_indicators),
            p.status(status),
        ),
        (None, BellKind::SystemUpdate) => match view.update.as_ref().map(|u| u.stage) {
            Some(UpdateStage::Available) => ("↑", p.green),
            Some(UpdateStage::Updating) => (spinner(view.now_ms), p.accent),
            Some(UpdateStage::Updated) => ("✓", p.green),
            Some(UpdateStage::Differs) | None => ("↑", p.yellow),
        },
        (None, BellKind::Connect) => ("+", p.blue),
        (None, BellKind::Updates) => ("↑", p.blue),
        (None, _) => ("!", p.yellow),
    }
}

/// The column titles start at: past the mark, which a Nerd Font icon
/// draws two cells wide.
fn text_col(view: &ClientView) -> u16 {
    if view.effective_icons() == Icons::Nerd {
        4
    } else {
        3
    }
}

/// Draws the bell button: the bell, bright while anything is unread or
/// the list is open, and a red badge with the unread count.
pub fn draw_button(buf: &mut Buffer, screen: Rect, view: &ClientView) {
    let Some(rect) = button(view, screen) else {
        return;
    };
    let p = view.palette;
    let items = bell::items(view);
    let unread = bell::unread(&items);
    let open = matches!(view.overlay, Some(crate::view::Overlay::Bell { .. }));
    let base = if view.width_class == WidthClass::Phone {
        Style::new().bg(p.panel_bg)
    } else {
        Style::new()
    };
    let nerd = view.effective_icons() == Icons::Nerd;
    // The bell takes the colour of the most urgent thing unread.
    let urgent = |kind| items.iter().any(|i| i.unread && i.kind == kind);
    let colour = if urgent(BellKind::NeedsYou) {
        p.peach
    } else if urgent(BellKind::Failed) {
        p.red
    } else if urgent(BellKind::MachineLost) {
        p.yellow
    } else if unread > 0 || open {
        p.text
    } else {
        p.overlay0
    };
    fill(buf, rect, " ", base);
    let icon = match (nerd, unread > 0) {
        (true, true) => "\u{f0f3}",
        (true, false) => "\u{f0a2}",
        (false, true) => "◆",
        (false, false) => "◇",
    };
    put(buf, rect, 1, icon, base.fg(colour));
    if let Some(update) = items
        .iter()
        .find(|item| item.kind == BellKind::SystemUpdate)
    {
        let (symbol, colour) = mark(view, update);
        put(buf, rect, WIDTH - 1, symbol, base.fg(colour));
    }
    if unread == 0 {
        return;
    }
    // A small raised count beside it, in the same colour.
    let raised: String = unread
        .min(99)
        .to_string()
        .chars()
        .map(|d| match d {
            '0' => '⁰',
            '1' => '¹',
            '2' => '²',
            '3' => '³',
            '4' => '⁴',
            '5' => '⁵',
            '6' => '⁶',
            '7' => '⁷',
            '8' => '⁸',
            _ => '⁹',
        })
        .collect();
    put(buf, rect, 3, &raised, base.fg(colour));
}

/// One line of the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line {
    /// A kind's heading.
    Heading(BellKind),
    /// Line `part` of item `i`.
    Item { i: usize, part: u16 },
    /// A gap between items, on a phone.
    Gap,
}

/// The bell's list laid out: the box, its buttons, and where its lines
/// show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BellLayout {
    /// The whole list.
    pub outer: Rect,
    /// `Mark all read`.
    pub mark_all: Rect,
    /// The close button, on a phone.
    pub close: Option<Rect>,
    /// Where the lines show.
    pub rows: Rect,
    /// The keys, on a desktop.
    pub footer: Option<Rect>,
    /// Each offer's `Not now` button, by item, while it shows.
    pub not_now: Vec<(usize, Rect)>,
    /// The lines shown, top down from `rows.y`.
    lines: Vec<Line>,
}

impl BellLayout {
    /// Where `at` lands: `Row(i)` on item `i`.
    pub fn hit(&self, at: Position) -> PopupHit {
        if !self.outer.contains(at) {
            return PopupHit::Outside;
        }
        if !self.rows.contains(at) {
            return PopupHit::Inside;
        }
        match self.lines.get(usize::from(at.y - self.rows.y)) {
            Some(Line::Item { i, .. }) => PopupHit::Row(*i),
            _ => PopupHit::Inside,
        }
    }
}

/// Every line of the list for `items`: a heading before each kind, then
/// two lines an item, with a gap after each on a phone.
fn all_lines(items: &[BellItem], phone: bool) -> Vec<Line> {
    let mut out = Vec::new();
    let mut kind = None;
    for (i, item) in items.iter().enumerate() {
        if kind != Some(item.kind) {
            kind = Some(item.kind);
            out.push(Line::Heading(item.kind));
        }
        out.push(Line::Item { i, part: 0 });
        out.push(Line::Item { i, part: 1 });
        if phone {
            out.push(Line::Gap);
        }
    }
    out
}

/// The list on `screen` with item `cursor` kept in view.
pub fn layout(view: &ClientView, screen: Rect, cursor: usize) -> BellLayout {
    let items = bell::items(view);
    let phone = view.width_class == WidthClass::Phone;
    let all = all_lines(&items, phone);
    let body = layout::cells(all.len().max(1));
    let outer = if phone {
        screen
    } else {
        let anchor = button(view, screen).unwrap_or(Rect {
            x: screen.right(),
            y: screen.y,
            width: 0,
            height: 1,
        });
        let width = LIST_WIDTH.min(screen.width.saturating_sub(2));
        let y = anchor.bottom().min(screen.bottom());
        // The title, its rule, the lines, the footer, and the box.
        let height = body
            .saturating_add(5)
            .min(screen.bottom().saturating_sub(y));
        let x = anchor
            .right()
            .saturating_sub(width)
            .max(screen.x)
            .min(screen.right().saturating_sub(width));
        Rect {
            x,
            y,
            width,
            height,
        }
    };
    let inner = if phone {
        outer
    } else {
        Rect {
            x: outer.x + 1,
            y: outer.y + 1,
            width: outer.width.saturating_sub(2),
            height: outer.height.saturating_sub(2),
        }
    };
    let close = phone.then(|| Rect {
        x: inner.right().saturating_sub(phone::BUTTON_WIDTH),
        y: inner.y,
        width: phone::BUTTON_WIDTH.min(inner.width),
        height: inner.height.min(2),
    });
    let mark_end = close.map_or(inner.right().saturating_sub(1), |c| c.x.saturating_sub(1));
    let mark_all = Rect {
        x: mark_end.saturating_sub(layout::cols(MARK_ALL)),
        y: inner.y,
        width: layout::cols(MARK_ALL),
        height: 1,
    };
    let head = if phone { 3 } else { 2 };
    let foot = u16::from(!phone);
    let rows = Rect {
        y: inner.y + head,
        height: inner.height.saturating_sub(head + foot),
        ..inner
    };
    let footer = (!phone && inner.height > head).then(|| Rect {
        y: inner.bottom().saturating_sub(1),
        height: 1,
        ..inner
    });
    // Scrolled so the cursor's item shows.
    let height = usize::from(rows.height);
    let last = all
        .iter()
        .rposition(|l| matches!(l, Line::Item { i, .. } if *i == cursor))
        .unwrap_or(0);
    let top = (last + 1).saturating_sub(height);
    let lines: Vec<Line> = all.into_iter().skip(top).take(height).collect();
    let not_now = (0u16..)
        .zip(&lines)
        .filter_map(|(y, line)| match *line {
            Line::Item { i, part: 1 } => {
                let offer = bell::offer(view, items.get(i)?)?;
                let row = Rect {
                    y: rows.y + y,
                    height: 1,
                    ..rows
                };
                (!offer.connecting).then(|| (i, offer_buttons(offer, row).1))
            }
            _ => None,
        })
        .collect();
    BellLayout {
        outer,
        mark_all,
        close,
        rows,
        footer,
        not_now,
        lines,
    }
}

/// What an offer's first button says: `Update all` when each agent is
/// connected by an older Termada.
fn offer_label(offer: &ConnectOffer) -> &'static str {
    if offer.agents.iter().all(|a| a.outdated) {
        "[ Update all ]"
    } else {
        "[ Connect all ]"
    }
}

/// An offer's two buttons on its second line, at the right: connect all,
/// then not now.
fn offer_buttons(offer: &ConnectOffer, line: Rect) -> (Rect, Rect) {
    let no_width = layout::cols(NOT_NOW);
    let no = Rect {
        x: line.right().saturating_sub(no_width + 1).max(line.x),
        width: no_width,
        ..line
    };
    let yes_width = layout::cols(offer_label(offer));
    let yes = Rect {
        x: no.x.saturating_sub(yes_width + 1).max(line.x),
        width: yes_width,
        ..line
    };
    (yes, no)
}

/// Draws the list over `screen`.
pub fn draw_list(buf: &mut Buffer, screen: Rect, view: &ClientView, cursor: usize) {
    let l = layout(view, screen, cursor);
    let p = view.palette;
    let s = popup::styles(&p);
    let phone = view.width_class == WidthClass::Phone;
    let inner = if phone {
        Clear.render(l.outer, buf);
        fill(buf, l.outer, " ", s.base);
        l.outer
    } else {
        match popup::card(buf, l.outer, &p) {
            Some(inner) => inner,
            None => return,
        }
    };
    let head = Rect { height: 1, ..inner };
    put(
        buf,
        head,
        1,
        "Notifications",
        s.base.add_modifier(Modifier::BOLD),
    );
    let items = bell::items(view);
    let can_mark = items
        .iter()
        .any(|i| i.unread && matches!(i.kind, BellKind::Finished | BellKind::Failed));
    put(
        buf,
        l.mark_all,
        0,
        MARK_ALL,
        if can_mark { s.base.fg(p.blue) } else { s.dim },
    );
    if let Some(close) = l.close {
        let button = Style::new().bg(p.surface0);
        fill(buf, close, " ", button);
        for y in 0..close.height {
            let line = Rect {
                y: close.y + y,
                height: 1,
                ..close
            };
            put(buf, line, 0, "│", button.fg(p.surface_dim));
            let (col, text) = if y == 0 {
                (1 + close.width.saturating_sub(6) / 2, "close")
            } else {
                (close.width / 2, "×")
            };
            put(
                buf,
                line,
                col,
                text,
                button.fg(p.text).add_modifier(Modifier::BOLD),
            );
        }
    }
    let rule = Rect {
        y: l.rows.y.saturating_sub(1),
        height: 1,
        ..inner
    };
    put(
        buf,
        rule,
        0,
        &"─".repeat(usize::from(rule.width)),
        s.base.fg(p.surface_dim),
    );
    if let Some(footer) = l.footer {
        let keys = match items.get(cursor) {
            Some(item) if item.kind == BellKind::SystemUpdate => SYSTEM_UPDATE_FOOTER,
            Some(item) => match bell::offer(view, item).map(|o| o.what) {
                Some(OfferKind::Connect) => CONNECT_FOOTER,
                Some(OfferKind::Update) => UPDATE_OFFER_FOOTER,
                None => FOOTER,
            },
            None => FOOTER,
        };
        put(
            buf,
            footer,
            1,
            &truncate(keys, usize::from(footer.width.saturating_sub(2))),
            s.dim,
        );
    }
    if items.is_empty() {
        put(buf, l.rows, 1, "nothing needs you", s.dim);
        return;
    }
    for (y, line) in (0u16..).zip(&l.lines) {
        let row = Rect {
            y: l.rows.y + y,
            height: 1,
            ..l.rows
        };
        match line {
            Line::Heading(kind) => {
                put(
                    buf,
                    row,
                    1,
                    kind.heading(),
                    s.base.fg(p.overlay1).add_modifier(Modifier::BOLD),
                );
            }
            Line::Item { i, part } => {
                if let Some(item) = items.get(*i) {
                    draw_line(buf, row, view, item, *part, *i == cursor);
                }
            }
            Line::Gap => {}
        }
    }
}

/// Line `part` of an item: its mark, title, age, and unread dot, then
/// where it runs and what it says, with its state on the right.
fn draw_line(
    buf: &mut Buffer,
    line: Rect,
    view: &ClientView,
    item: &BellItem,
    part: u16,
    selected: bool,
) {
    let p = view.palette;
    let s = popup::styles(&p);
    let base = if selected {
        s.base.bg(p.surface0)
    } else {
        s.base
    };
    fill(buf, line, " ", base);
    let col = text_col(view);
    if part == 0 {
        let when = item
            .at_ms
            .map(|ms| age(view.now_ms, ms))
            .unwrap_or_default();
        // The age, then two columns for the unread dot.
        let right = if when.is_empty() && !item.unread {
            1
        } else {
            layout::cols(&when) + 4
        };
        let room = Rect {
            width: line.width.saturating_sub(right + 1),
            ..line
        };
        let (mark, colour) = mark(view, item);
        put(buf, room, 1, mark, base.fg(colour));
        let title = if item.unread {
            base.fg(p.text).add_modifier(Modifier::BOLD)
        } else {
            base.fg(p.subtext0)
        };
        put(
            buf,
            room,
            col,
            &truncate(&item.title, usize::from(room.width.saturating_sub(col))),
            title,
        );
        put(
            buf,
            line,
            line.width.saturating_sub(right),
            &when,
            base.fg(p.overlay0),
        );
        if item.unread {
            put(
                buf,
                line,
                line.width.saturating_sub(2),
                "●",
                base.fg(p.blue),
            );
        }
        return;
    }
    let mut end = line.width.saturating_sub(1);
    if item.kind == BellKind::SystemUpdate
        && view
            .update
            .as_ref()
            .is_some_and(|u| u.stage == UpdateStage::Available)
    {
        let width = layout::cols(UPDATE_NOW);
        let btn = Rect {
            x: line.right().saturating_sub(width + 1).max(line.x),
            width,
            ..line
        };
        put(buf, btn, 0, UPDATE_NOW, s.selected);
        end = btn.x.saturating_sub(line.x + 1);
    }
    if let Some(offer) = bell::offer(view, item).filter(|o| !o.connecting) {
        let (yes, no) = offer_buttons(offer, line);
        put(buf, yes, 0, offer_label(offer), s.selected);
        put(buf, no, 0, NOT_NOW, base);
        end = yes.x.saturating_sub(line.x + 1);
    }
    if let Some(status) = item.status {
        let word = status_word(status);
        if !word.is_empty() {
            let at = end.saturating_sub(layout::cols(word));
            put(buf, line, at, word, base.fg(p.status(status)));
            end = at.saturating_sub(1);
        }
    }
    let rest: Vec<&str> = item
        .place
        .iter()
        .map(String::as_str)
        .chain(item.detail.as_deref())
        .collect();
    let room = usize::from(end.saturating_sub(col + 1));
    put(
        buf,
        line,
        col,
        &truncate(&rest.join(" · "), room),
        base.fg(p.overlay1),
    );
}
