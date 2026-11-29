//! `termada config …`: the settings and keys in the config file, as the
//! Settings page shows them, changed the way it changes them
//! (`termada_tui::settings::save`), so every window loads the change.

use anyhow::{Context, anyhow, bail};
use clap::Subcommand;
use serde::Serialize;
use termada_config::catalog::{self, Setting};
use termada_config::{Change, Loaded};
use termada_tui::keymap::{self, Keymap};
use termada_tui::settings;

use crate::client::print_json;

/// `termada config …`.
#[derive(Debug, Subcommand)]
pub enum ConfigCmd {
    /// List every setting and its value; changed ones are marked with *.
    List {
        /// Only what the file changes.
        #[arg(long)]
        changed: bool,
        /// The keys of every action instead.
        #[arg(long)]
        keys: bool,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Print one setting's value: `termada config get ui.pane_borders`.
    Get {
        /// The setting's key, or `keys.<action>`.
        key: String,
    },
    /// Change a setting: `termada config set ui.pane_borders always`, or an
    /// action's keys: `termada config set keys.new_tab "prefix+t, cmd+t"`.
    Set {
        /// The setting's key, or `keys.<action>`.
        key: String,
        /// Its new value: on or off, a number, a name, or text; keys
        /// separated by commas, none for no keys.
        value: String,
    },
    /// Put a setting or an action's keys back to Termada's default.
    Reset {
        /// The setting's key, or `keys.<action>`.
        key: String,
    },
    /// Print the path of the config file in use.
    Path,
    /// Open the config file in `$VISUAL` or `$EDITOR`.
    Edit,
}

/// Runs `termada config …`.
pub fn run(cmd: ConfigCmd) -> anyhow::Result<()> {
    match cmd {
        ConfigCmd::List {
            changed,
            keys,
            json,
        } => list(changed, keys, json),
        ConfigCmd::Get { key } => {
            let (loaded, keymap) = current()?;
            println!("{}", value_of(&loaded, &keymap, &key)?.shown);
            Ok(())
        }
        ConfigCmd::Set { key, value } => {
            let change = parse(&key, &value)?;
            save(&key, change)
        }
        ConfigCmd::Reset { key } => {
            known(&key)?;
            save(&key, Change::Reset)
        }
        ConfigCmd::Path => {
            let source = termada_config::source().ok_or(termada_config::ConfigError::NoFolder)?;
            println!("{}", source.file().display());
            Ok(())
        }
        ConfigCmd::Edit => edit(),
    }
}

/// One setting or action, as listed.
#[derive(Debug, Serialize)]
struct Listed {
    key: String,
    title: String,
    section: &'static str,
    value: serde_json::Value,
    shown: String,
    default: String,
    changed: bool,
}

fn current() -> anyhow::Result<(Loaded, Keymap)> {
    let loaded = termada_config::current()?;
    let path = termada_config::source()
        .map(|s| s.file().to_path_buf())
        .unwrap_or_default();
    let keymap = Keymap::from_config(&loaded.config.keys, &path)?;
    Ok((loaded, keymap))
}

fn setting_listed(loaded: &Loaded, s: &Setting) -> Listed {
    let value = s.value(&loaded.config);
    let default = s.default_value();
    Listed {
        key: s.key.to_owned(),
        title: s.title.to_owned(),
        section: s.section.title(),
        value: serde_json::to_value(&value).unwrap_or_default(),
        shown: s.show(&value),
        default: s.show(&default),
        changed: value != default,
    }
}

fn key_listed(loaded: &Loaded, keymap: &Keymap, named: &keymap::Named) -> Listed {
    let keys = keymap.keys_named(named.name).unwrap_or_default();
    let words = |keys: &[String]| {
        if keys.is_empty() {
            "none".to_owned()
        } else {
            keys.join(", ")
        }
    };
    let defaults: Vec<String> = named.defaults.iter().map(|k| (*k).to_owned()).collect();
    Listed {
        key: format!("keys.{}", named.name),
        title: named.title.clone(),
        section: "Keys",
        value: serde_json::to_value(keys).unwrap_or_default(),
        shown: words(keys),
        default: words(&defaults),
        changed: loaded.config.keys.bindings.contains_key(named.name),
    }
}

fn list(changed: bool, keys: bool, json: bool) -> anyhow::Result<()> {
    let (loaded, keymap) = current()?;
    let rows: Vec<Listed> = if keys {
        keymap::names()
            .iter()
            .map(|n| key_listed(&loaded, &keymap, n))
            .collect()
    } else {
        catalog::SETTINGS
            .iter()
            .map(|s| setting_listed(&loaded, s))
            .collect()
    };
    let rows: Vec<Listed> = rows.into_iter().filter(|r| !changed || r.changed).collect();
    if json {
        return print_json(&rows);
    }
    let width = rows.iter().map(|r| r.key.len()).max().unwrap_or(0);
    let mut section = "";
    for row in &rows {
        if row.section != section && !keys {
            section = row.section;
            println!("[{section}]");
        }
        let mark = if row.changed { "*" } else { " " };
        println!("{mark} {:width$}  {}", row.key, row.shown);
    }
    for warning in &loaded.warnings {
        eprintln!("warning: {warning}");
    }
    Ok(())
}

fn value_of(loaded: &Loaded, keymap: &Keymap, key: &str) -> anyhow::Result<Listed> {
    if let Some(name) = key.strip_prefix("keys.")
        && name != "prefix"
    {
        let named = keymap::names()
            .into_iter()
            .find(|n| n.name == name)
            .ok_or_else(|| unknown(key))?;
        return Ok(key_listed(loaded, keymap, &named));
    }
    catalog::find(key)
        .map(|s| setting_listed(loaded, s))
        .ok_or_else(|| unknown(key))
}

fn unknown(key: &str) -> anyhow::Error {
    anyhow!(
        "{key} is not a setting Termada changes here; `termada config list` and `termada config list --keys` name them, and `termada config edit` opens the file for the rest"
    )
}

fn known(key: &str) -> anyhow::Result<()> {
    let (loaded, keymap) = current()?;
    value_of(&loaded, &keymap, key).map(|_| ())
}

/// `text` as a value of `key`: an action's keys are separated by commas.
fn parse(key: &str, text: &str) -> anyhow::Result<Change> {
    if let Some(name) = key.strip_prefix("keys.")
        && name != "prefix"
    {
        known(key)?;
        let keys: Vec<String> = if text.trim() == "none" {
            Vec::new()
        } else {
            text.split(',')
                .map(str::trim)
                .filter(|k| !k.is_empty())
                .map(str::to_owned)
                .collect()
        };
        return Ok(settings::key_change(name, &keys));
    }
    let setting = catalog::find(key).ok_or_else(|| unknown(key))?;
    setting.parse(text).map(Change::Set).map_err(|e| anyhow!(e))
}

fn save(key: &str, change: Change) -> anyhow::Result<()> {
    let loaded =
        settings::save(&[(key.to_owned(), change)]).map_err(|e| anyhow!(settings::refusal(&e)))?;
    let path = termada_config::source()
        .map(|s| s.file().to_path_buf())
        .unwrap_or_default();
    let keymap = Keymap::from_config(&loaded.config.keys, &path)?;
    let now = value_of(&loaded, &keymap, key)?;
    let note = catalog::find(key)
        .and_then(|s| s.applies.note())
        .map(|n| format!(" ({n})"))
        .unwrap_or_default();
    println!("{key} = {}{note}", now.shown);
    Ok(())
}

#[cfg(unix)]
fn editor(path: &std::path::Path) -> std::process::Command {
    let mut command = std::process::Command::new("sh");
    command
        .args(["-c", "exec ${VISUAL:-${EDITOR:-vi}} \"$0\""])
        .arg(path);
    command
}

#[cfg(windows)]
fn editor(path: &std::path::Path) -> std::process::Command {
    let editor = ["VISUAL", "EDITOR"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()))
        .unwrap_or_else(|| "notepad".to_owned());
    termada_support::process::shell_command("", "", &format!("{editor} \"{}\"", path.display()))
}

fn edit() -> anyhow::Result<()> {
    let source = termada_config::source().ok_or(termada_config::ConfigError::NoFolder)?;
    let path = source.termada().to_path_buf();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("cannot make {}", dir.display()))?;
    }
    let status = editor(&path).status().context("cannot start an editor")?;
    if !status.success() {
        bail!("the editor ended with {status}");
    }
    match termada_config::load(&path) {
        Ok(_) => Ok(()),
        Err(e) => Err(anyhow!(e)),
    }
}
