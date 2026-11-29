//! Each plugin's command log: JSON lines, one when a command starts and
//! one when it ends, the last [`KEPT`] commands kept, so `termada plugin
//! log` and the window show them after a restart.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::Mutex;

use termada_api::schema::PluginCommandLogInfo;
use termada_core::Paths;

/// How many commands each plugin's log keeps.
pub(crate) const KEPT: usize = 200;

/// Lines a log may grow to before it is cut back to [`KEPT`] commands.
const CUT_AT: usize = 3 * KEPT;

/// One writer at a time, so lines from commands ending together stay whole
/// and a cut does not lose a line written meanwhile.
static WRITING: Mutex<()> = Mutex::new(());

/// Plugin `id`'s log file.
pub(crate) fn path(paths: &Paths, id: &str) -> PathBuf {
    paths.state.join("plugins").join(id).join("log.jsonl")
}

/// Plugin `id`'s logged commands, oldest first, each as last written; none
/// before it ran any. A line that cannot be read is left out with a
/// warning: a log is a record for people, not a source of truth.
pub(crate) fn read(paths: &Paths, id: &str) -> Vec<PluginCommandLogInfo> {
    latest(lines(paths, id))
}

fn lines(paths: &Paths, id: &str) -> Vec<PluginCommandLogInfo> {
    let file = path(paths, id);
    let Ok(opened) = std::fs::File::open(&file) else {
        return Vec::new();
    };
    BufReader::new(opened)
        .lines()
        .map_while(Result::ok)
        .filter_map(|line| {
            serde_json::from_str(&line)
                .inspect_err(|e| {
                    tracing::warn!(file = %file.display(), error = %e, "plugin log line skipped");
                })
                .ok()
        })
        .collect()
}

/// Each command once, as its last line has it, in the order they started.
fn latest(lines: Vec<PluginCommandLogInfo>) -> Vec<PluginCommandLogInfo> {
    let mut at: HashMap<String, usize> = HashMap::new();
    let mut kept: Vec<PluginCommandLogInfo> = Vec::new();
    for log in lines {
        match at.get(&log.log_id) {
            Some(&i) => kept[i] = log,
            None => {
                at.insert(log.log_id.clone(), kept.len());
                kept.push(log);
            }
        }
    }
    kept
}

/// Adds `log` to its plugin's log, cutting the file back when it has grown.
pub(crate) fn write(paths: &Paths, log: &PluginCommandLogInfo) {
    let _writing = WRITING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let file = path(paths, &log.plugin_id);
    if let Err(e) = append(&file, log) {
        tracing::warn!(file = %file.display(), error = %e, "plugin log not written");
        return;
    }
    let all = lines(paths, &log.plugin_id);
    if all.len() <= CUT_AT {
        return;
    }
    let commands = latest(all);
    let from = commands.len().saturating_sub(KEPT);
    if let Err(e) = rewrite(&file, &commands[from..]) {
        tracing::warn!(file = %file.display(), error = %e, "plugin log not cut back");
    }
}

fn append(file: &std::path::Path, log: &PluginCommandLogInfo) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut line = serde_json::to_string(log).map_err(std::io::Error::other)?;
    line.push('\n');
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)?
        .write_all(line.as_bytes())
}

fn rewrite(file: &std::path::Path, logs: &[PluginCommandLogInfo]) -> std::io::Result<()> {
    let mut text = String::new();
    for log in logs {
        text.push_str(&serde_json::to_string(log).map_err(std::io::Error::other)?);
        text.push('\n');
    }
    let fresh = file.with_extension("jsonl.new");
    std::fs::write(&fresh, text)?;
    std::fs::rename(&fresh, file)
}
