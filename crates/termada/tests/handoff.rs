//! Handing a chat to another agent, through the real tools and daemon.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::{Daemon, open};
use serde_json::{Value, json};
use termada_proto::{ClientMsg, CommandId, Job, JobDone, PaneId, ServerMsg};

/// How the agent that takes over starts: it waits for a prompt, then works.
const TAKER: &str = r#"--agent-session-id destination
printf '\033[?2004h'
while IFS= read -r line; do
    printf '%s\n' "$line" >> prompt
    case "$line" in *'[201~'*) break;; esac
done
mv prompt received
"$TERMADA_BIN_PATH" pane report-agent --agent codex --state working --source test"#;

/// The stand-in runs each request in its own pane, including after a new
/// MCP connection. Only the receiving pane waits for an actual prompt.
fn install(home: &Path, agent: &str, startup: &str) {
    let path = home.join("tools").join(agent);
    fs::write(
        &path,
        format!(
            r#"#!/bin/sh
set -eu
cd "$HOME"
"$TERMADA_BIN_PATH" pane report-agent --agent {agent} --state idle --source test {startup}
while :; do
    if [ -f {agent}.in ]; then
        mv {agent}.in {agent}.req
        "$TERMADA_BIN_PATH" mcp < {agent}.req > {agent}.out
        mv {agent}.out {agent}.reply
    fi
    sleep 0.05
done
"#
        ),
    )
    .unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn call(home: &Path, agent: &str, name: &str, args: Value, error: bool) -> String {
    let request = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": name, "arguments": args},
    });
    let reply = home.join(format!("{agent}.reply"));
    let tmp = home.join(format!("{agent}.tmp"));
    fs::write(&tmp, format!("{request}\n")).unwrap();
    fs::rename(tmp, home.join(format!("{agent}.in"))).unwrap();
    let until = Instant::now() + Duration::from_secs(40);
    while !reply.exists() {
        assert!(Instant::now() < until, "{agent} did not answer {name}");
        std::thread::sleep(Duration::from_millis(50));
    }
    let result: Value = serde_json::from_slice(&fs::read(&reply).unwrap()).unwrap();
    fs::remove_file(reply).unwrap();
    assert_eq!(result["result"]["isError"], error, "{name} {result}");
    result["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// Makes the folder the stand-ins go in, first on the panes' `PATH`.
fn put_tools_on_path(home: &Path) -> PathBuf {
    let tools = home.join("tools");
    fs::create_dir_all(&tools).unwrap();
    fs::write(
        home.join(".profile"),
        format!(
            "PATH='{}':/usr/bin:/bin\nexport PATH\nset -m\n",
            tools.display()
        ),
    )
    .unwrap();
    tools
}

#[test]
fn the_new_agent_reads_the_whole_chat_and_takes_it_over() {
    let d = Daemon::start();
    let home = d.path();
    let tools = put_tools_on_path(home);
    let file = home.join("projects/example/source.jsonl");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let question = format!("{}final question", "é".repeat(24_000));
    let record = |role: &str, content: Value| json!({"type": role, "message": {"role": role, "content": content}});
    let rows = [
        record("user", json!(question)),
        record(
            "user",
            json!([
                {"type": "tool_result", "content": "private output"},
                {"type": "text", "text": "Keep the changes local."}
            ]),
        ),
        record("assistant", json!("The login page is fixed.")),
    ];
    fs::write(&file, rows.map(|row| format!("{row}\n")).concat()).unwrap();
    install(
        home,
        "claude",
        r#"--agent-session-id source --agent-session-path "$HOME/projects/example/source.jsonl""#,
    );
    install(home, "codex", TAKER);
    let mut c = common::Client::ready(&d.sock());
    let source = open(&mut c, home, &[tools.join("claude").to_str().unwrap()]);
    c.wait_model(Duration::from_secs(5), |m| {
        m.session_in(source)
            .is_some_and(|s| s.agent_session_id.as_deref() == Some("source"))
    });
    common::ok(common::termada(
        home,
        &["pane", "rename", &source.to_string(), "login page"],
    ));
    common::ok(common::termada(
        home,
        &["pane", "group", &source.to_string(), "Website"],
    ));

    let offer = json!({"agent": "codex", "brief": "Finish the review."});
    call(home, "claude", "handoff_session", offer.clone(), false);
    let m = c.wait_model(Duration::from_secs(10), |_| home.join("received").is_file());
    let prompt = fs::read_to_string(home.join("received")).unwrap();
    assert!(prompt.contains("Finish the review.") && prompt.contains("read_handoff"));
    let dest = m.panes.values().find(|p| p.id != source).unwrap().id;
    assert_ne!(m.panes[&dest].tab, m.panes[&source].tab);
    let group = |pane| m.session_in(pane).unwrap().group.clone();
    assert!(group(source).is_some());
    assert_eq!(group(dest), group(source));
    // Asking again in the same turn starts no second agent.
    assert!(call(home, "claude", "handoff_session", offer, true).contains("already offered"));

    let (mut said, mut args) = (Vec::new(), json!({}));
    loop {
        let page: Value =
            serde_json::from_str(&call(home, "codex", "read_handoff", args, false)).unwrap();
        for m in page["messages"].as_array().unwrap() {
            let text = m["text"].as_str().unwrap();
            match said.last_mut() {
                Some(last) if m["continued"] == true => *last = format!("{last}{text}"),
                _ => said.push(text.to_owned()),
            }
        }
        if page["next"].is_null() {
            break;
        }
        args = json!({"cursor": page["next"]});
    }
    assert_eq!(
        said,
        [
            question.as_str(),
            "Keep the changes local.",
            "The login page is fixed."
        ]
    );

    // An agent's shared server runs the tools outside the pane, and says
    // which conversation calls them.
    let read = from_shared_server(home, "destination", "read_handoff");
    assert_eq!(read["isError"], false, "{read}");
    let read = from_shared_server(home, "another", "read_handoff");
    assert_eq!(read["isError"], true, "{read}");

    // Only the agent it was offered to takes it over.
    call(home, "claude", "accept_handoff", json!({}), true);
    call(home, "codex", "accept_handoff", json!({}), false);
    let m = c.wait_model(Duration::from_secs(5), |m| {
        m.session_in(source).is_some_and(|s| s.settled)
    });
    assert!(!m.session_in(dest).unwrap().settled);
    assert_eq!(m.panes[&dest].label.as_deref(), Some("login page"));
    assert_eq!(m.panes[&source].label, None);
}

/// A tool call for `conversation` from a process in no pane.
fn from_shared_server(home: &Path, conversation: &str, name: &str) -> Value {
    let request = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": name, "arguments": {}, "_meta": {"threadId": conversation}},
    });
    fs::write(home.join("shared.req"), format!("{request}\n")).unwrap();
    let out = std::process::Command::new(common::BIN)
        .arg("mcp")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("TERMADA_HOME", home)
        .stdin(fs::File::open(home.join("shared.req")).unwrap())
        .output()
        .unwrap();
    let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
    reply["result"].clone()
}

/// Asks for the handoff as the chat's menu does.
fn hand_off(c: &mut common::Client, pane: PaneId) -> Result<JobDone, String> {
    let (id, agent) = (CommandId::new(), "codex".to_owned());
    let job = Job::Handoff { pane, agent };
    c.send(&ClientMsg::Run { id, job });
    loop {
        match c.recv() {
            ServerMsg::Ran { id: ran, result } if ran == id => return result,
            _ => {}
        }
    }
}

#[test]
fn the_menu_hands_off_a_chat_whose_agent_stopped_at_a_limit() {
    let d = Daemon::start();
    let home = d.path();
    let tools = put_tools_on_path(home);
    let said = json!({"type": "assistant", "message": {"content": "The plan is ready."}});
    fs::write(home.join("limited.jsonl"), format!("{said}\n")).unwrap();
    install(
        home,
        "claude",
        r#"--agent-session-id limited --agent-session-path "$HOME/limited.jsonl""#,
    );
    install(home, "codex", TAKER);
    let mut c = common::Client::ready(&d.sock());
    let source = open(&mut c, home, &[tools.join("claude").to_str().unwrap()]);
    c.wait_model(Duration::from_secs(5), |m| {
        m.session_in(source)
            .is_some_and(|s| s.agent_session_id.is_some())
    });
    let event = |name: &str| {
        let event = json!({"hook_event_name": name, "session_id": "limited",
            "prompt": "Ship it.", "error": "rate_limit"});
        common::claude_hook(&d, source, &event);
    };

    event("UserPromptSubmit");
    let refused = hand_off(&mut c, source).unwrap_err();
    assert!(refused.contains("still working"), "{refused}");
    assert_eq!(c.snapshot().1.panes.len(), 1);

    event("StopFailure");
    let done = hand_off(&mut c, source);
    let Ok(JobDone::Handed(taker)) = done else {
        panic!("{done:?}");
    };
    let m = c.snapshot().1;
    assert_eq!(m.workspace_of(taker), m.workspace_of(source));
    let page = call(home, "codex", "read_handoff", json!({}), false);
    assert!(page.contains("The plan is ready."), "{page}");
}
