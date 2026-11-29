//! `termada plugin check`: reads a plugin's manifest and runs each view
//! once, without registering anything.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{anyhow, bail};
use clap::Parser;
use termada_api::manifest::{self, runs_here};
use termada_api::schema::plugin_hook_event_names;
use termada_proto::plugin::{Plugin, PluginManifestView};

/// How long a view has to print its first line.
const FIRST_LINE: Duration = Duration::from_secs(5);

/// `termada plugin check`.
#[derive(Debug, Parser)]
#[command(
    name = "termada plugin check",
    about = "Read a plugin's manifest and run each of its views once"
)]
pub(super) struct Check {
    /// The plugin's folder.
    #[arg(default_value = ".")]
    dir: PathBuf,
}

fn first_view(plugin: &Plugin, view: &PluginManifestView) -> Result<String, String> {
    let (program, args) = view.command.split_first().ok_or("names no program")?;
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(&plugin.plugin_root)
        .env("TERMADA_PLUGIN_ID", &plugin.plugin_id)
        .env("TERMADA_PLUGIN_ROOT", &plugin.plugin_root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Ok(bin) = std::env::current_exe() {
        command.env("TERMADA_BIN_PATH", bin);
    }
    let mut child = termada_support::process::without_window(&mut command)
        .spawn()
        .map_err(|e| format!("cannot start {program}: {e}"))?;
    let stdout = child.stdout.take().ok_or("has no output")?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let read = BufReader::new(stdout).read_line(&mut line);
        let _ = tx.send(read.map(|_| line));
    });
    let answer = rx.recv_timeout(FIRST_LINE);
    let _ = child.kill();
    let _ = child.wait();
    let line = match answer {
        Ok(Ok(line)) if line.trim().is_empty() => return Err("printed nothing".to_owned()),
        Ok(Ok(line)) => line,
        Ok(Err(e)) => return Err(e.to_string()),
        Err(_) => return Err(format!("printed nothing in {}s", FIRST_LINE.as_secs())),
    };
    let shown = super::views::parse(&line).map_err(|e| format!("not a view: {e}"))?;
    Ok(format!("{} rows", shown.rows.len()))
}

/// Runs the check; any view that fails makes it exit nonzero.
pub(super) fn run(check: &Check) -> anyhow::Result<i32> {
    let known = plugin_hook_event_names();
    let plugin = manifest::load(&check.dir, true, &known).map_err(|e| anyhow!("{}", e.message))?;
    println!("{} {}: manifest ok", plugin.plugin_id, plugin.version);
    for warning in &plugin.warnings {
        println!("warning: {warning}");
    }
    let mut failed = 0;
    for view in &plugin.views {
        let key = super::views::key(&plugin.plugin_id, &view.id);
        if !runs_here(&view.platforms, &plugin.platforms) {
            println!("{key}: not for this platform");
            continue;
        }
        match first_view(&plugin, view) {
            Ok(what) => println!("{key}: ok, {what}"),
            Err(why) => {
                println!("{key}: {why}");
                failed += 1;
            }
        }
    }
    if failed > 0 {
        bail!("{failed} of {} views failed", plugin.views.len());
    }
    Ok(0)
}
