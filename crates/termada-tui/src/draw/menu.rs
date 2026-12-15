//! Right-click menus: one box per open level, submenus beside their item.

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use unicode_width::UnicodeWidthStr;

use super::{fill, popup, put};
use crate::layout;
use crate::menu::{self, MenuItem, MenuTarget};
use crate::view::ClientView;

/// One open menu level on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuBox {
    /// Where it is drawn, its box included; one row per item inside.
    pub rect: Rect,
    /// Its depth, from 0.
    pub level: usize,
    /// Its items.
    pub items: Vec<MenuItem>,
    /// The first item shown, so the highlighted one stays in view.
    pub top: usize,
}

impl MenuBox {
    /// Where item `i` is drawn, inside the box; `None` when it is
    /// scrolled out of view.
    pub fn row(&self, i: usize) -> Option<Rect> {
        let y = u16::try_from(i.checked_sub(self.top)?).ok()?;
        (y < self.rect.height.saturating_sub(2)).then(|| Rect {
            x: self.rect.x + 1,
            y: self.rect.y + 1 + y,
            width: self.rect.width.saturating_sub(2),
            height: 1,
        })
    }

    /// The item under `at`, if any.
    pub fn item_at(&self, at: Position) -> Option<usize> {
        (0..self.items.len()).find(|i| self.row(*i).is_some_and(|r| r.contains(at)))
    }
}

/// The boxes of an open menu: the first at `at`, each submenu beside the
/// item that opened it, all kept inside its bounds (`screen`, or the review
/// panel for PR header dropdowns so they never spill over the agent pane).
pub fn boxes(
    view: &ClientView,
    screen: Rect,
    target: MenuTarget,
    at: Position,
    cursor: &[usize],
) -> Vec<MenuBox> {
    let bounds = match target {
        MenuTarget::PrMergeMethods(_) | MenuTarget::PrActions(_) => {
            super::regions(view, screen).panel.unwrap_or(screen)
        }
        _ => screen,
    };
    let mut out = Vec::new();
    let mut items = menu::items(view, target);
    let mut origin = at;
    for level in 0..cursor.len().max(1) {
        if items.is_empty() {
            break;
        }
        let widest = items
            .iter()
            .map(|i| i.label.width() + i.key_hint.as_ref().map_or(0, |h| h.width() + 3))
            .max()
            .unwrap_or(0);
        // A space each side, and the box; at least 14 wide.
        let width = layout::cells(widest + 4).max(14).min(bounds.width);
        let height = layout::cells(items.len() + 2).min(bounds.height);
        let rect = Rect {
            x: origin
                .x
                .max(bounds.x)
                .min(bounds.right().saturating_sub(width)),
            y: origin
                .y
                .max(bounds.y)
                .min(bounds.bottom().saturating_sub(height)),
            width,
            height,
        };
        let selected = cursor.get(level).copied();
        let shown = usize::from(height.saturating_sub(2));
        let top = selected.map_or(0, |s| s.saturating_sub(shown.saturating_sub(1)));
        out.push(MenuBox {
            rect,
            level,
            items: items.clone(),
            top,
        });
        let Some(selected) = selected else {
            break;
        };
        if level + 1 >= cursor.len() {
            break;
        }
        let Some(next) = items.get(selected).map(|i| i.submenu.clone()) else {
            break;
        };
        // The submenu's first item level with the item that opened it.
        let row = u16::try_from(selected - top).unwrap_or(0);
        origin = Position::new(rect.right(), rect.y + row);
        items = next;
    }
    out
}

/// Draws an open menu.
pub fn draw(
    buf: &mut Buffer,
    screen: Rect,
    view: &ClientView,
    target: MenuTarget,
    at: Position,
    cursor: &[usize],
) {
    let s = popup::styles(&view.palette);
    for menu_box in boxes(view, screen, target, at, cursor) {
        if popup::frame(buf, menu_box.rect, &view.palette).is_none() {
            continue;
        }
        let selected = cursor.get(menu_box.level).copied();
        for (i, item) in menu_box.items.iter().enumerate().skip(menu_box.top) {
            let Some(line) = menu_box.row(i) else { break };
            if item.is_separator() {
                fill(buf, line, "─", s.dim);
                continue;
            }
            let (style, hint_style) = if selected == Some(i) {
                fill(buf, line, " ", s.selected);
                (s.selected, s.selected)
            } else if item.danger {
                (s.error, s.dim)
            } else {
                (s.base, s.dim)
            };
            put(buf, line, 1, &item.label, style);
            if let Some(hint) = &item.key_hint {
                let x = line.width.saturating_sub(layout::cols(hint) + 1);
                put(buf, line, x, hint, hint_style);
            }
        }
    }
}
