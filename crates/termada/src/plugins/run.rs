// Adapted from Herdr's `src/app/api/plugins/runtime.rs` (Copyright Herdr
// contributors, Apache-2.0; see NOTICE). Changes: commands run on threads
// of their own outside any app state; logs go to the plugin's log file;
// a failure shows a notification; Termada's variables are set beside
// Herdr's.

//! Running a plugin's command: in its folder, with its variables and the
//! context as JSON, at most [`MAX_RUNNING`] at once, its output kept up to
//! [`OUTPUT_CAP`] bytes in the plugin's log.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use termada_api::schema::{PluginCommandLogInfo, PluginCommandStatus, PluginInvocationContext};
use termada_core::Paths;
use termada_proto::plugin::{Plugin, PluginFailure};
use termada_proto::{Command, Steer};

use crate::api::Fail;
use crate::client::running_daemon;

/// Pane identity variables the daemon sets on each pane itself, so a
/// plugin pane's own environment is not overwritten with the caller's.
pub(crate) const PANE_IDS: &[&str] = &["WORKSPACE_ID", "TAB_ID", "PANE_ID"];

/// Commands that may run at once, across every plugin.
pub(crate) const MAX_RUNNING: usize = 32;

/// Bytes of each of a command's stdout and stderr that are kept.
const OUTPUT_CAP: usize = 64 * 1024;

static RUNNING: AtomicUsize = AtomicUsize::new(0);
static NEXT_LOG: AtomicU64 = AtomicU64::new(1);

/// Why a command runs: an action, or an event hook (`startup` for a
/// startup hook), with the event as JSON.
#[derive(Debug, Clone)]
pub(crate) enum Cause {
    /// The action with this id.
    Action(String),
    /// The event with this name, and its record as JSON when it has one.
    Event(String, Option<String>),
}

/// Runs a plugin pane's program in this process's place, with `vars` set.
pub(crate) fn exec_pane(vars: &[String], command: &[String]) -> anyhow::Result<()> {
    let (program, args) = command
        .split_first()
        .ok_or_else(|| anyhow::anyhow!("the plugin pane names no program"))?;
    let mut run = std::process::Command::new(program);
    run.args(args);
    for var in vars {
        let (name, value) = var
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("{var:?} is not NAME=VALUE"))?;
        run.env(name, value);
    }
    let failed = termada_support::process::replace(&mut run);
    Err(anyhow::anyhow!("cannot start {program}: {failed}"))
}

/// This program's path for plugins to call back. On Linux a binary
/// replaced since the daemon started reads as `<path> (deleted)`; the
/// path is where the new one is.
pub(crate) fn termada_bin() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let text = exe.to_string_lossy();
    Some(match text.strip_suffix(" (deleted)") {
        Some(path) => PathBuf::from(path),
        None => exe,
    })
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// The variables a plugin's command or pane gets.
pub(crate) fn variables(
    paths: &Paths,
    plugin: &Plugin,
    context: &PluginInvocationContext,
) -> Result<Vec<(String, String)>, Fail> {
    let context_json =
        serde_json::to_string(context).map_err(|e| Fail::new("invalid_plugin_context", e))?;
    let config = super::config_dir(&plugin.plugin_id)
        .map_err(|e| Fail::new("plugin_user_dir_create_failed", e))?;
    let state = super::state_dir(paths, &plugin.plugin_id);
    let socket = paths.api_sock();
    let mut both = vec![
        ("PLUGIN_ID", plugin.plugin_id.clone()),
        ("PLUGIN_ROOT", plugin.plugin_root.clone()),
        ("PLUGIN_CONFIG_DIR", config.display().to_string()),
        ("PLUGIN_STATE_DIR", state.display().to_string()),
        ("PLUGIN_CONTEXT_JSON", context_json),
    ];
    let ids = [
        ("WORKSPACE_ID", &context.workspace_id),
        ("TAB_ID", &context.tab_id),
        ("PANE_ID", &context.focused_pane_id),
        ("PLUGIN_CLICKED_URL", &context.clicked_url),
        ("PLUGIN_LINK_HANDLER_ID", &context.link_handler_id),
    ];
    both.extend(
        ids.into_iter()
            .filter_map(|(name, value)| Some((name, value.clone()?))),
    );
    let mut vars: Vec<(String, String)> = both
        .into_iter()
        .map(|(name, value)| (format!("TERMADA_{name}"), value))
        .collect();
    vars.extend([
        ("TERMADA_ENV".to_owned(), "1".to_owned()),
        (
            "TERMADA_API_SOCKET".to_owned(),
            socket.display().to_string(),
        ),
    ]);
    if let Some(bin) = termada_bin() {
        vars.push(("TERMADA_BIN_PATH".to_owned(), bin.display().to_string()));
    }
    Ok(vars)
}

/// Starts `command` of `plugin` for `cause` and returns its log as it
/// starts; it finishes on a thread of its own, writing its log again.
pub(crate) fn start(
    paths: &Paths,
    plugin: &Plugin,
    cause: Cause,
    command: Vec<String>,
    context: &PluginInvocationContext,
) -> Result<PluginCommandLogInfo, Fail> {
    let Some((program, args)) = command.split_first() else {
        return Err(Fail::new(
            "invalid_plugin_command",
            "command must not be empty",
        ));
    };
    super::make_dirs(paths, &plugin.plugin_id)
        .map_err(|e| Fail::new("plugin_user_dir_create_failed", e))?;
    let mut env = variables(paths, plugin, context)?;
    let (action_id, event, event_json) = match cause {
        Cause::Action(id) => (Some(id), None, None),
        Cause::Event(name, json) => (None, Some(name), json),
    };
    for (name, value) in [
        ("PLUGIN_ACTION_ID", &action_id),
        ("PLUGIN_EVENT", &event),
        ("PLUGIN_EVENT_JSON", &event_json),
    ] {
        if let Some(value) = value {
            env.push((format!("TERMADA_{name}"), value.clone()));
        }
    }
    let started = now_ms();
    let log = PluginCommandLogInfo {
        log_id: format!(
            "plugin-log-{started}-{}",
            NEXT_LOG.fetch_add(1, Ordering::Relaxed)
        ),
        plugin_id: plugin.plugin_id.clone(),
        action_id,
        event,
        command: command.clone(),
        status: PluginCommandStatus::Running,
        started_unix_ms: started,
        finished_unix_ms: None,
        exit_code: None,
        stdout: None,
        stderr: None,
        error: None,
    };
    let failed = |log: PluginCommandLogInfo, message: String| PluginCommandLogInfo {
        status: PluginCommandStatus::Failed,
        finished_unix_ms: Some(now_ms()),
        stdout: Some(String::new()),
        stderr: Some(String::new()),
        error: Some(message),
        ..log
    };
    if RUNNING.fetch_add(1, Ordering::SeqCst) >= MAX_RUNNING {
        RUNNING.fetch_sub(1, Ordering::SeqCst);
        let message = format!("{MAX_RUNNING} plugin commands are already running");
        super::log::write(paths, &failed(log, message.clone()));
        return Err(Fail::new("plugin_command_limit_reached", message));
    }
    let mut run = std::process::Command::new(program);
    run.args(args)
        .current_dir(&plugin.plugin_root)
        .envs(env)
        .stdin(super::installs::stdin_for(plugin))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = termada_support::process::without_window(&mut run).spawn();
    let child = match child {
        Ok(child) => child,
        Err(e) => {
            RUNNING.fetch_sub(1, Ordering::SeqCst);
            let ended = failed(log, format!("cannot start {program}: {e}"));
            super::log::write(paths, &ended);
            notify_failure(paths, &ended);
            return Ok(ended);
        }
    };
    super::log::write(paths, &log);
    // What the command asks the daemon is in the plugin's scope.
    let pid = child.id();
    termada_core::scope::plugin_started(pid, &plugin.plugin_id);
    let (paths, running) = (paths.clone(), log.clone());
    let spawned = std::thread::Builder::new()
        .name("termada-plugin-command".into())
        .spawn(move || {
            let ended = finish(running, child);
            termada_core::scope::plugin_ended(pid);
            RUNNING.fetch_sub(1, Ordering::SeqCst);
            super::log::write(&paths, &ended);
            if ended.status == PluginCommandStatus::Failed {
                notify_failure(&paths, &ended);
            }
        });
    if let Err(e) = spawned {
        // The child runs on unwatched; its log says why.
        RUNNING.fetch_sub(1, Ordering::SeqCst);
        tracing::warn!(error = %e, "cannot watch a plugin command");
    }
    Ok(log)
}

/// Waits for `child` and returns `log` as it ended.
fn finish(log: PluginCommandLogInfo, mut child: Child) -> PluginCommandLogInfo {
    let reader = |pipe: Option<Box<dyn Read + Send>>| {
        pipe.map(|pipe| std::thread::spawn(move || capped(pipe, OUTPUT_CAP)))
    };
    let stdout = reader(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let stderr = reader(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let waited = child.wait();
    // Programs the command left running can hold its output open; it ended
    // when it exited.
    let finished = now_ms();
    let joined = |reader: Option<std::thread::JoinHandle<String>>| {
        reader.and_then(|r| r.join().ok()).unwrap_or_default()
    };
    let (stdout, stderr) = (joined(stdout), joined(stderr));
    let (exit_code, error) = match waited {
        Ok(status) => (status.code(), None),
        Err(e) => (None, Some(e.to_string())),
    };
    let status = if exit_code == Some(0) {
        PluginCommandStatus::Succeeded
    } else {
        PluginCommandStatus::Failed
    };
    PluginCommandLogInfo {
        status,
        finished_unix_ms: Some(finished),
        exit_code,
        stdout: Some(stdout),
        stderr: Some(stderr),
        error,
        ..log
    }
}

/// Reads `reader` to its end, keeping the first `cap` bytes.
fn capped(mut reader: impl Read, cap: usize) -> String {
    let mut kept = Vec::new();
    let mut buf = [0u8; 8192];
    let mut cut = false;
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let room = cap.saturating_sub(kept.len());
                kept.extend_from_slice(&buf[..n.min(room)]);
                cut |= n > room;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    let mut text = String::from_utf8_lossy(&kept).into_owned();
    if cut {
        text.push_str(&format!(
            "\n[Termada kept the first {cap} bytes of this output]"
        ));
    }
    text
}

/// Tells the window a command failed: the plugin, what ran, and the first
/// line of why.
fn notify_failure(paths: &Paths, log: &PluginCommandLogInfo) {
    let what = log
        .action_id
        .as_deref()
        .or(log.event.as_deref())
        .unwrap_or("command");
    let why = [
        log.error.as_deref(),
        log.stderr.as_deref(),
        log.stdout.as_deref(),
    ]
    .into_iter()
    .flatten()
    .flat_map(str::lines)
    .map(str::trim)
    .find(|line| !line.is_empty())
    .map(str::to_owned)
    .unwrap_or_else(|| match log.exit_code {
        Some(code) => format!("exited with status {code}"),
        None => "ended by a signal".to_owned(),
    });
    let Some(mut client) = running_daemon(paths, "termada-plugin") else {
        return;
    };
    let failure = PluginFailure {
        at_ms: termada_proto::now_ms(),
        what: what.to_owned(),
        why: why.clone(),
    };
    let steer = Steer::Notify {
        title: format!("Plugin {}: {what} failed", log.plugin_id),
        body: why,
    };
    if let Err(e) = client.steer(steer) {
        tracing::debug!(error = %e, "plugin failure not shown");
    }
    let kept = Command::PluginFailed {
        id: log.plugin_id.clone(),
        failure,
    };
    if let Err(e) = client.command(kept) {
        tracing::debug!(error = %e, "plugin failure not kept");
    }
}
