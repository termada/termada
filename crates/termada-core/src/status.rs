//! The values a window's tab row shows on its right, worked out on this
//! machine so a window reaching it from another one shows this one's host
//! name, time, and command output. A command runs when a window asks for
//! it and its interval has passed since the last run started, never two
//! runs of it at once; until then the last answer stands.

use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use termada_proto::StatusItem;

/// The most a command's output is read; the rest is thrown away.
const OUTPUT_BYTES: u64 = 64 * 1024;
/// How often a running command is checked for having ended.
const POLL: Duration = Duration::from_millis(50);

/// What the commands asked for last printed.
#[derive(Debug, Default)]
pub struct Statuses {
    runs: Mutex<HashMap<StatusItem, Run>>,
}

#[derive(Debug, Default)]
struct Run {
    value: Option<String>,
    started: Option<Instant>,
    running: bool,
}

impl Statuses {
    /// Each item's value, in order. Due commands start in the background
    /// with `env` in `cwd`, so their new values come with a later ask.
    pub fn values(
        self: &Arc<Self>,
        items: &[StatusItem],
        env: &[(String, String)],
        cwd: Option<PathBuf>,
    ) -> Vec<Option<String>> {
        items
            .iter()
            .map(|item| match item {
                StatusItem::Hostname => Some(termada_config::host_name()),
                StatusItem::Datetime(format) => {
                    jiff::fmt::strtime::format(format.as_str(), &jiff::Zoned::now()).ok()
                }
                StatusItem::Command { .. } => self.command(item, env, cwd.clone()),
            })
            .collect()
    }

    fn command(
        self: &Arc<Self>,
        item: &StatusItem,
        env: &[(String, String)],
        cwd: Option<PathBuf>,
    ) -> Option<String> {
        let StatusItem::Command {
            command,
            every,
            timeout,
        } = item
        else {
            return None;
        };
        let mut runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        let run = runs.entry(item.clone()).or_default();
        let due = run
            .started
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(u64::from(*every)));
        if due && !run.running {
            run.started = Some(Instant::now());
            run.running = true;
            let (me, item) = (self.clone(), item.clone());
            let (command, env) = (command.clone(), env.to_vec());
            let limit = Duration::from_secs(u64::from(*timeout));
            tokio::spawn(async move {
                let value = crate::blocking(move || Ok(run_once(&command, &env, cwd, limit)))
                    .await
                    .unwrap_or_else(|e: String| {
                        tracing::info!(error = %e, "status command not run");
                        None
                    });
                let mut runs = me.runs.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(run) = runs.get_mut(&item) {
                    run.value = value;
                    run.running = false;
                }
            });
        }
        run.value.clone()
    }
}

/// The last line `command` prints when it succeeds within `limit`, its
/// terminal control sequences removed; none when it fails, times out, or
/// prints nothing.
fn run_once(
    command: &str,
    env: &[(String, String)],
    cwd: Option<PathBuf>,
    limit: Duration,
) -> Option<String> {
    let mut cmd = termada_support::process::shell_command("/bin/sh", "-lc", command);
    cmd.envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(dir) = cwd.or_else(|| std::env::var_os("HOME").map(PathBuf::from)) {
        cmd.current_dir(dir);
    }
    let mut child = cmd
        .spawn()
        .inspect_err(|e| tracing::info!(error = %e, "status command not started"))
        .ok()?;
    let stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let mut stdout = stdout;
        let _ = stdout.by_ref().take(OUTPUT_BYTES).read_to_end(&mut out);
        // Drained so the command never blocks on a full pipe.
        let _ = std::io::copy(&mut stdout, &mut std::io::sink());
        out
    });
    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(POLL),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let out = reader.join().unwrap_or_default();
    if !status?.success() {
        return None;
    }
    String::from_utf8_lossy(&out)
        .lines()
        .map(plain)
        .rfind(|line| !line.is_empty())
}

/// `line` without terminal control sequences or other control characters,
/// trimmed.
fn plain(line: &str) -> String {
    let mut out = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            if !c.is_control() {
                out.push(c);
            }
            continue;
        }
        match chars.next() {
            // CSI: parameters, then one final byte.
            Some('[') => {
                for c in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&c) {
                        break;
                    }
                }
            }
            // OSC and the other strings: up to BEL or ESC \.
            Some(']' | 'P' | '_' | '^' | 'X') => {
                while let Some(c) = chars.next() {
                    if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out.trim().to_owned()
}
