//! Clicks in popups, settings, prompts and menus.

use super::*;

/// A mouse event while a popup is open: a click on a row does what Enter
/// on it does, a click off it closes it as Esc would, the wheel moves
/// through a list, and nothing reaches what is under it. `None` when no
/// popup is open.
pub(super) fn popup_mouse(
    view: &mut ClientView,
    area: Rect,
    at: Position,
    kind: MouseKind,
) -> Option<Vec<Effect>> {
    let overlay = view
        .overlay
        .clone()
        .filter(|o| !matches!(o, Overlay::Navigator | Overlay::Menu { .. }))?;
    if let Overlay::NewChat(nc) = &overlay
        && let Some(effects) = super::super::new_chat::mouse(view, area, (**nc).clone(), at, kind)
    {
        return Some(effects);
    }
    if let Overlay::Settings(page) = &overlay {
        return Some(settings_mouse(view, area, (**page).clone(), at, kind));
    }
    let list = matches!(
        overlay,
        Overlay::Picker(_)
            | Overlay::TabPicker(_)
            | Overlay::SplitChooser { .. }
            | Overlay::Palette { .. }
            | Overlay::Briefing { .. }
            | Overlay::Found(_)
            | Overlay::ScopeMenu { .. }
            | Overlay::NewChat(_)
            | Overlay::Plugins(_)
    );
    let key = |code| KeyInput::press(code);
    let hit = draw::popup_hit(view, area, &overlay, at);
    match kind {
        MouseKind::ScrollUp if list => Some(super::super::key(view, area, key(KeyCode::Up))),
        MouseKind::ScrollDown if list => Some(super::super::key(view, area, key(KeyCode::Down))),
        MouseKind::Down(MouseButton::Left) => match hit {
            Some(PopupHit::Row(i)) => {
                view.overlay = Some(with_cursor(overlay, i));
                Some(super::super::key(view, area, key(KeyCode::Enter)))
            }
            Some(PopupHit::Outside) => Some(super::super::key(view, area, key(KeyCode::Esc))),
            Some(PopupHit::Inside) | None => Some(Vec::new()),
        },
        _ => Some(Vec::new()),
    }
}

/// A mouse event on the Settings page: the wheel moves, a click picks an
/// area or acts on a row, a click off the page closes it.
pub(super) fn settings_mouse(
    view: &mut ClientView,
    area: Rect,
    page: crate::view::SettingsPage,
    at: Position,
    kind: MouseKind,
) -> Vec<Effect> {
    let key = |code| KeyInput::press(code);
    match kind {
        MouseKind::ScrollUp => super::super::key(view, area, key(KeyCode::Up)),
        MouseKind::ScrollDown => super::super::key(view, area, key(KeyCode::Down)),
        MouseKind::Down(MouseButton::Left) => {
            let layout = draw::settings::layout(view, area, &page);
            match layout.hit(&page, at) {
                Some(hit) => super::super::settings::click(view, page, hit),
                None if !layout.outer.contains(at) => {
                    view.overlay = None;
                    Vec::new()
                }
                None => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}

/// A mouse event while a prompt is open: `ok` or `yes` answers as Enter
/// or `y` would, `cancel`, `no`, or a click off the box as Esc would.
pub(super) fn prompt_mouse(
    view: &mut ClientView,
    area: Rect,
    at: Position,
    kind: MouseKind,
) -> Vec<Effect> {
    // A press off a name being renamed in place leaves it as it was.
    if let Some(field) = draw::prompt::field(view, area) {
        let pressed = matches!(
            kind,
            MouseKind::Down(MouseButton::Left | MouseButton::Right)
        );
        if pressed && !field.contains(at) {
            return super::super::key(view, area, KeyInput::press(KeyCode::Esc));
        }
        return Vec::new();
    }
    let Some(b) = draw::prompt::layout(view, area) else {
        return Vec::new();
    };
    if kind != MouseKind::Down(MouseButton::Left) {
        return Vec::new();
    }
    if let Some((idx, _)) = b.choices.iter().find(|(_, rect)| rect.contains(at)) {
        match view.prompt.as_mut() {
            Some(crate::view::Prompt::Script { cursor, .. }) => {
                *cursor = *idx;
                return super::super::key(view, area, KeyInput::press(KeyCode::Enter));
            }
            Some(crate::view::Prompt::PrMerge {
                cursor,
                methods,
                auto,
                auto_allowed,
                ..
            }) => {
                if *auto_allowed && *idx == methods.len() {
                    *auto = !*auto;
                    return Vec::new();
                }
                // First tap selects the merge method; clicking the already-selected
                // row or the action button confirms it.
                if *cursor == *idx {
                    return super::super::key(view, area, KeyInput::press(KeyCode::Enter));
                }
                *cursor = *idx;
                return Vec::new();
            }
            _ => return Vec::new(),
        }
    }
    let (yes, no) = match &view.prompt {
        Some(crate::view::Prompt::Confirm { .. }) => (KeyCode::Char('y'), KeyCode::Esc),
        Some(crate::view::Prompt::PrMerge { .. }) => (KeyCode::Enter, KeyCode::Esc),
        Some(crate::view::Prompt::Script {
            kind: termada_proto::UiPromptKind::Confirm,
            ..
        }) => (KeyCode::Char('y'), KeyCode::Char('n')),
        _ => (KeyCode::Enter, KeyCode::Esc),
    };
    let code = if b.yes.contains(at) {
        yes
    } else if b.no.contains(at) {
        no
    } else if !b.outer.contains(at) {
        KeyCode::Esc
    } else {
        return Vec::new();
    };
    super::super::key(view, area, KeyInput::press(code))
}

/// `overlay` with its highlighted row moved to `i`.
pub(super) fn with_cursor(overlay: Overlay, i: usize) -> Overlay {
    match overlay {
        Overlay::Picker(_) => Overlay::Picker(i),
        Overlay::TabPicker(_) => Overlay::TabPicker(i),
        Overlay::SplitChooser {
            direction, agents, ..
        } => Overlay::SplitChooser {
            direction,
            agents,
            cursor: i,
        },
        Overlay::Palette { query, .. } => Overlay::Palette { query, cursor: i },
        Overlay::ScopeMenu { page, .. } => Overlay::ScopeMenu { page, cursor: i },
        Overlay::Briefing {
            briefing, asked_ms, ..
        } => Overlay::Briefing {
            briefing,
            cursor: i,
            asked_ms,
        },
        Overlay::Found(mut found) => {
            found.cursor = i;
            Overlay::Found(found)
        }
        Overlay::NewChat(mut nc) => {
            nc.cursor = i;
            Overlay::NewChat(nc)
        }
        Overlay::Plugins(mut page) => {
            page.cursor = i;
            Overlay::Plugins(page)
        }
        other => other,
    }
}

/// A press while a menu is open: choose or open the item under it, or
/// close the menu.
pub(super) fn menu_click(view: &mut ClientView, area: Rect, at: Position) -> Vec<Effect> {
    let Some(Overlay::Menu {
        target,
        at: origin,
        cursor,
    }) = view.overlay.clone()
    else {
        return Vec::new();
    };
    let hit = menu_draw::boxes(view, area, target, origin, &cursor)
        .into_iter()
        .find(|b| b.rect.contains(at))
        .map(|b| {
            let row = b.item_at(at);
            (
                b.level,
                row.unwrap_or(0),
                row.and_then(|r| b.items.get(r).cloned()),
            )
        });
    let Some((level, row, Some(item))) = hit else {
        view.overlay = None;
        return Vec::new();
    };
    let mut path: Vec<usize> = cursor.iter().take(level).copied().collect();
    path.push(row);
    if !item.submenu.is_empty() {
        path.push(0);
        view.overlay = Some(Overlay::Menu {
            target,
            at: origin,
            cursor: path,
        });
        return Vec::new();
    }
    match item.action {
        Some(action) => super::super::choose(view, area, target, action),
        None => Vec::new(),
    }
}
