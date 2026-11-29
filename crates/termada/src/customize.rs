//! `termada customize`, `termada bar` and `termada shot`: the window's
//! customization home and the commands that change it without hand-editing.

use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, bail};
use clap::Subcommand;
use termada_config::Change;
use termada_proto::Steer;
use termada_tui::settings;
use toml::{Table, Value};

use crate::client::running_daemon;

const GUIDE: &str = include_str!("../../../guide/customize.md");
const BAR_KEY: &str = "ui.tab_bar_right";
const CLOCK: &str = "%H:%M";
const SHOT_WAIT: Duration = Duration::from_secs(3);

/// `termada bar …`.
#[derive(Debug, Subcommand)]
pub enum BarCmd {
    /// List what the tab bar's right side shows, in order.
    List,
    /// Add an item, or move one already there: zoom, hostname, clock,
    /// branch, or a plugin view as plugin.view.
    Put {
        item: String,
        /// Place it after this item.
        #[arg(long, conflicts_with = "before")]
        after: Option<String>,
        /// Place it before this item.
        #[arg(long)]
        before: Option<String>,
    },
    /// Take an item off the bar.
    Remove { item: String },
    /// Put the bar back to Termada's default.
    Reset,
}

fn entry(item: &str) -> anyhow::Result<Value> {
    let table = |pairs: &[(&str, &str)]| {
        Value::Table(
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), Value::String((*v).to_owned())))
                .collect::<Table>(),
        )
    };
    match item {
        "zoom" | "hostname" | "branch" => Ok(table(&[("type", item)])),
        "clock" => Ok(table(&[("type", "datetime"), ("format", CLOCK)])),
        view if view.contains('.') => Ok(table(&[("type", "view"), ("view", view)])),
        other => {
            bail!("{other:?} is not a bar item: use zoom, hostname, clock, branch or plugin.view")
        }
    }
}

fn name_of(entry: &Value) -> String {
    let field = |name: &str| entry.get(name).and_then(Value::as_str).unwrap_or_default();
    match field("type") {
        "datetime" if field("format") == CLOCK => "clock".to_owned(),
        "datetime" => format!("datetime:{}", field("format")),
        "view" => field("view").to_owned(),
        "text" => format!("text:{}", field("text")),
        "command" => format!("command:{}", field("command")),
        kind => kind.to_owned(),
    }
}

fn current() -> anyhow::Result<Vec<Value>> {
    let Some(source) = termada_config::source() else {
        return Ok(Vec::new());
    };
    let text = match std::fs::read_to_string(source.file()) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(e).with_context(|| format!("cannot read {}", source.file().display()));
        }
    };
    let table: Table = text
        .parse()
        .with_context(|| format!("cannot read {}", source.file().display()))?;
    Ok(table
        .get("ui")
        .and_then(|ui| ui.get("tab_bar_right"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default())
}

/// `items` with `item` placed by `after` or `before`, or last.
fn placed(
    items: &[Value],
    item: &str,
    after: Option<&str>,
    before: Option<&str>,
) -> anyhow::Result<Vec<Value>> {
    let new = items
        .iter()
        .find(|e| name_of(e) == item)
        .cloned()
        .map_or_else(|| entry(item), Ok)?;
    let mut rest: Vec<Value> = items
        .iter()
        .filter(|e| name_of(e) != item)
        .cloned()
        .collect();
    let find = |rest: &[Value], name: &str| {
        rest.iter()
            .position(|e| name_of(e) == name)
            .ok_or_else(|| anyhow!("{name:?} is not on the bar; `termada bar list` shows it"))
    };
    let at = match (after, before) {
        (Some(name), _) => find(&rest, name)? + 1,
        (_, Some(name)) => find(&rest, name)?,
        _ => rest.len(),
    };
    rest.insert(at, new);
    Ok(rest)
}

fn save(items: Vec<Value>) -> anyhow::Result<()> {
    let change = if items.is_empty() {
        Change::Reset
    } else {
        Change::Set(Value::Array(items))
    };
    settings::save(&[(BAR_KEY.to_owned(), change)]).map_err(|e| anyhow!(settings::refusal(&e)))?;
    reload_windows();
    Ok(())
}

fn reload_windows() {
    if let Ok(paths) = termada_core::Paths::resolve()
        && let Some(mut client) = running_daemon(&paths, "termada-customize")
    {
        let _ = client.send_steer(Steer::ReloadConfig);
    }
}

/// Runs a `termada bar` command.
pub fn bar(cmd: BarCmd) -> anyhow::Result<()> {
    let items = current()?;
    match cmd {
        BarCmd::List => {
            for item in &items {
                println!("{}", name_of(item));
            }
            Ok(())
        }
        BarCmd::Put {
            item,
            after,
            before,
        } => save(placed(&items, &item, after.as_deref(), before.as_deref())?),
        BarCmd::Remove { item } => {
            if !items.iter().any(|e| name_of(e) == item) {
                bail!("{item:?} is not on the bar; `termada bar list` shows it");
            }
            save(items.into_iter().filter(|e| name_of(e) != item).collect())
        }
        BarCmd::Reset => save(Vec::new()),
    }
}

/// Makes the customization folder and its guide, leaving what is there.
pub fn customize() -> anyhow::Result<()> {
    let config = termada_config::config_path()
        .ok_or_else(|| anyhow!("cannot find a home folder: set HOME or TERMADA_HOME"))?;
    let home = config
        .parent()
        .ok_or_else(|| anyhow!("{} has no folder", config.display()))?;
    for folder in ["themes", "plugins", "hooks", "roles"] {
        let dir = home.join(folder);
        std::fs::create_dir_all(&dir).with_context(|| format!("cannot make {}", dir.display()))?;
    }
    let guide = home.join("AGENTS.md");
    if !guide.exists() {
        std::fs::write(&guide, GUIDE)
            .with_context(|| format!("cannot write {}", guide.display()))?;
    }
    println!("{}", home.display());
    Ok(())
}

/// `termada layout …`.
#[derive(Debug, Subcommand)]
pub enum LayoutCmd {
    /// List the layouts, marking the one chosen.
    List,
    /// Switch this machine's windows to a layout.
    Use { name: String },
    /// Let the window's width pick the layout.
    Auto,
    /// Go back to Termada's own window.
    Reset,
}

fn choose_layout(
    path: &std::path::Path,
    mut choice: termada_config::LayoutChoice,
    name: Option<&str>,
) -> anyhow::Result<()> {
    choice.layout = name.map(str::to_owned);
    termada_config::save_layout_choice(path, &choice)
        .map_err(|e| anyhow!("{}: {e}", path.display()))?;
    reload_windows();
    println!("Layout: {}", name.unwrap_or("by window width"));
    Ok(())
}

/// Runs `termada layout`.
pub fn layout(cmd: LayoutCmd) -> anyhow::Result<()> {
    let home = || anyhow!("cannot find a home folder: set HOME or TERMADA_HOME");
    let file = termada_config::layout_path().ok_or_else(home)?;
    let layouts =
        termada_config::load_layout(&file).map_err(|e| anyhow!("{}: {e}", file.display()))?;
    let path = termada_config::layout_choice_path().ok_or_else(home)?;
    let choice = termada_config::load_layout_choice(&path)
        .map_err(|e| anyhow!("{}: {e}", path.display()))?;
    match cmd {
        LayoutCmd::List => {
            let chosen = choice
                .layout
                .as_deref()
                .unwrap_or(termada_config::DEFAULT_LAYOUT);
            for name in layouts.names(u16::MAX) {
                println!("{} {name}", if name == chosen { "*" } else { " " });
            }
            Ok(())
        }
        LayoutCmd::Use { name } => {
            let names = layouts.names(u16::MAX);
            if !names.contains(&name.as_str()) {
                bail!("no layout {name:?}; there are: {}", names.join(", "));
            }
            choose_layout(&path, choice, Some(&name))
        }
        LayoutCmd::Auto => choose_layout(&path, choice, None),
        LayoutCmd::Reset => choose_layout(&path, choice, Some(termada_config::BUILT_IN_LAYOUT)),
    }
}

/// Prints what the open window shows, as text.
pub fn shot() -> anyhow::Result<()> {
    let paths = termada_core::Paths::resolve()?;
    let mut client = running_daemon(&paths, "termada-shot")
        .ok_or_else(|| anyhow!("no daemon is running; run `termada` to start one"))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let id = format!("{}{stamp}", std::process::id());
    let file = termada_config::shot_path(&id)
        .ok_or_else(|| anyhow!("cannot find a home folder: set HOME or TERMADA_HOME"))?;
    client.steer(Steer::Shot { id })?;
    let asked = Instant::now();
    while asked.elapsed() < SHOT_WAIT {
        if let Ok(text) = std::fs::read_to_string(&file) {
            let _ = std::fs::remove_file(&file);
            print!("{text}");
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    bail!("the window did not answer; it may be open on another machine")
}
