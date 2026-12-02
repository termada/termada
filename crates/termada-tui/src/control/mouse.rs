//! The mouse: clicks on the client's own lines, right-click menus, drag to
//! move, and events for panes. Every outcome is an action through
//! [`dispatch`] or a state change on the view.

mod edges;
mod pane_clicks;
mod popups;
mod sidebar_clicks;

use ratatui::layout::{Position, Rect};
use termada_proto::{
    Command, Direction, InputEvent, KeyCode, KeyInput, Mods, MouseButton, MouseInput, MouseKind,
    PaneId, Query, SplitDirection,
};

use super::navigator::{
    close_navigator, fold_row, nav_rows, open_row, row_target, switch_to, switcher_scroll,
};
use super::{Effect, QueryFor, dispatch};
use crate::action::Action;
use crate::draw::bars::{self, PopupHit};
use crate::draw::navigator::{self as nav_draw, NavTarget};
use crate::draw::panes::BorderButton;
use crate::draw::phone;
use crate::draw::{self, menu as menu_draw};
use crate::layout::WidthClass;
use crate::menu::{self, DragSource, DropTarget, MenuTarget, PaneDrop};
use crate::navigator::NavRow;
use crate::select::{self, Selection};
use crate::view::{ClientView, Drag, Overlay, Prompt};
use edges::{border, divider, panel_edge, scrollbar, sidebar_edge};
use pane_clicks::{
    DOUBLE_CLICK_MS, double_press, drop_pane, drop_target, open_menu, pane, rename_at,
    selection_drag, start_drag,
};
use popups::{menu_click, popup_mouse, prompt_mouse};
use sidebar_clicks::{chrome, switcher_mouse};

/// Handles one mouse event at screen coordinates.
pub fn mouse(view: &mut ClientView, area: Rect, m: MouseInput) -> Vec<Effect> {
    let before = phone::shows(view);
    let effects = event(view, area, m);
    super::navigator::keep_switcher(view, before);
    effects
}

/// [`mouse`], before a menu from the phone switcher goes back to it.
fn event(view: &mut ClientView, area: Rect, m: MouseInput) -> Vec<Effect> {
    let at = Position::new(m.col, m.row);
    view.hovered_pane =
        draw::slot_at(view, draw::regions(view, area).panes, at).map(|(pane, _)| pane);
    let pressed = matches!(
        m.kind,
        MouseKind::Down(MouseButton::Left | MouseButton::Right)
    );
    if let Some(Overlay::Menu { .. }) = view.overlay {
        return if pressed {
            menu_click(view, area, at)
        } else {
            Vec::new()
        };
    }
    if view.width_class == WidthClass::Phone && view.overlay == Some(Overlay::Navigator) {
        return switcher_mouse(view, area, at, m.kind);
    }
    if view.overlay.is_none() && draw::custom::covers(view, area, at) {
        if m.kind != MouseKind::Down(MouseButton::Left) {
            return Vec::new();
        }
        return match draw::custom::hit(view, area, at) {
            Some(draw::custom::Hit::Stack { key, index }) => {
                view.layout_choice.stacks.insert(key, index);
                vec![Effect::SaveLayoutChoice]
            }
            Some(draw::custom::Hit::Action(name)) => crate::plugin_actions::named(view, &name)
                .map_or_else(
                    |_| Vec::new(),
                    |index| super::plugin_action(view, index, crate::plugin_actions::Source::View),
                ),
            None => Vec::new(),
        };
    }
    if let Some(Overlay::Bell { cursor }) = view.overlay {
        return super::bell::mouse(view, area, cursor, at, m.kind);
    }
    if let Some(Overlay::Card {
        pane,
        cursor,
        hover,
        more,
        settled_prs,
    }) = view.overlay.clone()
    {
        if m.kind == MouseKind::Moved {
            let next_hover = draw::card::hover_row(view, area, at);
            if next_hover != hover {
                view.overlay = Some(Overlay::Card {
                    pane,
                    cursor,
                    hover: next_hover,
                    more,
                    settled_prs,
                });
            }
            return Vec::new();
        }
        if m.kind != MouseKind::Down(MouseButton::Left) {
            return Vec::new();
        }
        return match draw::card::hit(view, area, at) {
            Some(Some((place, act))) => {
                view.overlay = Some(Overlay::Card {
                    pane,
                    cursor: place,
                    hover,
                    more,
                    settled_prs,
                });
                super::card::act_on(view, pane, act)
            }
            Some(None) => {
                view.overlay = Some(Overlay::Card {
                    pane,
                    cursor,
                    hover,
                    more,
                    settled_prs,
                });
                Vec::new()
            }
            // A click off the card, the button's included, closes it.
            None => {
                view.overlay = None;
                Vec::new()
            }
        };
    }
    if pressed
        && view.overlay.is_none()
        && view.prompt.is_none()
        && draw::card::on_button(view, area, at)
        && let Some(pane) = view.focused()
    {
        super::card::toggle(view, pane);
        return Vec::new();
    }
    if pressed
        && view.overlay.is_none()
        && view.prompt.is_none()
        && draw::bell::button(view, area).is_some_and(|b| b.contains(at))
    {
        return dispatch(view, area, Action::Bell);
    }
    if let Some(effects) = popup_mouse(view, area, at, m.kind) {
        return effects;
    }
    if view.prompt.is_some() {
        return prompt_mouse(view, area, at, m.kind);
    }
    if let Some(drag) = view.drag {
        match m.kind {
            MouseKind::Drag(MouseButton::Left) => {
                view.drag = Some(Drag {
                    over: Some(at),
                    ..drag
                });
                return Vec::new();
            }
            MouseKind::Up(MouseButton::Left) => {
                view.drag = None;
                if drag.over.is_none() {
                    if drag.opens {
                        menu::point_at(view, drag.source.target());
                        close_navigator(view);
                    }
                    return Vec::new();
                }
                return match (drag.source, drop_target(view, area, at)) {
                    (DragSource::Session(pane), Some(DropTarget::Pane { pane: onto, side })) => {
                        drop_pane(view, pane, onto, side)
                    }
                    (source, Some(onto)) => match menu::drop_action(view, source, onto) {
                        Some(action) => {
                            menu::point_at(view, source.target());
                            dispatch(view, area, action)
                        }
                        None => Vec::new(),
                    },
                    (_, None) => Vec::new(),
                };
            }
            _ => {}
        }
    }
    if let Some(effects) = sidebar_edge(view, area, at, m.kind) {
        return effects;
    }
    if let Some(effects) = panel_edge(view, area, at, m.kind) {
        return effects;
    }
    if let Some(effects) = scrollbar(view, area, at, m.kind) {
        return effects;
    }
    if let Some(effects) = divider(view, area, at, m.kind) {
        return effects;
    }
    if let Some(effects) = selection_drag(view, area, m) {
        return effects;
    }
    if let Some(effects) = super::jumps::mouse(view, area, at, m.kind) {
        return effects;
    }
    // The wheel over a message strip scrolls the pane beside it.
    let m = match super::jumps::beside_strip(view, area, at, m.kind) {
        Some(col) => MouseInput { col, ..m },
        None => m,
    };
    // So does the wheel over a pane's scrollbar.
    let wheel = matches!(m.kind, MouseKind::ScrollUp | MouseKind::ScrollDown);
    let on_bar = |m: &MouseInput| {
        draw::scrollbars(view, draw::regions(view, area).panes)
            .into_iter()
            .any(|(_, track)| track.contains(Position::new(m.col, m.row)))
    };
    let m = if wheel && on_bar(&m) {
        MouseInput {
            col: m.col - 1,
            ..m
        }
    } else {
        m
    };
    let at = Position::new(m.col, m.row);
    match chrome(view, area, at, m.kind) {
        Some(effects) => effects,
        None => border(view, area, at, m.kind).unwrap_or_else(|| pane(view, area, m, at)),
    }
}
