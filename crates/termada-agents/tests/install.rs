//! Installing the Claude Code integration into a settings file, against
//! temporary files only.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::OsString;
use std::fs;
use std::path::Path;

use termada_agents::install::{
    Connection, IntegrationStatus, connection, install, remove, status, untracked,
};

/// A user's settings: comments, trailing commas, their own hooks.
/// The termada the installed hook script runs outside a Termada pane.
const BIN: &str = "/opt/termada/bin/termada";

const USER_SETTINGS: &str = r#"{
  // Model and permissions are mine.
  "model": "opus",
  "permissions": {
    "allow": ["Bash(git status)"], // read-only git
  },
  "hooks": {
    /* Guard every shell command. */
    "PreToolUse": [
      {
        "matcher": "Bash",
        "hooks": [
          { "type": "command", "command": "dcg", "timeout": 5 }
        ]
      }
    ],
    "Stop": [
      {
        "hooks": [
          { "type": "command", "command": "notify-send done" } // ping me
        ]
      },
    ],
  },
}
"#;

/// An environment with nothing set.
fn no_env(_: &str) -> Option<OsString> {
    None
}

fn hooks_for<'a>(value: &'a serde_json::Value, event: &str) -> Vec<&'a str> {
    value["hooks"][event]
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .flat_map(|e| e["hooks"].as_array().unwrap())
                .map(|h| h["command"].as_str().unwrap())
                .collect()
        })
        .unwrap_or_default()
}

fn parse(path: &Path) -> serde_json::Value {
    let text = fs::read_to_string(path).unwrap();
    jsonc_parser::parse_to_serde_value::<serde_json::Value>(&text, &Default::default()).unwrap()
}

#[test]
fn install_preserves_user_hooks_and_comments() {
    let dir = tempfile::tempdir().unwrap();
    let settings = dir.path().join("settings.json");
    fs::write(&settings, USER_SETTINGS).unwrap();
    assert_eq!(
        status("claude", &settings, Path::new(BIN)).unwrap(),
        IntegrationStatus::NotInstalled
    );

    let record = install("claude", &settings, &no_env, Path::new(BIN)).unwrap();
    let text = fs::read_to_string(&settings).unwrap();
    for comment in [
        "// Model and permissions are mine.",
        "// read-only git",
        "/* Guard every shell command. */",
        "// ping me",
    ] {
        assert!(text.contains(comment), "lost {comment:?}:\n{text}");
    }
    let value = parse(&settings);
    let pre = hooks_for(&value, "PreToolUse");
    assert_eq!(pre[0], "dcg");
    assert!(pre[1].contains("termada-agent-state.sh"), "{pre:?}");
    assert_eq!(value["hooks"]["PreToolUse"][2]["matcher"], "^Bash$");
    assert!(pre[2].contains("termada-agent-state.sh"), "{pre:?}");
    let stop = hooks_for(&value, "Stop");
    assert_eq!(stop[0], "notify-send done");
    assert!(stop[1].contains("termada-agent-state.sh"), "{stop:?}");
    for event in [
        "SessionStart",
        "UserPromptSubmit",
        "PermissionRequest",
        "PostToolUse",
        "PostToolUseFailure",
        "StopFailure",
        "SessionEnd",
        "SubagentStart",
        "SubagentStop",
    ] {
        assert_eq!(hooks_for(&value, event).len(), 1, "{event}: {text}");
    }
    assert!(record.script.exists());
    assert_eq!(record.hooks.len(), 12);
    assert!(matches!(
        status("claude", &settings, Path::new(BIN)).unwrap(),
        IntegrationStatus::Installed
    ));

    // Installing again adds nothing.
    let again = install("claude", &settings, &no_env, Path::new(BIN)).unwrap();
    assert_eq!(fs::read_to_string(&settings).unwrap(), text);
    assert!(again.hooks.is_empty());

    remove(&record).unwrap();
    assert_eq!(fs::read_to_string(&settings).unwrap(), USER_SETTINGS);
    assert!(!record.script.exists());
    assert_eq!(
        status("claude", &settings, Path::new(BIN)).unwrap(),
        IntegrationStatus::NotInstalled
    );
}

#[test]
fn install_into_settings_without_hooks_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let settings = dir.path().join("settings.json");
    let original = "{\n  \"model\": \"opus\"\n}\n";
    fs::write(&settings, original).unwrap();
    let record = install("claude", &settings, &no_env, Path::new(BIN)).unwrap();
    assert_eq!(hooks_for(&parse(&settings), "Stop").len(), 1);
    remove(&record).unwrap();
    assert_eq!(fs::read_to_string(&settings).unwrap(), original);
}

#[test]
fn install_creates_missing_settings_and_remove_deletes_them() {
    let dir = tempfile::tempdir().unwrap();
    let settings = dir.path().join("claude/settings.json");
    let record = install("claude", &settings, &no_env, Path::new(BIN)).unwrap();
    assert_eq!(hooks_for(&parse(&settings), "SessionStart").len(), 1);
    remove(&record).unwrap();
    assert!(!settings.exists());
}

#[test]
fn unknown_agent_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let err = install(
        "nope",
        &dir.path().join("settings.json"),
        &no_env,
        Path::new(BIN),
    )
    .unwrap_err();
    assert!(err.to_string().contains("nope"), "{err}");
}

#[test]
fn remove_without_a_record_takes_only_termada_hooks() {
    let dir = tempfile::tempdir().unwrap();
    let settings = dir.path().join("settings.json");
    fs::write(&settings, USER_SETTINGS).unwrap();
    let record = install("claude", &settings, &no_env, Path::new(BIN)).unwrap();
    // The record is lost; remove still finds every Termada entry.
    remove(&untracked("claude", &settings).unwrap()).unwrap();
    let value = parse(&settings);
    assert_eq!(hooks_for(&value, "Stop"), ["notify-send done"]);
    assert_eq!(hooks_for(&value, "PreToolUse"), ["dcg"]);
    let text = fs::read_to_string(&settings).unwrap();
    assert!(!text.contains("termada-agent-state"), "{text}");
    assert!(!record.script.exists());
    assert_eq!(
        status("claude", &settings, Path::new(BIN)).unwrap(),
        IntegrationStatus::NotInstalled
    );
}

#[test]
fn install_keeps_a_symlinked_settings_file_linked() {
    // Dotfile managers link the settings file to a file kept elsewhere.
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("dotfiles/settings.json");
    fs::create_dir_all(real.parent().unwrap()).unwrap();
    fs::write(&real, USER_SETTINGS).unwrap();
    let config = dir.path().join("claude");
    fs::create_dir_all(&config).unwrap();
    let settings = config.join("settings.json");
    std::os::unix::fs::symlink(&real, &settings).unwrap();

    let record = install("claude", &settings, &no_env, Path::new(BIN)).unwrap();
    assert!(
        fs::symlink_metadata(&settings).unwrap().is_symlink(),
        "install replaced the link with a file"
    );
    assert_eq!(hooks_for(&parse(&real), "Stop").len(), 2);
    assert!(record.script.starts_with(&config), "{:?}", record.script);

    remove(&record).unwrap();
    assert!(fs::symlink_metadata(&settings).unwrap().is_symlink());
    assert_eq!(fs::read_to_string(&real).unwrap(), USER_SETTINGS);
}

fn timeouts(value: &serde_json::Value, event: &str) -> Vec<u64> {
    value["hooks"][event]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|e| e["hooks"].as_array().unwrap())
        .filter(|h| h["command"].as_str().unwrap().contains("termada"))
        .map(|h| h["timeout"].as_u64().unwrap())
        .collect()
}

#[test]
fn install_sets_permission_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let settings = dir.path().join("settings.json");
    install("claude", &settings, &no_env, Path::new(BIN)).unwrap();
    let value = parse(&settings);
    assert_eq!(timeouts(&value, "PermissionRequest"), [3900]);
    for event in ["SessionStart", "UserPromptSubmit", "PostToolUse", "Stop"] {
        assert_eq!(timeouts(&value, event), [10], "{event}");
    }

    // Regression: an install from before the hook waited has the short
    // timeout, and status, which read only a version number in the script,
    // called it current. Status now asks whether installing again would
    // change anything; a reinstall raises the timeout.
    let text =
        fs::read_to_string(&settings)
            .unwrap()
            .replacen("\"timeout\": 3900", "\"timeout\": 10", 1);
    fs::write(&settings, &text).unwrap();
    assert_eq!(
        status("claude", &settings, Path::new(BIN)).unwrap(),
        IntegrationStatus::Outdated
    );
    let record = install("claude", &settings, &no_env, Path::new(BIN)).unwrap();
    assert!(record.hooks.is_empty(), "{record:?}");
    assert_eq!(timeouts(&parse(&settings), "PermissionRequest"), [3900]);
    assert_eq!(
        status("claude", &settings, Path::new(BIN)).unwrap(),
        IntegrationStatus::Installed
    );
}

/// A Codex home with the user's own hook and a commented config.
const CODEX_HOOKS: &str = r#"{
  "hooks": {
    "PreToolUse": [
      { "hooks": [{ "type": "command", "command": "my-guard", "timeout": 5 }] }
    ]
  }
}
"#;

const CODEX_CONFIG: &str = r#"# My Codex settings.
model = "model-x"   # keep this

[features]
# web search on
web_search = true

[projects."/home/dev/project"]
trust_level = "trusted"
"#;

#[test]
fn install_keeps_user_hooks_and_config() {
    let home = tempfile::tempdir().unwrap();
    let hooks = home.path().join("hooks.json");
    let config = home.path().join("config.toml");
    fs::write(&hooks, CODEX_HOOKS).unwrap();
    fs::write(&config, CODEX_CONFIG).unwrap();

    let record = install("codex", &hooks, &no_env, Path::new(BIN)).unwrap();
    let value = parse(&hooks);
    assert_eq!(hooks_for(&value, "PreToolUse")[0], "my-guard");
    for event in [
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PermissionRequest",
        "PostToolUse",
        "Stop",
        "Interrupt",
        "SessionEnd",
    ] {
        let ours = hooks_for(&value, event);
        assert!(
            ours.iter().any(|c| c.contains("termada-agent-state.sh")),
            "{event}: {ours:?}"
        );
        let wait = if matches!(event, "Interrupt" | "SessionEnd") {
            3
        } else {
            10
        };
        assert_eq!(timeouts(&value, event), [wait], "{event}");
    }
    let script = fs::read_to_string(home.path().join("termada-agent-state.sh")).unwrap();
    assert!(script.contains("pane hook codex"), "{script}");
    let text = fs::read_to_string(&config).unwrap();
    assert_eq!(text.matches("hooks = true").count(), 1, "{text}");
    for line in CODEX_CONFIG.lines() {
        assert!(text.contains(line), "lost {line:?}:\n{text}");
    }
    let parsed: toml::Table = text.parse().unwrap();
    assert_eq!(parsed["features"]["hooks"].as_bool(), Some(true));
    assert!(matches!(
        status("codex", &hooks, Path::new(BIN)).unwrap(),
        IntegrationStatus::Installed
    ));

    // Installing again adds nothing.
    let again = install("codex", &hooks, &no_env, Path::new(BIN)).unwrap();
    assert!(
        again.hooks.is_empty() && again.features.is_none(),
        "{again:?}"
    );
    assert_eq!(fs::read_to_string(&config).unwrap(), text);

    remove(&record).unwrap();
    assert_eq!(fs::read_to_string(&hooks).unwrap(), CODEX_HOOKS);
    assert_eq!(fs::read_to_string(&config).unwrap(), CODEX_CONFIG);
    assert!(!home.path().join("termada-agent-state.sh").exists());
}

#[test]
fn codex_install_without_a_config_creates_and_removes_it() {
    let home = tempfile::tempdir().unwrap();
    let hooks = home.path().join("hooks.json");
    let record = install("codex", &hooks, &no_env, Path::new(BIN)).unwrap();
    let config = home.path().join("config.toml");
    assert_eq!(
        fs::read_to_string(&config).unwrap(),
        "[features]\nhooks = true\n"
    );
    remove(&record).unwrap();
    assert!(!config.exists() && !hooks.exists());
}

/// Regression: Codex 0.166 caps its `SessionEnd` and `Interrupt` hooks at
/// 3 seconds and warned "clamping … hook timeout to 3s" at every start,
/// since Termada gave them 10.
#[test]
fn codex_hooks_stay_within_codex_timeouts() {
    let home = tempfile::tempdir().unwrap();
    let hooks = home.path().join("hooks.json");
    install("codex", &hooks, &no_env, Path::new(BIN)).unwrap();
    let value = parse(&hooks);
    for event in ["SessionEnd", "Interrupt"] {
        let entries = value["hooks"][event].as_array().unwrap();
        for hook in entries.iter().flat_map(|e| e["hooks"].as_array().unwrap()) {
            let timeout = hook["timeout"].as_u64().unwrap();
            assert!(timeout <= 3, "{event} waits {timeout}s");
        }
    }
}

/// Droid's settings with a comment and the user's own session hook.
const DROID_SETTINGS: &str = r#"{
  // mine
  "hooks": {
    "SessionStart": [
      { "hooks": [{ "type": "command", "command": "echo hi" }] }
    ]
  }
}
"#;

#[test]
fn droid_install_adds_session_hook() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join(".factory");
    fs::create_dir(&dir).unwrap();
    let settings = dir.join("settings.json");
    fs::write(&settings, DROID_SETTINGS).unwrap();

    let record = install("droid", &settings, &no_env, Path::new(BIN)).unwrap();
    let text = fs::read_to_string(&settings).unwrap();
    assert!(text.contains("// mine"), "{text}");
    let value = parse(&settings);
    let script = dir.join("hooks/termada-agent-state.sh");
    assert_eq!(
        hooks_for(&value, "SessionStart"),
        ["echo hi", &format!("sh '{}' session", script.display())]
    );
    assert_eq!(timeouts(&value, "SessionStart"), [10]);
    assert!(
        fs::read_to_string(&script)
            .unwrap()
            .contains("pane hook droid \"$@\"")
    );
    assert_eq!(
        status("droid", &settings, Path::new(BIN)).unwrap(),
        IntegrationStatus::Installed
    );

    install("droid", &settings, &no_env, Path::new(BIN)).unwrap();
    assert_eq!(fs::read_to_string(&settings).unwrap(), text);

    remove(&record).unwrap();
    assert_eq!(fs::read_to_string(&settings).unwrap(), DROID_SETTINGS);
    assert!(!script.exists());
    assert!(!dir.join("hooks").exists());
}

#[test]
fn letta_hook_is_quiet() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join(".letta");
    fs::create_dir(&dir).unwrap();
    let settings = dir.join("settings.json");
    install("letta", &settings, &no_env, Path::new(BIN)).unwrap();
    let value = parse(&settings);
    let hook = &value["hooks"]["SessionStart"][0]["hooks"][0];
    assert_eq!(hook["quiet"], true, "{value}");
    assert_eq!(hook["timeout"], 10_000);
    let qwen = home.path().join(".qwen");
    fs::create_dir(&qwen).unwrap();
    install("qwen", &qwen.join("settings.json"), &no_env, Path::new(BIN)).unwrap();
    let value = parse(&qwen.join("settings.json"));
    assert_eq!(value["hooks"]["SessionStart"][0]["matcher"], "*");
    assert_eq!(
        value["hooks"]["SessionStart"][0]["hooks"][0]["timeout"],
        10_000
    );
}

#[test]
fn missing_agent_folder_refuses() {
    let home = tempfile::tempdir().unwrap();
    let settings = home.path().join(".config/devin/config.json");
    let err = install("devin", &settings, &no_env, Path::new(BIN)).unwrap_err();
    assert!(err.to_string().contains("install devin first"), "{err}");
    assert!(!home.path().join(".config").exists());
}

#[test]
fn settings_file_follows_env() {
    use std::ffi::OsString;
    use termada_agents::install::settings_file;
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| OsString::from(v))
        }
    };
    let qwen = env(&[("HOME", "/h"), ("QWEN_HOME", "/x")]);
    assert_eq!(
        settings_file("qwen", &qwen).unwrap(),
        Path::new("/x/settings.json")
    );
    let xdg = env(&[("HOME", "/h"), ("XDG_CONFIG_HOME", "/c")]);
    assert_eq!(
        settings_file("devin", &xdg).unwrap(),
        Path::new("/c/devin/config.json")
    );
    let plain = env(&[("HOME", "/h"), ("QWEN_HOME", "")]);
    assert_eq!(
        settings_file("devin", &plain).unwrap(),
        Path::new("/h/.config/devin/config.json")
    );
    assert_eq!(
        settings_file("qwen", &plain).unwrap(),
        Path::new("/h/.qwen/settings.json")
    );
    let tilde = env(&[("HOME", "/h"), ("CLAUDE_CONFIG_DIR", "~/claude-b")]);
    assert_eq!(
        settings_file("claude", &tilde).unwrap(),
        Path::new("/h/claude-b/settings.json")
    );
}

/// Regression: OpenCode and Kilo were installed under `~/.config` even
/// when `XDG_CONFIG_HOME` named another folder, where they never looked.
/// Adapted from Herdr's `src/integration/env.rs` (Copyright Herdr
/// contributors, Apache-2.0; see NOTICE).
#[test]
fn opencode_and_kilo_follow_xdg_config_home() {
    use std::ffi::OsString;
    use termada_agents::install::settings_file;
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| OsString::from(v))
        }
    };
    let xdg = env(&[("HOME", "/h"), ("XDG_CONFIG_HOME", "/c")]);
    assert!(settings_file("kilo", &xdg).unwrap().starts_with("/c/kilo"));
    assert!(
        settings_file("opencode", &xdg)
            .unwrap()
            .starts_with("/c/opencode")
    );
    let own = env(&[
        ("HOME", "/h"),
        ("XDG_CONFIG_HOME", "/c"),
        ("OPENCODE_CONFIG_DIR", "/o"),
    ]);
    assert!(settings_file("opencode", &own).unwrap().starts_with("/o"));
    let plain = env(&[("HOME", "/h")]);
    assert!(
        settings_file("kilo", &plain)
            .unwrap()
            .starts_with("/h/.config/kilo")
    );
}

/// Installs `agent` into `file` (whose folder exists) holding `original`,
/// checks the result with `check`, installs again, removes, and checks the
/// file is back byte for byte.
fn round_trip(agent: &str, file: &Path, original: &str, check: impl Fn(&serde_json::Value)) {
    fs::write(file, original).unwrap();
    let record = install(agent, file, &no_env, Path::new(BIN)).unwrap();
    let text = fs::read_to_string(file).unwrap();
    assert!(
        text.contains("// mine"),
        "{agent} lost the comment:\n{text}"
    );
    check(&parse(file));
    assert!(matches!(
        status(agent, file, Path::new(BIN)).unwrap(),
        IntegrationStatus::Installed
    ));
    install(agent, file, &no_env, Path::new(BIN)).unwrap();
    assert_eq!(fs::read_to_string(file).unwrap(), text, "{agent} twice");
    remove(&record).unwrap();
    assert_eq!(
        fs::read_to_string(file).unwrap(),
        original,
        "{agent} remove"
    );
    assert_eq!(
        status(agent, file, Path::new(BIN)).unwrap(),
        IntegrationStatus::NotInstalled
    );
}

/// An agent folder `name` in a fresh home.
fn agent_dir(home: &Path, name: &str) -> std::path::PathBuf {
    let dir = home.join(name);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn copilot_direct_round_trip() {
    let home = tempfile::tempdir().unwrap();
    let dir = agent_dir(home.path(), ".copilot");
    let original = r#"{
  // mine
  "hooks": { "SessionStart": [{ "type": "command", "bash": "echo hi" }] }
}
"#;
    let script = dir.join("hooks/termada-agent-state.sh");
    round_trip("copilot", &dir.join("settings.json"), original, |v| {
        let entries = v["hooks"]["SessionStart"].as_array().unwrap();
        assert_eq!(entries[0]["bash"], "echo hi");
        assert_eq!(entries[1]["type"], "command");
        assert_eq!(entries[1]["bash"], format!("sh '{}'", script.display()));
        assert_eq!(entries[1]["timeoutSec"], 10);
    });
}

#[test]
fn cursor_simple_round_trip() {
    let home = tempfile::tempdir().unwrap();
    let dir = agent_dir(home.path(), ".cursor");
    let original = r#"{
  "version": 1,
  // mine
  "hooks": { "sessionStart": [{ "command": "echo hi" }] }
}
"#;
    let script = dir.join("termada-agent-state.sh");
    round_trip("cursor", &dir.join("hooks.json"), original, |v| {
        let entries = v["hooks"]["sessionStart"].as_array().unwrap();
        assert_eq!(entries[0]["command"], "echo hi");
        assert_eq!(
            entries[1],
            serde_json::json!({ "command": format!("sh '{}' session", script.display()) })
        );
    });
}

#[test]
fn cursor_new_file_has_version() {
    let home = tempfile::tempdir().unwrap();
    let dir = agent_dir(home.path(), ".cursor");
    let file = dir.join("hooks.json");
    let record = install("cursor", &file, &no_env, Path::new(BIN)).unwrap();
    assert_eq!(parse(&file)["version"], 1);
    remove(&record).unwrap();
    assert!(!file.exists());
}

#[test]
fn mastracode_flat_round_trip() {
    let home = tempfile::tempdir().unwrap();
    let dir = agent_dir(home.path(), ".mastracode");
    let original = r#"{
  // mine
  "Stop": [{ "type": "command", "command": "echo bye", "timeout": 5 }]
}
"#;
    let script = dir.join("hooks/termada-agent-state.sh");
    round_trip("mastracode", &dir.join("hooks.json"), original, |v| {
        let stop = v["Stop"].as_array().unwrap();
        assert_eq!(stop[0]["command"], "echo bye");
        assert_eq!(
            stop[1]["command"],
            format!("sh '{}' stop", script.display())
        );
        assert_eq!(stop[1]["timeout"], 10_000);
        assert_eq!(stop[1]["description"], "Report agent state to Termada");
        assert_eq!(
            v["PermissionRequest"][0]["command"],
            format!("sh '{}' blocked", script.display())
        );
        assert_eq!(
            v["PostToolUse"][0]["matcher"],
            serde_json::json!({
                "tool_name": "^(write_file|string_replace_lsp|ast_smart_edit|delete_file)$"
            })
        );
        assert_eq!(v.as_object().unwrap().len(), 12, "{v}");
        assert!(v.get("hooks").is_none());
    });
}

#[test]
fn agy_named_block_round_trip() {
    let home = tempfile::tempdir().unwrap();
    let dir = agent_dir(home.path(), ".gemini/config");
    let original = r#"{
  // mine
  "guard": { "PreToolUse": [{ "matcher": "*", "hooks": [{ "type": "command", "command": "dcg" }] }] }
}
"#;
    let script = dir.join("hooks/termada-agent-state.sh");
    round_trip("agy", &dir.join("hooks.json"), original, |v| {
        assert_eq!(v["guard"]["PreToolUse"][0]["hooks"][0]["command"], "dcg");
        let run = |action: &str| {
            serde_json::json!({
                "type": "command",
                "command": format!("sh '{}' {action}", script.display()),
                "timeout": 10,
            })
        };
        let edits = |action: &str| serde_json::json!({ "matcher": "^(write_file|edit_file)$", "hooks": [run(action)] });
        assert_eq!(
            v["termada"],
            serde_json::json!({
                "PreInvocation": [run("session"), run("prompt")],
                "PreToolUse": [edits("editing")],
                "PostToolUse": [edits("edited")],
                "Stop": [run("stop")],
            })
        );
    });
}

#[test]
fn kimi_block_round_trip() {
    let home = tempfile::tempdir().unwrap();
    let dir = agent_dir(home.path(), ".kimi-code");
    let config = dir.join("config.toml");
    let original = "# my settings\nmodel = \"k2\"\n\n[[hooks]]\nevent = \"Stop\"\ncommand = \"notify-send done\"\n";
    fs::write(&config, original).unwrap();

    let record = install("kimi", &config, &no_env, Path::new(BIN)).unwrap();
    let text = fs::read_to_string(&config).unwrap();
    assert!(text.starts_with(original), "{text}");
    let block = &text[original.len()..];
    assert!(
        block.starts_with("\n# >>> termada kimi integration\n[[hooks]]\n"),
        "{block}"
    );
    assert!(
        block.ends_with("# <<< termada kimi integration\n"),
        "{block}"
    );
    let script = dir.join("hooks/termada-agent-state.sh");
    let value: toml::Value = toml::from_str(&text).unwrap();
    let hooks = value["hooks"].as_array().unwrap();
    assert_eq!(hooks.len(), 16);
    assert_eq!(hooks[1]["event"].as_str(), Some("SessionStart"));
    assert_eq!(
        hooks[1]["command"].as_str().unwrap(),
        format!("sh '{}' session", script.display())
    );
    assert_eq!(
        hooks[3]["matcher"].as_str(),
        Some("^(?!AskUserQuestion$).*$")
    );
    assert_eq!(
        hooks[4]["command"].as_str().unwrap(),
        format!("sh '{}' blocked", script.display())
    );
    assert_eq!(hooks[12]["timeout"].as_integer(), Some(10));
    assert!(matches!(
        status("kimi", &config, Path::new(BIN)).unwrap(),
        IntegrationStatus::Installed
    ));

    install("kimi", &config, &no_env, Path::new(BIN)).unwrap();
    assert_eq!(fs::read_to_string(&config).unwrap(), text);
    remove(&record).unwrap();
    assert_eq!(fs::read_to_string(&config).unwrap(), original);
    assert!(!script.exists());
    assert_eq!(
        status("kimi", &config, Path::new(BIN)).unwrap(),
        IntegrationStatus::NotInstalled
    );
}

#[test]
fn grok_owns_its_file() {
    let home = tempfile::tempdir().unwrap();
    let dir = agent_dir(home.path(), ".grok");
    fs::create_dir(dir.join("hooks")).unwrap();
    fs::write(dir.join("hooks/mine.json"), "{}").unwrap();
    let file = dir.join("hooks/termada.json");

    let record = install("grok", &file, &no_env, Path::new(BIN)).unwrap();
    let script = dir.join("hooks/termada-agent-state.sh");
    let written = parse(&file);
    assert_eq!(
        written["hooks"]["SessionStart"],
        serde_json::json!([{ "hooks": [{
            "type": "command",
            "command": format!("sh '{}' session", script.display()),
            "timeout": 10,
        }] }])
    );
    assert_eq!(
        written["hooks"]["PostToolUse"][0]["matcher"],
        "^(write|search_replace|hashline_edit)$"
    );
    assert_eq!(written["hooks"].as_object().unwrap().len(), 7);
    assert!(matches!(
        status("grok", &file, Path::new(BIN)).unwrap(),
        IntegrationStatus::Installed
    ));
    remove(&record).unwrap();
    assert!(!file.exists() && !script.exists());
    assert!(dir.join("hooks/mine.json").exists());

    // A lost record still takes Termada's file.
    install("grok", &file, &no_env, Path::new(BIN)).unwrap();
    remove(&untracked("grok", &file).unwrap()).unwrap();
    assert!(!file.exists());

    let missing = tempfile::tempdir().unwrap();
    let err = install(
        "grok",
        &missing.path().join(".grok/hooks/termada.json"),
        &no_env,
        Path::new(BIN),
    )
    .unwrap_err();
    assert!(err.to_string().contains("install grok first"), "{err}");
}

#[test]
fn pi_plugin_round_trip() {
    let home = tempfile::tempdir().unwrap();
    let dir = agent_dir(home.path(), ".pi/agent");
    fs::create_dir(dir.join("extensions")).unwrap();
    fs::write(dir.join("extensions/mine.ts"), "// mine").unwrap();
    let file = dir.join("extensions/termada-agent-state.ts");
    assert_eq!(
        status("pi", &file, Path::new(BIN)).unwrap(),
        IntegrationStatus::NotInstalled
    );
    let record = install("pi", &file, &no_env, Path::new(BIN)).unwrap();
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains("TERMADA_SOCKET_PATH"), "{text}");
    assert_eq!(
        status("pi", &file, Path::new(BIN)).unwrap(),
        IntegrationStatus::Installed
    );
    install("pi", &file, &no_env, Path::new(BIN)).unwrap();
    remove(&record).unwrap();
    assert!(!file.exists());
    assert!(dir.join("extensions/mine.ts").exists());

    // The extensions folder is made when only the agent's folder exists.
    let fresh = tempfile::tempdir().unwrap();
    let agent = agent_dir(fresh.path(), ".pi/agent");
    let file = agent.join("extensions/termada-agent-state.ts");
    let record = install("pi", &file, &no_env, Path::new(BIN)).unwrap();
    remove(&record).unwrap();
    assert!(!agent.join("extensions").exists());
    let none = tempfile::tempdir().unwrap();
    assert!(
        install(
            "pi",
            &none
                .path()
                .join(".pi/agent/extensions/termada-agent-state.ts"),
            &no_env,
            Path::new(BIN),
        )
        .is_err()
    );
}

#[test]
fn omp_refuses_pi_folder() {
    use std::ffi::OsString;
    use termada_agents::install::settings_file;
    let shared = |name: &str| match name {
        "HOME" => Some(OsString::from("/h")),
        "PI_CODING_AGENT_DIR" => Some(OsString::from("/p")),
        _ => None,
    };
    let err = settings_file("omp", &shared).unwrap_err();
    assert!(err.to_string().contains("same"), "{err}");
    let own = |name: &str| match name {
        "HOME" => Some(OsString::from("/h")),
        "PI_CONFIG_DIR" => Some(OsString::from(".omp-dev")),
        _ => None,
    };
    assert_eq!(
        settings_file("omp", &own).unwrap(),
        Path::new("/h/.omp-dev/agent/extensions/termada-omp-agent-state.ts")
    );
}

#[test]
fn hermes_plugin_round_trip() {
    let home = tempfile::tempdir().unwrap();
    let dir = agent_dir(home.path(), ".hermes");
    let config = dir.join("config.yaml");
    let original = "model: m  # mine\n";
    fs::write(&config, original).unwrap();
    let file = dir.join("plugins/termada-agent-state/__init__.py");
    let record = install("hermes", &file, &no_env, Path::new(BIN)).unwrap();
    assert!(dir.join("plugins/termada-agent-state/plugin.yaml").exists());
    let on = fs::read_to_string(&config).unwrap();
    assert!(on.contains("- termada-agent-state"), "{on}");
    assert!(matches!(
        status("hermes", &file, Path::new(BIN)).unwrap(),
        IntegrationStatus::Installed
    ));
    remove(&record).unwrap();
    assert_eq!(fs::read_to_string(&config).unwrap(), original);
    assert!(!dir.join("plugins").exists());
}

#[test]
fn opencode_round_trip() {
    let home = tempfile::tempdir().unwrap();
    let dir = agent_dir(home.path(), ".config/opencode");
    let tui = dir.join("tui.jsonc");
    let original =
        "{\n  // Keep this comment.\n  \"theme\": \"system\",\n  \"plugin\": [\"example\"],\n}\n";
    fs::write(&tui, original).unwrap();
    let env = |name: &str| (name == "HOME").then(|| home.path().as_os_str().to_owned());
    let file = termada_agents::install::settings_file("opencode", &env).unwrap();
    assert_eq!(file, dir.join("plugins/termada-agent-state.js"));
    let record = install("opencode", &file, &env, Path::new(BIN)).unwrap();
    let files = [
        file.clone(),
        dir.join("termada-tui-session.js"),
        dir.join("termada-opencode/tui.js"),
        dir.join("cli.json"),
    ];
    for f in &files {
        assert!(f.is_file(), "{}", f.display());
    }
    let on = fs::read_to_string(&tui).unwrap();
    assert!(on.contains("// Keep this comment."), "{on}");
    assert_eq!(
        parse(&tui)["plugin"],
        serde_json::json!(["example", "./termada-tui-session.js"])
    );
    assert_eq!(
        parse(&dir.join("cli.json"))["plugins"],
        serde_json::json!(["./termada-opencode"])
    );
    assert_eq!(
        status("opencode", &file, Path::new(BIN)).unwrap(),
        IntegrationStatus::Installed
    );
    install("opencode", &file, &env, Path::new(BIN)).unwrap();
    assert_eq!(fs::read_to_string(&tui).unwrap(), on);
    remove(&record).unwrap();
    assert_eq!(fs::read_to_string(&tui).unwrap(), original);
    for f in &files {
        assert!(!f.exists(), "{}", f.display());
    }
    assert!(!dir.join("plugins").exists());
    assert!(!dir.join("termada-opencode").exists());
    assert_eq!(
        status("opencode", &file, Path::new(BIN)).unwrap(),
        IntegrationStatus::NotInstalled
    );
}

#[test]
fn opencode_remove_without_a_record_leaves_no_folder() {
    let home = tempfile::tempdir().unwrap();
    let dir = agent_dir(home.path(), ".config/opencode");
    let env = |name: &str| (name == "HOME").then(|| home.path().as_os_str().to_owned());
    let file = termada_agents::install::settings_file("opencode", &env).unwrap();
    install("opencode", &file, &env, Path::new(BIN)).unwrap();
    let record = termada_agents::install::untracked("opencode", &file).unwrap();
    remove(&record).unwrap();
    assert!(!dir.join("termada-opencode").exists());
    assert!(dir.is_dir(), "OpenCode's own folder stays");
}

#[test]
fn opencode_waits_for_its_migration() {
    let home = tempfile::tempdir().unwrap();
    let dir = agent_dir(home.path(), ".config/opencode");
    let file = dir.join("plugins/termada-agent-state.js");
    // OpenCode moves tui.json and kv.json into cli.json only while cli.json
    // is missing, so install leaves it missing.
    fs::write(dir.join("tui.json"), "{}").unwrap();
    install("opencode", &file, &no_env, Path::new(BIN)).unwrap();
    assert!(!dir.join("cli.json").exists());
    assert!(dir.join("tui.jsonc").is_file());
    fs::remove_file(dir.join("tui.json")).unwrap();
    let state = agent_dir(home.path(), "state/opencode");
    fs::write(state.join("kv.json"), "{}").unwrap();
    let xdg = home.path().join("state");
    let env = |name: &str| (name == "XDG_STATE_HOME").then(|| xdg.as_os_str().to_owned());
    install("opencode", &file, &env, Path::new(BIN)).unwrap();
    assert!(!dir.join("cli.json").exists());
}

/// Regression: an MCP config that could not be read counted as current,
/// so nothing offered to connect and nothing said why.
#[test]
fn an_unreadable_mcp_config_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().to_path_buf();
    let env =
        move |name: &str| (name == "CLAUDE_CONFIG_DIR").then(|| home.clone().into_os_string());
    let settings = dir.path().join("settings.json");
    install("claude", &settings, &env, Path::new(BIN)).unwrap();
    fs::write(dir.path().join(".claude.json"), "{ not json").unwrap();
    let stands = connection("claude", &settings, &env, Path::new(BIN));
    assert!(stands.is_err(), "{stands:?}");
}

/// Regression: Antigravity creates its MCP settings file empty. Connecting
/// refused it as not a JSON object after adding the hooks, and from then
/// on its connection could not be read, so it was never offered again.
#[test]
fn an_empty_settings_file_counts_as_empty() {
    let home = tempfile::tempdir().unwrap();
    let dir = agent_dir(home.path(), ".gemini/config");
    let hooks = dir.join("hooks.json");
    let mcp = dir.join("mcp_config.json");
    fs::write(&mcp, "").unwrap();
    install("agy", &hooks, &no_env, Path::new(BIN)).unwrap();
    let stands = connection("agy", &hooks, &no_env, Path::new(BIN));
    assert!(matches!(stands, Ok(Connection::Outdated)), "{stands:?}");
    termada_agents::mcp_config::install("agy", &hooks, &no_env, Path::new(BIN)).unwrap();
    assert!(
        parse(&mcp)["mcpServers"]["termada"].is_object(),
        "{}",
        fs::read_to_string(&mcp).unwrap()
    );
}
