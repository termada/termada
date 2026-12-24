//! Paints the sidebar into a buffer.

use super::*;

/// One piece of a row: its text, its style, the separator before it, and
/// whether it keeps its whole width when the row is short of room.
pub(super) struct Token {
    pub(super) text: String,
    pub(super) style: Style,
    pub(super) sep: &'static str,
    pub(super) fixed: bool,
}

/// Fits `tokens` into `max` columns. When
/// even one column each does not fit, flexible tokens drop, the last ones
/// kept first; the room left is shared one column at a time.
pub(super) fn fit(tokens: &[Token], max: usize) -> Vec<(&'static str, String, Style)> {
    let fixed: Vec<usize> = tokens
        .iter()
        .map(|t| if t.fixed { t.text.width() } else { 0 })
        .collect();
    let flex: Vec<usize> = tokens
        .iter()
        .map(|t| if t.fixed { 0 } else { t.text.width() })
        .collect();
    let seps = |active: &[bool]| -> usize {
        active
            .iter()
            .enumerate()
            .filter(|(_, a)| **a)
            .skip(1)
            .map(|(i, _)| tokens[i].sep.width())
            .sum()
    };
    let minimum = |active: &[bool]| -> usize {
        (0..tokens.len())
            .filter(|i| active[*i])
            .map(|i| fixed[i] + usize::from(flex[i] > 0))
            .sum::<usize>()
            + seps(active)
    };
    let mut active = vec![true; tokens.len()];
    if minimum(&active) > max {
        for (i, w) in flex.iter().enumerate() {
            if *w > 0 {
                active[i] = false;
            }
        }
        for i in (0..tokens.len()).rev() {
            if flex[i] == 0 {
                continue;
            }
            active[i] = true;
            if minimum(&active) > max {
                active[i] = false;
            }
        }
    }
    let mut budget: Vec<usize> = (0..tokens.len())
        .map(|i| usize::from(active[i] && flex[i] > 0))
        .collect();
    let fixed_width: usize = (0..tokens.len())
        .filter(|i| active[*i])
        .map(|i| fixed[i])
        .sum();
    let mut left = max
        .saturating_sub(seps(&active) + fixed_width)
        .saturating_sub(budget.iter().sum());
    while left > 0 {
        let mut grew = false;
        for (b, w) in budget.iter_mut().zip(&flex) {
            if *b > 0 && *b < *w {
                *b += 1;
                left -= 1;
                grew = true;
                if left == 0 {
                    break;
                }
            }
        }
        if !grew {
            break;
        }
    }
    let mut first = true;
    tokens
        .iter()
        .enumerate()
        .filter(|(i, _)| active[*i])
        .map(|(i, t)| {
            let sep = if first { "" } else { t.sep };
            first = false;
            let text = if t.fixed {
                t.text.clone()
            } else {
                truncate(&t.text, budget[i])
            };
            (sep, text, t.style)
        })
        .collect()
}

/// Writes `tokens` from column `x` of `line`, fitted to end before `end`.
pub(super) fn put_tokens(
    buf: &mut Buffer,
    line: Rect,
    (x, end): (u16, u16),
    tokens: &[Token],
    sep: Style,
) {
    let mut col = x;
    for (s, text, style) in fit(tokens, usize::from(end.saturating_sub(x))) {
        col = put(buf, line, col, s, sep);
        col = put(buf, line, col, &text, style);
    }
}

/// Draws the sidebar into `area`, beside the panes with its separator.
pub fn draw(buf: &mut Buffer, area: Rect, view: &ClientView) {
    let p = view.palette;
    background(buf, area, &p, docked(view));
    if view.resizing_sidebar {
        let edge = Rect {
            x: area.right().saturating_sub(1),
            width: area.width.min(1),
            ..area
        };
        fill(buf, edge, "┃", Style::new().fg(p.accent).bg(p.sidebar_bg));
    }
    let content = Rect {
        width: content_width(view, area.width),
        ..area
    };
    let line_at = |y: u16| Rect {
        y: area.y + y,
        height: 1,
        ..content
    };
    let layout = lines(view, area);
    let navigating = view.overlay == Some(Overlay::Navigator);
    let cursor = highlight(view, &layout.rows).filter(|_| navigating);
    let body = layout.body;
    let here = current_row(view, &layout.rows);
    for (y, line) in &layout.lines {
        let at = line_at(*y);
        if let Line::Gap(row) | Line::Row { row, .. } = line
            && let Some(colour) = rows::group_rail(view, &layout.rows[*row])
        {
            put(buf, at, 1, "│", Style::new().fg(colour));
        }
        match line {
            Line::Tabs => draw_tabs(buf, at, view),
            Line::Update { part } => super::update::draw(buf, at, view, *part),
            Line::Tools | Line::Footer | Line::UpdateButton | Line::Gap(_) => {}
            Line::Row { row, part } => {
                let width = at.width.saturating_sub(u16::from(body.scrolls()));
                let at = Rect { width, ..at };
                let selected = cursor == Some(*row);
                let lit = (selected, here == Some(*row));
                draw_row(buf, at, view, &layout.rows[*row], *part, lit);
            }
        }
    }
    end_rails(buf, content, view, &layout);
    if let Some(row) = cursor.or(here) {
        pad_card(buf, content, view, &layout, row, cursor.is_some());
    }
    scrollbar(buf, content, body, &p);
    for (y, chip) in buttons(view, (area.width, area.height), &layout) {
        let style = match chip.target {
            NavTarget::Search if view.nav.search.is_some() => Style::new().fg(p.text),
            NavTarget::Search => Style::new().fg(p.overlay1),
            NavTarget::FilterMenu if navigator::narrowed(view) => {
                Style::new().fg(p.accent).add_modifier(Modifier::BOLD)
            }
            NavTarget::FilterMenu | NavTarget::NewChat => Style::new().fg(p.subtext0),
            NavTarget::NewChatIn(_) | NavTarget::NewChatOn(_) => Style::new().fg(p.overlay1),
            NavTarget::Tab(_) => continue,
            NavTarget::Settings | NavTarget::Keys | NavTarget::Menu | NavTarget::RowMenu(_) => {
                Style::new().fg(p.overlay1)
            }
            NavTarget::TryMachine(i) => {
                let state = view.machines.get(i).map(|m| m.state);
                Style::new().fg(machine_signal(state, &p).1)
            }
            NavTarget::Update => Style::new()
                .fg(p.on_accent())
                .bg(p.green)
                .add_modifier(Modifier::BOLD),
            NavTarget::NotSaving => Style::new().fg(p.red).add_modifier(Modifier::BOLD),
            _ => Style::new().fg(p.overlay0),
        };
        let line = Rect {
            y: area.y + y,
            height: 1,
            ..area
        };
        put(buf, line, chip.start, &chip.text, style);
    }
}

/// Draws the tabs on `line`, the open one bright.
pub fn draw_tabs(buf: &mut Buffer, line: Rect, view: &ClientView) {
    let p = view.palette;
    let open = Tab::open(view);
    for tab in tabs(view) {
        let style = if tab.target == open {
            Style::new().fg(p.text).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(p.overlay0)
        };
        put(buf, line, tab.start, &tab.text, style);
    }
}

/// Ends each group's line where its last chat's highlight ends: half a line
/// into the blank one below.
fn end_rails(buf: &mut Buffer, content: Rect, view: &ClientView, layout: &NavLayout) {
    if view.width_class == WidthClass::Phone {
        return;
    }
    let rail = |line: &Line| match line {
        Line::Gap(row) | Line::Row { row, .. } => rows::group_rail(view, &layout.rows[*row]),
        _ => None,
    };
    for (y, line) in &layout.lines {
        let below = y + 1;
        let ends = is_blank(layout, below)
            && !layout
                .lines
                .iter()
                .any(|(at, l)| *at == below && rail(l).is_some());
        if ends && let Some(colour) = rail(line) {
            let at = Rect {
                y: content.y + below,
                height: 1,
                ..content
            };
            put(buf, at, 1, "╵", Style::new().fg(colour));
        }
    }
}

/// True when nothing is drawn on line `y` of the list.
fn is_blank(layout: &NavLayout, y: u16) -> bool {
    (layout.body.top..layout.body.top + layout.body.height).contains(&y)
        && layout
            .lines
            .iter()
            .all(|(at, l)| *at != y || matches!(l, Line::Gap(_)))
}

/// Extends the lit background of card `row` half a line into the blank
/// lines around it. A phone's cards stand together, with none between.
fn pad_card(
    buf: &mut Buffer,
    content: Rect,
    view: &ClientView,
    layout: &NavLayout,
    row: usize,
    selected: bool,
) {
    if view.width_class == WidthClass::Phone {
        return;
    }
    let card = matches!(
        layout.rows[row],
        NavRow::Session {
            shape: Shape::Card,
            ..
        }
    );
    let bg = row_background(&view.palette, selected, true, selected);
    let Some(bg) = bg.filter(|bg| card && *bg != Color::Reset) else {
        return;
    };
    let lines: Vec<u16> = layout
        .lines
        .iter()
        .filter(|(_, l)| matches!(l, Line::Row { row: r, .. } if *r == row))
        .map(|(y, _)| *y)
        .collect();
    let (Some(first), Some(last)) = (lines.first(), lines.last()) else {
        return;
    };
    let width = content
        .width
        .saturating_sub(u16::from(layout.body.scrolls()));
    for (y, half) in [(first.checked_sub(1), "▄"), (last.checked_add(1), "▀")] {
        if let Some(y) = y.filter(|y| is_blank(layout, *y)) {
            for x in rows::fill_from(view, &layout.rows[row])..width {
                buf[(content.x + x, content.y + y)]
                    .set_symbol(half)
                    .set_fg(bg);
            }
        }
    }
}

/// What a machine's heading says at its right of how its connection
/// stands, and in which colour.
pub(super) fn machine_signal(state: Option<MachineState>, p: &Palette) -> (&'static str, Color) {
    match state {
        None => ("", p.overlay0),
        Some(MachineState::Online) => ("●", p.green),
        Some(MachineState::Connecting) => ("◐ connecting", p.yellow),
        Some(MachineState::Reconnecting) => ("◐ reconnecting", p.yellow),
        Some(MachineState::Offline) => ("○ offline", p.overlay0),
        Some(MachineState::Updating) => ("◐ updating", p.accent),
        Some(MachineState::Attention) => ("! error", p.red),
        Some(MachineState::Newer) => ("↑ update", p.yellow),
    }
}

/// The list's scrollbar: `▕` down the list's last column, brighter
/// where the shown lines are.
pub(super) fn scrollbar(buf: &mut Buffer, content: Rect, body: Body, p: &Palette) {
    if !body.scrolls() || content.width < 2 || body.height == 0 {
        return;
    }
    let x = content.right() - 1;
    let lit = super::super::thumb(
        usize::from(body.height),
        usize::from(body.total),
        usize::from(body.offset),
    );
    for i in 0..body.height {
        let y = content.y + body.top + i;
        if y >= content.bottom() {
            break;
        }
        let lit = lit.contains(&usize::from(i));
        let fg = if lit { p.overlay0 } else { p.surface_dim };
        buf[(x, y)].set_symbol("▕").set_style(Style::new().fg(fg));
    }
}

/// The background of a row: the cursor's while navigating, else the
/// current row's.
pub(super) fn row_background(
    p: &Palette,
    selected: bool,
    current: bool,
    navigating: bool,
) -> Option<Color> {
    let selection = if p.selection_bg == Color::Reset {
        p.active_row_bg
    } else {
        p.selection_bg
    };
    if selected {
        Some(selection)
    } else if current && navigating && p.selection_bg == Color::Reset {
        Some(p.sidebar_bg)
    } else if current {
        Some(p.active_row_bg)
    } else {
        None
    }
}

pub(super) fn draw_row(
    buf: &mut Buffer,
    line: Rect,
    view: &ClientView,
    row: &NavRow,
    part: u16,
    (selected, here): (bool, bool),
) {
    let p = view.palette;
    let indicators = view.config.config.ui.status_indicators;
    // A project is lit only while no chat of its own is.
    let is_current = match row {
        NavRow::Project { .. } => here,
        _ => current(view, row),
    };
    let navigating = view.overlay == Some(Overlay::Navigator);
    let secondary = Style::new().fg(p.overlay0);
    // Two columns in for each heading it is under.
    let under = 2 * match row {
        NavRow::Session { level, .. } | NavRow::Subagent { level, .. } => *level,
        NavRow::Project { nested, .. } => u16::from(*nested),
        _ => 0,
    };
    // The highlight spans the row, however far in its text starts, and
    // under its `⋯`, whose room the text leaves.
    if let Some(bg) = row_background(&p, selected, is_current, navigating) {
        for x in line.left() + rows::fill_from(view, row)..line.right() {
            buf[(x, line.y)].set_bg(bg);
        }
    }
    let line = match part {
        0 => Rect {
            width: line.width.saturating_sub(row_menu_room(view, row)),
            ..line
        },
        _ => line,
    };
    if let Some((lines, _)) = laid_out(view, row) {
        // The blank lines of `row_gap` keep no text.
        if let Some(tokens) = lines.get(usize::from(part)) {
            // A project keeps its fold mark and the room of its `+`.
            let (at, kept) = match row {
                NavRow::Project { .. } if part == 0 => (1 + under, new_chat_cols(view)),
                _ => (1 + under, 1),
            };
            if part == 0 {
                rows::fold_mark(buf, line, view, row, secondary);
            }
            put_tokens(
                buf,
                line,
                (at, line.width.saturating_sub(kept)),
                tokens,
                secondary,
            );
            if is_current && matches!(row, NavRow::Session { .. }) {
                put(buf, line, 0, "▎", Style::new().fg(p.accent));
            }
        }
        return;
    }
    let look = rows::Look {
        p,
        indicators,
        is_current,
        secondary,
        under,
        line,
    };
    match (row, part) {
        (NavRow::Machine { .. }, _) => rows::machine(look, buf, view, row, part),
        (NavRow::Section { .. }, _) => rows::section(look, buf, view, row),
        (NavRow::Group { .. }, _) => rows::group(look, buf, view, row),
        (NavRow::Project { .. }, 1) => rows::project_detail(look, buf, row, part),
        (NavRow::Project { .. }, _) => rows::project_title(look, buf, view, row, part),
        (NavRow::Settled { .. }, _) => rows::settled(look, buf, view, row),
        (NavRow::More { .. }, _) => rows::more(look, buf, row),
        (NavRow::Session { .. }, _) => rows::session(look, buf, view, row, part),
        (NavRow::Subagent { .. }, _) => rows::subagent(look, buf, row, part),
        (NavRow::ArchivedHeading { .. }, _) => rows::archived_heading(look, buf, view, row),
        (NavRow::Archived { .. }, _) => rows::archived(look, buf, row, part),
    }
}
