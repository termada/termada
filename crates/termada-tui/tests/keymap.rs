//! Herdr's key names and defaults, with config overrides on top.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::Path;

use termada_config::{CommandKeyConfig, CommandKind, ConfigError, KeysConfig};
use termada_proto::{Direction, KeyCode, KeyInput, Mods};
use termada_tui::action::{Action, Step};
use termada_tui::keymap::{self, KeyOutcome, Keymap, PrefixState};

fn ctrl_b() -> KeyInput {
    KeyInput::new(KeyCode::Char('b'), Mods::CTRL)
}

fn key(code: KeyCode) -> KeyInput {
    KeyInput::press(code)
}

fn chr(c: char) -> KeyInput {
    key(KeyCode::Char(c))
}

/// Presses the prefix, then `key`.
fn after_prefix(map: &Keymap, key: KeyInput) -> KeyOutcome {
    let mut state = PrefixState::Normal;
    assert_eq!(map.resolve(&mut state, ctrl_b()), KeyOutcome::Pending);
    map.resolve(&mut state, key)
}

fn config(bindings: &[(&str, &[&str])]) -> KeysConfig {
    KeysConfig {
        bindings: bindings
            .iter()
            .map(|(name, keys)| {
                (
                    (*name).to_owned(),
                    keys.iter().map(|k| (*k).to_owned()).collect(),
                )
            })
            .collect::<BTreeMap<_, _>>(),
        ..KeysConfig::default()
    }
}

#[test]
fn herdr_defaults_resolve() {
    let map = Keymap::defaults();
    let table = [
        (chr('?'), Action::Help),
        (chr('s'), Action::Settings),
        (chr('N'), Action::NewWorkspace),
        (chr('W'), Action::RenameWorkspace),
        (chr('D'), Action::CloseWorkspace),
        (chr('w'), Action::WorkspacePicker),
        (chr('g'), Action::OpenNavigator),
        (key(KeyCode::Up), Action::PreviousAgent),
        (key(KeyCode::Down), Action::NextAgent),
        (
            KeyInput::new(KeyCode::Up, Mods::SHIFT),
            Action::NavigateWorkspace(Step::Previous),
        ),
        (
            KeyInput::new(KeyCode::Down, Mods::SHIFT),
            Action::NavigateWorkspace(Step::Next),
        ),
        (chr('q'), Action::Detach),
        (chr('R'), Action::ReloadConfig),
        (chr('o'), Action::OpenNotificationTarget),
        (chr('c'), Action::NewTab),
        (chr('T'), Action::RenameTab),
        (chr('p'), Action::PreviousTab),
        (chr('n'), Action::NextTab),
        (chr('1'), Action::SwitchTab(1)),
        (chr('9'), Action::SwitchTab(9)),
        (chr('X'), Action::CloseTab),
        (chr('P'), Action::RenamePane),
        (chr('e'), Action::EditScrollback),
        (chr('['), Action::CopyMode),
        (chr('h'), Action::FocusPane(Direction::Left)),
        (chr('j'), Action::FocusPane(Direction::Down)),
        (chr('k'), Action::FocusPane(Direction::Up)),
        (chr('l'), Action::FocusPane(Direction::Right)),
        (key(KeyCode::Left), Action::FocusPane(Direction::Left)),
        (key(KeyCode::Right), Action::FocusPane(Direction::Right)),
        (chr('H'), Action::SwapPane(Direction::Left)),
        (chr('J'), Action::SwapPane(Direction::Down)),
        (chr('K'), Action::SwapPane(Direction::Up)),
        (chr('L'), Action::SwapPane(Direction::Right)),
        (key(KeyCode::Tab), Action::CyclePane(Step::Next)),
        (key(KeyCode::BackTab), Action::CyclePane(Step::Previous)),
        (chr('v'), Action::SplitVertical),
        (chr('-'), Action::SplitHorizontal),
        (chr('x'), Action::ClosePane),
        (chr('z'), Action::Zoom),
        (chr('r'), Action::ResizeMode),
        (chr('b'), Action::ToggleSidebar),
        (chr(':'), Action::CommandPalette),
    ];
    for (key, action) in table {
        assert_eq!(
            after_prefix(&map, key.clone()),
            KeyOutcome::Action(action),
            "prefix then {key:?}"
        );
    }
}

#[test]
fn bare_typing_keys_are_refused_as_direct_global_bindings() {
    for bad in ["n", "backspace", "space", "enter", "shift+n"] {
        let err = Keymap::from_config(&config(&[("detach", &[bad])]), Path::new("config.toml"))
            .unwrap_err();
        assert!(
            err.to_string().contains("without a modifier"),
            "expected refusal for {bad}, got {err}"
        );
    }
    // Prefixed keys, modified chords, and function keys remain allowed.
    let ok = Keymap::from_config(
        &config(&[("detach", &["prefix+n", "ctrl+q"]), ("settings", &["f9"])]),
        Path::new("config.toml"),
    );
    assert!(ok.is_ok(), "{ok:?}");
}

#[test]
fn override_replaces_and_empty_unbinds() {
    let map = Keymap::from_config(
        &config(&[("split_vertical", &["prefix+|"]), ("close_pane", &[])]),
        Path::new("config.toml"),
    )
    .unwrap();
    assert_eq!(
        after_prefix(&map, chr('|')),
        KeyOutcome::Action(Action::SplitVertical)
    );
    assert_eq!(after_prefix(&map, chr('v')), KeyOutcome::Swallow);
    assert_eq!(after_prefix(&map, chr('x')), KeyOutcome::Swallow);
}

#[test]
fn direct_chord_needs_no_prefix() {
    let map = Keymap::from_config(
        &config(&[("new_tab", &["ctrl+t"])]),
        Path::new("config.toml"),
    )
    .unwrap();
    let mut state = PrefixState::Normal;
    assert_eq!(
        map.resolve(&mut state, KeyInput::new(KeyCode::Char('t'), Mods::CTRL)),
        KeyOutcome::Action(Action::NewTab)
    );
    assert_eq!(state, PrefixState::Normal);
}

#[test]
fn indexed_switch_workspace() {
    let map = Keymap::from_config(
        &config(&[("switch_workspace", &["ctrl"])]),
        Path::new("config.toml"),
    )
    .unwrap();
    let mut state = PrefixState::Normal;
    assert_eq!(
        map.resolve(&mut state, KeyInput::new(KeyCode::Char('3'), Mods::CTRL)),
        KeyOutcome::Action(Action::SwitchWorkspace(3))
    );
}

#[test]
fn custom_command_binds() {
    let keys = KeysConfig {
        command: vec![CommandKeyConfig {
            key: "prefix+alt+g".into(),
            command: "lazygit".into(),
            kind: CommandKind::Popup {
                width: None,
                height: None,
            },
            description: Some("git".into()),
        }],
        ..KeysConfig::default()
    };
    let map = Keymap::from_config(&keys, Path::new("config.toml")).unwrap();
    assert_eq!(
        after_prefix(&map, KeyInput::new(KeyCode::Char('g'), Mods::ALT)),
        KeyOutcome::Action(Action::RunCommand(0))
    );
}

#[test]
fn duplicate_binding_is_an_error() {
    let err = Keymap::from_config(
        &config(&[("split_vertical", &["prefix+v"]), ("zoom", &["prefix+v"])]),
        Path::new("config.toml"),
    )
    .unwrap_err();
    match &err {
        ConfigError::Value { key, .. } => assert_eq!(key, "keys.zoom"),
        other => panic!("expected a value error, got {other:?}"),
    }
    let text = err.to_string();
    assert!(
        text.contains("split_vertical") && text.contains("zoom"),
        "{text}"
    );
}

#[test]
fn help_lists_overrides() {
    let map = Keymap::from_config(
        &config(&[("split_vertical", &["prefix+|"])]),
        Path::new("config.toml"),
    )
    .unwrap();
    let keys = map.caps_for(Action::SplitVertical);
    assert_eq!(keys, vec![vec!["ctrl b".to_owned(), "|".to_owned()]]);
}

#[test]
fn prefix_then_v_splits() {
    let map = Keymap::defaults();
    let mut state = PrefixState::Normal;
    assert_eq!(map.resolve(&mut state, ctrl_b()), KeyOutcome::Pending);
    assert_eq!(
        map.resolve(&mut state, chr('v')),
        KeyOutcome::Action(Action::SplitVertical)
    );
    assert_eq!(state, PrefixState::Normal);
}

#[test]
fn prefix_prefix_forwards_ctrl_b() {
    let map = Keymap::defaults();
    let mut state = PrefixState::Normal;
    map.resolve(&mut state, ctrl_b());
    assert_eq!(
        map.resolve(&mut state, ctrl_b()),
        KeyOutcome::Forward(ctrl_b())
    );
    assert_eq!(state, PrefixState::Normal);
}

#[test]
fn shift_letters_match_either_report() {
    let map = Keymap::defaults();
    for key in [
        KeyInput::new(KeyCode::Char('N'), Mods::SHIFT),
        KeyInput::new(KeyCode::Char('n'), Mods::SHIFT),
        KeyInput::new(KeyCode::Char('N'), Mods::NONE),
    ] {
        let mut state = PrefixState::Prefix;
        assert_eq!(
            map.resolve(&mut state, key.clone()),
            KeyOutcome::Action(Action::NewWorkspace),
            "{key:?}"
        );
    }
}

#[test]
fn image_paste_key_follows_herdrs_setting() {
    let ctrl_v = KeyInput::new(KeyCode::Char('v'), Mods::CTRL);
    let defaults = Keymap::defaults();
    assert!(defaults.is_image_paste(&ctrl_v));
    let moved = Keymap::from_config(
        &config(&[("remote_image_paste", &["alt+v"])]),
        Path::new("c.toml"),
    )
    .unwrap();
    assert!(!moved.is_image_paste(&ctrl_v));
    assert!(moved.is_image_paste(&KeyInput::new(KeyCode::Char('v'), Mods::ALT)));
    assert!(moved.warnings().is_empty(), "{:?}", moved.warnings());
    let off =
        Keymap::from_config(&config(&[("remote_image_paste", &[])]), Path::new("c.toml")).unwrap();
    assert!(!off.is_image_paste(&ctrl_v));
}

#[test]
fn herdrs_key_names_for_punctuation_are_keys() {
    let names = [
        ("comma", ','),
        ("period", '.'),
        ("slash", '/'),
        ("backslash", '\\'),
        ("quote", '\''),
        ("double_quote", '"'),
        ("double-quote", '"'),
        ("semicolon", ';'),
        ("colon", ':'),
        ("percent", '%'),
        ("ampersand", '&'),
        ("backtick", '`'),
    ];
    let bound = |text: &str| {
        let map = Keymap::from_config(
            &config(&[("search_agents", &[text])]),
            Path::new("config.toml"),
        )
        .unwrap();
        assert!(map.warnings().is_empty(), "{text}: {:?}", map.warnings());
        map
    };
    for (name, c) in names {
        let map = bound(&format!("prefix+{name}"));
        assert_eq!(
            after_prefix(&map, chr(c)),
            KeyOutcome::Action(Action::SearchAgents),
            "{name}"
        );
    }
    let map = bound("prefix+bs");
    assert_eq!(
        after_prefix(&map, key(KeyCode::Backspace)),
        KeyOutcome::Action(Action::SearchAgents)
    );
}

#[test]
fn a_user_key_that_takes_a_defaults_only_key_is_named() {
    // Herdr users bound prefix+d to close tab, the review panel's only key.
    let map = Keymap::from_config(
        &config(&[("close_tab", &["prefix+shift+x", "prefix+d"])]),
        Path::new("config.toml"),
    )
    .unwrap();
    assert_eq!(
        after_prefix(&map, chr('d')),
        KeyOutcome::Action(Action::CloseTab)
    );
    assert_eq!(
        map.warnings(),
        [
            "keys.diff_panel: no key left, since prefix d is keys.close_tab's; set keys.diff_panel to give it one"
        ]
    );
    // A default that keeps another key loses nothing worth saying.
    let shared = Keymap::from_config(
        &config(&[("rename_pane", &["cmd+d"])]),
        Path::new("config.toml"),
    )
    .unwrap();
    assert!(shared.warnings().is_empty(), "{:?}", shared.warnings());
}

fn with_prefix(prefix: &str) -> KeysConfig {
    KeysConfig {
        prefix: prefix.into(),
        ..KeysConfig::default()
    }
}

/// Regression: these saved as the prefix but never fired, since terminals
/// send them as other keys.
#[test]
fn a_prefix_fires_as_terminals_send_it() {
    for (prefix, sent) in [
        ("ctrl+\\", '4'),
        ("ctrl+]", '5'),
        ("ctrl+^", '6'),
        ("ctrl+/", '7'),
        ("ctrl+_", '7'),
        ("ctrl+A", 'a'),
    ] {
        let map = Keymap::from_config(&with_prefix(prefix), Path::new("config.toml")).unwrap();
        assert!(
            map.is_prefix(&KeyInput::new(KeyCode::Char(sent), Mods::CTRL)),
            "{prefix}"
        );
    }
}

/// Regression: a prefix that no terminal sends, or that typing needs, was
/// saved and locked the keyboard out of every command.
#[test]
fn a_saved_prefix_must_work_in_every_terminal() {
    let path = Path::new("config.toml");
    for prefix in [
        "enter",
        "tab",
        "esc",
        "a",
        "A",
        "ctrl+h",
        "ctrl+i",
        "ctrl+j",
        "ctrl+m",
        "ctrl+[",
        "ctrl+shift+b",
        "cmd+b",
    ] {
        let keys = with_prefix(prefix);
        assert!(keymap::check(&keys, path, &["prefix"]).is_err(), "{prefix}");
        let loaded = Keymap::from_config(&keys, path).unwrap();
        assert!(
            loaded
                .warnings()
                .iter()
                .any(|w| w.starts_with("keys.prefix")),
            "{prefix}"
        );
    }
}

/// Regression: the prefix silently took a key an action still listed, and
/// a binding of the prefix pressed twice saved but could never fire.
#[test]
fn a_saved_prefix_cannot_hide_an_actions_key() {
    let path = Path::new("config.toml");
    let Err(ConfigError::Value { key, .. }) =
        keymap::check(&with_prefix("alt+a"), path, &["prefix"])
    else {
        panic!("alt+a is new_pane_with's");
    };
    assert_eq!(key, "keys.new_pane_with");
    let doubled = KeysConfig {
        prefix: "ctrl+a".into(),
        ..config(&[("new_tab", &["prefix+ctrl+a"])])
    };
    assert!(keymap::check(&doubled, path, &["new_tab"]).is_err());
}
