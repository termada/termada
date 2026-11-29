//! Loading config files written the way Herdr users write them.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use termada_config::{
    CommandKind, ConfigError, Loaded, NewCwd, QuietHours, ShellMode, StoreKind, TabBarPosition,
    ToastDelivery, config_path_from, load, save,
};

fn write(dir: &Path, text: &str) -> PathBuf {
    let path = dir.join("config.toml");
    std::fs::write(&path, text).unwrap();
    path
}

#[test]
fn missing_file_gives_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let loaded = load(&dir.path().join("none.toml")).unwrap();
    assert_eq!(loaded, Loaded::default());
    assert!(loaded.config.ui.prompt_new_tab_name);
    assert!(loaded.config.ui.prompt_new_workspace_name);
    assert_eq!(loaded.config.advanced.scrollback_limit_bytes, 10_000_000);
    assert_eq!(loaded.config.keys.prefix, "ctrl+b");
}

#[test]
fn herdr_style_file_parses() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(
        dir.path(),
        r#"
[keys]
prefix = "ctrl+a"
split_vertical = "prefix+|"
close_pane = ""
focus_pane_left = ["prefix+h", "alt+left"]

[[keys.command]]
key = "prefix+alt+g"
type = "popup"
command = "lazygit"
description = "git"
width = 90
height = "80%"

[ui]
tab_bar_position = "bottom"
copy_on_select = false
right_click_passthrough_modifier = "ctrl+alt"

[ui.toast]
delivery = "terminal"
quiet_hours = "22:00-07:00"
muted_workspaces = ["scratch"]

[terminal]
default_shell = "/bin/zsh"
shell_mode = "non_login"
new_cwd = "home"

[advanced]
scrollback_limit_bytes = 5000000
"#,
    );
    let loaded = load(&path).unwrap();
    assert_eq!(loaded.warnings, Vec::<String>::new());
    let c = loaded.config;
    assert_eq!(c.keys.prefix, "ctrl+a");
    assert_eq!(c.keys.bindings["split_vertical"], vec!["prefix+|"]);
    assert_eq!(c.keys.bindings["close_pane"], Vec::<String>::new());
    assert_eq!(
        c.keys.bindings["focus_pane_left"],
        vec!["prefix+h", "alt+left"]
    );
    assert_eq!(c.keys.command.len(), 1);
    assert_eq!(c.keys.command[0].key, "prefix+alt+g");
    assert_eq!(
        c.keys.command[0].kind,
        CommandKind::Popup {
            width: Some(termada_config::PopupSize::Cells(90)),
            height: Some(termada_config::PopupSize::Percent(80)),
        }
    );
    assert_eq!(c.keys.command[0].command, "lazygit");
    assert_eq!(c.keys.command[0].description.as_deref(), Some("git"));
    assert_eq!(c.ui.tab_bar_position, TabBarPosition::Bottom);
    assert!(!c.ui.copy_on_select);
    assert_eq!(
        c.ui.right_click_passthrough_modifier,
        Some(termada_proto::Mods::CTRL | termada_proto::Mods::ALT)
    );
    assert_eq!(c.ui.toast.delivery, ToastDelivery::Terminal);
    assert_eq!(
        c.ui.toast.quiet_hours,
        Some(QuietHours {
            start_min: 22 * 60,
            end_min: 7 * 60
        })
    );
    assert_eq!(c.ui.toast.muted_workspaces, vec!["scratch"]);
    assert_eq!(c.terminal.default_shell, "/bin/zsh");
    assert_eq!(c.terminal.shell_mode, ShellMode::NonLogin);
    assert_eq!(c.terminal.new_cwd, NewCwd::Home);
    assert_eq!(c.advanced.scrollback_limit_bytes, 5_000_000);
}

#[test]
fn unknown_keys_warn_and_keep_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(
        dir.path(),
        "[ui]\nmade_up = \"cyan\"\nconfirm_close = false\n\n[experimental]\nallow_nested = true\n",
    );
    let loaded = load(&path).unwrap();
    assert!(!loaded.config.ui.confirm_close);
    assert!(
        loaded.warnings.iter().any(|w| w.contains("ui.made_up")),
        "{:?}",
        loaded.warnings
    );
    assert!(
        loaded.warnings.iter().any(|w| w.contains("experimental")),
        "{:?}",
        loaded.warnings
    );
    assert_eq!(loaded.config.ui.sidebar_width, 30);
}

#[test]
fn bad_value_names_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(dir.path(), "[ui]\ntab_bar_position = \"left\"\n");
    let err = load(&path).unwrap_err();
    match &err {
        ConfigError::Value { key, .. } => assert_eq!(key, "ui.tab_bar_position"),
        other => panic!("expected a value error, got {other:?}"),
    }
    let text = err.to_string();
    assert!(text.contains("left") && text.contains("bottom"), "{text}");
    assert!(
        text.contains(&path.display().to_string()),
        "names the file: {text}"
    );
}

#[test]
fn broken_toml_says_where() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(dir.path(), "[ui\n");
    let err = load(&path).unwrap_err();
    assert!(matches!(err, ConfigError::Parse { .. }), "{err:?}");
    assert!(err.to_string().contains("config.toml"), "{err}");
}

/// Regression: a sidebar narrower than the window ever draws loaded
/// without a word, and the window widened it to 18 anyway.
#[test]
fn a_sidebar_narrower_than_18_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(dir.path(), "[ui]\nsidebar_width = 12\n");
    let err = load(&path).unwrap_err();
    assert!(err.to_string().contains("at least 18"), "{err}");
}

#[test]
fn config_path_prefers_termada_home() {
    let env = |vars: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            vars.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| OsString::from(v))
        }
    };
    assert_eq!(
        config_path_from(env(&[("TERMADA_HOME", "/x"), ("HOME", "/h")])),
        Some(PathBuf::from("/x/config.toml"))
    );
    assert_eq!(
        config_path_from(env(&[("XDG_CONFIG_HOME", "/c"), ("HOME", "/h")])),
        Some(PathBuf::from("/c/termada/config.toml"))
    );
    assert_eq!(
        config_path_from(env(&[("HOME", "/h")])),
        Some(PathBuf::from("/h/.config/termada/config.toml"))
    );
    assert_eq!(config_path_from(env(&[])), None);
}

#[test]
fn shift_is_a_passthrough_modifier() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(
        dir.path(),
        "[ui]\nright_click_passthrough_modifier = \"shift\"\n",
    );
    let loaded = load(&path).unwrap();
    let mods = loaded.config.ui.right_click_passthrough_modifier.unwrap();
    assert_eq!(mods, termada_proto::Mods::SHIFT);
}

#[test]
fn review_bases_are_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(
        dir.path(),
        "[review.bases]\n\"~/code/app\" = \"dev\"\n\"/srv/api\" = \"main\"\n",
    );
    let loaded = load(&path).unwrap();
    let bases = &loaded.config.review.bases;
    assert_eq!(
        bases.get(Path::new("~/code/app")).map(String::as_str),
        Some("dev")
    );
    assert_eq!(
        bases.get(Path::new("/srv/api")).map(String::as_str),
        Some("main")
    );
    let bad = write(dir.path(), "[review.bases]\n\"relative\" = \"dev\"\n");
    assert!(matches!(load(&bad), Err(ConfigError::Value { key, .. }) if key == "review.bases"));
}

#[test]
fn checkpoint_limits_are_read() {
    let dir = tempfile::tempdir().unwrap();
    let defaults = load(&write(dir.path(), "")).unwrap().config.review;
    assert_eq!(
        (defaults.checkpoint_days, defaults.checkpoint_max_mb),
        (30, 2048)
    );
    let path = write(
        dir.path(),
        "[review]\ncheckpoint_days = 7\ncheckpoint_max_mb = 100\n",
    );
    let review = load(&path).unwrap().config.review;
    assert_eq!((review.checkpoint_days, review.checkpoint_max_mb), (7, 100));
    let bad = write(dir.path(), "[review]\ncheckpoint_days = \"week\"\n");
    assert!(
        matches!(load(&bad), Err(ConfigError::Value { key, .. }) if key == "review.checkpoint_days")
    );
}

const STORES: &str = r#"
[[archive.store]]
name = "r2"
kind = "r2"
bucket = "b"
account = "acc"

[[archive.store]]
name = "s3"
kind = "s3"
bucket = "c"
region = "eu-west-1"
profile = "work"
prefix = "agents/"
"#;

#[test]
fn archive_stores_and_rules_parse() {
    let dir = tempfile::tempdir().unwrap();
    let text = format!(
        "{STORES}\n[archive]\nsend_to = [\"r2\"]\n\n[archive.projects.\"~/code/client\"]\nsend_to = [\"s3\", \"r2\"]\n"
    );
    let loaded = load(&write(dir.path(), &text)).unwrap();
    assert_eq!(loaded.warnings, Vec::<String>::new());
    let archive = &loaded.config.archive;
    let r2 = archive.store("r2").unwrap();
    assert_eq!(r2.kind, StoreKind::R2);
    assert_eq!(r2.account.as_deref(), Some("acc"));
    assert_eq!(r2.prefix, "termada/");
    let s3 = archive.store("s3").unwrap();
    assert_eq!(s3.kind, StoreKind::S3);
    assert_eq!(s3.region.as_deref(), Some("eu-west-1"));
    assert_eq!(s3.profile.as_deref(), Some("work"));
    assert_eq!(s3.prefix, "agents/");
    let home = Path::new("/home/u");
    assert_eq!(
        archive
            .rule_for(Path::new("/home/u/code/client/api"), home)
            .stores,
        vec!["s3", "r2"]
    );
    assert_eq!(
        archive
            .rule_for(Path::new("/home/u/code/clientele"), home)
            .stores,
        vec!["r2"]
    );
    assert!(
        load(&write(dir.path(), ""))
            .unwrap()
            .config
            .archive
            .default
            .stores
            .is_empty()
    );
}

#[test]
fn archive_rules_keep_local_days() {
    let dir = tempfile::tempdir().unwrap();
    let text = format!(
        "{STORES}\n[archive]\nsend_to = [\"r2\"]\nkeep_local_days = 30\nfree_transcripts = true\nauto_archive_days = 14\nauto_archive_merged = true\n\n[archive.projects.\"/srv\"]\nsend_to = [\"s3\"]\nkeep_local_days = 0\n"
    );
    let loaded = load(&write(dir.path(), &text)).unwrap();
    assert_eq!(loaded.warnings, Vec::<String>::new());
    let archive = &loaded.config.archive;
    assert_eq!(archive.default.keep_local_days, Some(30));
    assert!(archive.default.free_transcripts);
    assert_eq!(archive.default.auto_archive_days, Some(14));
    assert!(archive.default.auto_archive_merged);
    assert!(
        !archive
            .rule_for(Path::new("/srv/x"), Path::new("/h"))
            .free_transcripts
    );
    let home = Path::new("/home/u");
    assert_eq!(
        archive.rule_for(Path::new("/srv/x"), home).keep_local_days,
        Some(0)
    );
    let refused = load(&write(dir.path(), "[archive]\nkeep_local_days = -1\n"));
    match refused {
        Err(ConfigError::Value { key, .. }) => assert_eq!(key, "archive.keep_local_days"),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn archive_config_errors_name_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let cases = [
        (format!("{STORES}\n[archive]\nsend_to = [\"nope\"]\n"), "archive.send_to", "nope"),
        (
            format!("{STORES}\n[archive.projects.\"/srv\"]\nsend_to = [\"r2\", \"s3\", \"r2\"]\n"),
            "archive.projects",
            "one or two stores",
        ),
        (
            "[[archive.store]]\nname = \"x\"\nkind = \"other\"\nendpoint = \"http://h\"\n".into(),
            "archive.store",
            "bucket",
        ),
        (
            "[[archive.store]]\nname = \"x\"\nkind = \"r2\"\nbucket = \"b\"\n".into(),
            "archive.store",
            "account",
        ),
        (
            "[[archive.store]]\nname = \"x\"\nkind = \"b2\"\nbucket = \"b\"\n".into(),
            "archive.store",
            "region",
        ),
        (
            "[[archive.store]]\nname = \"x\"\nkind = \"s3\"\nbucket = \"b\"\n".into(),
            "archive.store",
            "region",
        ),
        (
            "[[archive.store]]\nname = \"x\"\nkind = \"other\"\nbucket = \"b\"\n".into(),
            "archive.store",
            "endpoint",
        ),
        (format!("{STORES}{STORES}"), "archive.store", "two stores"),
        (
            "[[archive.store]]\nname = \"My Store\"\nkind = \"s3\"\nbucket = \"b\"\nregion = \"r\"\n"
                .into(),
            "archive.store",
            "My Store",
        ),
    ];
    for (text, want_key, want) in cases {
        match load(&write(dir.path(), &text)) {
            Err(ConfigError::Value { key, message, .. }) => {
                assert_eq!(key, want_key, "{text}");
                assert!(message.contains(want), "{message} for {text}");
            }
            other => panic!("an error expected for {text}, got {other:?}"),
        }
    }
}

#[test]
fn quiet_after_minutes_defaults_to_ten_and_zero_turns_it_off() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(dir.path(), "[ui]\nconfirm_close = true\n");
    let loaded = load(&path).unwrap();
    assert_eq!(loaded.config.ui.quiet_after_minutes, 10);
    let path = write(dir.path(), "[ui]\nquiet_after_minutes = 0\n");
    let loaded = load(&path).unwrap();
    assert_eq!(loaded.config.ui.quiet_after_minutes, 0);
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
}

#[test]
fn saving_a_linked_config_keeps_the_link() {
    let dir = tempfile::tempdir().unwrap();
    let kept = write(dir.path(), "[ui]\n");
    let link = dir.path().join("linked.toml");
    std::os::unix::fs::symlink(&kept, &link).unwrap();
    save(&link, "[keys]\nprefix = \"ctrl+a\"\n").unwrap();
    assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
    assert_eq!(
        std::fs::read_to_string(&kept).unwrap(),
        "[keys]\nprefix = \"ctrl+a\"\n"
    );
}
