//! Runs `[ui.toast] command` for each notification, whether a window is
//! open or not: the way to reach a phone, through ntfy, Pushover or Slack.

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use termada_proto::notice::{self, Notice, NoticeKind};
use termada_support::process::{Ending, end_group};
use tokio::sync::broadcast::error::RecvError;

use crate::core::CoreHandle;
use crate::store::Store;

/// The least wait before the command runs, as a window waits before it
/// shows a notice.
const GRACE: Duration = Duration::from_secs(1);

/// How long the command may run before it is stopped.
const LONGEST: Duration = Duration::from_secs(15);

/// The most of the command's error output logged when it fails.
const ERROR_SHOWN: usize = 300;

/// How long the error output of a command that failed is waited for.
const ERROR_WAIT: Duration = Duration::from_secs(1);

/// Watches the model for notices until the core is gone, and runs the
/// command for each that is still so once its wait is over. What is so at
/// start-up, such as turns finished before a restart, is not news.
pub async fn watch(core: CoreHandle, store: Store) {
    let mut events = core.subscribe();
    let Ok(mut base) = store.model().await else {
        return;
    };
    loop {
        match events.recv().await {
            Ok(_) | Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => return,
        }
        while events.try_recv().is_ok() {}
        let Ok(now) = store.model().await else {
            continue;
        };
        let found = notice::notices(&base, &now, None, false);
        base = now;
        if found.is_empty() {
            continue;
        }
        let toast = crate::panes::settings().ui.toast;
        let Some(command) = toast.command.clone() else {
            continue;
        };
        let minute = Some(local_minute());
        let wait = Duration::from_secs(toast.command_after_seconds).max(GRACE);
        for found in found
            .into_iter()
            .filter(|f| toast.lets_through(f, &base, minute))
        {
            tokio::spawn(run_once_still_so(
                store.clone(),
                found,
                command.clone(),
                wait,
            ));
        }
    }
}

/// Runs `command` for `found` after `wait`, unless it is no longer so.
async fn run_once_still_so(store: Store, found: Notice, command: String, wait: Duration) {
    tokio::time::sleep(wait).await;
    let Ok(model) = store.model().await else {
        return;
    };
    if !notice::still_so(&found, &model, None, false) {
        return;
    }
    let workspace = notice::workspace_label(&model, found.pane).unwrap_or_default();
    let ran = tokio::task::spawn_blocking(move || run(&command, &found, &workspace)).await;
    match ran {
        Ok(Ok(())) => {}
        Ok(Err(why)) => tracing::warn!(why, "the notice command failed"),
        Err(e) => tracing::warn!(error = %e, "the notice command did not run"),
    }
}

/// Runs `command` in the shell with the notice in its environment,
/// stopping it after [`LONGEST`].
fn run(command: &str, found: &Notice, workspace: &str) -> Result<(), String> {
    let mut shell = shell(command);
    let kind = match found.kind {
        NoticeKind::NeedsYou => "needs_you",
        NoticeKind::Finished => "finished",
        NoticeKind::Exited => "exited",
    };
    let mut child = termada_support::process::detach(&mut shell)
        .env("TERMADA_TITLE", &found.title)
        .env("TERMADA_BODY", &found.body)
        .env("TERMADA_KIND", kind)
        .env("TERMADA_PANE", found.pane.to_string())
        .env("TERMADA_WORKSPACE", workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start the shell: {e}"))?;
    let (said, errors) = std::sync::mpsc::channel();
    if let Some(err) = child.stderr.take() {
        std::thread::spawn(move || {
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                if said.send(line).is_err() {
                    return;
                }
            }
        });
    }
    let until = Instant::now() + LONGEST;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(100)),
            Ok(None) => {
                let _ = end_group(child.id(), Ending::Force);
                let _ = child.wait();
                return Err(format!(
                    "still running after {}s; stopped",
                    LONGEST.as_secs()
                ));
            }
            Err(e) => return Err(format!("cannot wait for it: {e}")),
        }
    };
    if status.success() {
        return Ok(());
    }
    // A program the command left running may hold its error output open,
    // so what it wrote is read for a moment, not to the end.
    let until = Instant::now() + ERROR_WAIT;
    let mut text = String::new();
    while text.chars().count() < ERROR_SHOWN
        && let Some(left) = until.checked_duration_since(Instant::now())
        && let Ok(line) = errors.recv_timeout(left)
    {
        text.push_str(&line);
        text.push(' ');
    }
    let text: String = text.trim().chars().take(ERROR_SHOWN).collect();
    Err(format!("{status}: {text}"))
}

/// `command` run by the shell.
#[cfg(not(windows))]
fn shell(command: &str) -> Command {
    let mut shell = Command::new("sh");
    shell.arg("-c").arg(command);
    shell
}

/// `cmd /S /C "<command>"` takes the command as written; an argument
/// quoted the usual Windows way would reach it changed.
#[cfg(windows)]
fn shell(command: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let mut shell = Command::new("cmd");
    shell.raw_arg(format!("/S /C \"{command}\""));
    shell
}

/// The local time as minutes after midnight.
fn local_minute() -> u16 {
    let now = jiff::Zoned::now();
    u16::from(now.hour().unsigned_abs()) * 60 + u16::from(now.minute().unsigned_abs())
}
