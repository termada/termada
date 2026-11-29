//! A coding agent that costs nothing: it plays a scenario through the same
//! hook command a real agent runs, and writes real files, so Termada's
//! states, turns and review can be exercised without an account.
//!
//! Run it under the name of the agent it stands in for, because Termada
//! detects agents by process name. `scripts/dev replay` does that. The
//! scenario is one JSON step per line, read from `TERMADA_REPLAY`:
//!
//! ```json
//! {"print": "text for the screen"}
//! {"sleep_ms": 200}
//! {"write": {"path": "hello.txt", "text": "hello\n"}}
//! {"hook": {"payload": {"hook_event_name": "Stop"}}}
//! {"hook": {"action": "working", "payload": {}}}
//! ```
//!
//! `$CWD`, `$HOME` and `$SESSION` are filled in wherever they appear. When
//! the scenario ends the agent stays open and idle until its pane closes.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;

/// One line of a scenario.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Step {
    Print(String),
    SleepMs(u64),
    Write { path: String, text: String },
    Hook(Hook),
}

/// A payload for `termada pane hook`, with the action for agents whose hook
/// entries name one.
#[derive(Debug, Deserialize)]
struct Hook {
    action: Option<String>,
    payload: serde_json::Value,
}

/// What `$` names stand for in this run.
#[derive(Debug)]
struct Names {
    cwd: String,
    home: String,
    session: String,
}

impl Names {
    fn fill(&self, text: &str) -> String {
        text.replace("$CWD", &self.cwd)
            .replace("$HOME", &self.home)
            .replace("$SESSION", &self.session)
    }
}

fn main() -> ExitCode {
    // Termada runs each agent it finds with `--version` to tell which are
    // installed; playing the scenario then would write its files wherever
    // the daemon started.
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("replay agent");
        return ExitCode::SUCCESS;
    }
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("replay agent: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let agent = agent_name()?;
    let scenario = std::env::var("TERMADA_REPLAY")
        .map_err(|_| "TERMADA_REPLAY must name a scenario file".to_owned())?;
    let text = std::fs::read_to_string(&scenario).map_err(|e| format!("{scenario}: {e}"))?;
    let names = names()?;
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let step: Step = serde_json::from_str(&names.fill(line))
            .map_err(|e| format!("{scenario} line {}: {e}", index + 1))?;
        play(&agent, step)?;
    }
    hold();
    Ok(())
}

/// The agent this process stands in for: the name it was started under.
fn agent_name() -> Result<String, String> {
    std::env::args_os()
        .next()
        .map(PathBuf::from)
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .ok_or_else(|| "started without a program name".to_owned())
}

fn names() -> Result<Names, String> {
    let cwd = std::env::current_dir().map_err(|e| format!("no working folder: {e}"))?;
    let home = std::env::var("HOME").map_err(|_| "HOME is not set".to_owned())?;
    let started = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| format!("the clock is before 1970: {e}"))?
        .as_millis();
    Ok(Names {
        cwd: cwd.display().to_string(),
        home,
        session: format!(
            "00000000-0000-4000-8000-{:012x}",
            started & 0xffff_ffff_ffff
        ),
    })
}

fn play(agent: &str, step: Step) -> Result<(), String> {
    match step {
        Step::Print(text) => println!("{text}"),
        Step::SleepMs(ms) => std::thread::sleep(Duration::from_millis(ms)),
        Step::Write { path, text } => write_file(Path::new(&path), &text)?,
        Step::Hook(hook) => report(agent, &hook)?,
    }
    Ok(())
}

fn write_file(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Runs the hook command an agent's settings would run.
fn report(agent: &str, hook: &Hook) -> Result<(), String> {
    let mut command = Command::new("termada");
    command.args(["pane", "hook", agent]);
    command.args(&hook.action);
    let mut child = command
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| format!("termada is not on PATH: {e}"))?;
    let stdin = child
        .stdin
        .as_mut()
        .ok_or_else(|| "the hook command has no stdin".to_owned())?;
    stdin
        .write_all(hook.payload.to_string().as_bytes())
        .map_err(|e| format!("the hook command closed its stdin: {e}"))?;
    drop(child.stdin.take());
    let status = child
        .wait()
        .map_err(|e| format!("the hook command did not finish: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("the hook command failed: {status}"))
    }
}

/// Stays open, as an agent waiting for its next prompt does.
fn hold() {
    for line in std::io::stdin().lock().lines() {
        if line.is_err() {
            break;
        }
    }
}
