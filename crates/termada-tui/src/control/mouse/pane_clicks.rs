//! Clicks, selection and drags inside a pane.

use super::*;

/// Two clicks on one cell this close together select a word.
pub(super) const DOUBLE_CLICK_MS: i64 = 400;

/// True when this left press outside the panes is the second on `at`
/// within [`DOUBLE_CLICK_MS`]; a third press starts over.
pub(super) fn double_press(view: &mut ClientView, at: Position) -> bool {
    let double = view
        .last_press
        .is_some_and(|(p, t)| p == at && view.now_ms - t <= DOUBLE_CLICK_MS);
    view.last_press = (!double).then_some((at, view.now_ms));
    double
}

/// Runs a rename action, then types the new name over the old at `name`.
pub(super) fn rename_at(
    view: &mut ClientView,
    area: Rect,
    action: Action,
    name: Rect,
) -> Vec<Effect> {
    let effects = dispatch(view, area, action);
    if let Some(Prompt::Text { at, .. }) = view.prompt.as_mut() {
        *at = Some(name);
    }
    effects
}

/// Where `pane` is drawn.
pub(super) fn pane_rect(view: &ClientView, area: Rect, pane: PaneId) -> Option<Rect> {
    let r = draw::regions(view, area);
    draw::pane_rects(view, r.panes)
        .into_iter()
        .find(|(p, _)| *p == pane)
        .map(|(_, rect)| rect)
}

/// Moves or ends a selection drag wherever the mouse is, kept inside the
/// selection's pane.
pub(super) fn selection_drag(
    view: &mut ClientView,
    area: Rect,
    m: MouseInput,
) -> Option<Vec<Effect>> {
    let sel = view.selection.filter(|s| s.dragging)?;
    let rect = pane_rect(view, area, sel.pane)?;
    let inside =
        |v: u16, start: u16, len: u16| v.clamp(start, start + len.saturating_sub(1)) - start;
    let vis_x = inside(m.col, rect.x, rect.width);
    let vis_y = inside(m.row, rect.y, rect.height);
    let head = draw::pane_cell(view, sel.pane, rect, vis_x, vis_y).unwrap_or_else(|| {
        let (ox, oy) = draw::pane_pan(view, sel.pane, rect);
        (vis_x + ox, vis_y + oy)
    });
    match m.kind {
        MouseKind::Drag(MouseButton::Left) => {
            view.selection = Some(Selection { head, ..sel });
            Some(Vec::new())
        }
        MouseKind::Up(MouseButton::Left) => {
            let done = Selection {
                head,
                dragging: false,
                ..sel
            };
            // A click without a drag selects nothing; in a program that
            // takes the mouse it is the program's click after all.
            let held = view.held_click.take().filter(|(p, _)| *p == sel.pane);
            if done.anchor == done.head {
                view.selection = None;
                return Some(held.map_or_else(Vec::new, |(pane, down)| {
                    let up = MouseInput {
                        kind: MouseKind::Up(MouseButton::Left),
                        ..down
                    };
                    vec![
                        Effect::Input(pane, InputEvent::Mouse(down)),
                        Effect::Input(pane, InputEvent::Mouse(up)),
                    ]
                }));
            }
            view.selection = Some(done);
            Some(copy_selection(view, &done))
        }
        _ => None,
    }
}

/// Copies a finished selection when `ui.copy_on_select` is on.
pub(super) fn copy_selection(view: &ClientView, sel: &Selection) -> Vec<Effect> {
    match view.screens.get(&sel.pane) {
        Some(screen) if view.config.config.ui.copy_on_select => {
            vec![Effect::Clipboard(select::text(screen, sel))]
        }
        _ => Vec::new(),
    }
}

/// A left press on the focused pane: a double-click selects the word under
/// it, a single press starts a selection.
pub(super) fn press(view: &mut ClientView, pane: PaneId, at: (u16, u16)) -> Vec<Effect> {
    view.held_click = None;
    let double = view
        .last_click
        .is_some_and(|(p, pos, t)| p == pane && pos == at && view.now_ms - t <= DOUBLE_CLICK_MS);
    if !double {
        view.last_click = Some((pane, at, view.now_ms));
        view.selection = Some(Selection {
            pane,
            anchor: at,
            head: at,
            dragging: true,
        });
        return Vec::new();
    }
    view.last_click = None;
    let word = view
        .screens
        .get(&pane)
        .and_then(|s| s.rows.get(usize::from(at.1)))
        .and_then(|row| select::word_at(row, at.0));
    let Some((first, last)) = word else {
        view.selection = None;
        return Vec::new();
    };
    let sel = Selection {
        pane,
        anchor: (first, at.1),
        head: (last, at.1),
        dragging: false,
    };
    view.selection = Some(sel);
    copy_selection(view, &sel)
}

pub(super) fn open_menu(view: &mut ClientView, target: MenuTarget, at: Position) {
    view.overlay = Some(Overlay::Menu {
        target,
        at,
        cursor: vec![0],
    });
}

/// Picks `source` up; with `opens`, a release that has not moved opens
/// it.
pub(super) fn start_drag(view: &mut ClientView, source: DragSource, opens: bool) {
    view.drag = Some(Drag {
        source,
        over: None,
        opens,
    });
}

/// Where a drag released at `at` lands, if on something that takes it.
pub(super) fn drop_target(view: &ClientView, area: Rect, at: Position) -> Option<DropTarget> {
    if let Some(list) = nav_draw::area(view, area).filter(|l| l.contains(at)) {
        let i = nav_draw::row_at(view, list, at.y)?;
        return match nav_rows(view).get(i)? {
            NavRow::Project { id, .. } => Some(DropTarget::Workspace(*id)),
            NavRow::Section { section, .. } => Some(DropTarget::Section(*section)),
            NavRow::Settled { .. } => Some(DropTarget::Section(crate::navigator::Section::Settled)),
            NavRow::Group { id, .. } => Some(DropTarget::Group(*id)),
            // In the inbox a chat of a group stands for it.
            NavRow::Session { pane, level: 1, .. }
                if view.nav.sort != termada_proto::attention::Sort::Manual =>
            {
                view.model
                    .session_in(*pane)
                    .and_then(|s| s.group.as_ref())
                    .map(|g| DropTarget::Group(g.id))
            }
            NavRow::Session { .. }
            | NavRow::Machine { .. }
            | NavRow::More { .. }
            | NavRow::Subagent { .. }
            | NavRow::ArchivedHeading { .. }
            | NavRow::Archived { .. } => None,
        };
    }
    let r = draw::regions(view, area);
    if r.tabs.contains(at) && view.width_class != WidthClass::Phone {
        let x = at.x - r.tabs.x;
        if let Some(chip) = bars::tab_chips(view, r.tabs.width)
            .into_iter()
            .find(|c| (c.start..c.end).contains(&x))
        {
            return Some(DropTarget::Tab(chip.target));
        }
        if bars::new_tab_chip(view, r.tabs.width).is_some_and(|c| (c.start..c.end).contains(&x)) {
            return Some(DropTarget::NewTab);
        }
    }
    let (pane, slot) = draw::slot_at(view, r.panes, at)?;
    Some(DropTarget::Pane {
        pane,
        side: crate::layout::drop_zone(slot, at),
    })
}

/// Drops `pane` on `onto`, near its `side`, as [`menu::pane_drop`] says.
pub(super) fn drop_pane(
    view: &mut ClientView,
    pane: PaneId,
    onto: PaneId,
    side: Option<Direction>,
) -> Vec<Effect> {
    match menu::pane_drop(view, pane, onto, side) {
        Some(PaneDrop::Swap) => super::super::command(
            Command::PaneSwap { a: pane, b: onto },
            super::super::After::Nothing,
        ),
        Some(PaneDrop::Beside(side)) => super::super::move_beside(view, pane, onto, side),
        None => Vec::new(),
    }
}

/// Events over a pane: focus on click, the pane menu on right-click, a
/// left drag selects (in a program that takes the mouse too, which gets
/// the press only if the mouse comes up where it went down), and the rest
/// to the program when it tracks the mouse, or to scrolling.
pub(super) fn pane(view: &mut ClientView, area: Rect, m: MouseInput, at: Position) -> Vec<Effect> {
    let r = draw::regions(view, area);
    // The last rectangle that holds it: a floating popup over the rest.
    let Some((pane, rect)) = draw::pane_rects(view, r.panes)
        .into_iter()
        .rev()
        .find(|(_, rect)| rect.contains(at))
    else {
        return Vec::new();
    };
    if view.copy.is_some() {
        return Vec::new();
    }
    if matches!(
        m.kind,
        MouseKind::Down(_) | MouseKind::ScrollUp | MouseKind::ScrollDown
    ) && view.jump.as_ref().is_some_and(|j| j.pane == pane)
    {
        // Your own wheel or click takes the pane back from a jump.
        view.jump = None;
    }
    if m.kind == MouseKind::Down(MouseButton::Left)
        && let Some(panel) = view.panel_mut()
    {
        // A click in a pane gives it the keys back.
        panel.focused = false;
    }
    let (vis_x, vis_y) = (m.col - rect.x, m.row - rect.y);
    let screen = view.screens.get(&pane);
    let mapped = draw::pane_cell(view, pane, rect, vis_x, vis_y).or_else(|| {
        // Wrapped text leaves gaps with no cell of the program's. The wheel
        // scrolls there too; a click needs a real target.
        let wheel = matches!(m.kind, MouseKind::ScrollUp | MouseKind::ScrollDown);
        screen
            .filter(|s| wheel && draw::reflow::should_reflow(s, rect))
            .map(|s| (vis_x, vis_y.min(s.size.rows.saturating_sub(1))))
    });
    let (x, y) = mapped.unwrap_or_else(|| {
        let (ox, oy) = draw::pane_pan(view, pane, rect);
        (vis_x + ox, vis_y + oy)
    });
    let tracking = screen.is_some_and(|s| s.mouse_tracking);
    // A screen smaller than its slot (pinned, or not yet resized) leaves
    // a margin with no cells; clicks there only focus or open the menu.
    let in_grid = screen.is_none() || mapped.is_some();
    let cell = MouseInput {
        col: x,
        row: y,
        ..m
    };
    let local = InputEvent::Mouse(cell);
    let link_click = m.mods.contains(Mods::CTRL) || m.mods.contains(Mods::SUPER);
    if m.kind == MouseKind::Down(MouseButton::Left) && link_click {
        // Ctrl+click (or cmd+click) opens what is under it, even in
        // programs that take the mouse.
        view.selection = None;
        return vec![Effect::Query(
            Query::HyperlinkAt { pane, x, y },
            QueryFor::OpenLink { pane, x, y },
        )];
    }
    match m.kind {
        MouseKind::Down(MouseButton::Right)
        | MouseKind::Up(MouseButton::Right)
        | MouseKind::Drag(MouseButton::Right) => {
            // The program gets right clicks with the passthrough modifier
            // held, or always in a pane set to take them; otherwise
            // right-click is the pane menu.
            let held = view
                .config
                .config
                .ui
                .right_click_passthrough_modifier
                .is_some_and(|need| !need.is_empty() && m.mods.contains(need))
                || view
                    .model
                    .panes
                    .get(&pane)
                    .is_some_and(|p| p.right_click_to_program);
            if tracking && held && in_grid {
                return vec![Effect::Input(pane, local)];
            }
            if m.kind == MouseKind::Down(MouseButton::Right) {
                open_menu(view, MenuTarget::Pane(pane), at);
            }
            Vec::new()
        }
        MouseKind::Down(MouseButton::Left) if view.focused() != Some(pane) => {
            view.selection = None;
            if let Some(tab) = view.tab().map(|t| t.id) {
                view.set_focus(tab, pane);
            }
            Vec::new()
        }
        _ if !in_grid => Vec::new(),
        // Shift selects here even in a program that takes the mouse, as
        // terminals do.
        MouseKind::Down(MouseButton::Left) if !tracking || m.mods.contains(Mods::SHIFT) => {
            press(view, pane, (x, y))
        }
        MouseKind::Down(MouseButton::Left) => {
            let effects = press(view, pane, (x, y));
            if view.selection.is_some_and(|s| s.dragging) {
                view.held_click = Some((pane, cell));
            }
            effects
        }
        // selection_drag already sent both halves of a program click. A
        // release left over from a popup or the margin belongs to the window.
        MouseKind::Drag(MouseButton::Left) | MouseKind::Up(MouseButton::Left) => Vec::new(),
        _ if tracking => vec![Effect::Input(pane, local)],
        MouseKind::ScrollUp | MouseKind::ScrollDown => {
            let lines = i32::from(view.config.config.ui.mouse_scroll_lines);
            let lines = if m.kind == MouseKind::ScrollUp {
                lines
            } else {
                -lines
            };
            vec![Effect::Scroll(pane, lines)]
        }
        _ => Vec::new(),
    }
}
