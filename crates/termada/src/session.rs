//! Named sessions: separate daemons, panes and history on one machine.

use anyhow::{anyhow, bail};
use clap::Subcommand;
use serde::Serialize;
use termada_config::{SESSION_VAR, plain_name};
use termada_core::Paths;

use crate::client::print_json;

const DEFAULT: &str = "default";

/// `termada session …`.
#[derive(Debug, Subcommand)]
pub enum SessionCmd {
    /// List this machine's sessions; `*` marks the one in use.
    List {
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Serialize)]
struct Row {
    name: String,
    running: bool,
    current: bool,
}

/// Fails on a session name in the environment no folder can be made from.
pub(crate) fn check_environment() -> anyhow::Result<()> {
    match std::env::var(SESSION_VAR) {
        Ok(name) if !name.is_empty() && !plain_name(&name) => Err(bad_name(&name)),
        _ => Ok(()),
    }
}

fn bad_name(name: &str) -> anyhow::Error {
    anyhow!(
        "{name:?} is not a session name: a lower-case letter, then up to 23 lower-case \
         letters, digits, `-` or `_`"
    )
}

/// Runs this command again in the session a leading `--session NAME` names.
pub(crate) fn enter() -> anyhow::Result<()> {
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if args.get(1).is_none_or(|a| a != "--session") {
        return Ok(());
    }
    let name = args
        .get(2)
        .and_then(|n| n.to_str())
        .ok_or_else(|| anyhow!("--session needs a name"))?;
    if !plain_name(name) {
        return Err(bad_name(name));
    }
    let mut again = std::process::Command::new(std::env::current_exe()?);
    again.args(&args[3..]).env(SESSION_VAR, name);
    replace_with(again)
}

#[cfg(unix)]
fn replace_with(mut command: std::process::Command) -> anyhow::Result<()> {
    use std::os::unix::process::CommandExt;
    Err(command.exec().into())
}

#[cfg(windows)]
fn replace_with(mut command: std::process::Command) -> anyhow::Result<()> {
    std::process::exit(command.status()?.code().unwrap_or(1))
}

fn running(paths: &Paths) -> bool {
    termada_support::local::connect(&paths.daemon_sock()).is_ok()
}

fn rows() -> anyhow::Result<Vec<Row>> {
    let current = std::env::var(SESSION_VAR).ok().filter(|n| !n.is_empty());
    let default = termada_config::dirs_in(None)
        .ok_or_else(|| anyhow!("cannot find a home folder: set HOME or TERMADA_HOME"))?;
    let mut names: Vec<String> = match std::fs::read_dir(default.state.join("sessions")) {
        Ok(entries) => entries
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| plain_name(n))
            .collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e.into()),
    };
    names.sort();
    let mut rows = vec![Row {
        name: DEFAULT.to_owned(),
        running: running(&default.into()),
        current: current.is_none(),
    }];
    for name in names {
        let dirs = termada_config::dirs_in(Some(&name))
            .ok_or_else(|| anyhow!("cannot find a home folder: set HOME or TERMADA_HOME"))?;
        rows.push(Row {
            running: running(&dirs.into()),
            current: current.as_deref() == Some(name.as_str()),
            name,
        });
    }
    Ok(rows)
}

/// Runs a `termada session` command.
pub fn run(cmd: SessionCmd) -> anyhow::Result<()> {
    let SessionCmd::List { json } = cmd;
    let rows = rows()?;
    if json {
        return print_json(&rows);
    }
    for row in rows {
        let mark = if row.current { "*" } else { " " };
        let state = if row.running { "running" } else { "stopped" };
        println!("{mark} {:<24} {state}", row.name);
    }
    Ok(())
}

/// Fails when `--session` was not the first argument, where [`enter`] reads it.
pub(crate) fn refuse_late(session: Option<&str>) -> anyhow::Result<()> {
    match session {
        Some(_) => bail!("--session goes first: `termada --session NAME ...`"),
        None => Ok(()),
    }
}
