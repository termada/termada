//! Keys to actions: Herdr's action names and default keys, overridden by
//! `[keys]` in the config, and the prefix state machine. Pure: no I/O.

mod catalog;
mod chords;

use std::collections::HashMap;
use std::path::Path;

use termada_config::{ConfigError, KeysConfig};
use termada_proto::{Direction, KeyCode, KeyInput, KeyKind, Mods, MoveTarget};

use crate::action::{Action, Sizing, Step};
pub(crate) use catalog::named_actions;
use catalog::{INDEXED, NAMED, default_keys, group_of};
pub use chords::mac_name;
use chords::{Chord, Trigger, chord, indexed, prefix_chord, split, trigger};

/// Where the key reader is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PrefixState {
    /// Keys go to the focused pane.
    #[default]
    Normal,
    /// The prefix was pressed; the next key is a command.
    Prefix,
    /// Resize mode: direction keys move a divider until Esc or Enter.
    Resize,
    /// Arrange mode: direction keys move the focused pane, shifted ones a
    /// divider, `=` evens out, until Esc or Enter.
    Arrange,
}

/// What a key does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyOutcome {
    /// Run an action.
    Action(Action),
    /// Send the key to the focused pane.
    Forward(KeyInput),
    /// Waiting for the key after the prefix.
    Pending,
    /// Ignore the key.
    Swallow,
}

/// Herdr's key for pasting this device's clipboard image into a pane on
/// another machine; empty turns it off.
const IMAGE_PASTE: &str = "remote_image_paste";
const IMAGE_PASTE_DEFAULT: &str = "ctrl+v";

/// Keys to actions, from the defaults and the user's `[keys]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    prefix: Chord,
    /// The key that pastes the clipboard's image into a far pane.
    image_paste: Option<Chord>,
    bindings: HashMap<Trigger, Action>,
    /// Help and palette text for each custom command, by index.
    commands: Vec<String>,
    warnings: Vec<String>,
    /// Each config name's keys in force, as written, in [`names`] order.
    named: Vec<(&'static str, Vec<String>)>,
}

/// A line for each named default left with no key because user keys took
/// every key it had, naming who took them; the user may not have known it
/// had them. Numbered actions are left out: one number taken leaves the rest.
fn keyless(
    defaults: &[Wanted],
    bindings: &HashMap<Trigger, Action>,
    owner: &HashMap<Trigger, String>,
) -> Vec<String> {
    let mut names: Vec<&str> = Vec::new();
    for w in defaults {
        if NAMED.iter().any(|(n, _, _)| *n == w.name) && !names.contains(&w.name.as_str()) {
            names.push(&w.name);
        }
    }
    names
        .into_iter()
        .filter_map(|name| {
            let own: Vec<&Wanted> = defaults.iter().filter(|w| w.name == name).collect();
            let taken: Option<Vec<String>> = own
                .iter()
                .map(|w| {
                    let by_user = bindings.get(&w.trigger) != Some(&w.action);
                    owner
                        .get(&w.trigger)
                        .filter(|_| by_user)
                        .map(|by| format!("{} is keys.{by}'s", w.trigger.name()))
                })
                .collect();
            taken.map(|taken| {
                format!(
                    "keys.{name}: no key left, since {}; set keys.{name} to give it one",
                    taken.join(" and ")
                )
            })
        })
        .collect()
}

/// The keys in force that `prefix` takes before they can fire, each with
/// its config name, as written.
fn under_prefix(
    named: &[(&'static str, Vec<String>)],
    prefix: Chord,
) -> Vec<(&'static str, String)> {
    let hidden = |name: &str, key: &str| {
        let triggers = if INDEXED.iter().any(|(n, _, _)| *n == name) {
            indexed(key).unwrap_or_default()
        } else {
            trigger(name, key).into_iter().collect()
        };
        triggers.into_iter().any(|t| t.is_under(prefix))
    };
    named
        .iter()
        .flat_map(|(name, keys)| {
            keys.iter()
                .filter(|key| hidden(name, key))
                .map(|key| (*name, key.clone()))
        })
        .collect()
}

/// What is wrong with `prefix` and the keys it hides: each config key
/// with why.
fn prefix_problems(
    keys: &KeysConfig,
    named: &[(&'static str, Vec<String>)],
    prefix: Chord,
) -> Vec<(String, String)> {
    let hidden = |key: &str| {
        format!(
            "{key} cannot work while {} is the prefix; give it another key",
            prefix.name()
        )
    };
    let unusable = (!prefix.can_be_prefix()).then(|| {
        (
            "keys.prefix".to_owned(),
            format!(
                "{} does not work in every terminal or is needed for typing; use ctrl and a letter other than h, i, j or m, ctrl+space, ctrl+\\, ctrl+], ctrl+^, ctrl+/, alt and a letter or digit, or f1 to f12",
                keys.prefix.trim()
            ),
        )
    });
    let actions = under_prefix(named, prefix)
        .into_iter()
        .map(|(name, key)| (format!("keys.{name}"), hidden(&key)));
    let commands = keys
        .command
        .iter()
        .enumerate()
        .filter(|(_, c)| trigger("command", &c.key).is_ok_and(|t| t.is_under(prefix)))
        .map(|(i, c)| (format!("keys.command[{i}].key"), hidden(&c.key)));
    unusable
        .into_iter()
        .chain(actions)
        .chain(commands)
        .collect()
}

/// A key as written for a name, with the binding it makes, which says
/// whether it is still in force.
type Written = (String, Trigger, Action);

/// One binding before conflicts are settled.
struct Wanted {
    trigger: Trigger,
    action: Action,
    name: String,
}

impl Keymap {
    /// The default keys.
    pub fn defaults() -> Self {
        // The defaults are a constant table; a failure is a bug in it.
        #[allow(clippy::expect_used)]
        Self::from_config(&KeysConfig::default(), Path::new("config.toml"))
            .expect("default keybindings are valid")
    }

    /// The defaults with `keys` on top. A name the user sets replaces its
    /// defaults (empty unbinds); a user key wins over a default on the same
    /// key; two user keys on the same key are an error.
    pub fn from_config(keys: &KeysConfig, path: &Path) -> Result<Self, ConfigError> {
        let bad = |key: String, message: String| ConfigError::Value {
            path: path.to_owned(),
            key,
            message,
        };
        let (prefix_on, prefix_words, prefix_key) = split(&keys.prefix);
        if prefix_on {
            return Err(bad(
                "keys.prefix".into(),
                "the prefix cannot start with prefix+".into(),
            ));
        }
        let prefix =
            prefix_chord(&prefix_words, prefix_key).map_err(|m| bad("keys.prefix".into(), m))?;

        let mut user = Vec::new();
        let mut defaults = Vec::new();
        // Each name's keys as written, with the binding that shows whether
        // a default one is still in force.
        let mut written: Vec<(&'static str, Vec<Written>)> = Vec::new();
        let named = NAMED
            .iter()
            .map(|(name, action, def)| (*name, Some(*action), None, *def));
        let numbered = INDEXED
            .iter()
            .map(|(name, make, def)| (*name, None, Some(*make), *def));
        for (name, action, make, def) in named.chain(numbered) {
            let (texts, into): (Vec<&str>, &mut Vec<Wanted>) = match keys.bindings.get(name) {
                Some(list) => (list.iter().map(String::as_str).collect(), &mut user),
                None => (default_keys(name, def), &mut defaults),
            };
            let key = format!("keys.{name}");
            let mut own = Vec::new();
            for text in texts {
                match (action, make) {
                    (Some(action), _) => {
                        let trigger = trigger(name, text).map_err(|m| bad(key.clone(), m))?;
                        own.push((text.to_owned(), trigger, action));
                        into.push(Wanted {
                            trigger,
                            action,
                            name: name.into(),
                        });
                    }
                    (None, Some(make)) => {
                        let triggers = indexed(text).map_err(|m| bad(key.clone(), m))?;
                        if let Some(first) = triggers.first() {
                            own.push((text.to_owned(), *first, make(1)));
                        }
                        for (n, trigger) in (1..=9u8).zip(triggers) {
                            into.push(Wanted {
                                trigger,
                                action: make(n),
                                name: name.into(),
                            });
                        }
                    }
                    (None, None) => {}
                }
            }
            written.push((name, own));
        }
        let mut commands = Vec::new();
        for (i, command) in keys.command.iter().enumerate() {
            let name = format!("command[{i}]");
            let key = format!("keys.{name}.key");
            let index =
                u16::try_from(i).map_err(|_| bad(key.clone(), "too many commands".into()))?;
            user.push(Wanted {
                trigger: trigger(&name, &command.key).map_err(|m| bad(key, m))?,
                action: Action::RunCommand(index),
                name,
            });
            commands.push(
                command
                    .description
                    .clone()
                    .unwrap_or_else(|| command.command.clone()),
            );
        }

        let mut bindings: HashMap<Trigger, Action> = HashMap::new();
        let mut owner: HashMap<Trigger, String> = HashMap::new();
        for w in user {
            if w.trigger == Trigger::Direct(prefix) {
                return Err(bad(
                    format!("keys.{}", w.name),
                    format!("{} is the prefix", prefix.name()),
                ));
            }
            if let Some(first) = owner.get(&w.trigger)
                && bindings.get(&w.trigger) != Some(&w.action)
            {
                return Err(bad(
                    format!("keys.{}", w.name),
                    format!(
                        "{} is bound to both {first} and {}; keep one",
                        w.trigger.name(),
                        w.name
                    ),
                ));
            }
            owner.insert(w.trigger, w.name);
            bindings.insert(w.trigger, w.action);
        }
        for w in &defaults {
            bindings.entry(w.trigger).or_insert(w.action);
        }
        let keyless = keyless(&defaults, &bindings, &owner);
        let named = written
            .into_iter()
            .map(|(name, own)| {
                let kept = own
                    .into_iter()
                    .filter(|(_, trigger, action)| bindings.get(trigger) == Some(action))
                    .map(|(text, _, _)| text)
                    .collect();
                (name, kept)
            })
            .collect::<Vec<(&'static str, Vec<String>)>>();

        let image_paste = match keys.bindings.get(IMAGE_PASTE) {
            None => Some(IMAGE_PASTE_DEFAULT),
            Some(list) => list.iter().map(|t| t.trim()).find(|t| !t.is_empty()),
        };
        let image_paste = image_paste
            .map(|text| match split(text) {
                (true, _, _) => Err(format!("{text:?} cannot follow the prefix")),
                (false, words, key) => chord(&words, key),
            })
            .transpose()
            .map_err(|m| bad(format!("keys.{IMAGE_PASTE}"), m))?;
        let warnings = keys
            .bindings
            .keys()
            .filter(|name| {
                name.as_str() != IMAGE_PASTE
                    && !NAMED.iter().any(|(n, _, _)| n == name)
                    && !INDEXED.iter().any(|(n, _, _)| n == name)
            })
            .map(|name| format!("keys.{name}: not used by Termada"))
            .chain(keyless)
            .chain(
                prefix_problems(keys, &named, prefix)
                    .into_iter()
                    .map(|(key, why)| format!("{key}: {why}")),
            )
            .collect();
        Ok(Self {
            prefix,
            image_paste,
            bindings,
            commands,
            warnings,
            named,
        })
    }

    /// The keys in force for config name `name` (`new_tab`), as written.
    pub fn keys_named(&self, name: &str) -> Option<&[String]> {
        self.named
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, keys)| keys.as_slice())
    }

    /// Whether `key` is the prefix.
    pub fn is_prefix(&self, key: &KeyInput) -> bool {
        Chord::of(key).as_prefix() == self.prefix
    }

    /// The action `key` would lose a key to as the prefix: its config name
    /// and that key as written.
    pub fn taken_by_prefix(&self, key: &KeyInput) -> Option<(&'static str, String)> {
        under_prefix(&self.named, Chord::of(key).as_prefix())
            .into_iter()
            .next()
    }

    /// The prefix as help shows it (`ctrl+b`).
    pub fn prefix_name(&self) -> String {
        self.prefix.name()
    }

    /// The prefix as a key chip shows it (`ctrl b`).
    pub fn prefix_cap(&self) -> String {
        self.prefix.cap()
    }

    /// Whether `key` pastes the clipboard's image into a far pane.
    pub fn is_image_paste(&self, key: &KeyInput) -> bool {
        key.kind != KeyKind::Release && self.image_paste == Some(Chord::of(key))
    }

    /// Bindings Termada read but does not use.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Resolves one key press.
    pub fn resolve(&self, state: &mut PrefixState, key: KeyInput) -> KeyOutcome {
        if key.kind == KeyKind::Release {
            return match state {
                PrefixState::Normal => KeyOutcome::Forward(key),
                _ => KeyOutcome::Swallow,
            };
        }
        let chord = Chord::of(&key);
        let found = |trigger| self.bindings.get(&trigger).copied();
        let run = |state: &mut PrefixState, action| {
            if action == Action::ResizeMode {
                *state = PrefixState::Resize;
            }
            KeyOutcome::Action(action)
        };
        match *state {
            PrefixState::Normal if self.is_prefix(&key) => {
                *state = PrefixState::Prefix;
                KeyOutcome::Pending
            }
            PrefixState::Normal => match found(Trigger::Direct(chord)) {
                Some(action) => run(state, action),
                None => KeyOutcome::Forward(key),
            },
            PrefixState::Prefix => {
                *state = PrefixState::Normal;
                if self.is_prefix(&key) {
                    // Prefix twice sends one prefix to the program.
                    return KeyOutcome::Forward(key);
                }
                match found(Trigger::Prefixed(chord)) {
                    Some(action) => run(state, action),
                    None => KeyOutcome::Swallow,
                }
            }
            PrefixState::Resize | PrefixState::Arrange => {
                let action = match *state {
                    PrefixState::Arrange => arrange_action(chord),
                    _ => resize_direction(chord).map(Action::ResizePane),
                };
                if let Some(action) = action {
                    return KeyOutcome::Action(action);
                }
                if matches!(
                    chord.code,
                    KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q')
                ) {
                    *state = PrefixState::Normal;
                }
                KeyOutcome::Swallow
            }
        }
    }

    /// The keys bound to `action`, as help shows them: shortest first,
    /// cmd keys last, as only a Mac's terminal set up for them sends them.
    pub fn keys_for(&self, action: Action) -> Vec<String> {
        self.triggers_for(action)
            .into_iter()
            .map(Trigger::name)
            .collect()
    }

    /// The keys bound to `action` in [`Self::keys_for`]'s order, each as
    /// the chips pressed in turn: `ctrl b` then `s`.
    pub fn caps_for(&self, action: Action) -> Vec<Vec<String>> {
        self.triggers_for(action)
            .into_iter()
            .map(|t| self.trigger_caps(t))
            .collect()
    }

    /// The keys bound to `action` as text, each as its chips joined:
    /// `ctrl b s`.
    pub fn shown_for(&self, action: Action) -> Vec<String> {
        self.caps_for(action)
            .into_iter()
            .map(|caps| caps.join(" "))
            .collect()
    }

    fn triggers_for(&self, action: Action) -> Vec<Trigger> {
        let mut keys: Vec<(bool, String, Trigger)> = self
            .bindings
            .iter()
            .filter(|(_, a)| **a == action)
            .map(|(t, _)| {
                let cmd = matches!(t, Trigger::Direct(c) if c.mods.contains(Mods::SUPER));
                (cmd, t.name(), *t)
            })
            .collect();
        keys.sort_by_key(|(cmd, k, _)| (*cmd, k.len(), k.clone()));
        keys.into_iter().map(|(_, _, t)| t).collect()
    }

    fn trigger_caps(&self, trigger: Trigger) -> Vec<String> {
        match trigger {
            Trigger::Prefixed(c) => vec![self.prefix.cap(), c.cap()],
            Trigger::Direct(c) => vec![c.cap()],
        }
    }

    /// A key as the config writes it, `prefix+shift+n` or `alt+1..9`, as
    /// the chips pressed in turn: `ctrl b` then `shift n`. Text that does
    /// not read as a key shows as it is.
    pub fn caps(&self, text: &str) -> Vec<String> {
        let (prefixed, words, key) = split(text);
        let (key, numbered) = match key.strip_suffix("..9") {
            Some(first) => (first, true),
            None => (key, false),
        };
        let Ok(c) = chord(&words, key) else {
            return vec![text.to_owned()];
        };
        let mut last = c.cap();
        if numbered {
            last = format!("{}–9", last.strip_suffix('1').unwrap_or(&last));
        }
        if prefixed {
            vec![self.prefix.cap(), last]
        } else {
            vec![last]
        }
    }

    /// Every bound cmd key, and alt with a digit (Ghostty's own tab keys on
    /// Linux), as Ghostty's config names it, sorted, for the lines that make
    /// Ghostty pass them on instead of using them itself. Other alt keys
    /// stay Ghostty's: on a Mac, alt and an arrow moves by word.
    pub fn ghostty_keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self
            .bindings
            .keys()
            .filter_map(|t| match t {
                Trigger::Direct(c)
                    if c.mods.contains(Mods::SUPER)
                        || (c.mods.contains(Mods::ALT)
                            && matches!(c.code, KeyCode::Char(d) if d.is_ascii_digit())) =>
                {
                    Some(c.ghostty_names())
                }
                _ => None,
            })
            .flatten()
            .collect();
        keys.sort();
        keys.dedup();
        keys
    }
}

/// `key` as the config writes it: `ctrl+t`, `shift+cmd+[`.
pub fn key_name(key: &KeyInput) -> String {
    Chord::of(key).name()
}

/// Checks whether `key` may be bound directly without the prefix, returning
/// why not when it would swallow normal typing.
pub fn check_direct_key(key: &KeyInput) -> Result<(), String> {
    let c = Chord::of(key);
    if c.can_be_direct() {
        Ok(())
    } else {
        Err(format!(
            "{} cannot be bound directly without a modifier; press prefix first, or hold ctrl/alt/cmd",
            c.name()
        ))
    }
}

/// `key` as the config writes a prefix, or why it cannot be one.
pub fn prefix_for(key: &KeyInput) -> Result<String, String> {
    let prefix = Chord::of(key).as_prefix();
    if prefix.can_be_prefix() {
        Ok(prefix.name())
    } else {
        Err(format!(
            "{} cannot be the prefix; try ctrl+a or f12",
            prefix.name()
        ))
    }
}

/// One action a key can be set for, as the Keys settings list it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    /// Its config name: `new_tab`.
    pub name: &'static str,
    /// What it does.
    pub title: String,
    /// Its keys when the config sets none.
    pub defaults: Vec<&'static str>,
    /// The Keys page's group it is in.
    pub group: &'static str,
}

/// Every action a key can be set for, in the order help lists them.
pub fn names() -> Vec<Named> {
    let named = NAMED.iter().map(|(name, action, def)| {
        let title = action.title();
        Named {
            group: group_of(name),
            name,
            // Without the prefix, a navigate key works after it.
            title: if name.starts_with("navigate_") {
                format!("{title}, after the prefix")
            } else {
                title
            },
            defaults: default_keys(name, def),
        }
    });
    let numbered = INDEXED.iter().map(|(name, make, def)| {
        let title = make(1).title();
        Named {
            group: group_of(name),
            name,
            title: format!(
                "{} 1 to 9",
                title.strip_suffix('1').unwrap_or(&title).trim_end()
            ),
            defaults: default_keys(name, def),
        }
    });
    named.chain(numbered).collect()
}

/// Whether `keys` can be used: every binding reads and no key is bound
/// twice; each of `changed`, config names, must be one Termada has. What
/// `changed` touches must also work beside the prefix. A file written by
/// hand with such a key still loads, with a warning.
pub fn check(keys: &KeysConfig, path: &Path, changed: &[&str]) -> Result<(), ConfigError> {
    let map = Keymap::from_config(keys, path)?;
    let known = names();
    let refuse = |key: String, message: String| ConfigError::Value {
        path: path.to_owned(),
        key,
        message,
    };
    if let Some(name) = changed
        .iter()
        .find(|c| !matches!(**c, "prefix" | IMAGE_PASTE) && !known.iter().any(|n| n.name == **c))
    {
        return Err(refuse(
            format!("keys.{name}"),
            "Termada has no action by that name; termada config list --keys names them".into(),
        ));
    }
    let every = changed.contains(&"prefix");
    prefix_problems(keys, &map.named, map.prefix)
        .into_iter()
        .find(|(key, _)| {
            every
                || changed
                    .iter()
                    .any(|c| key.strip_prefix("keys.") == Some(*c))
        })
        .map_or(Ok(()), |(key, why)| Err(refuse(key, why)))
}

/// What a key does in arrange mode: arrows or h j k l move the focused
/// pane past its neighbour, shifted they move the nearest divider, and `=`
/// evens out the tab.
fn arrange_action(chord: Chord) -> Option<Action> {
    if chord.code == KeyCode::Char('=') && chord.mods.is_empty() {
        return Some(Action::EvenOut);
    }
    let shifted = chord.mods == Mods::SHIFT
        || matches!(chord.code, KeyCode::Char(c) if c.is_ascii_uppercase());
    let plain = Chord {
        code: match chord.code {
            KeyCode::Char(c) => KeyCode::Char(c.to_ascii_lowercase()),
            other => other,
        },
        mods: chord.mods.without(Mods::SHIFT),
    };
    let dir = resize_direction(plain)?;
    Some(if shifted {
        Action::ResizePane(dir)
    } else {
        Action::SwapPane(dir)
    })
}

/// Resize mode's keys: arrows or h, j, k, l.
fn resize_direction(chord: Chord) -> Option<Direction> {
    if !chord.mods.is_empty() {
        return None;
    }
    match chord.code {
        KeyCode::Left | KeyCode::Char('h') => Some(Direction::Left),
        KeyCode::Down | KeyCode::Char('j') => Some(Direction::Down),
        KeyCode::Up | KeyCode::Char('k') => Some(Direction::Up),
        KeyCode::Right | KeyCode::Char('l') => Some(Direction::Right),
        _ => None,
    }
}
