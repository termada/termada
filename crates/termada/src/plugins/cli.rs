//! `termada plugin` commands that work on this machine's files: `new`,
//! `config-dir`, `install`, `update` and `uninstall`, and `log` written
//! for people. The rest go through the API.

use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail};
use clap::Parser;
use termada_api::manifest::{self, TERMADA_MANIFEST};
use termada_api::schema::{
    Method, PluginCommandLogInfo, PluginCommandStatus, PluginLinkParams, PluginLogListParams,
};
use termada_core::Paths;

use crate::client::Client;

/// The `termada plugin` commands this module runs.
pub(crate) const LOCAL: &[&str] = &[
    "new",
    "config-dir",
    "install",
    "update",
    "uninstall",
    "check",
];

/// `termada plugin new`.
#[derive(Debug, Parser)]
#[command(
    name = "termada plugin new",
    about = "Make a plugin folder with an action and a pane, and link it"
)]
struct New {
    /// The plugin's id: letters, digits, `.`, `_`, `-` and `:`.
    id: String,
    /// The folder to make it in; `./<id>` when left out.
    #[arg(long)]
    dir: Option<PathBuf>,
}

/// `termada plugin config-dir`.
#[derive(Debug, Parser)]
#[command(
    name = "termada plugin config-dir",
    about = "Print a plugin's config folder, making it if needed"
)]
struct ConfigDir {
    /// The plugin's id.
    id: String,
}

/// `termada plugin log`, as text; with `--json` the API's answer is
/// printed instead, as `herdr plugin log` prints it.
#[derive(Debug, Parser)]
#[command(
    name = "termada plugin log",
    about = "Show what plugins' commands did and printed, newest first"
)]
struct Log {
    /// Herdr's form, `plugin log list`, says the same.
    #[arg(hide = true, value_parser = ["list"])]
    list: Option<String>,
    /// Only this plugin's commands.
    #[arg(long, value_name = "ID")]
    plugin: Option<String>,
    /// Only the newest N commands.
    #[arg(long, value_name = "N")]
    limit: Option<usize>,
}

/// The most lines of each command's output `termada plugin log` prints.
const LOG_LINES: usize = 8;

/// Prints the commands plugins ran: what ran, how it ended and when,
/// then the start of what it printed.
fn log(paths: &Paths, args: Log) -> anyhow::Result<i32> {
    let result = super::api(
        paths,
        Method::PluginLogList(PluginLogListParams {
            plugin_id: args.plugin,
            limit: args.limit,
        }),
    )?;
    let logs: Vec<PluginCommandLogInfo> =
        serde_json::from_value(result.get("logs").cloned().unwrap_or_default())
            .context("cannot read the API's plugin log")?;
    if logs.is_empty() {
        println!("No plugin commands have run.");
    }
    let now = termada_proto::now_ms();
    let ms = |t: u64| i64::try_from(t).unwrap_or(i64::MAX);
    for log in &logs {
        let what = log
            .action_id
            .as_deref()
            .or(log.event.as_deref())
            .unwrap_or("command");
        let ended = match (log.status, log.exit_code) {
            (PluginCommandStatus::Running, _) => "running".to_owned(),
            (PluginCommandStatus::Succeeded, _) => "done".to_owned(),
            (PluginCommandStatus::Failed, Some(code)) => format!("failed, status {code}"),
            (PluginCommandStatus::Failed, None) => "failed".to_owned(),
        };
        let took = log
            .finished_unix_ms
            .map(|end| {
                format!(
                    " in {:.1} s",
                    end.saturating_sub(log.started_unix_ms) as f64 / 1000.0
                )
            })
            .unwrap_or_default();
        println!(
            "{} · {what} · {ended}{took} · {}",
            log.plugin_id,
            crate::client::ago(now, ms(log.started_unix_ms))
        );
        for text in [&log.error, &log.stderr, &log.stdout].into_iter().flatten() {
            let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
            for line in lines.iter().take(LOG_LINES) {
                println!("  {line}");
            }
            if lines.len() > LOG_LINES {
                println!("  … {} more lines", lines.len() - LOG_LINES);
            }
        }
    }
    Ok(0)
}

/// Runs `termada plugin <args>` for the commands in [`LOCAL`].
pub(crate) fn run(paths: &Paths, args: &[String]) -> anyhow::Result<i32> {
    let name = format!("termada plugin {}", args.first().map_or("", String::as_str));
    let argv = || std::iter::once(name.clone()).chain(args[1..].iter().cloned());
    match args.first().map(String::as_str) {
        Some("new") => new(paths, New::parse_from(argv())),
        Some("log" | "logs") => log(paths, Log::parse_from(argv())),
        Some("check") => super::check::run(&super::check::Check::parse_from(argv())),
        Some("config-dir") => {
            let ConfigDir { id } = ConfigDir::parse_from(argv());
            let id = checked_id(&id)?;
            super::make_dirs(paths, &id)?;
            println!("{}", super::config_dir(&id)?.display());
            Ok(0)
        }
        Some("install") => {
            super::install::install(paths, super::install::Install::parse_from(argv()))
        }
        Some("update") => super::install::update(paths, super::install::Update::parse_from(argv())),
        Some("uninstall") => {
            super::install::uninstall(paths, super::install::Uninstall::parse_from(argv()))
        }
        Some(other) => {
            bail!("`termada plugin {other}` is not a command; see `termada plugin --help`")
        }
        None => bail!("name a plugin command; `termada plugin --help` lists them"),
    }
}

fn checked_id(id: &str) -> anyhow::Result<String> {
    manifest::plugin_id(id).ok_or_else(|| {
        anyhow!("{id:?} is not a plugin id: use letters, digits, `.`, `_`, `-` and `:`")
    })
}

/// A script a new plugin starts with.
struct Script {
    name: &'static str,
    /// How the manifest runs it, as TOML.
    command: &'static str,
    body: &'static str,
}

#[cfg(unix)]
const ACTION: Script = Script {
    name: "action.sh",
    command: r#"["sh", "action.sh"]"#,
    body: r#"#!/bin/sh
# Runs in this folder. TERMADA_PLUGIN_CONTEXT_JSON says where it was
# started from: the workspace, tab and pane, and any selected text.
"$TERMADA_BIN_PATH" notify "Hello from $TERMADA_PLUGIN_ID"
"#,
};

#[cfg(unix)]
const PANE: Script = Script {
    name: "pane.sh",
    command: r#"["sh", "pane.sh"]"#,
    body: r#"#!/bin/sh
# Runs in a pane of its own. Anything a terminal program can do, it can.
echo "This pane belongs to $TERMADA_PLUGIN_ID. Edit pane.sh to change it."
printf 'Press Enter to close. '
read -r _
"#,
};

#[cfg(unix)]
const VIEW: Script = Script {
    name: "view.sh",
    command: r#"["sh", "view.sh"]"#,
    body: r#"#!/bin/sh
# Each line printed replaces what the view shows.
printf '{"title":"%s","rows":[[{"text":"ready","tone":"good"},"edit view.sh"]]}\n' "$TERMADA_PLUGIN_ID"
"#,
};

#[cfg(windows)]
const ACTION: Script = Script {
    name: "action.cmd",
    command: r#"["cmd", "/C", "action.cmd"]"#,
    body: "@echo off\r\n\
           rem Runs in this folder. TERMADA_PLUGIN_CONTEXT_JSON says where it was\r\n\
           rem started from: the workspace, tab and pane, and any selected text.\r\n\
           \"%TERMADA_BIN_PATH%\" notify \"Hello from %TERMADA_PLUGIN_ID%\"\r\n",
};

#[cfg(windows)]
const PANE: Script = Script {
    name: "pane.cmd",
    command: r#"["cmd", "/C", "pane.cmd"]"#,
    body: "@echo off\r\n\
           rem Runs in a pane of its own. Anything a terminal program can do, it can.\r\n\
           echo This pane belongs to %TERMADA_PLUGIN_ID%. Edit pane.cmd to change it.\r\n\
           pause\r\n",
};

#[cfg(windows)]
const VIEW: Script = Script {
    name: "view.cmd",
    command: r#"["cmd", "/C", "view.cmd"]"#,
    body: "@echo off\r\n\
           rem Each line printed replaces what the view shows.\r\n\
           echo {\"title\":\"%TERMADA_PLUGIN_ID%\",\"rows\":[[{\"text\":\"ready\",\"tone\":\"good\"},\"edit view.cmd\"]]}\r\n",
};

/// The files a new plugin starts with.
fn files(id: &str) -> [(&'static str, String); 5] {
    let version = env!("CARGO_PKG_VERSION");
    let (action, pane, view) = (ACTION.command, PANE.command, VIEW.command);
    [
        (
            TERMADA_MANIFEST,
            format!(
                r#"id = "{id}"
name = "{id}"
version = "0.1.0"
description = "What {id} does, in a sentence."
min_termada_version = "{version}"

# Run from the command palette, a key bound to `plugin_action`, or
# `termada plugin action invoke hello --plugin {id}`.
[[actions]]
id = "hello"
title = "{id}: say hello"
contexts = ["global", "pane"]
command = {action}

# Opened with `termada plugin pane open --plugin {id} --entrypoint main`.
[[panes]]
id = "main"
title = "{id}"
placement = "popup"
command = {pane}

# Placed by layout.toml, or with `termada bar put {id}.status`.
[[views]]
id = "status"
every = 5
command = {view}
"#
            ),
        ),
        (ACTION.name, ACTION.body.to_owned()),
        (PANE.name, PANE.body.to_owned()),
        (VIEW.name, VIEW.body.to_owned()),
        (
            "README.md",
            format!(
                "# {id}\n\nA Termada plugin.\n\n## Install\n\n```sh\ntermada plugin install <owner>/<repo>\n```\n\n\
                 Or, from a copy of this folder:\n\n```sh\ntermada plugin link .\n```\n\n\
                 Publish it on GitHub with the topic `termada-plugin` so people can find it.\n"
            ),
        ),
    ]
}

/// Writes a new plugin into its folder, refusing to overwrite anything,
/// then links it.
fn new(paths: &Paths, args: New) -> anyhow::Result<i32> {
    let id = checked_id(&args.id)?;
    let dir = match args.dir {
        Some(dir) => dir,
        None => PathBuf::from(&id),
    };
    let dir =
        std::path::absolute(&dir).with_context(|| format!("cannot place {}", dir.display()))?;
    let files = files(&id);
    if let Some((name, _)) = files.iter().find(|(name, _)| dir.join(name).exists()) {
        bail!(
            "{} already exists; choose another folder with --dir",
            dir.join(name).display()
        );
    }
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot make {}", dir.display()))?;
    for (name, text) in &files {
        let path = dir.join(name);
        std::fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))?;
    }
    link(paths, &dir)?;
    println!("Made {} and linked plugin {id}.", dir.display());
    println!("Its action is in the command palette as \"{id}: say hello\".");
    Ok(0)
}

/// Links the plugin in `dir` through the API, starting the daemon first
/// when it is not running.
fn link(paths: &Paths, dir: &Path) -> anyhow::Result<()> {
    Client::connect(paths)?;
    super::api(
        paths,
        Method::PluginLink(PluginLinkParams {
            path: dir.display().to_string(),
            enabled: true,
            source: None,
        }),
    )
    .context("the plugin was made but not linked")?;
    Ok(())
}
