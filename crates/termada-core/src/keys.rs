//! Key and mouse encoding for a pane's live terminal modes.
//!
//! Adapted from Herdr's `src/pane/input.rs` and `src/pane/terminal.rs`
//! (Copyright Herdr contributors, Apache-2.0; see NOTICE). Keys arrive as
//! structured events and are encoded here, next to the terminal state, so an
//! app that switches keyboard protocol between two frames still gets the right
//! bytes.

use ghostty_vt::{
    KeyEncoder, KeyEvent, MOD_ALT, MOD_CTRL, MOD_SHIFT, MOD_SUPER, MouseEncoder, MouseEvent,
    Terminal, ffi,
};
use termada_proto::{KeyCode, KeyInput, KeyKind, Mods, MouseButton, MouseInput, MouseKind};

/// Encodes `key` for `terminal`'s current modes. Empty when the key has no
/// meaning for this pane.
pub fn encode_key(encoder: &mut KeyEncoder, terminal: &Terminal, key: &KeyInput) -> Vec<u8> {
    encoder.set_from_terminal(terminal);
    // Alt is already decoded by the client, so macOS Option keeps its Alt meaning.
    encoder.set_macos_option_as_alt(true);
    let legacy = negotiated_nothing(terminal);
    // Before the shell table: Super+Enter must not become a plain Enter.
    if legacy && key.mods.contains(Mods::SUPER) {
        return Vec::new();
    }
    let key = if legacy {
        legacy_shell_key(key)
    } else {
        key.clone()
    };
    let Some(event) = to_ghostty(&key, legacy) else {
        return Vec::new();
    };
    encoder.encode(&event).unwrap_or_else(|e| {
        tracing::warn!(error = %e, code = ?key.code, "key encoding failed");
        Vec::new()
    })
}

/// True when the pane's app asked for no enhanced keyboard protocol.
fn negotiated_nothing(terminal: &Terminal) -> bool {
    terminal.kitty_keyboard_flags().is_ok_and(|f| f == 0)
        && terminal.modify_other_keys_enabled().is_ok_and(|on| !on)
}

/// Chords that a shell without a keyboard protocol cannot read become the
/// classic key; Alt is kept so libghostty adds its ESC prefix.
fn legacy_shell_key(key: &KeyInput) -> KeyInput {
    let alt = if key.mods.contains(Mods::ALT) {
        Mods::ALT
    } else {
        Mods::NONE
    };
    let chord = key.mods.without(Mods::ALT);
    let classic = match (key.code, chord) {
        (KeyCode::Enter, chord) if !chord.is_empty() => KeyCode::Enter,
        (KeyCode::Char('m'), Mods::CTRL) => KeyCode::Enter,
        (KeyCode::Char('i'), Mods::CTRL) | (KeyCode::Tab, Mods::CTRL) => KeyCode::Tab,
        (KeyCode::Char('['), Mods::CTRL) => KeyCode::Esc,
        // Ctrl+Shift+letter is the plain control byte in every terminal.
        (KeyCode::Char(c), chord)
            if chord.without(Mods::SHIFT) == Mods::CTRL
                && c.is_ascii_alphabetic()
                && (chord.contains(Mods::SHIFT) || c.is_ascii_uppercase()) =>
        {
            return legacy_shell_key(&KeyInput {
                kind: key.kind,
                ..KeyInput::new(KeyCode::Char(c.to_ascii_lowercase()), Mods::CTRL | alt)
            });
        }
        _ => return key.clone(),
    };
    KeyInput {
        kind: key.kind,
        ..KeyInput::new(classic, alt)
    }
}

/// Builds the key event the Ghostty app would build from an OS key event.
pub fn to_ghostty(key: &KeyInput, legacy: bool) -> Option<KeyEvent> {
    let mut event = KeyEvent::new().ok()?;
    event.set_action(match key.kind {
        KeyKind::Press => ffi::GhosttyKeyAction_GHOSTTY_KEY_ACTION_PRESS,
        KeyKind::Release => ffi::GhosttyKeyAction_GHOSTTY_KEY_ACTION_RELEASE,
        KeyKind::Repeat => ffi::GhosttyKeyAction_GHOSTTY_KEY_ACTION_REPEAT,
    });
    let mut mods = ghostty_mods(key.mods);
    match key.code {
        KeyCode::Char(c) => {
            // An uppercase letter's key is its lowercase letter on every layout.
            let base = unshifted_letter(c);
            if base != c {
                mods |= MOD_SHIFT;
            }
            event.set_key(key_from_char(base).unwrap_or(ffi::GhosttyKey_GHOSTTY_KEY_UNIDENTIFIED));
            event.set_unshifted_codepoint(base as u32);
            let shifted = mods & MOD_SHIFT != 0;
            if let Some(text) = key_text(key, base, shifted) {
                let reported_shifted_text = key.text.is_some() && text != " ";
                let given_shifted_char =
                    key.shifted.is_none() && !base.is_alphabetic() && text != " ";
                if shifted
                    && (!text.starts_with(base) || reported_shifted_text || given_shifted_char)
                {
                    event.set_consumed_mods(MOD_SHIFT);
                }
                // Legacy Alt prefixes the produced text, not the unshifted key.
                if legacy
                    && key.mods.contains(Mods::ALT)
                    && !key.mods.contains(Mods::CTRL)
                    && let Some(produced) = single_char(&text).filter(|c| !c.is_ascii())
                {
                    event.set_unshifted_codepoint(produced as u32);
                }
                event.set_utf8(&text);
            }
        }
        KeyCode::BackTab => {
            mods |= MOD_SHIFT;
            event.set_key(ffi::GhosttyKey_GHOSTTY_KEY_TAB);
        }
        code => event.set_key(key_from_code(code)?),
    }
    event.set_mods(mods);
    Some(event)
}

/// Encodes a mouse event in the pane's mouse mode, by cell.
pub fn encode_mouse(terminal: &Terminal, input: &MouseInput) -> Vec<u8> {
    let Some(event) = mouse_event(input) else {
        return Vec::new();
    };
    let Ok(mut encoder) = MouseEncoder::new() else {
        return Vec::new();
    };
    encoder.set_from_terminal(terminal);
    let (Ok(cols), Ok(rows)) = (terminal.cols(), terminal.rows()) else {
        return Vec::new();
    };
    encoder.set_size(u32::from(cols), u32::from(rows), 1, 1);
    encoder.encode(&event).unwrap_or_default()
}

fn mouse_event(input: &MouseInput) -> Option<MouseEvent> {
    let mut event = MouseEvent::new().ok()?;
    let button = |b: MouseButton| match b {
        MouseButton::Left => ghostty_vt::MOUSE_BUTTON_LEFT,
        MouseButton::Middle => ghostty_vt::MOUSE_BUTTON_MIDDLE,
        MouseButton::Right => ghostty_vt::MOUSE_BUTTON_RIGHT,
    };
    let (action, pressed) = match input.kind {
        MouseKind::Down(b) => (ghostty_vt::MOUSE_ACTION_PRESS, Some(button(b))),
        MouseKind::Up(b) => (ghostty_vt::MOUSE_ACTION_RELEASE, Some(button(b))),
        MouseKind::Drag(b) => (ghostty_vt::MOUSE_ACTION_MOTION, Some(button(b))),
        MouseKind::Moved => (ghostty_vt::MOUSE_ACTION_MOTION, None),
        MouseKind::ScrollUp => (
            ghostty_vt::MOUSE_ACTION_PRESS,
            Some(ghostty_vt::MOUSE_BUTTON_WHEEL_UP),
        ),
        MouseKind::ScrollDown => (
            ghostty_vt::MOUSE_ACTION_PRESS,
            Some(ghostty_vt::MOUSE_BUTTON_WHEEL_DOWN),
        ),
    };
    event.set_action(action);
    match pressed {
        Some(b) => event.set_button(b),
        None => event.clear_button(),
    }
    event.set_mods(ghostty_mods(input.mods));
    event.set_position(f32::from(input.col), f32::from(input.row));
    Some(event)
}

fn ghostty_mods(mods: Mods) -> u16 {
    [
        (Mods::SHIFT, MOD_SHIFT),
        (Mods::CTRL, MOD_CTRL),
        (Mods::ALT, MOD_ALT),
        (Mods::SUPER, MOD_SUPER),
    ]
    .into_iter()
    .filter(|(m, _)| mods.contains(*m))
    .fold(0, |acc, (_, g)| acc | g)
}

fn single_char(text: &str) -> Option<char> {
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(only), None) => Some(only),
        _ => None,
    }
}

/// Text the key produced on the user's layout, before Ctrl/Alt changes.
fn key_text(key: &KeyInput, base: char, shifted: bool) -> Option<String> {
    if let Some(text) = key
        .text
        .as_ref()
        .filter(|t| !t.is_empty() && !t.chars().any(char::is_control))
    {
        return Some(text.clone());
    }
    let produced = match key.shifted {
        Some(c) if shifted => c,
        _ if shifted => shifted_letter(base),
        _ => base,
    };
    (!produced.is_control()).then(|| produced.to_string())
}

fn shifted_letter(c: char) -> char {
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(u), None) if c.is_lowercase() => u,
        _ => c,
    }
}

fn unshifted_letter(c: char) -> char {
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(l), None) if c.is_uppercase() => l,
        _ => c,
    }
}

fn key_from_code(code: KeyCode) -> Option<ffi::GhosttyKey> {
    Some(match code {
        KeyCode::Backspace => ffi::GhosttyKey_GHOSTTY_KEY_BACKSPACE,
        KeyCode::Enter => ffi::GhosttyKey_GHOSTTY_KEY_ENTER,
        KeyCode::Left => ffi::GhosttyKey_GHOSTTY_KEY_ARROW_LEFT,
        KeyCode::Right => ffi::GhosttyKey_GHOSTTY_KEY_ARROW_RIGHT,
        KeyCode::Up => ffi::GhosttyKey_GHOSTTY_KEY_ARROW_UP,
        KeyCode::Down => ffi::GhosttyKey_GHOSTTY_KEY_ARROW_DOWN,
        KeyCode::Home => ffi::GhosttyKey_GHOSTTY_KEY_HOME,
        KeyCode::End => ffi::GhosttyKey_GHOSTTY_KEY_END,
        KeyCode::PageUp => ffi::GhosttyKey_GHOSTTY_KEY_PAGE_UP,
        KeyCode::PageDown => ffi::GhosttyKey_GHOSTTY_KEY_PAGE_DOWN,
        KeyCode::Tab | KeyCode::BackTab => ffi::GhosttyKey_GHOSTTY_KEY_TAB,
        KeyCode::Delete => ffi::GhosttyKey_GHOSTTY_KEY_DELETE,
        KeyCode::Insert => ffi::GhosttyKey_GHOSTTY_KEY_INSERT,
        KeyCode::Esc => ffi::GhosttyKey_GHOSTTY_KEY_ESCAPE,
        KeyCode::F(n) => match n {
            1 => ffi::GhosttyKey_GHOSTTY_KEY_F1,
            2 => ffi::GhosttyKey_GHOSTTY_KEY_F2,
            3 => ffi::GhosttyKey_GHOSTTY_KEY_F3,
            4 => ffi::GhosttyKey_GHOSTTY_KEY_F4,
            5 => ffi::GhosttyKey_GHOSTTY_KEY_F5,
            6 => ffi::GhosttyKey_GHOSTTY_KEY_F6,
            7 => ffi::GhosttyKey_GHOSTTY_KEY_F7,
            8 => ffi::GhosttyKey_GHOSTTY_KEY_F8,
            9 => ffi::GhosttyKey_GHOSTTY_KEY_F9,
            10 => ffi::GhosttyKey_GHOSTTY_KEY_F10,
            11 => ffi::GhosttyKey_GHOSTTY_KEY_F11,
            12 => ffi::GhosttyKey_GHOSTTY_KEY_F12,
            _ => return None,
        },
        KeyCode::Char(_) => return None,
    })
}

fn key_from_char(base: char) -> Option<ffi::GhosttyKey> {
    Some(match base {
        'a' => ffi::GhosttyKey_GHOSTTY_KEY_A,
        'b' => ffi::GhosttyKey_GHOSTTY_KEY_B,
        'c' => ffi::GhosttyKey_GHOSTTY_KEY_C,
        'd' => ffi::GhosttyKey_GHOSTTY_KEY_D,
        'e' => ffi::GhosttyKey_GHOSTTY_KEY_E,
        'f' => ffi::GhosttyKey_GHOSTTY_KEY_F,
        'g' => ffi::GhosttyKey_GHOSTTY_KEY_G,
        'h' => ffi::GhosttyKey_GHOSTTY_KEY_H,
        'i' => ffi::GhosttyKey_GHOSTTY_KEY_I,
        'j' => ffi::GhosttyKey_GHOSTTY_KEY_J,
        'k' => ffi::GhosttyKey_GHOSTTY_KEY_K,
        'l' => ffi::GhosttyKey_GHOSTTY_KEY_L,
        'm' => ffi::GhosttyKey_GHOSTTY_KEY_M,
        'n' => ffi::GhosttyKey_GHOSTTY_KEY_N,
        'o' => ffi::GhosttyKey_GHOSTTY_KEY_O,
        'p' => ffi::GhosttyKey_GHOSTTY_KEY_P,
        'q' => ffi::GhosttyKey_GHOSTTY_KEY_Q,
        'r' => ffi::GhosttyKey_GHOSTTY_KEY_R,
        's' => ffi::GhosttyKey_GHOSTTY_KEY_S,
        't' => ffi::GhosttyKey_GHOSTTY_KEY_T,
        'u' => ffi::GhosttyKey_GHOSTTY_KEY_U,
        'v' => ffi::GhosttyKey_GHOSTTY_KEY_V,
        'w' => ffi::GhosttyKey_GHOSTTY_KEY_W,
        'x' => ffi::GhosttyKey_GHOSTTY_KEY_X,
        'y' => ffi::GhosttyKey_GHOSTTY_KEY_Y,
        'z' => ffi::GhosttyKey_GHOSTTY_KEY_Z,
        '0' => ffi::GhosttyKey_GHOSTTY_KEY_DIGIT_0,
        '1' => ffi::GhosttyKey_GHOSTTY_KEY_DIGIT_1,
        '2' => ffi::GhosttyKey_GHOSTTY_KEY_DIGIT_2,
        '3' => ffi::GhosttyKey_GHOSTTY_KEY_DIGIT_3,
        '4' => ffi::GhosttyKey_GHOSTTY_KEY_DIGIT_4,
        '5' => ffi::GhosttyKey_GHOSTTY_KEY_DIGIT_5,
        '6' => ffi::GhosttyKey_GHOSTTY_KEY_DIGIT_6,
        '7' => ffi::GhosttyKey_GHOSTTY_KEY_DIGIT_7,
        '8' => ffi::GhosttyKey_GHOSTTY_KEY_DIGIT_8,
        '9' => ffi::GhosttyKey_GHOSTTY_KEY_DIGIT_9,
        '`' => ffi::GhosttyKey_GHOSTTY_KEY_BACKQUOTE,
        '\\' => ffi::GhosttyKey_GHOSTTY_KEY_BACKSLASH,
        '[' => ffi::GhosttyKey_GHOSTTY_KEY_BRACKET_LEFT,
        ']' => ffi::GhosttyKey_GHOSTTY_KEY_BRACKET_RIGHT,
        ',' => ffi::GhosttyKey_GHOSTTY_KEY_COMMA,
        '=' => ffi::GhosttyKey_GHOSTTY_KEY_EQUAL,
        '-' => ffi::GhosttyKey_GHOSTTY_KEY_MINUS,
        '.' => ffi::GhosttyKey_GHOSTTY_KEY_PERIOD,
        '\'' => ffi::GhosttyKey_GHOSTTY_KEY_QUOTE,
        ';' => ffi::GhosttyKey_GHOSTTY_KEY_SEMICOLON,
        '/' => ffi::GhosttyKey_GHOSTTY_KEY_SLASH,
        ' ' => ffi::GhosttyKey_GHOSTTY_KEY_SPACE,
        _ => return None,
    })
}
