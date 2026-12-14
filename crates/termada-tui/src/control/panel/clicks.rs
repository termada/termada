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
            if let Some(tree) = parts.tree.filter(|t| t.contains(at))
                && let Some(reply) = &panel.reply
            {
                let show_filter = panel.filtering || !panel.filter.is_empty();
                let (_, list) = panel_draw::tree_list_rect(tree, show_filter);
                let rows = panel_draw::tree_rows_filtered(reply, &panel.folded_dirs, &panel.filter);
                let max = rows.len().saturating_sub(usize::from(list.height));
                panel.tree_scroll = panel.tree_scroll.min(max).saturating_sub(WHEEL);
                return Vec::new();
            }
            panel.scroll = panel.scroll.saturating_sub(WHEEL);
            // Drawing keeps the cursor in sight, so it rides up with the
            // view rather than holding it.
            let last = panel.scroll + page - 1;
            if panel.cursor > last {
                move_to(panel, last, page);
            }
        }
        MouseKind::ScrollDown => {
            if let Some(tree) = parts.tree.filter(|t| t.contains(at))
                && let Some(reply) = &panel.reply
            {
                let show_filter = panel.filtering || !panel.filter.is_empty();
                let (_, list) = panel_draw::tree_list_rect(tree, show_filter);
                let rows = panel_draw::tree_rows_filtered(reply, &panel.folded_dirs, &panel.filter);
                let max = rows.len().saturating_sub(usize::from(list.height));
                panel.tree_scroll = (panel.tree_scroll + WHEEL).min(max);
                return Vec::new();
            }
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
                && let Some(reply) = panel.reply.clone()
            {
                let show_filter = panel.filtering || !panel.filter.is_empty();
                let (filter_bar, list) = panel_draw::tree_list_rect(tree, show_filter);
                if let Some(bar) = filter_bar.filter(|b| b.contains(at)) {
                    if !panel.filtering && at.x >= bar.right().saturating_sub(3) {
                        panel.set_filter(String::new());
                    } else {
                        panel.filtering = true;
                    }
                    return Vec::new();
                }
                if list.contains(at) {
                    let rows =
                        panel_draw::tree_rows_filtered(&reply, &panel.folded_dirs, &panel.filter);
                    let skip =
                        panel_draw::clamped_tree_skip(rows.len(), panel.tree_scroll, list.height);
                    match rows.get(skip + usize::from(at.y - list.y)) {
                        Some(panel_draw::TreeRow::File(file)) => {
                            panel.unfold(*file);
                            jump_to_file(panel, *file);
                        }
                        Some(panel_draw::TreeRow::Folder(dir, _)) => {
                            panel.toggle_dir_fold(dir.clone());
                        }
                        _ => {}
                    }
                }
                return Vec::new();
            }
            if parts.body.contains(at) {
                if let Some(hit) = panel_draw::sticky_hit(panel, parts.body, at) {
                    panel.anchor = None;
                    match hit {
                        panel_draw::StickyHit::Fold(file) => {
                            panel.toggle_fold_stable(file, true, 0);
                        }
                        panel_draw::StickyHit::Viewed(file) => {
                            if panel.toggle_viewed(file) {
                                let next = (panel.cursor + 1..panel.rows.len())
                                    .find(|i| heading(panel, *i));
                                if let Some(row) = next {
                                    panel.cursor = row;
                                    panel.scroll = row;
                                    panel.file = panel.rows[row].file();
                                } else {
                                    panel.scroll = panel.cursor;
                                }
                            } else {
                                panel.scroll = panel.cursor;
                            }
                        }
                        panel_draw::StickyHit::PrevFile(file) => {
                            if let Some(prev) = file.checked_sub(1) {
                                panel.unfold(prev);
                                jump_to_file(panel, prev);
                            }
                        }
                        panel_draw::StickyHit::NextFile(file) => {
                            let len = panel.reply.as_ref().map_or(0, |r| r.view.files.len());
                            if file + 1 < len {
                                panel.unfold(file + 1);
                                jump_to_file(panel, file + 1);
                            }
                        }
                    }
                    return Vec::new();
                }
                if let Some(row) = panel_draw::body_row_at(panel, parts.body, at.y) {
                    panel.anchor = None;
                    let screen_offset = usize::from(at.y.saturating_sub(parts.body.y));
                    if let Some(PanelRow::File(file)) = panel.rows.get(row).copied() {
                        panel.toggle_fold_stable(file, false, screen_offset);
                    } else {
                        move_to(panel, row, page);
                    }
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
