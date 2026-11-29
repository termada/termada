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
    let machines = layout
        .rows
        .iter()
        .any(|r| matches!(r, NavRow::Machine { .. }));
    let heading = Style::new().fg(p.subtext0).add_modifier(Modifier::BOLD);
    let [spaces, agents] = layout.bodies;
    for (y, line) in &layout.lines {
        let at = line_at(*y);
        match line {
            Line::SpacesHead => {
                put(
                    buf,
                    at,
                    0,
                    if machines { " Machines" } else { " Projects" },
                    heading,
                );
            }
            Line::Rule => {
                // On a phone with a chat on screen, the heading is a tab
                // beside `This chat`.
                let col = if !docked(view) && super::super::phone::chat(view).is_some() {
                    super::super::phone::chat_tabs(buf, at, view, false) + 1
                } else {
                    put(buf, at, 0, " Agents ", heading)
                };
                put(
                    buf,
                    at,
                    col,
                    &"─".repeat(usize::from(at.width.saturating_sub(col))),
                    Style::new().fg(p.surface_dim),
                );
            }
            Line::Tools | Line::Footer => {}
            Line::Row { row, part } => {
                let body = if layout.rows[*row].is_space() {
                    spaces
                } else {
                    agents
                };
                let width = at.width.saturating_sub(u16::from(body.scrolls()));
                let at = Rect { width, ..at };
                let selected = cursor == Some(*row);
                draw_row(
                    buf,
                    at,
                    view,
                    &layout.rows[*row],
                    *part,
                    (selected, machines),
                );
            }
        }
    }
    for body in [spaces, agents] {
        scrollbar(buf, content, body, &p);
    }
    for (y, chip) in buttons(view, (area.width, area.height), &layout) {
        // The search box and its buttons sit on a lighter fill.
        let field = Style::new().bg(if p.surface0 == Color::Reset {
            p.active_row_bg
        } else {
            p.surface0
        });
        let style = match chip.target {
            NavTarget::Search if view.nav.search.is_some() => field.fg(p.text),
            NavTarget::Search => field.fg(p.overlay0),
            NavTarget::FilterMenu if navigator::narrowed(view) => {
                field.fg(p.accent).add_modifier(Modifier::BOLD)
            }
            NavTarget::FilterMenu | NavTarget::NewChat => field.fg(p.subtext0),
            NavTarget::NewChatIn(_) | NavTarget::NewChatOn(_) | NavTarget::AddMachine => {
                Style::new().fg(p.overlay1)
            }
            NavTarget::Sort
            | NavTarget::Settings
            | NavTarget::Keys
            | NavTarget::Menu
            | NavTarget::ThisChat
            | NavTarget::RowMenu(_) => Style::new().fg(p.overlay1),
            NavTarget::TryMachine(i) => {
                let state = view.machines.get(i).map(|m| m.state);
                Style::new().fg(machine_signal(state, &p).1)
            }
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

/// Draws an agent's state `word`, when not empty, in its colour and how
/// long ago it changed (when given) at the right of `line`, or that it
/// saves no transcript. Returns the column it starts at.
pub(super) fn state_and_age(
    buf: &mut Buffer,
    line: Rect,
    view: &ClientView,
    (pane, status, word, at_ms): (termada_proto::PaneId, Status, &str, Option<i64>),
) -> u16 {
    let p = view.palette;
    let mark = super::super::saving::mark(view, pane);
    if let Some((mark, colour)) = mark {
        let at = line.width.saturating_sub(layout::cols(&mark) + 1);
        put(buf, line, at, &mark, Style::new().fg(colour));
        return at;
    }
    let when = at_ms
        .map(|at| navigator::age(view.now_ms, at))
        .unwrap_or_default();
    let right = match (word.is_empty(), when.is_empty()) {
        (true, _) => when.clone(),
        (false, true) => word.to_owned(),
        (false, false) => format!("{word} {when}"),
    };
    let right_at = line.width.saturating_sub(layout::cols(&right) + 1);
    let col = put(buf, line, right_at, word, Style::new().fg(p.status(status)));
    put(
        buf,
        line,
        if word.is_empty() { col } else { col + 1 },
        &when,
        Style::new().fg(p.overlay0),
    );
    right_at
}

pub(super) fn draw_row(
    buf: &mut Buffer,
    line: Rect,
    view: &ClientView,
    row: &NavRow,
    part: u16,
    (selected, machines): (bool, bool),
) {
    let p = view.palette;
    let indicators = view.config.config.ui.status_indicators;
    let is_current = current(view, row);
    let navigating = view.overlay == Some(Overlay::Navigator);
    let secondary = Style::new().fg(p.overlay0);
    // Workspaces and projects sit two columns in under their machine's
    // heading; in the Projects order agents sit two more in under theirs.
    let nest = if machines {
        match row {
            NavRow::Workspace { .. } | NavRow::Project { .. } => 2,
            _ => 0,
        }
    } else {
        0
    };
    // Under a project in the Projects order; a shelf's rows are not.
    let tree = match row {
        NavRow::Session { tree, .. } | NavRow::Subagent { tree, .. } => *tree,
        _ => view.nav.sort == Sort::Manual,
    };
    let under = if tree { 2 + 2 * u16::from(machines) } else { 0 };
    // The highlight spans the row, however far in its text starts, and
    // under its `⋯`, whose room the text leaves.
    if let Some(bg) = row_background(&p, selected, is_current, navigating) {
        for x in line.left()..line.right() {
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
    let name_style = if is_current {
        Style::new().fg(p.text).add_modifier(Modifier::BOLD)
    } else {
        Style::new().fg(p.subtext0)
    };
    if let Some((lines, _)) = laid_out(view, row) {
        // The blank lines of `row_gap` keep no text.
        if let Some(tokens) = lines.get(usize::from(part)) {
            let at = if matches!(row, NavRow::Workspace { .. }) {
                nest + 1
            } else {
                1 + under
            };
            put_tokens(
                buf,
                line,
                (at, line.width.saturating_sub(1)),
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
        nest,
        under,
        line,
        name_style,
    };
    match (row, part) {
        (NavRow::Machine { .. }, _) => rows::machine(look, buf, view, row, part),
        (NavRow::Workspace { .. }, 0) => rows::workspace_title(look, buf, view, row, part),
        (NavRow::Workspace { .. }, _) => rows::workspace_detail(look, buf, view, row, part),
        (NavRow::Section { .. }, part) => rows::section(look, buf, row, part),
        (NavRow::Project { .. }, 1) => rows::project_detail(look, buf, row, part),
        (NavRow::Project { .. }, _) => rows::project_title(look, buf, view, row, part),
        (NavRow::More { .. }, _) => rows::more(look, buf, row, part),
        (NavRow::Session { .. }, 0) => rows::session_title(look, buf, view, row, part),
        (NavRow::Session { .. }, _) => rows::session_detail(look, buf, view, row, part),
        (NavRow::Subagent { .. }, _) => rows::subagent(look, buf, row, part),
        (NavRow::ArchivedHeading { .. }, _) => rows::archived_heading(look, buf, row, part),
        (NavRow::Archived { .. }, _) => rows::archived(look, buf, row, part),
    }
}
