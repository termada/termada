//! Host terminal events (crossterm) turned into protocol input.

use crossterm::event::{
    KeyCode as CtKey, KeyEvent, KeyEventKind, KeyModifiers, MouseButton as CtButton, MouseEvent,
    MouseEventKind,
};
use termada_proto::{KeyCode, KeyInput, KeyKind, Mods, MouseButton, MouseInput, MouseKind};

/// Modifier bits from crossterm.
pub fn mods(m: KeyModifiers) -> Mods {
    [
        (KeyModifiers::SHIFT, Mods::SHIFT),
        (KeyModifiers::CONTROL, Mods::CTRL),
        (KeyModifiers::ALT, Mods::ALT),
        (KeyModifiers::SUPER, Mods::SUPER),
    ]
    .into_iter()
    .filter(|(c, _)| m.contains(*c))
    .fold(Mods::NONE, |acc, (_, p)| acc | p)
}

/// A key press as protocol input; `None` for keys panes never receive
/// (lone modifiers, media keys).
pub fn key(event: KeyEvent) -> Option<KeyInput> {
    let code = match event.code {
        CtKey::Char(c) => KeyCode::Char(c),
        CtKey::Enter => KeyCode::Enter,
        CtKey::Tab => KeyCode::Tab,
        CtKey::BackTab => KeyCode::BackTab,
        CtKey::Backspace => KeyCode::Backspace,
        CtKey::Esc => KeyCode::Esc,
        CtKey::Up => KeyCode::Up,
        CtKey::Down => KeyCode::Down,
        CtKey::Left => KeyCode::Left,
        CtKey::Right => KeyCode::Right,
        CtKey::Home => KeyCode::Home,
        CtKey::End => KeyCode::End,
        CtKey::PageUp => KeyCode::PageUp,
        CtKey::PageDown => KeyCode::PageDown,
        CtKey::Insert => KeyCode::Insert,
        CtKey::Delete => KeyCode::Delete,
        CtKey::F(n) => KeyCode::F(n),
        _ => return None,
    };
    let kind = match event.kind {
        KeyEventKind::Press => KeyKind::Press,
        KeyEventKind::Repeat => KeyKind::Repeat,
        KeyEventKind::Release => KeyKind::Release,
    };
    Some(KeyInput {
        kind,
        ..KeyInput::new(code, mods(event.modifiers))
    })
}

/// A mouse event, at its cell in the window.
pub fn mouse(event: &MouseEvent) -> Option<MouseInput> {
    let button = |b: CtButton| match b {
        CtButton::Left => MouseButton::Left,
        CtButton::Right => MouseButton::Right,
        CtButton::Middle => MouseButton::Middle,
    };
    let kind = match event.kind {
        MouseEventKind::Down(b) => MouseKind::Down(button(b)),
        MouseEventKind::Up(b) => MouseKind::Up(button(b)),
        MouseEventKind::Drag(b) => MouseKind::Drag(button(b)),
        MouseEventKind::Moved => MouseKind::Moved,
        MouseEventKind::ScrollUp => MouseKind::ScrollUp,
        MouseEventKind::ScrollDown => MouseKind::ScrollDown,
        MouseEventKind::ScrollLeft | MouseEventKind::ScrollRight => return None,
    };
    Some(MouseInput {
        kind,
        col: event.column,
        row: event.row,
        mods: mods(event.modifiers),
    })
}
