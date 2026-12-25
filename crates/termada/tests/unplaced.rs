//! Hooks that run without a Termada pane, as in an agent's shared server:
//! their reports go to the pane running the conversation, and to no pane
//! when none clearly does.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::io::Write;
use std::path::Path;
use std::process::{Child, Command as Process, Stdio};
use std::time::{Duration, Instant};

use common::{BIN, Client, Daemon, STAND_IN, open, pane_cmd, termada};
use termada_proto::{AgentState, Model, PaneId, RequestId};

const FIRST: &str = "5f0c2d4e-8a1b-4c3d-9e7f-1a2b3c4d5e6f";
const SECOND: &str = "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
const WAIT: Duration = Duration::from_secs(3);

/// `termada pane hook <agent>` with no Termada pane variables, only the
/// home.
fn hook(home: &Path, agent: &str, event: &str, session: &str, cwd: &Path) -> Child {
    let payload = serde_json::json!({
        "hook_event_name": event,
        "session_id": session,
        "cwd": cwd,
        "permission_mode": "default",
        "prompt": "Fix the parser",
        "tool_name": "Bash",
        "tool_input": {"command": "cargo test"},
    });
    let mut child = Process::new(BIN)
        .args(["pane", "hook", agent])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("TERMADA_HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    child
}

/// Runs a hook to the end and returns what it printed.
fn fire(home: &Path, agent: &str, event: &str, session: &str, cwd: &Path) -> String {
    let out = hook(home, agent, event, session, cwd)
        .wait_with_output()
        .unwrap();
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

/// A pane in `cwd` whose agent is `agent`, with no conversation yet.
fn agent_pane(d: &Daemon, c: &mut Client, agent: &str, cwd: &Path) -> PaneId {
    let pane = open(c, cwd, STAND_IN);
    let report = ["pane", "report-agent", "--agent", agent, "--state", "idle"];
    let out = pane_cmd(&d.path().join("run/pane.sock"), &pane.to_string(), &report)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    c.wait_model(WAIT, |m| {
        m.session_in(pane)
            .is_some_and(|s| s.agent.as_deref() == Some(agent))
    });
    pane
}

fn conversation(model: &Model, pane: PaneId) -> Option<String> {
    model.session_in(pane)?.agent_session_id.clone()
}

/// Regression: a Codex conversation run in its shared server showed twice,
/// once in its pane and once in a row of its own, since the server's hooks
/// do not know the pane.
#[test]
fn a_hook_with_no_pane_reports_to_the_pane_running_its_agent() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let cwd = d.path().join("api");
    std::fs::create_dir_all(&cwd).unwrap();
    let pane = agent_pane(&d, &mut c, "codex", &cwd);

    fire(d.path(), "codex", "SessionStart", FIRST, &cwd);
    fire(d.path(), "codex", "UserPromptSubmit", FIRST, &cwd);
    let model = c.wait_model(WAIT, |m| {
        m.session_in(pane)
            .is_some_and(|s| s.activity == AgentState::Working)
    });
    assert_eq!(conversation(&model, pane).as_deref(), Some(FIRST));
    assert_eq!(model.panes.len(), 1);

    // Another conversation in that folder has no pane of its own.
    fire(d.path(), "codex", "SessionStart", SECOND, &cwd);
    fire(d.path(), "codex", "UserPromptSubmit", FIRST, &cwd);
    let model = c.wait_model(WAIT, |m| m.turns.len() == 2);
    assert_eq!(conversation(&model, pane).as_deref(), Some(FIRST));
    assert_eq!(model.panes.len(), 1);
}

/// Codex's shared server keeps the environment of the pane that started it,
/// whichever conversation it runs a hook for.
#[test]
fn a_shared_servers_hook_reports_to_its_conversations_pane() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let folder = |name: &str| {
        let dir = d.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    };
    let (api, web) = (folder("api"), folder("web"));
    let started_it = agent_pane(&d, &mut c, "codex", &api);
    fire(d.path(), "codex", "SessionStart", FIRST, &api);
    let other = agent_pane(&d, &mut c, "codex", &web);
    fire(d.path(), "codex", "SessionStart", SECOND, &web);

    let payload = d.path().join("payload.json");
    let prompt = serde_json::json!({
        "hook_event_name": "UserPromptSubmit", "session_id": SECOND, "cwd": web,
        "prompt": "Fix the parser",
    });
    std::fs::write(&payload, prompt.to_string()).unwrap();
    // The outer shell ends at once, so the inner one is in no pane.
    let server = format!("'{BIN}' pane hook codex < '{}'; :", payload.display());
    let out = Process::new("/bin/sh")
        .args(["-c", "/bin/sh -c \"$0\" codex app-server &", &server])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", d.path())
        .env("TERMADA_HOME", d.path())
        .env("TERMADA_ENV", "1")
        .env("TERMADA_SOCKET_PATH", d.path().join("run/pane.sock"))
        .env("TERMADA_PANE_ID", started_it.to_string())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");

    let model = c.wait_model(WAIT, |m| !m.turns.is_empty());
    let activity = |pane| model.session_in(pane).unwrap().activity;
    assert_eq!(activity(other), AgentState::Working);
    assert_eq!(activity(started_it), AgentState::Idle);
    assert_eq!(conversation(&model, started_it).as_deref(), Some(FIRST));
}

/// Regression: the installed hook script left at once outside a Termada
/// pane; the tests above call the binary directly and missed it.
#[test]
fn the_installed_hook_script_reports_without_a_pane() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let cwd = d.path().join("api");
    std::fs::create_dir_all(&cwd).unwrap();
    let pane = agent_pane(&d, &mut c, "claude", &cwd);
    let script = d.path().join("termada-agent-state.sh");
    std::fs::write(
        &script,
        termada_agents::install::script("claude", Path::new(BIN)),
    )
    .unwrap();
    let payload = serde_json::json!({
        "hook_event_name": "SessionStart",
        "session_id": FIRST,
        "cwd": cwd,
    });
    let mut child = Process::new("/bin/sh")
        .arg(&script)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", d.path())
        .env("TERMADA_HOME", d.path())
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success());
    c.wait_model(WAIT, |m| conversation(m, pane).as_deref() == Some(FIRST));
}

#[test]
fn a_request_without_a_pane_is_answered() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let cwd = d.path().to_path_buf();
    let pane = agent_pane(&d, &mut c, "claude", &cwd);
    fire(d.path(), "claude", "SessionStart", FIRST, &cwd);
    let asked = hook(d.path(), "claude", "PermissionRequest", FIRST, &cwd);
    let model = c.wait_model(WAIT, |m| m.requests.values().any(|r| r.status.is_open()));
    let request: RequestId = model
        .requests
        .values()
        .find(|r| r.status.is_open())
        .unwrap()
        .id;
    assert_eq!(model.requests[&request].pane, pane);

    let out = termada(
        d.path(),
        &["request", "answer", &request.to_string(), "--allow"],
    );
    assert!(out.status.success(), "{out:?}");
    let start = Instant::now();
    let out = asked.wait_with_output().unwrap();
    assert!(start.elapsed() < WAIT);
    let reply: serde_json::Value =
        serde_json::from_str(String::from_utf8(out.stdout).unwrap().trim()).unwrap();
    assert_eq!(
        reply["hookSpecificOutput"]["decision"]["behavior"],
        serde_json::json!("allow")
    );
}

#[test]
fn no_daemon_nothing_happens() {
    common::warm_up();
    let home = common::home();
    let start = Instant::now();
    let out = fire(home.path(), "claude", "SessionStart", FIRST, home.path());
    assert_eq!(out, "");
    assert!(start.elapsed() < Duration::from_millis(500));
    // No daemon was started and nothing was written.
    assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
}
