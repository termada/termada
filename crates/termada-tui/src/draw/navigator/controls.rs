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
            Line::UpdateButton => {
                if let Some(label) = super::update::action(view) {
                    let x = super::update::TEXT_COL;
                    out.push((*y, at(x, label.to_owned(), NavTarget::Update)));
                }
            }
            Line::Tabs => out.extend(
                tabs(view)
                    .into_iter()
                    .map(|c| (*y, at(c.start, c.text, NavTarget::Tab(c.target)))),
            ),
            Line::Tools => out.extend(tools(view, content).into_iter().map(|c| (*y, c))),
            // Each project's and machine's first line ends in its own `+`;
            // on a phone, a row with a menu ends in its `⋯`, left of any `+`.
            Line::Row { row, part: 0 } => {
                let start = content.saturating_sub(new_chat_cols(view));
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

/// A tab on the sidebar's first line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    /// Every agent, by section.
    Inbox,
    /// The agents under their projects.
    Projects,
    /// The messages of the chat on screen, in the phone switcher.
    ThisChat,
}

impl Tab {
    /// The tab whose list `view` shows.
    pub fn open(view: &ClientView) -> Self {
        match view.nav.sort {
            _ if super::super::phone::open_chat(view).is_some() => Self::ThisChat,
            Sort::Manual => Self::Projects,
            Sort::Attention | Sort::Recent => Self::Inbox,
        }
    }
}

/// The sidebar's tabs. While a plugin's view orders the inbox, its tab
/// says the view's label, cut to `VIEW_LABEL_COLS` columns.
pub fn tabs(view: &ClientView) -> Vec<Chip<Tab>> {
    let inbox = match &view.model.agent_view {
        Some(on) => truncate(on.label.as_deref().unwrap_or("View"), VIEW_LABEL_COLS),
        None => "Inbox".to_owned(),
    };
    let chat = !docked(view) && super::super::phone::chat(view).is_some();
    let mut start = 0;
    [
        Some((inbox, Tab::Inbox)),
        Some(("Projects".to_owned(), Tab::Projects)),
        chat.then(|| ("This chat".to_owned(), Tab::ThisChat)),
    ]
    .into_iter()
    .flatten()
    .map(|(label, target)| {
        let text = format!(" {label} ");
        let end = start + layout::cols(&text);
        let chip = Chip {
            start,
            end,
            text,
            target,
        };
        start = end;
        chip
    })
    .collect()
}

/// The line under the tabs, `content` columns wide: a search
/// field filling it, its placeholder or the search typed; then the filter's
/// and `+`'s buttons. The filter's counts what it leaves out.
pub fn tools(view: &ClientView, content: u16) -> Vec<Chip<NavTarget>> {
    let chip = |start: u16, text: String, target: NavTarget| Chip {
        start,
        end: start + layout::cols(&text),
        text,
        target,
    };
    let nerd = view.effective_icons() == termada_config::Icons::Nerd;
    let new = chip(content.saturating_sub(3), " + ".into(), NavTarget::NewChat);
    let funnel = if nerd { "\u{f0236}" } else { "≡" };
    let filter_text = match navigator::narrowings(view) {
        0 => format!(" {funnel} "),
        n => format!(" {funnel}{n} "),
    };
    let filter = chip(
        new.start.saturating_sub(layout::cols(&filter_text) + 1),
        filter_text,
        NavTarget::FilterMenu,
    );
    let width = usize::from(filter.start.saturating_sub(1));
    let mut out = Vec::new();
    if width >= 4 {
        out.push(chip(0, search_text(view, width), NavTarget::Search));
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
    let room = width.saturating_sub(icon.width() + 4);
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
    let text = format!(" {icon}  {typed}");
    let pad = width.saturating_sub(text.width());
    format!("{text}{}", " ".repeat(pad))
}

/// The mark at the end of a heading: whether what is under it is folded.
pub(super) fn fold_icon(view: &ClientView, folded: bool) -> &'static str {
    match (view.effective_icons(), folded) {
        (termada_config::Icons::Nerd, true) => "\u{eab6}",
        (termada_config::Icons::Nerd, false) => "\u{eab4}",
        (_, true) => "▸",
        (_, false) => "▾",
    }
}

/// Draws a heading line: its label and count, then a rule to its fold mark
/// at the right.
pub(super) fn heading_line(
    buf: &mut Buffer,
    line: Rect,
    view: &ClientView,
    (label, count, colour): (&str, usize, Color),
    folded: bool,
) {
    let p = &view.palette;
    let mark = fold_icon(view, folded);
    let mark_at = line.width.saturating_sub(layout::cols(mark) + 1);
    let count = count.to_string();
    let room = usize::from(mark_at.saturating_sub(layout::cols(&count) + 3));
    let style = Style::new().fg(colour).add_modifier(Modifier::BOLD);
    let end = put(buf, line, 1, &truncate(label, room), style);
    let end = put(buf, line, end + 1, &count, Style::new().fg(p.overlay1));
    let rule = "─".repeat(usize::from(mark_at.saturating_sub(end + 2)));
    put(buf, line, end + 1, &rule, Style::new().fg(p.surface1));
    put(buf, line, mark_at, mark, Style::new().fg(p.overlay1));
}
