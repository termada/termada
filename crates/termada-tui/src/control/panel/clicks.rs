//! The panel's mouse handling.

use super::*;

/// A mouse event over the panel: a click focuses it and picks a chip or a
/// tree entry; the wheel scrolls.
pub(in crate::control) fn mouse(
    view: &mut ClientView,
    area: Rect,
    at: Position,
    kind: MouseKind,
) -> Vec<Effect> {
    let mut effects = panel_mouse(view, area, at, kind);
    effects.extend(ask_lines(view));
    effects.extend(ask_tones(view));
    effects
}

pub(in crate::control) fn panel_mouse(
    view: &mut ClientView,
    area: Rect,
    at: Position,
    kind: MouseKind,
) -> Vec<Effect> {
    let Some((rect, parts)) = where_drawn(view, area) else {
        return Vec::new();
    };
    let (worktree, button, tools) = view.panel().map_or_else(
        || ((0, 0), (0, 0), Vec::new()),
        |p| {
            (
                panel_draw::worktree_button(view, p),
                panel_draw::scope_button(view, p),
                panel_draw::toolbar(view, p, rect.width).tools,
            )
        },
    );
    let Some(panel) = view.panel_mut() else {
        return Vec::new();
    };
    let page = usize::from(parts.body.height.max(1));
    if kind == MouseKind::Down(MouseButton::Left) && parts.tabs.contains(at) {
        let x = at.x - rect.x;
        let (close, end) = panel_draw::close_columns(rect);
        if (close..end).contains(&x) {
            view.set_panel(None);
            return Vec::new();
        }
        panel.focused = true;
        let tab_cols = panel_draw::tab_columns_for(panel);
        return tab_cols
            .into_iter()
            .find(|(_, from, to)| (*from..*to).contains(&x))
            .map_or_else(Vec::new, |(tab, ..)| set_tab(view, tab));
    }
    if panel.tab == PanelTab::Files {
        return super::super::files::mouse(view, parts.body, at, kind);
    }
    if panel.tab == PanelTab::Processes {
        return super::super::processes::mouse(view, parts.body, at, kind);
    }
    if panel.tab == PanelTab::PullRequest {
        return super::super::pr::mouse(view, parts.body, at, kind);
    }
    if panel.tab != PanelTab::Diff {
        if kind == MouseKind::Down(MouseButton::Left) {
            panel.focused = true;
        }
        return Vec::new();
    }
    match kind {
        MouseKind::ScrollUp => {
            panel.scroll = panel.scroll.saturating_sub(WHEEL);
            // Drawing keeps the cursor in sight, so it rides up with the
            // view rather than holding it.
            let last = panel.scroll + page - 1;
            if panel.cursor > last {
                move_to(panel, last, page);
            }
        }
        MouseKind::ScrollDown => {
            panel.scroll = (panel.scroll + WHEEL).min(panel.rows.len().saturating_sub(page));
            // It rides down too: a new answer puts the view back around
            // the cursor, which would jump back to it.
            if panel.cursor < panel.scroll {
                move_to(panel, panel.scroll, page);
            }
        }
        MouseKind::Down(MouseButton::Left) => {
            panel.focused = true;
            if parts.header.contains(at) {
                let x = at.x - rect.x;
                let tool = tools
                    .iter()
                    .find(|(_, from, to)| (*from..*to).contains(&x))
                    .map(|(tool, ..)| *tool);
                let split = panel.mode == DiffMode::SideBySide;
                match tool {
                    Some(Tool::FoldAll(_)) => toggle_all_open(view, page),
                    Some(Tool::Layout(mode)) if (mode == DiffMode::SideBySide) != split => {
                        toggle_split(view);
                    }
                    Some(Tool::Layout(_)) => {}
                    None if (worktree.0..worktree.1).contains(&x) => {
                        super::super::scope::open_worktrees(view);
                    }
                    None if (button.0..button.1).contains(&x) => {
                        super::super::scope::open_menu(view)
                    }
                    None => {}
                }
                return Vec::new();
            }
            if let Some(tree) = parts.tree.filter(|t| t.contains(at))
                && let Some(reply) = &panel.reply
            {
                let rows = panel_draw::tree_rows(reply);
                let skip = panel_draw::tree_skip(&rows, panel.file, tree.height);
                if let Some(file) = rows
                    .get(skip + usize::from(at.y - tree.y))
                    .and_then(panel_draw::TreeRow::file)
                {
                    jump_to_file(panel, file);
                }
            }
            if parts.body.contains(at)
                && let Some(row) = panel_draw::body_row_at(panel, parts.body, at.y)
            {
                panel.anchor = None;
                move_to(panel, row, page);
                // A heading opens or closes its file.
                if let Some(PanelRow::File(file)) = panel.rows.get(row).copied() {
                    panel.toggle_fold(file);
                    keep_in_sight(panel, page);
                }
            }
        }
        // Dragging over the body selects lines from where it was pressed.
        MouseKind::Drag(MouseButton::Left) if parts.body.contains(at) => {
            if let Some(row) = panel_draw::body_row_at(panel, parts.body, at.y) {
                panel.anchor = panel.anchor.or(Some(panel.cursor));
                move_to(panel, row, page);
            }
        }
        _ => {}
    }
    Vec::new()
}
