//! Whether Codex trusts Termada's hooks. Codex runs a hook only once the
//! user approves it in `/hooks`; `codex app-server` answers `hooks/list`
//! with each hook's trust.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

/// What Codex says about Termada's hooks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trust {
    /// Every one of them is trusted.
    Trusted,
    /// This many still wait for the user's approval.
    Untrusted {
        /// How many.
        count: usize,
    },
    /// The answer could not be had, and why.
    Unknown(String),
}

/// Asks the `codex` at `codex` about the hooks in `codex_home` whose
/// command is `command`, with or without an action after it. Gives up
/// after `limit`.
pub fn check(codex: &Path, codex_home: &Path, command: &str, limit: Duration) -> Trust {
    match hooks(codex, codex_home, limit) {
        Ok(hooks) => trust(&hooks, command),
        Err(reason) => Trust::Unknown(reason),
    }
}

/// The hooks `codex app-server` lists.
fn hooks(codex: &Path, codex_home: &Path, limit: Duration) -> Result<Vec<Value>, String> {
    let mut child = Command::new(codex)
        .arg("app-server")
        .env("CODEX_HOME", codex_home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot run {}: {e}", codex.display()))?;
    let requests = [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "clientInfo": { "name": "termada", "version": env!("CARGO_PKG_VERSION") }
        }}),
        json!({ "jsonrpc": "2.0", "method": "initialized" }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "hooks/list", "params": {} }),
    ];
    // Codex quits once its input closes, so stdin stays open until the
    // answer is in.
    let mut stdin = child.stdin.take();
    let wrote = stdin.as_mut().map(|stdin| {
        requests
            .iter()
            .try_for_each(|r| writeln!(stdin, "{r}"))
            .and_then(|()| stdin.flush())
    });
    let (tx, rx) = mpsc::channel();
    if let Some(stdout) = child.stdout.take() {
        thread::spawn(move || {
            let answer = BufReader::new(stdout)
                .lines()
                .map_while(Result::ok)
                .filter_map(|line| serde_json::from_str::<Value>(&line).ok())
                .find(|v| v.get("id") == Some(&json!(2)));
            let _ = tx.send(answer);
        });
    }
    let answer = rx.recv_timeout(limit);
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    if let Some(Err(e)) = wrote {
        return Err(format!("cannot talk to codex: {e}"));
    }
    let answer = match answer {
        Ok(Some(answer)) => answer,
        Ok(None) => return Err("codex closed without answering".into()),
        Err(_) => return Err("codex did not answer".into()),
    };
    if let Some(error) = answer.get("error") {
        let message = error.get("message").and_then(Value::as_str).unwrap_or("");
        return Err(format!("codex refused: {message}"));
    }
    let data = answer
        .pointer("/result/data")
        .and_then(Value::as_array)
        .ok_or("codex answered without a hook list")?;
    Ok(data
        .iter()
        .filter_map(|d| d.get("hooks").and_then(Value::as_array))
        .flatten()
        .cloned()
        .collect())
}

/// The trust of the hooks that run `command`.
fn trust(hooks: &[Value], command: &str) -> Trust {
    let ours: Vec<&Value> = hooks
        .iter()
        .filter(|h| {
            h.get("command")
                .and_then(Value::as_str)
                .is_some_and(|c| crate::install::runs_base(c, command))
        })
        .collect();
    if ours.is_empty() {
        return Trust::Unknown("Termada's hooks are not installed".into());
    }
    let count = ours
        .iter()
        .filter(|h| {
            !matches!(
                h.get("trustStatus").and_then(Value::as_str),
                Some("trusted" | "managed")
            )
        })
        .count();
    match count {
        0 => Trust::Trusted,
        count => Trust::Untrusted { count },
    }
}
