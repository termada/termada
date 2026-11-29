//! `hooks/<event>.d/`: executable files in the config folder that run on an
//! event, with no plugin around them.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use termada_api::schema::EventEnvelope;

/// Hook files that may run at once.
const MAX_RUNNING: usize = 16;

static RUNNING: AtomicUsize = AtomicUsize::new(0);

#[cfg(unix)]
fn runnable(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    file.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(windows)]
fn runnable(file: &Path) -> bool {
    file.is_file()
        && file.extension().and_then(|e| e.to_str()).is_some_and(|e| {
            ["exe", "cmd", "bat"]
                .iter()
                .any(|x| e.eq_ignore_ascii_case(x))
        })
}

/// The files to run for `event`, by name.
fn files(event: &str) -> Vec<PathBuf> {
    let Some(home) = termada_config::config_path().and_then(|c| c.parent().map(Path::to_owned))
    else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(home.join("hooks").join(format!("{event}.d"))) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let hidden = p
                .file_name()
                .and_then(|n| n.to_str())
                .is_none_or(|n| n.starts_with('.'));
            !hidden && runnable(p)
        })
        .collect();
    found.sort();
    found
}

/// Starts every hook file for `event`.
pub(super) fn run(name: &str, event: &EventEnvelope) {
    let files = files(name);
    if files.is_empty() {
        return;
    }
    let json = serde_json::to_string(event).unwrap_or_default();
    for file in files {
        if RUNNING.fetch_add(1, Ordering::SeqCst) >= MAX_RUNNING {
            RUNNING.fetch_sub(1, Ordering::SeqCst);
            tracing::warn!(hook = %file.display(), "too many hooks running; this one was skipped");
            continue;
        }
        let mut command = Command::new(&file);
        command
            .env("TERMADA_EVENT", name)
            .env("TERMADA_EVENT_JSON", &json)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(folder) = file.parent() {
            command.current_dir(folder);
        }
        match termada_support::process::without_window(&mut command).spawn() {
            Ok(mut child) => {
                let spawned = std::thread::Builder::new()
                    .name("termada-hook".into())
                    .spawn(move || {
                        let _ = child.wait();
                        RUNNING.fetch_sub(1, Ordering::SeqCst);
                    });
                if spawned.is_err() {
                    RUNNING.fetch_sub(1, Ordering::SeqCst);
                }
            }
            Err(e) => {
                RUNNING.fetch_sub(1, Ordering::SeqCst);
                tracing::warn!(hook = %file.display(), error = %e, "hook did not start");
            }
        }
    }
}
