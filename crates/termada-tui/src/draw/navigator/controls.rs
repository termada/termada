//! The sidebar's buttons, search box and section headings.

use super::*;

/// The buttons of `layout` in an area `width` wide, as (line, chip) with
/// columns from the area's left edge.
pub fn buttons(
    view: &ClientView,
    (width, height): (u16, u16),
    layout: &NavLayout,
) -> Vec<(u16, Chip<NavTarget>)> {
    let content = content_width(view, width);
    let at = |start: u16, text: String, target: NavTarget| Chip {
        start,
        end: start + layout::cols(&text),
        text,
        target,
    };
    let at_right = |text: String, target: NavTarget| {
        at(content.saturating_sub(layout::cols(&text)), text, target)
    };
    let mut out = Vec::new();
    for (y, line) in &layout.lines {
        match line {
            Line::Footer => {
                // What fits before the collapse button; the menu, which
                // holds the rest, goes last.
                let settings = ("settings", NavTarget::Settings);
                let keys = ("keys", NavTarget::Keys);
                let menu = ("menu", NavTarget::Menu);
                let mut end = usize::from(width.saturating_sub(3));
                // The fix for agents not saving sits at the right, if the
                // menu still fits beside it.
                let button =
                    super::super::saving::label(&view.model).map(|l| (l, NavTarget::NotSaving));
                if let Some((label, target)) = button {
                    let room = end.saturating_sub(label.width() + 2);
                    if room > "menu".width() {
                        end = room;
                        let x = layout::cells(end + 2);
                        out.push((*y, at(x, label, target)));
                    }
                }
                let fits = |set: &[(&str, NavTarget)]| {
                    1 + set.iter().map(|(l, _)| l.width() + 2).sum::<usize>() - 2 <= end
                };
                let sets: [&[_]; 3] = [&[settings, keys, menu], &[settings, menu], &[menu]];
                let mut x = 0;
                for &(label, target) in sets.into_iter().find(|set| fits(set)).unwrap_or(&[]) {
                    let padded = format!(" {label} ");
                    let cols = layout::cols(&padded);
                    out.push((*y, at(x, padded, target)));
                    x += cols;
                }
            }
            Line::Rule => {
                if !docked(view) && super::super::phone::chat(view).is_some() {
                    let [_, (start, ..)] = super::super::phone::CHAT_TABS;
                    out.push((*y, at(start, " This chat ".into(), NavTarget::ThisChat)));
                }
                let label = format!(" {} ", sort_label(view));
                let mut chip = at_right(label, NavTarget::Sort);
                // The bell takes the end of the sidebar's first line.
                if *y == 0 && super::super::bell::on_sidebar(view) {
                    chip.start = chip.start.saturating_sub(super::super::bell::WIDTH);
                    chip.end = chip.end.saturating_sub(super::super::bell::WIDTH);
                }
                out.push((*y, chip));
            }
            Line::Tools => out.extend(tools(view, content).into_iter().map(|c| (*y, c))),
            Line::SpacesHead if view.can_add_machines => {
                out.push((*y, at_right("+ machine ".into(), NavTarget::AddMachine)));
            }
            // Each project's and machine's first line ends in its own `+`;
            // on a phone, a row with a menu ends in its `⋯`, left of any `+`.
            Line::Row { row, part: 0 } => {
                let start = content.saturating_sub(NEW_CHAT_COLS);
                if layout.rows.get(*row).is_some_and(|r| has_row_menu(view, r)) {
                    let plus = matches!(layout.rows[*row], NavRow::Project { .. });
                    let end = if plus {
                        start
                    } else {
                        content.saturating_sub(1)
                    };
                    let menu_start = end.saturating_sub(layout::cols(ROW_MENU));
                    out.push((
                        *y,
                        at(menu_start, ROW_MENU.into(), NavTarget::RowMenu(*row)),
                    ));
                }
                match layout.rows.get(*row) {
                    Some(NavRow::Project { id, .. }) => {
                        out.push((*y, at(start, " + ".into(), NavTarget::NewChatIn(*id))));
                    }
                    Some(NavRow::Machine { name, state, .. }) => {
                        if let Some(i) = view.machines.iter().position(|m| m.name == *name) {
                            out.push((*y, at(start, " + ".into(), NavTarget::NewChatOn(i))));
                            if state.is_some_and(MachineState::retryable) {
                                let (signal, _) = machine_signal(*state, &view.palette);
                                let x = start.saturating_sub(layout::cols(signal));
                                out.push((*y, at(x, signal.into(), NavTarget::TryMachine(i))));
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    let edge = if docked(view) {
        Some(("«", NavTarget::Collapse))
    } else {
        view.docks.then_some(("»", NavTarget::Expand))
    };
    if let Some((mark, target)) = edge.filter(|_| width > 1 && height > 0) {
        out.push((height - 1, at(width - 2, mark.into(), target)));
    }
    out
}

/// The order's name and the sort mark, as the heading's button says it.
/// While a plugin's view is on, the Attention and Recent orders show the
/// view's label instead, cut to `VIEW_LABEL_COLS` columns.
pub fn sort_label(view: &ClientView) -> String {
    let viewed = view
        .model
        .agent_view
        .as_ref()
        .map(|on| super::truncate(on.label.as_deref().unwrap_or("View"), VIEW_LABEL_COLS));
    let name = match (view.nav.sort, viewed) {
        // The workspace order's view: agents grouped by project.
        (Sort::Manual, _) => "Projects".to_owned(),
        (_, Some(label)) => label,
        (Sort::Attention, None) => "Attention".to_owned(),
        (Sort::Recent, None) => "Recent".to_owned(),
    };
    let mark = if view.effective_icons() == termada_config::Icons::Nerd {
        "\u{f0dc}"
    } else {
        "↕"
    };
    format!("{name} {mark}")
}

/// The line under the agents heading, `content` columns wide: a search
/// box filling it, its placeholder or the search typed; then the filter's
/// and `+`'s buttons. The filter's counts what it leaves out.
pub fn tools(view: &ClientView, content: u16) -> Vec<Chip<NavTarget>> {
    let chip = |start: u16, text: String, target: NavTarget| Chip {
        start,
        end: start + layout::cols(&text),
        text,
        target,
    };
    let nerd = view.effective_icons() == termada_config::Icons::Nerd;
    let new = chip(content.saturating_sub(4), " + ".into(), NavTarget::NewChat);
    let funnel = if nerd { "\u{f0b0}" } else { "≡" };
    let filter_text = match navigator::narrowings(view) {
        0 => format!(" {funnel} "),
        n => format!(" {funnel}{n} "),
    };
    let filter = chip(
        new.start.saturating_sub(layout::cols(&filter_text) + 1),
        filter_text,
        NavTarget::FilterMenu,
    );
    let width = usize::from(filter.start.saturating_sub(2));
    let mut out = Vec::new();
    if width >= 4 {
        out.push(chip(1, search_text(view, width), NavTarget::Search));
    }
    out.extend([filter, new].into_iter().filter(|c| c.start >= 1));
    out
}

/// What the search box `width` columns wide says: its icon, then the
/// search typed, its end kept in view, or the placeholder; padded to the
/// box's width.
pub(super) fn search_text(view: &ClientView, width: usize) -> String {
    let nerd = view.effective_icons() == termada_config::Icons::Nerd;
    let icon = if nerd { "\u{f002}" } else { "/" };
    let room = width.saturating_sub(icon.width() + 3);
    let typed = match &view.nav.search {
        Some(q) => {
            let cursor = if view.nav.typing { "█" } else { "" };
            let text = format!("{q}{cursor}");
            // The end of a long search shows, where the typing is.
            let mut tail: Vec<char> = Vec::new();
            let mut cols = 0;
            for c in text.chars().rev() {
                let w = c.width().unwrap_or(0);
                if cols + w > room {
                    break;
                }
                cols += w;
                tail.push(c);
            }
            tail.into_iter().rev().collect()
        }
        None => truncate("Search agents…", room),
    };
    let text = format!(" {icon} {typed}");
    let pad = width.saturating_sub(text.width());
    format!("{text}{}", " ".repeat(pad))
}

/// Draws a heading line: its label, its count, a rule to the end, and a
/// fold mark when it folds.
pub(super) fn heading_line(
    buf: &mut Buffer,
    line: Rect,
    p: &Palette,
    (label, count): (&str, usize),
    fold: Option<bool>,
) {
    let col = put(
        buf,
        line,
        1,
        label,
        Style::new().fg(p.subtext0).add_modifier(Modifier::BOLD),
    );
    let col = put(
        buf,
        line,
        col + 1,
        &count.to_string(),
        Style::new().fg(p.overlay0),
    );
    let end = line
        .width
        .saturating_sub(if fold.is_some() { 3 } else { 1 });
    if end > col + 1 {
        put(
            buf,
            line,
            col + 1,
            &"─".repeat(usize::from(end - col - 1)),
            Style::new().fg(p.surface_dim),
        );
    }
    if let Some(folded) = fold.filter(|_| line.width > 2) {
        let mark = if folded { "▸" } else { "▾" };
        put(buf, line, line.width - 2, mark, Style::new().fg(p.overlay1));
    }
}

/// Columns kept clear at the end of a workspace's first line for its
/// close button.
pub(super) const CLOSE_ROOM: u16 = 3;

/// The workspace whose close button is under `at` in the navigator at
/// `area`: only the shown workspace has one.
pub fn close_at(view: &ClientView, area: Rect, at: Position) -> Option<WorkspaceId> {
    if !view.mouse_capture {
        return None;
    }
    let layout = lines(view, area);
    let line = at.y.checked_sub(area.y)?;
    let row = layout.lines.iter().find_map(|(y, l)| match l {
        Line::Row { row, part: 0 } if *y == line => Some(*row),
        _ => None,
    })?;
    let NavRow::Workspace { id, .. } = layout.rows.get(row)? else {
        return None;
    };
    let width =
        content_width(view, area.width).saturating_sub(u16::from(layout.bodies[0].scrolls()));
    let x = at.x.checked_sub(area.x)?;
    let row = &layout.rows[row];
    (view.workspace == Some(*id)
        && !has_row_menu(view, row)
        && x + CLOSE_ROOM >= width
        && x < width)
        .then_some(*id)
}
