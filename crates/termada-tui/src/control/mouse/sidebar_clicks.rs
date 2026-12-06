//! Clicks in the sidebar and the window's chrome.

use super::*;

/// An event over the sidebar at `list`: the wheel scrolls the list under
/// it, a click works its buttons and rows, a right-click opens a row's
/// menu, or the short menu off the rows.
pub(super) fn sidebar(
    view: &mut ClientView,
    area: Rect,
    list: Rect,
    at: Position,
    kind: MouseKind,
) -> Vec<Effect> {
    match kind {
        MouseKind::ScrollUp | MouseKind::ScrollDown => {
            let rows = i32::from(view.config.config.ui.mouse_scroll_lines);
            let by = if kind == MouseKind::ScrollUp {
                -rows
            } else {
                rows
            };
            if let Some((which, top)) = nav_draw::scroll_by(view, list, at.y, by) {
                view.nav.list_top[which] = Some(top);
            }
        }
        MouseKind::Down(MouseButton::Left) => return navigator_click(view, area, list, at),
        MouseKind::Down(MouseButton::Right) => {
            let target = match nav_draw::row_at(view, list, at.y) {
                Some(i) => row_target(view, i),
                None => Some(MenuTarget::Global),
            };
            if let Some(target) = target {
                open_menu(view, target, at);
            }
        }
        _ => {}
    }
    Vec::new()
}

/// Events over the sidebar, strip, header, or tab line; `None` when
/// `at` is over a pane.
pub(super) fn chrome(
    view: &mut ClientView,
    area: Rect,
    at: Position,
    kind: MouseKind,
) -> Option<Vec<Effect>> {
    let left = kind == MouseKind::Down(MouseButton::Left);
    let right = kind == MouseKind::Down(MouseButton::Right);
    let r = draw::regions(view, area);
    let on = |rect: Option<Rect>| rect.filter(|r| r.contains(at));
    if let Some(list) = nav_draw::area(view, area).filter(|l| l.contains(at)) {
        return Some(sidebar(view, area, list, at, kind));
    }
    // The Undo notice is on the bar over the panes; a click there undoes.
    if left && view.undo.is_some() && bars::status_shown(view) && r.status.contains(at) {
        return Some(super::super::undo::undo(view));
    }
    // So is the update notice; a click there updates.
    if left && bars::shows_update(view) && r.status.contains(at) {
        return Some(vec![super::super::Effect::Update]);
    }
    if (left || right) && view.overlay == Some(Overlay::Navigator) {
        // A click outside the navigator gives the keys back.
        close_navigator(view);
    }
    if on(r.panel).is_some() {
        return Some(super::super::panel::mouse(view, area, at, kind));
    }
    if let Some(header) = on(r.header) {
        // The tab's name lists the tabs; the button and the workspace's
        // line open the switcher; the agents' summary under it opens the
        // bell.
        if left && phone::update_button(view, header).is_some_and(|b| b.contains(at)) {
            return Some(vec![super::super::Effect::Update]);
        }
        if left && phone::tab_spot(view, header).is_some_and(|t| t.contains(at)) {
            return Some(dispatch(view, area, Action::TabPicker));
        }
        if left && (phone::switch_button(header).contains(at) || at.y == header.y) {
            return Some(dispatch(view, area, Action::OpenNavigator));
        }
        if left {
            return Some(dispatch(view, area, Action::Bell));
        }
        return Some(Vec::new());
    }
    if r.tabs.contains(at) {
        let x = at.x - r.tabs.x;
        let strip = bars::tab_strip(view, r.tabs.width);
        let on = |c: &bars::Chip<()>| (c.start..c.end).contains(&x);
        if let Some(chip) = strip.tabs.iter().find(|c| (c.start..c.end).contains(&x)) {
            if left && double_press(view, at) {
                view.show_tab(chip.target);
                let name = Rect {
                    x: r.tabs.x + chip.start,
                    y: r.tabs.y,
                    width: chip.end - chip.start,
                    height: 1,
                };
                return Some(rename_at(view, area, Action::RenameTab, name));
            } else if left {
                view.show_tab(chip.target);
                start_drag(view, DragSource::Tab(chip.target), false);
            } else if right {
                open_menu(view, MenuTarget::Tab(chip.target), at);
            }
        } else if left && strip.new_tab.as_ref().is_some_and(on) {
            return Some(dispatch(view, area, Action::NewTab));
        } else if right {
            open_menu(view, MenuTarget::TabBar, at);
        } else if left && let Some((back, ahead)) = &strip.scroll {
            if on(back) {
                return Some(dispatch(view, area, Action::PreviousTab));
            }
            if on(ahead) {
                return Some(dispatch(view, area, Action::NextTab));
            }
        }
        return Some(Vec::new());
    }
    None
}

/// The switcher over a phone screen. Its header closes it, or opens the
/// bell from the bell or lists the tabs from the tab's name; under it the sidebar works as on a wide
/// screen, or the chat's list: a tap on a tab or a message opens it, and
/// the wheel scrolls it two lines.
pub(super) fn switcher_mouse(
    view: &mut ClientView,
    area: Rect,
    at: Position,
    kind: MouseKind,
) -> Vec<Effect> {
    let left = kind == MouseKind::Down(MouseButton::Left);
    let header = phone::header_area(area);
    if header.contains(at) {
        if left {
            let hit_update = phone::update_button(view, header).is_some_and(|b| b.contains(at));
            close_navigator(view);
            if hit_update {
                return vec![super::super::Effect::Update];
            }
            if draw::bell::button(view, area).is_some_and(|b| b.contains(at)) {
                return dispatch(view, area, Action::Bell);
            }
            if phone::tab_spot(view, header).is_some_and(|t| t.contains(at)) {
                return dispatch(view, area, Action::TabPicker);
            }
        }
        return Vec::new();
    }
    if let Some(list) = nav_draw::area(view, area) {
        return if list.contains(at) {
            sidebar(view, area, list, at, kind)
        } else {
            Vec::new()
        };
    }
    match kind {
        MouseKind::ScrollUp => switcher_scroll(view, area, -2),
        MouseKind::ScrollDown => switcher_scroll(view, area, 2),
        MouseKind::Down(MouseButton::Left) => {
            let s = phone::layout(view, area);
            if let Some((_, target)) = s.hits.iter().find(|(r, _)| r.contains(at)) {
                switch_to(view, area, *target);
            }
        }
        _ => {}
    }
    Vec::new()
}

/// A left click on the sidebar at `list`: one of its buttons, or a row.
pub(super) fn navigator_click(
    view: &mut ClientView,
    area: Rect,
    list: Rect,
    at: Position,
) -> Vec<Effect> {
    let line = at.y - list.y;
    let x = at.x - list.x;
    let layout = nav_draw::lines(view, list);
    let chip = nav_draw::buttons(view, (list.width, list.height), &layout)
        .into_iter()
        .find(|(y, c)| *y == line && (c.start..c.end).contains(&x))
        .map(|(_, c)| c);
    let target = chip.as_ref().map(|c| c.target);
    // A click off the search box ends typing there, as a click outside
    // the sidebar does; the phone's switcher has no outside.
    if target != Some(NavTarget::Search) {
        super::super::navigator::stop_typing(view);
    }
    match target {
        Some(NavTarget::Search) => {
            view.overlay = Some(Overlay::Navigator);
            super::super::navigator::start_search(view);
        }
        Some(NavTarget::NewChat) => {
            // Narrowed to one machine, New chat opens on its rows.
            return match crate::navigator::only_machine(view).cloned() {
                Some(machine) => super::super::new_chat::open_on(view, &machine),
                None => dispatch(view, area, Action::NewChat),
            };
        }
        Some(NavTarget::NewChatOn(i)) => {
            if let Some(name) = view.machines.get(i).map(|m| m.name.clone()) {
                return super::super::new_chat::open_on(view, &name);
            }
        }
        Some(NavTarget::NewChatIn(ws)) => {
            return dispatch(view, area, Action::NewChatIn(ws));
        }
        Some(NavTarget::FilterMenu) => {
            let start = chip.map_or(0, |c| c.start);
            open_menu(
                view,
                MenuTarget::Filter,
                Position::new(list.x + start, at.y + 1),
            );
        }
        Some(NavTarget::Menu) => open_global_menu(view, area, list, at),
        Some(NavTarget::AddMachine) => return dispatch(view, area, Action::AddMachine),
        Some(NavTarget::TryMachine(i)) => return dispatch(view, area, Action::TryMachine(i)),
        Some(NavTarget::Settings) => return dispatch(view, area, Action::Settings),
        Some(NavTarget::Keys) => return dispatch(view, area, Action::Help),
        Some(NavTarget::NotSaving) => return dispatch(view, area, Action::SaveNotSaving),
        Some(NavTarget::Collapse) => {
            close_navigator(view);
            view.show_sidebar(false);
        }
        Some(NavTarget::Expand) => {
            close_navigator(view);
            view.show_sidebar(true);
        }
        Some(NavTarget::Sort) => view.nav.sort = crate::navigator::next_sort(view.nav.sort),
        Some(NavTarget::ThisChat) => super::super::navigator::list_chat(view, area, true),
        Some(NavTarget::RowMenu(i)) => {
            if let Some(target) = row_target(view, i) {
                open_row_menu(view, area, list, at, target);
            }
        }
        None => {}
    }
    if target.is_some() {
        return Vec::new();
    }
    if let Some(ws) = nav_draw::close_at(view, list, at) {
        view.show_workspace(ws);
        return dispatch(view, area, Action::CloseWorkspace);
    }
    let Some(i) = nav_draw::row_at(view, list, at.y) else {
        return Vec::new();
    };
    let rows = nav_rows(view);
    let row = rows.get(i).cloned();
    // A machine's or a heading's row folds wherever it is clicked; a
    // workspace's or project's folds at its mark and opens anywhere else.
    let mark_end = 2;
    // On a phone, projects never fold: their switcher lists every agent.
    let phone = view.width_class == WidthClass::Phone;
    let folds = match row {
        Some(NavRow::Machine { .. } | NavRow::Section { .. } | NavRow::ArchivedHeading { .. }) => {
            true
        }
        Some(NavRow::Workspace { .. } | NavRow::Project { .. }) => x <= mark_end && !phone,
        _ => false,
    };
    if folds {
        fold_tapped(view, i);
        return Vec::new();
    }
    if let Some(NavRow::Archived { session, .. }) = row {
        open_menu(view, MenuTarget::Archived(session), at);
        return Vec::new();
    }
    // A finger on a phone scrolls; it does not drag rows.
    let source = match row {
        _ if phone => None,
        Some(NavRow::Workspace { id, .. } | NavRow::Project { id, .. }) => {
            Some(DragSource::Workspace(id))
        }
        Some(NavRow::Session { pane, .. }) => Some(DragSource::Session(pane)),
        Some(
            NavRow::Machine { .. }
            | NavRow::Section { .. }
            | NavRow::More { .. }
            | NavRow::Subagent { .. }
            | NavRow::ArchivedHeading { .. }
            | NavRow::Archived { .. },
        )
        | None => None,
    };
    let rename = match row {
        Some(NavRow::Workspace { .. } | NavRow::Project { .. }) => Some(Action::RenameWorkspace),
        Some(NavRow::Session { .. }) => Some(Action::RenamePane),
        _ => None,
    };
    let double = rename.is_some() && double_press(view, at);
    // A session's row opens on release, so a drag from it keeps the shown
    // tab to drop on.
    let later = !double && source.is_some() && matches!(row, Some(NavRow::Session { .. }));
    if !later {
        open_row(view, i);
    }
    if let Some(action) = rename.filter(|_| double) {
        let y = nav_draw::row_line(view, list, i).unwrap_or(at.y);
        let name = Rect {
            x: list.x + 1,
            y,
            width: list.width.saturating_sub(2),
            height: 1,
        };
        return rename_at(view, area, action, name);
    }
    if let Some(source) = source {
        start_drag(view, source, later);
    }
    Vec::new()
}

/// Opens the short menu above the sidebar's `menu` button, its right
/// edge on the sidebar's.
pub(super) fn open_global_menu(view: &mut ClientView, area: Rect, list: Rect, at: Position) {
    let Some(first) = menu_draw::boxes(view, area, MenuTarget::Global, Position::new(0, 0), &[0])
        .into_iter()
        .next()
    else {
        return;
    };
    let right = list.right().saturating_sub(1);
    let origin = Position::new(
        right.saturating_sub(first.rect.width),
        at.y.saturating_sub(first.rect.height),
    );
    open_menu(view, MenuTarget::Global, origin);
}

/// Folds or opens heading row `i` for a click without leaving the cursor
/// on a heading, which a phone's switcher, always showing the cursor,
/// would highlight beside the current row. The cursor stays on the row
/// it was on, or goes to the current one when that row folded away.
pub(super) fn fold_tapped(view: &mut ClientView, i: usize) {
    let before = nav_rows(view)
        .get(view.nav.cursor)
        .filter(|r| !r.is_heading())
        .cloned();
    fold_row(view, i, None);
    let rows = nav_rows(view);
    if let Some(at) = before
        .and_then(|row| rows.iter().position(|r| *r == row))
        .or_else(|| nav_draw::current_row(view, &rows))
    {
        view.nav.cursor = at;
    }
}

/// Opens `target`'s menu from the `⋯` at `at`, under it and against the
/// list's right edge, so it fits on a narrow screen.
pub(super) fn open_row_menu(
    view: &mut ClientView,
    area: Rect,
    list: Rect,
    at: Position,
    target: MenuTarget,
) {
    let Some(first) = menu_draw::boxes(view, area, target, Position::new(0, 0), &[0])
        .into_iter()
        .next()
    else {
        return;
    };
    let origin = Position::new(
        list.right().saturating_sub(first.rect.width),
        at.y.saturating_add(1)
            .min(area.bottom().saturating_sub(first.rect.height)),
    );
    open_menu(view, target, origin);
}
