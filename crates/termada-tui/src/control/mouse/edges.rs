//! Dragging borders, dividers and scrollbars.

use super::*;

/// A press on a pane's top border: focus, its menu, or renaming it on a
/// double-click. `None` when `at` is not on a top border.
pub(super) fn border(
    view: &mut ClientView,
    area: Rect,
    at: Position,
    kind: MouseKind,
) -> Option<Vec<Effect>> {
    let r = draw::regions(view, area);
    let (pane, slot) = draw::slot_at(view, r.panes, at).filter(|(p, slot)| {
        slot.y == at.y
            && draw::inner(draw::framing_of(view, *p), *slot).y > slot.y
            && view.model.panes.contains_key(p)
    })?;
    let tab = view.model.panes.get(&pane)?.tab;
    match kind {
        MouseKind::Down(MouseButton::Left) => {
            let button = draw::panes::button_at(view, pane, slot, at);
            view.set_focus(tab, pane);
            match button {
                Some(BorderButton::Zoom) => return Some(dispatch(view, area, Action::Zoom)),
                Some(BorderButton::Menu) => {
                    open_menu(view, MenuTarget::Pane(pane), at);
                    return Some(Vec::new());
                }
                Some(BorderButton::Close) => return Some(dispatch(view, area, Action::ClosePane)),
                None => {}
            }
            if double_press(view, at) {
                let name = Rect {
                    x: slot.x + 2,
                    y: slot.y,
                    width: slot.width.saturating_sub(4),
                    height: 1,
                };
                return Some(rename_at(view, area, Action::RenamePane, name));
            }
            // Dragging the border moves the pane.
            start_drag(view, DragSource::Session(pane), false);
            Some(Vec::new())
        }
        MouseKind::Down(MouseButton::Right) => {
            open_menu(view, MenuTarget::Pane(pane), at);
            Some(Vec::new())
        }
        _ => None,
    }
}

/// A pane's scrollbar: a press on the thumb takes hold of it and a drag
/// moves the view through the history with it; a press elsewhere on the
/// bar centres the thumb there. Either focuses the pane. `None` leaves
/// the event to the rest of the screen.
pub(super) fn scrollbar(
    view: &mut ClientView,
    area: Rect,
    at: Position,
    kind: MouseKind,
) -> Option<Vec<Effect>> {
    let r = draw::regions(view, area);
    let bar = |view: &ClientView, pane: PaneId| {
        let track = draw::scrollbars(view, r.panes)
            .into_iter()
            .find(|(p, _)| *p == pane)?
            .1;
        let screen = view.screens.get(&pane)?;
        Some((track, screen.history, screen.scroll_offset)).filter(|b| b.1 > 0)
    };
    // The scroll offset that puts the thumb's start at `row` less `grab`.
    let offset = |(track, history, _): (Rect, u32, u32), row: u16, grab: u16| {
        let shown = usize::from(track.height);
        let start = row.clamp(track.y, track.bottom() - 1) - track.y;
        let top = draw::thumb_offset(
            shown,
            history as usize + shown,
            usize::from(start.saturating_sub(grab)),
        );
        history.saturating_sub(u32::try_from(top).unwrap_or(u32::MAX))
    };
    if let Some((pane, grab, asked)) = view.dragging_scrollbar {
        match (kind, bar(view, pane)) {
            (MouseKind::Drag(MouseButton::Left), Some(b)) => {
                let to = offset(b, at.y, grab);
                if to != asked {
                    view.dragging_scrollbar = Some((pane, grab, to));
                    return Some(vec![Effect::Scroll(pane, lines_between(asked, to))]);
                }
            }
            (MouseKind::Drag(_), Some(_)) => {}
            _ => view.dragging_scrollbar = None,
        }
        return Some(Vec::new());
    }
    if kind != MouseKind::Down(MouseButton::Left) {
        return None;
    }
    // A floating popup covers the bars under it.
    let (pane, _) = draw::slot_at(view, r.panes, at)?;
    let b = bar(view, pane).filter(|b| b.0.contains(at))?;
    let (track, history, now) = b;
    let shown = usize::from(track.height);
    let lit = draw::thumb(
        shown,
        history as usize + shown,
        history.saturating_sub(now) as usize,
    );
    if let Some(tab) = view.model.panes.get(&pane).map(|p| p.tab) {
        view.set_focus(tab, pane);
    }
    let row = usize::from(at.y - track.y);
    if lit.contains(&row) {
        let grab = u16::try_from(row - lit.start).unwrap_or(0);
        view.dragging_scrollbar = Some((pane, grab, now));
        return Some(Vec::new());
    }
    let to = offset(b, at.y, u16::try_from(lit.len() / 2).unwrap_or(0));
    Some(if to == now {
        Vec::new()
    } else {
        vec![Effect::Scroll(pane, lines_between(now, to))]
    })
}

/// The lines to scroll from offset `from` to `to`: up is positive.
pub(super) fn lines_between(from: u32, to: u32) -> i32 {
    i32::try_from(i64::from(to) - i64::from(from)).unwrap_or(0)
}

/// A divider between panes: a press takes hold of it, a drag moves it
/// with the mouse, a release lets go, and a double-click shares the split
/// half and half. `None` leaves the event to the rest of the screen.
pub(super) fn divider(
    view: &mut ClientView,
    area: Rect,
    at: Position,
    kind: MouseKind,
) -> Option<Vec<Effect>> {
    let along = |d: &crate::layout::Divider| match d.direction {
        SplitDirection::SideBySide => at.x,
        SplitDirection::Stacked => at.y,
    };
    if let Some((d, from, sent)) = view.dragging_divider {
        match kind {
            MouseKind::Drag(MouseButton::Left) => {
                let ratio = d.ratio_moved(i32::from(along(&d)) - i32::from(from));
                if ratio != sent {
                    view.dragging_divider = Some((d, from, ratio));
                    return Some(set_divider(&d, ratio));
                }
            }
            MouseKind::Up(_) => view.dragging_divider = None,
            _ => {}
        }
        return Some(Vec::new());
    }
    if kind != MouseKind::Down(MouseButton::Left) || view.zoomed {
        return None;
    }
    let r = draw::regions(view, area);
    // A floating popup covers the dividers under it.
    let float = draw::floating(view).map(|f| f.pane);
    if float.is_some() && draw::slot_at(view, r.panes, at).map(|(p, _)| p) == float {
        return None;
    }
    let d = crate::layout::dividers(&draw::tiled(view)?, r.panes, draw::gapped(view))
        .into_iter()
        .find(|d| d.grab.contains(at))?;
    if double_press(view, at) {
        return Some(set_divider(&d, 500));
    }
    view.dragging_divider = Some((d, along(&d), d.ratio_moved(0)));
    Some(Vec::new())
}

pub(super) fn set_divider(d: &crate::layout::Divider, ratio_permille: u16) -> Vec<Effect> {
    vec![Effect::Command(
        Command::PaneDivider {
            a: d.panes.0,
            b: d.panes.1,
            ratio_permille,
        },
        super::super::After::Nothing,
    )]
}

/// The sidebar's right edge: a press starts resizing the sidebar, a drag
/// moves the edge, a release ends it, and a double-click goes back to
/// `ui.sidebar_width`. `None` leaves the event to the rest of the screen.
pub(super) fn sidebar_edge(
    view: &mut ClientView,
    area: Rect,
    at: Position,
    kind: MouseKind,
) -> Option<Vec<Effect>> {
    let Some(list) = draw::regions(view, area).sidebar else {
        view.resizing_sidebar = false;
        return None;
    };
    if view.resizing_sidebar {
        match kind {
            MouseKind::Drag(MouseButton::Left) => {
                let ui = &view.config.config.ui;
                let (min, max) = crate::layout::sidebar_bounds(
                    ui.sidebar_min_width,
                    ui.sidebar_max_width,
                    area.width,
                );
                let width = (at.x + 1).saturating_sub(list.x).clamp(min, max);
                view.sidebar_width = Some(width);
            }
            MouseKind::Up(_) => view.resizing_sidebar = false,
            _ => {}
        }
        return Some(Vec::new());
    }
    let on_edge = list.contains(at) && at.x == list.right() - 1;
    if kind != MouseKind::Down(MouseButton::Left) || !on_edge || view.prompt.is_some() {
        return None;
    }
    let double = view
        .edge_pressed_ms
        .is_some_and(|t| view.now_ms - t <= DOUBLE_CLICK_MS);
    if double {
        view.edge_pressed_ms = None;
        view.sidebar_width = None;
    } else {
        view.edge_pressed_ms = Some(view.now_ms);
        view.resizing_sidebar = true;
    }
    Some(Vec::new())
}

/// The divider left of a review panel beside the panes: a press starts
/// resizing the panel, a drag moves the divider, a release ends it, and a
/// double-click goes back to the default width. `None` leaves the event
/// to the rest of the screen.
pub(super) fn panel_edge(
    view: &mut ClientView,
    area: Rect,
    at: Position,
    kind: MouseKind,
) -> Option<Vec<Effect>> {
    let r = draw::regions(view, area);
    let beside = r.panel.filter(|p| p.x > r.panes.x);
    let Some(panel) = beside else {
        view.resizing_panel = false;
        return None;
    };
    if view.resizing_panel {
        match kind {
            MouseKind::Drag(MouseButton::Left) => {
                // The panes and the panel with the divider between them.
                let width = r.panes.width + 1 + panel.width;
                // The layout keeps the share within its limits.
                let columns = panel.right().saturating_sub(at.x + 1);
                view.panel_share = Some(crate::layout::panel_share(width, columns));
            }
            MouseKind::Up(_) => view.resizing_panel = false,
            _ => {}
        }
        return Some(Vec::new());
    }
    let on_edge = at.x + 1 == panel.x && at.y >= panel.y && at.y < panel.bottom();
    if kind != MouseKind::Down(MouseButton::Left) || !on_edge || view.prompt.is_some() {
        return None;
    }
    let double = view
        .edge_pressed_ms
        .is_some_and(|t| view.now_ms - t <= DOUBLE_CLICK_MS);
    if double {
        view.edge_pressed_ms = None;
        view.panel_share = None;
    } else {
        view.edge_pressed_ms = Some(view.now_ms);
        view.resizing_panel = true;
    }
    Some(Vec::new())
}
