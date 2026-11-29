//! Parses and prints key chords.

use super::*;

/// A key with its modifiers, Shift folded into letters and Tab, so
/// `shift+n`, `N`, and `prefix+shift+n` all match. Shift on another
/// character counts only beside ctrl, alt, or cmd, so `shift+cmd+[` is
/// not `cmd+[`; typed alone, the character itself shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Chord {
    pub(super) code: KeyCode,
    pub(super) mods: Mods,
}

impl Chord {
    pub(super) fn of(key: &KeyInput) -> Self {
        let shift = key.mods.contains(Mods::SHIFT);
        let held = !key.mods.without(Mods::SHIFT).is_empty();
        let code = match key.code {
            KeyCode::Char(c) if shift => KeyCode::Char(c.to_ascii_uppercase()),
            KeyCode::Tab if shift => KeyCode::BackTab,
            other => other,
        };
        let mods = match code {
            KeyCode::Char(c) if held && !c.is_ascii_alphabetic() => key.mods,
            KeyCode::Char(_) | KeyCode::BackTab => key.mods.without(Mods::SHIFT),
            _ => key.mods,
        };
        Self { code, mods }
    }

    /// This key as a prefix. Terminals without key reporting send ctrl+\,
    /// ctrl+], ctrl+^ and ctrl+/ as control bytes that read as ctrl+4 to
    /// ctrl+7, and with key reporting the shifted ones arrive by their
    /// unshifted key.
    pub(super) fn as_prefix(self) -> Self {
        let KeyCode::Char(c) = self.code else {
            return self;
        };
        if self.mods.without(Mods::SHIFT) != Mods::CTRL {
            return self;
        }
        let code = match (c, self.mods.contains(Mods::SHIFT)) {
            ('4' | '\\', false) => '\\',
            ('5' | ']', false) => ']',
            ('6' | '^', _) => '^',
            ('7' | '/', false) | ('_', _) | ('-', true) => '/',
            _ => return self,
        };
        Self {
            code: KeyCode::Char(code),
            mods: Mods::CTRL,
        }
    }

    /// Whether this chord can be bound globally without the prefix: any key
    /// with ctrl, alt, or cmd, or a function key. Bare letters, digits,
    /// punctuation, backspace, enter, tab, and arrows are refused so a
    /// global shortcut never swallows normal typing.
    pub(super) fn can_be_direct(self) -> bool {
        !self.mods.without(Mods::SHIFT).is_empty() || matches!(self.code, KeyCode::F(_))
    }

    /// Whether every terminal can send this as a prefix and typing can
    /// spare it: ctrl+h, i, j and m are Backspace, Tab and Enter's bytes.
    pub(super) fn can_be_prefix(self) -> bool {
        let KeyCode::Char(c) = self.code else {
            return self.mods == Mods::NONE && matches!(self.code, KeyCode::F(1..=12));
        };
        if self.mods == Mods::CTRL {
            (c.is_ascii_lowercase() && !"hijm".contains(c)) || " \\]^/".contains(c)
        } else {
            self.mods == Mods::ALT && (c.is_ascii_lowercase() || c.is_ascii_digit())
        }
    }

    pub(super) fn name(self) -> String {
        let mut out = String::new();
        for (bit, word) in [
            (Mods::CTRL, "ctrl+"),
            (Mods::ALT, "alt+"),
            (Mods::SUPER, "cmd+"),
            (Mods::SHIFT, "shift+"),
        ] {
            if self.mods.contains(bit) {
                out.push_str(word);
            }
        }
        match self.code {
            KeyCode::Char(' ') => out.push_str("space"),
            KeyCode::Char(c) => out.push(c),
            KeyCode::F(n) => out.push_str(&format!("f{n}")),
            other => out.push_str(match other {
                KeyCode::Enter => "enter",
                KeyCode::Tab => "tab",
                KeyCode::BackTab => "shift+tab",
                KeyCode::Backspace => "backspace",
                KeyCode::Esc => "esc",
                KeyCode::Up => "up",
                KeyCode::Down => "down",
                KeyCode::Left => "left",
                KeyCode::Right => "right",
                KeyCode::Home => "home",
                KeyCode::End => "end",
                KeyCode::PageUp => "pageup",
                KeyCode::PageDown => "pagedown",
                KeyCode::Insert => "insert",
                _ => "delete",
            }),
        }
        out
    }

    /// This chord as a key chip shows it: its modifiers as words, then
    /// the key, as `shift cmd p` or `ctrl ←`.
    pub(super) fn cap(self) -> String {
        let capital = matches!(self.code, KeyCode::Char(c) if c.is_ascii_uppercase());
        let mut words: Vec<String> = [
            (self.mods.contains(Mods::CTRL), "ctrl"),
            (self.mods.contains(Mods::ALT), "alt"),
            (
                self.mods.contains(Mods::SHIFT) || capital || self.code == KeyCode::BackTab,
                "shift",
            ),
            (self.mods.contains(Mods::SUPER), "cmd"),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .map(|(_, word)| word.to_owned())
        .collect();
        words.push(match self.code {
            KeyCode::Char(' ') => "space".into(),
            KeyCode::Char(c) => c.to_ascii_lowercase().to_string(),
            KeyCode::F(n) => format!("f{n}"),
            KeyCode::Left => "←".into(),
            KeyCode::Right => "→".into(),
            KeyCode::Up => "↑".into(),
            KeyCode::Down => "↓".into(),
            KeyCode::PageUp => "page up".into(),
            KeyCode::PageDown => "page down".into(),
            KeyCode::Tab | KeyCode::BackTab => "tab".into(),
            KeyCode::Enter => "enter".into(),
            KeyCode::Backspace => "backspace".into(),
            KeyCode::Esc => "esc".into(),
            KeyCode::Home => "home".into(),
            KeyCode::End => "end".into(),
            KeyCode::Insert => "insert".into(),
            _ => "delete".into(),
        });
        words.join(" ")
    }

    /// This chord as Ghostty's config names it: `super+shift+d`,
    /// `super+alt+arrow_left`. A digit has two names, `1` and `digit_1`,
    /// and Ghostty binds each apart.
    pub(super) fn ghostty_names(self) -> Vec<String> {
        let shift = matches!(self.code, KeyCode::Char(c) if c.is_ascii_uppercase())
            || self.code == KeyCode::BackTab;
        let mut mods = String::new();
        for (on, word) in [
            (self.mods.contains(Mods::SUPER), "super+"),
            (self.mods.contains(Mods::CTRL), "ctrl+"),
            (self.mods.contains(Mods::ALT), "alt+"),
            (self.mods.contains(Mods::SHIFT) || shift, "shift+"),
        ] {
            if on {
                mods.push_str(word);
            }
        }
        let keys = match self.code {
            KeyCode::Char(' ') => vec!["space".to_string()],
            KeyCode::Char(c) if c.is_ascii_digit() => vec![c.to_string(), format!("digit_{c}")],
            KeyCode::Char(c) => vec![c.to_ascii_lowercase().to_string()],
            KeyCode::F(n) => vec![format!("f{n}")],
            other => vec![
                match other {
                    KeyCode::Enter => "enter",
                    KeyCode::Tab | KeyCode::BackTab => "tab",
                    KeyCode::Backspace => "backspace",
                    KeyCode::Esc => "escape",
                    KeyCode::Up => "arrow_up",
                    KeyCode::Down => "arrow_down",
                    KeyCode::Left => "arrow_left",
                    KeyCode::Right => "arrow_right",
                    KeyCode::Home => "home",
                    KeyCode::End => "end",
                    KeyCode::PageUp => "page_up",
                    KeyCode::PageDown => "page_down",
                    KeyCode::Insert => "insert",
                    _ => "delete",
                }
                .to_string(),
            ],
        };
        keys.into_iter().map(|key| format!("{mods}{key}")).collect()
    }
}

/// When a binding fires: after the prefix, or on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Trigger {
    Prefixed(Chord),
    Direct(Chord),
}

impl Trigger {
    pub(super) fn name(self) -> String {
        match self {
            Self::Prefixed(c) => format!("prefix {}", c.name()),
            Self::Direct(c) => c.name(),
        }
    }

    /// Whether `prefix` takes this key before it can fire.
    pub(super) fn is_under(self, prefix: Chord) -> bool {
        let (Self::Prefixed(c) | Self::Direct(c)) = self;
        c.as_prefix() == prefix
    }
}

/// `key`, as help writes it, the way a Mac menu does when it holds cmd:
/// `cmd+D` as `⇧⌘D`, `alt+cmd+w` as `⌥⌘W`; `None` for other keys.
pub fn mac_name(key: &str) -> Option<String> {
    let (prefixed, words, key) = split(key);
    let mods = mods_of(&words).ok()?;
    if prefixed || !mods.contains(Mods::SUPER) {
        return None;
    }
    let capital = key.len() == 1 && key.chars().all(|c| c.is_ascii_uppercase());
    let mut out: String = [
        (mods.contains(Mods::CTRL), '⌃'),
        (mods.contains(Mods::ALT), '⌥'),
        (mods.contains(Mods::SHIFT) || capital, '⇧'),
        (true, '⌘'),
    ]
    .into_iter()
    .filter_map(|(on, glyph)| on.then_some(glyph))
    .collect();
    out.push_str(&match key {
        "enter" => "↩".into(),
        "tab" => "⇥".into(),
        "esc" => "⎋".into(),
        "backspace" => "⌫".into(),
        "delete" => "⌦".into(),
        "left" => "←".into(),
        "right" => "→".into(),
        "up" => "↑".into(),
        "down" => "↓".into(),
        "space" => "Space".into(),
        other => other.to_uppercase(),
    });
    Some(out)
}

pub(super) fn modifier(word: &str) -> Option<Mods> {
    Some(match word.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Mods::CTRL,
        "alt" | "option" | "meta" => Mods::ALT,
        "shift" => Mods::SHIFT,
        "cmd" | "command" | "super" => Mods::SUPER,
        _ => return None,
    })
}

pub(super) fn key_code(word: &str) -> Option<KeyCode> {
    let mut chars = word.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return Some(KeyCode::Char(c));
    }
    let lower = word.to_ascii_lowercase();
    Some(match lower.as_str() {
        "tab" => KeyCode::Tab,
        "backtab" => KeyCode::BackTab,
        "enter" | "return" => KeyCode::Enter,
        "esc" | "escape" => KeyCode::Esc,
        "space" => KeyCode::Char(' '),
        "backspace" | "bs" => KeyCode::Backspace,
        // Punctuation by name, as Herdr's settings write it.
        "minus" => KeyCode::Char('-'),
        "plus" => KeyCode::Char('+'),
        "comma" => KeyCode::Char(','),
        "period" => KeyCode::Char('.'),
        "slash" => KeyCode::Char('/'),
        "backslash" => KeyCode::Char('\\'),
        "quote" => KeyCode::Char('\''),
        "double_quote" | "double-quote" => KeyCode::Char('"'),
        "semicolon" => KeyCode::Char(';'),
        "colon" => KeyCode::Char(':'),
        "percent" => KeyCode::Char('%'),
        "ampersand" => KeyCode::Char('&'),
        "backtick" => KeyCode::Char('`'),
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pageup" | "pgup" => KeyCode::PageUp,
        "pagedown" | "pgdn" => KeyCode::PageDown,
        "insert" => KeyCode::Insert,
        "delete" | "del" => KeyCode::Delete,
        f => match f.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()) {
            Some(n @ 1..=24) => KeyCode::F(n),
            _ => return None,
        },
    })
}

/// Splits `prefix+ctrl+x` into whether it starts with `prefix`, the
/// modifier words, and the key word. A trailing `+` is the plus key.
pub(super) fn split(text: &str) -> (bool, Vec<&str>, &str) {
    let text = text.trim();
    let (rest, key) = match text.strip_suffix("++") {
        Some(rest) => (rest, "+"),
        None if text == "+" => ("", "+"),
        None => text.rsplit_once('+').unwrap_or(("", text)),
    };
    let mut words: Vec<&str> = rest.split('+').filter(|w| !w.is_empty()).collect();
    let prefixed = words
        .first()
        .is_some_and(|w| w.eq_ignore_ascii_case("prefix"));
    if prefixed {
        words.remove(0);
    }
    (prefixed, words, key)
}

pub(super) fn mods_of(words: &[&str]) -> Result<Mods, String> {
    words.iter().try_fold(Mods::NONE, |acc, w| {
        modifier(w)
            .map(|m| acc | m)
            .ok_or_else(|| format!("{w:?} is not a modifier; use ctrl, alt, shift, or cmd"))
    })
}

pub(super) fn chord(words: &[&str], key: &str) -> Result<Chord, String> {
    let mods = mods_of(words)?;
    let code = key_code(key).ok_or_else(|| {
        format!("{key:?} is not a key; use a character or a name such as tab, enter, esc, up, minus, or f5")
    })?;
    Ok(Chord::of(&KeyInput::new(code, mods)))
}

/// The prefix a config names. With ctrl a capital is its letter, since
/// terminals send the two alike; `ctrl+shift+a` is written with shift.
pub(super) fn prefix_chord(words: &[&str], key: &str) -> Result<Chord, String> {
    let has = |m| words.iter().any(|w| modifier(w) == Some(m));
    let key = if has(Mods::CTRL) && !has(Mods::SHIFT) && key.chars().count() == 1 {
        key.to_ascii_lowercase()
    } else {
        key.to_owned()
    };
    Ok(chord(words, &key)?.as_prefix())
}

/// One binding such as `prefix+shift+n` or `ctrl+t`. A bare key from a
/// `navigate_*` name means "after the prefix".
pub(super) fn trigger(name: &str, text: &str) -> Result<Trigger, String> {
    let (prefixed, words, key) = split(text);
    let c = chord(&words, key)?;
    let bare = !prefixed && c.mods.is_empty();
    if prefixed || (bare && name.starts_with("navigate_")) {
        return Ok(Trigger::Prefixed(c));
    }
    if !c.can_be_direct() {
        return Err(format!(
            "{} cannot be bound directly without a modifier; use prefix+{}, ctrl, alt, or cmd",
            c.name(),
            c.name()
        ));
    }
    Ok(Trigger::Direct(c))
}

/// An indexed binding: modifiers only (`prefix`, `ctrl`, `prefix+alt`),
/// optionally followed by `+1..9`.
pub(super) fn indexed(text: &str) -> Result<Vec<Trigger>, String> {
    let body = text.trim();
    let body = body.strip_suffix("+1..9").unwrap_or(body);
    let mut words: Vec<&str> = body
        .split('+')
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .collect();
    let prefixed = words
        .first()
        .is_some_and(|w| w.eq_ignore_ascii_case("prefix"));
    if prefixed {
        words.remove(0);
    }
    let mods = mods_of(&words)?;
    if !prefixed && mods.is_empty() {
        return Err(format!(
            "{text:?} needs a modifier such as \"prefix\" or \"ctrl\"; keys 1 to 9 follow it"
        ));
    }
    Ok((1..=9u8)
        .map(|n| {
            let c = Chord::of(&KeyInput::new(KeyCode::Char(char::from(b'0' + n)), mods));
            if prefixed {
                Trigger::Prefixed(c)
            } else {
                Trigger::Direct(c)
            }
        })
        .collect())
}
