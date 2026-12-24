//! The navigator's keys, and the row actions its clicks share.

use ratatui::layout::{Position, Rect};
use termada_proto::attention::Sort;
use termada_proto::{KeyCode, KeyInput, Mods};

use super::Effect;
use crate::draw::navigator::{self as nav_draw, Tab};
use crate::draw::phone::{self, SwitchTarget};
use crate::menu::MenuTarget;
use crate::navigator::{self, Narrow, NavRow};
use crate::view::{ClientView, Overlay};

/// The navigator's rows; their count and order do not depend on width.
pub(super) fn nav_rows(view: &ClientView) -> Vec<NavRow> {
    navigator::rows(view, view.now_ms)
}

pub(super) fn close_navigator(view: &mut ClientView) {
    view.overlay = None;
    stop_typing(view);
    view.nav.chat = false;
    view.nav.menu_over = false;
}

/// Ends typing into the search; a search left empty ends with it, so
/// sections fold again and the box shows its placeholder.
pub(super) fn stop_typing(view: &mut ClientView) {
    view.nav.typing = false;
    if view.nav.search.as_deref().is_some_and(str::is_empty) {
        view.nav.search = None;
    }
}

/// Opens row `i`: a workspace shows it, a session shows its pane. Either
/// gives the keys back.
pub(super) fn open_row(view: &mut ClientView, i: usize) {
    match nav_rows(view).get(i) {
        Some(NavRow::Project { id, .. }) => view.show_workspace(*id),
        Some(NavRow::Session { pane, .. } | NavRow::Subagent { pane, .. }) => view.reveal(*pane),
        Some(
            NavRow::ArchivedHeading { .. }
            | NavRow::Section { .. }
            | NavRow::Group { .. }
            | NavRow::Settled { .. },
        ) => {
            return fold_row(view, i, None);
        }
        Some(NavRow::More { workspace, .. }) => {
            view.nav.more.insert(*workspace);
            return;
        }
        // An archived session opens through its menu.
        Some(NavRow::Archived { .. } | NavRow::Machine { .. }) | None => {
            return;
        }
    }
    close_navigator(view);
}

/// Folds or unfolds the section, group, project or settled chats at row `i`, or
/// the project of the chat there. `fold` picks, `None` toggles. The cursor
/// lands on the folded row.
pub(super) fn fold_row(view: &mut ClientView, i: usize, fold: Option<bool>) {
    let rows = nav_rows(view);
    if let Some(NavRow::Section {
        section, folded, ..
    }) = rows.get(i)
    {
        let opens = *folded && !fold.unwrap_or(!folded);
        if fold.unwrap_or(!folded) != *folded && !view.nav.toggled.remove(section) {
            view.nav.toggled.insert(*section);
        }
        if opens {
            show_agents_from(view, i);
        } else {
            keep_heading_in_view(view, i);
        }
        view.nav.cursor = i;
        return;
    }
    if let Some(NavRow::Group { id, folded, .. }) = rows.get(i) {
        if fold.unwrap_or(!folded) {
            view.nav.folded_groups.insert(*id);
        } else {
            view.nav.folded_groups.remove(id);
        }
        view.nav.cursor = i;
        return;
    }
    if let Some(NavRow::Settled {
        project, folded, ..
    }) = rows.get(i)
    {
        if fold.unwrap_or(!folded) {
            view.nav.settled_open.remove(project);
        } else {
            view.nav.settled_open.insert(*project);
        }
        view.nav.cursor = i;
        return;
    }
    if let Some(at) = rows
        .iter()
        .position(|r| matches!(r, NavRow::ArchivedHeading { .. }))
        .filter(|at| i >= *at)
    {
        view.nav.archived_open = !fold.unwrap_or(view.nav.archived_open);
        if view.nav.archived_open {
            show_agents_from(view, at);
        } else {
            keep_heading_in_view(view, at);
        }
        view.nav.cursor = at;
        return;
    }
    let Some((at, id, collapsed)) = rows
        .iter()
        .enumerate()
        .take(i + 1)
        .rev()
        .take_while(|(_, r)| !matches!(r, NavRow::Section { .. }))
        .find_map(|(at, r)| match r {
            NavRow::Project {
                id,
                folded: collapsed,
                nested: false,
                ..
            } => Some((at, *id, *collapsed)),
            _ => None,
        })
    else {
        return;
    };
    if fold.unwrap_or(!collapsed) {
        view.nav.collapsed.insert(id);
    } else {
        view.nav.collapsed.remove(&id);
    }
    view.nav.cursor = at;
}

/// Scrolls the list to start at row `i`, as far as it goes, so a
/// group just opened shows its rows.
fn show_agents_from(view: &mut ClientView, i: usize) {
    view.nav.list_top = Some(i);
}

/// Scrolls the list holding heading row `i`, just folded, back to it
/// when it was scrolled past: a heading kept on the list's top line while
/// its rows scrolled under it stays there, its next rows below.
fn keep_heading_in_view(view: &mut ClientView, i: usize) {
    if view.nav.list_top.is_some_and(|top| top > i) {
        view.nav.list_top = Some(i);
    }
}

/// The menu for navigator row `i`.
pub(super) fn row_target(view: &ClientView, i: usize) -> Option<MenuTarget> {
    match nav_rows(view).get(i)? {
        NavRow::Project { id, .. } => Some(MenuTarget::Workspace(*id)),
        NavRow::Session { pane, .. } | NavRow::Subagent { pane, .. } => {
            Some(MenuTarget::Pane(*pane))
        }
        NavRow::Archived { session, .. } => Some(MenuTarget::Archived(*session)),
        NavRow::Group { id, .. } => Some(MenuTarget::Group(*id)),
        NavRow::Machine { name, .. } => view
            .machines
            .iter()
            .position(|m| m.name == *name)
            .map(MenuTarget::Machine),
        NavRow::ArchivedHeading { .. }
        | NavRow::Section { .. }
        | NavRow::Settled { .. }
        | NavRow::More { .. } => None,
    }
}

/// Narrows the sidebar's list as the filter menu says, from its top.
pub(super) fn narrow(view: &mut ClientView, narrow: Narrow) {
    match narrow {
        Narrow::Agents(filter) => view.nav.filter = filter,
        Narrow::Machine(on) => {
            view.nav.machine = on.and_then(|w| view.machine_of.get(&w).cloned());
        }
        Narrow::Project(project) => view.nav.project = project,
    }
    view.nav.list_top = None;
}

/// Opens row `cursor`'s menu beside it.
fn row_menu(view: &mut ClientView, area: Rect, cursor: usize) {
    if let Some(target) = row_target(view, cursor)
        && let Some(list) = nav_draw::area(view, area)
    {
        let line = nav_draw::row_line(view, list, cursor).unwrap_or(list.y);
        view.overlay = Some(Overlay::Menu {
            target,
            at: Position::new(list.x + 4, line + 1),
            cursor: vec![0],
        });
    }
}

/// Opens `tab`: the agents in its order, from the row on screen, or the
/// chat on screen, at the message on screen.
pub(super) fn open_tab(view: &mut ClientView, area: Rect, tab: Tab) {
    match tab {
        Tab::Inbox => view.nav.sort = Sort::Attention,
        Tab::Projects => view.nav.sort = Sort::Manual,
        Tab::ThisChat => {}
    }
    view.nav.chat = tab == Tab::ThisChat;
    view.nav.list_top = None;
    if view.nav.chat {
        view.nav.cursor = phone::chat(view).and_then(|c| c.current).unwrap_or(0);
        view.nav.scroll = phone::reveal(view, area);
    } else {
        view.nav.cursor = nav_draw::highlight(view, &nav_rows(view)).unwrap_or(0);
        view.nav.scroll = 0;
    }
}

/// Does what a tap in the chat's list names: a tab changes the list, a
/// message closes the switcher and scrolls the chat to it.
pub(super) fn switch_to(view: &mut ClientView, area: Rect, target: SwitchTarget) {
    match target {
        SwitchTarget::Tab(tab) => open_tab(view, area, tab),
        SwitchTarget::Message(i) => {
            close_navigator(view);
            if let Some(pane) = view.focused() {
                super::jumps::start(view, pane, i);
            }
        }
    }
}

/// On a phone, a menu opened from the switcher goes back to the switcher
/// once it closes, unless its choice opened something else. `before`
/// says whether the switcher showed when the key or tap came.
pub(super) fn keep_switcher(view: &mut ClientView, before: bool) {
    if matches!(view.overlay, Some(Overlay::Menu { .. })) {
        view.nav.menu_over |= before;
        return;
    }
    if std::mem::take(&mut view.nav.menu_over) && view.overlay.is_none() && view.prompt.is_none() {
        view.overlay = Some(Overlay::Navigator);
    }
}

/// Moves the switcher's cursor `by` rows, within its rows, and scrolls
/// the switcher on `area` to keep it in view.
fn switcher_step(view: &mut ClientView, area: Rect, by: isize) {
    let last = phone::targets(view).len().saturating_sub(1);
    view.nav.cursor = view.nav.cursor.saturating_add_signed(by).min(last);
    view.nav.scroll = phone::reveal(view, area);
}

/// Scrolls the switcher on `area` `by` lines.
pub(super) fn switcher_scroll(view: &mut ClientView, area: Rect, by: isize) {
    let max = phone::max_scroll(view, area);
    view.nav.scroll = view.nav.scroll.min(max).saturating_add_signed(by).min(max);
}

/// The keys of the chat's list in the phone switcher: up and down move,
/// Enter scrolls the chat to the message, Tab lists the agents again, Esc
/// and `q` close.
fn switcher_key(view: &mut ClientView, area: Rect, key: &KeyInput) {
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => switcher_step(view, area, -1),
        KeyCode::Down | KeyCode::Char('j') => switcher_step(view, area, 1),
        KeyCode::Enter => {
            if let Some(target) = phone::targets(view).get(view.nav.cursor).copied() {
                switch_to(view, area, target);
            }
        }
        KeyCode::Tab | KeyCode::BackTab => {
            view.nav.chat = false;
            open_tab(view, area, Tab::open(view));
        }
        KeyCode::Esc | KeyCode::Char('q') => close_navigator(view),
        _ => {}
    }
}

/// Starts typing into the sidebar's search, the cursor on the first agent.
pub(super) fn start_search(view: &mut ClientView) {
    view.nav.search.get_or_insert_default();
    view.nav.typing = true;
    first_agent(view);
}

/// Lets the list holding `view.nav.cursor` follow it again after a
/// keyboard move.
fn reveal_cursor(view: &mut ClientView) {
    view.nav.list_top = None;
}

/// Puts the cursor on the first agent the list shows, else its top.
fn first_agent(view: &mut ClientView) {
    let rows = nav_rows(view);
    view.nav.cursor = rows
        .iter()
        .position(|r| matches!(r, NavRow::Session { .. }))
        .unwrap_or(0);
    view.nav.list_top = None;
}

/// A key while typing into the search: the list narrows as it is typed,
/// up and down move through it, Enter opens the row under the cursor and
/// clears the search, and Esc clears it.
fn search_key(view: &mut ClientView, key: &KeyInput) {
    let rows = nav_rows(view);
    let cursor = view.nav.cursor.min(rows.len().saturating_sub(1));
    // The arrows step from agent to agent, past headings.
    let agent = |r: &NavRow| matches!(r, NavRow::Session { .. });
    match key.code {
        KeyCode::Up => {
            view.nav.cursor = step(&rows, cursor, false, agent);
            reveal_cursor(view);
        }
        KeyCode::Down => {
            view.nav.cursor = step(&rows, cursor, true, agent);
            reveal_cursor(view);
        }
        KeyCode::Enter => {
            let opens = matches!(
                nav_rows(view).get(cursor),
                Some(NavRow::Session { .. } | NavRow::Project { .. })
            );
            stop_typing(view);
            if opens {
                view.nav.search = None;
                open_row(view, cursor);
            }
        }
        KeyCode::Esc => {
            view.nav.search = None;
            view.nav.typing = false;
        }
        KeyCode::Backspace => {
            if let Some(q) = view.nav.search.as_mut() {
                q.pop();
            }
            first_agent(view);
        }
        KeyCode::Char(c) if !key.mods.contains(Mods::CTRL) => {
            view.nav.search.get_or_insert_default().push(c);
            first_agent(view);
        }
        _ => {}
    }
}

/// The nearest row after `cursor` (before it, unless `forward`) that
/// `stop` keeps, else `cursor`.
fn step(rows: &[NavRow], cursor: usize, forward: bool, stop: impl Fn(&NavRow) -> bool) -> usize {
    let found = if forward {
        (cursor + 1..rows.len()).find(|i| stop(&rows[*i]))
    } else {
        (0..cursor).rev().find(|i| stop(&rows[*i]))
    };
    found.unwrap_or(cursor)
}

/// True for a heading: a machine, a section, a project over its agents,
/// or the Archived group.
fn heading(row: &NavRow) -> bool {
    matches!(
        row,
        NavRow::Machine { .. }
            | NavRow::Section { .. }
            | NavRow::Group { .. }
            | NavRow::Project { .. }
            | NavRow::ArchivedHeading { .. }
    )
}

/// The sidebar's keys: up and down step from row to row past headings,
/// Tab and Shift+Tab from heading to heading.
pub(super) fn navigator_key(view: &mut ClientView, area: Rect, key: &KeyInput) -> Vec<Effect> {
    if !phone::targets(view).is_empty() {
        switcher_key(view, area, key);
        return Vec::new();
    }
    if view.nav.typing {
        search_key(view, key);
        return Vec::new();
    }
    let rows = nav_rows(view);
    let cursor = view.nav.cursor.min(rows.len().saturating_sub(1));
    let row = |r: &NavRow| !heading(r);
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => {
            view.nav.cursor = step(&rows, cursor, false, row);
            reveal_cursor(view);
        }
        KeyCode::Down | KeyCode::Char('j') => {
            view.nav.cursor = step(&rows, cursor, true, row);
            reveal_cursor(view);
        }
        KeyCode::BackTab => {
            view.nav.cursor = step(&rows, cursor, false, heading);
            reveal_cursor(view);
        }
        KeyCode::Tab if key.mods.contains(Mods::SHIFT) => {
            view.nav.cursor = step(&rows, cursor, false, heading);
            reveal_cursor(view);
        }
        KeyCode::Tab => {
            view.nav.cursor = step(&rows, cursor, true, heading);
            reveal_cursor(view);
        }
        KeyCode::Enter if matches!(rows.get(cursor), Some(NavRow::Archived { .. })) => {
            row_menu(view, area, cursor);
        }
        KeyCode::Enter => open_row(view, cursor),
        KeyCode::Char(' ') => fold_row(view, cursor, None),
        KeyCode::Left => fold_row(view, cursor, Some(true)),
        KeyCode::Right => fold_row(view, cursor, Some(false)),
        KeyCode::Char('/') => start_search(view),
        KeyCode::Char('m') => row_menu(view, area, cursor),
        KeyCode::Esc if view.nav.search.is_some() => view.nav.search = None,
        KeyCode::Esc | KeyCode::Char('q') => close_navigator(view),
        _ => {}
    }
    Vec::new()
}
