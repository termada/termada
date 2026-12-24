//! `termada agent …` through the real binary and a real daemon.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use common::{Client, Daemon, claude_hook, ok, open, pane_cmd, termada, termada_process};
use serde_json::Value;
use termada_proto::{AgentState, Command, PaneId, StateSource};

fn json(home: &Path, args: &[&str]) -> Value {
    serde_json::from_str(&ok(termada(home, args))).unwrap()
}

/// Opens a pane whose integration reports `claude` in `state`, then runs a
/// fake `claude` so detection keeps the report.
fn reported_agent(d: &Daemon, c: &mut Client, state: &str) -> PaneId {
    let bin = d.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let fake = bin.join("claude");
    if !fake.exists() {
        std::os::unix::fs::symlink("/bin/sleep", &fake).unwrap();
    }
    let script = format!(
        "\"$TERMADA_BIN_PATH\" pane report-agent --agent claude --state {state} --source t; \
         exec {} 60",
        fake.display()
    );
    let pane = open(c, d.path(), &["sh", "-c", &script]);
    c.wait_model(Duration::from_secs(5), |m| {
        m.session_in(pane)
            .is_some_and(|s| s.state_source == StateSource::Report)
    });
    pane
}

#[test]
fn agent_targets_name_a_pane_by_its_label() {
    let d = Daemon::start();
    let home = d.path();
    let mut c = Client::ready(&d.sock());
    let first = reported_agent(&d, &mut c, "working");
    let second = reported_agent(&d, &mut c, "idle");
    let (first, second) = (first.to_string(), second.to_string());
    ok(termada(home, &["pane", "rename", &first, "reviewer"]));
    ok(termada(home, &["pane", "rename", &second, "reviewer"]));

    let out = termada(home, &["agent", "get", "reviewer"]);
    assert!(!out.status.success(), "a shared name picked a pane");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains(&first) && err.contains(&second),
        "the refusal names both panes: {err}"
    );

    ok(termada(home, &["pane", "rename", &second, "writer"]));
    let got = json(home, &["agent", "get", "reviewer", "--json"]);
    assert_eq!(got["name"], "reviewer");
    assert_eq!(got["pane"], first.as_str());
    assert_eq!(got["agent"], "claude");
    assert_eq!(got["status"], "working");

    let list = ok(termada(home, &["agent", "list"]));
    assert!(
        list.contains("reviewer") && list.contains("writer"),
        "{list}"
    );
}

/// Regression: an empty target, as an unset shell variable gives, matched
/// every pane ID, so with one agent running it named that agent.
#[test]
fn an_empty_agent_target_names_no_agent() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    reported_agent(&d, &mut c, "idle");
    let out = termada(d.path(), &["agent", "get", ""]);
    assert!(!out.status.success(), "an empty target picked an agent");
}

/// Regression: `agent rename` took any name, even one another agent had,
/// and had no `--clear`.
#[test]
fn agent_rename_refuses_a_name_another_agent_has() {
    let d = Daemon::start();
    let home = d.path();
    let mut c = Client::ready(&d.sock());
    let first = reported_agent(&d, &mut c, "idle").to_string();
    let second = reported_agent(&d, &mut c, "idle").to_string();
    ok(termada(home, &["agent", "rename", &first, "reviewer"]));

    let out = termada(home, &["agent", "rename", &second, "reviewer"]);
    assert!(!out.status.success(), "two agents took one name");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains(&first),
        "the refusal names the other pane: {err}"
    );
    let out = termada(home, &["agent", "rename", &second, "Code \"Review\""]);
    assert!(!out.status.success(), "took a name with a quote");
    ok(termada(home, &["agent", "rename", &second, "Code Review"]));

    ok(termada(home, &["agent", "rename", "reviewer", "--clear"]));
    let got = json(home, &["agent", "get", &first, "--json"]);
    assert!(got["name"].is_null(), "{got}");
}

/// Reports `claude` in `state` for `pane`, as its integration would.
fn report(d: &Daemon, pane: PaneId, state: &str) {
    let status = pane_cmd(
        &d.path().join("run/pane.sock"),
        &pane.to_string(),
        &[
            "pane",
            "report-agent",
            "--agent",
            "claude",
            "--state",
            state,
            "--source",
            "t",
        ],
    )
    .status()
    .unwrap();
    assert!(status.success());
}

#[test]
fn agent_wait_ends_when_the_agent_quits() {
    let d = Daemon::start();
    let home = d.path();
    let mut c = Client::ready(&d.sock());
    let bin = d.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let fake = bin.join("claude");
    std::os::unix::fs::symlink("/bin/sleep", &fake).unwrap();
    // Working, then the agent's program ends 3 s in.
    let script = format!(
        "\"$TERMADA_BIN_PATH\" pane report-agent --agent claude --state working --source t; \
         exec {} 3",
        fake.display()
    );
    let quitting = open(&mut c, d.path(), &["sh", "-c", &script]);
    c.wait_model(Duration::from_secs(5), |m| {
        m.session_in(quitting)
            .is_some_and(|s| s.state_source == StateSource::Report)
    });
    let started = Instant::now();
    let out = termada(
        home,
        &[
            "agent",
            "wait",
            &quitting.to_string(),
            "--until",
            "idle",
            "--timeout",
            "20000",
        ],
    );
    assert!(!out.status.success(), "the wait outlived its agent");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("ended"), "{err}");
    assert!(started.elapsed() < Duration::from_secs(8), "ended late");

    let pane = reported_agent(&d, &mut c, "working");
    let wait = termada_process(home, &["agent", "wait", &pane.to_string()])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    report(&d, pane, "idle");
    let out = wait.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    // A turn nobody saw finish reads as done.
    assert!(String::from_utf8_lossy(&out.stdout).contains("done"));
}

/// Regression: `stop_agent` pressed Escape as a typed key, not as an
/// interrupt, so an agent that reports no interrupt, as Claude Code does
/// not, still read as working once it had stopped.
#[test]
fn an_interrupt_stops_an_agent_that_reports_none() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = reported_agent(&d, &mut c, "working");
    c.command(Command::PaneInterrupt {
        pane,
        expect_session: None,
    })
    .unwrap();
    c.wait_model(Duration::from_secs(5), |m| {
        m.session_in(pane)
            .is_some_and(|s| s.activity != AgentState::Working)
    });
}

#[test]
fn agent_prompt_refuses_a_blocked_agent() {
    let d = Daemon::start();
    let home = d.path();
    let mut c = Client::ready(&d.sock());
    let bin = d.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    // An agent that shows what it is given: the terminal echoes it.
    let fake = bin.join("claude");
    std::os::unix::fs::symlink("/bin/cat", &fake).unwrap();
    let script = format!(
        "\"$TERMADA_BIN_PATH\" pane report-agent --agent claude --state blocked --source t; \
         exec {}",
        fake.display()
    );
    let pane = open(&mut c, d.path(), &["sh", "-c", &script]);
    c.wait_model(Duration::from_secs(5), |m| {
        m.session_in(pane)
            .is_some_and(|s| s.state_source == StateSource::Report)
    });
    let id = pane.to_string();

    let out = termada(home, &["agent", "prompt", &id, "hello"]);
    assert!(!out.status.success(), "prompted an agent that was asking");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("asking you"), "{err}");
    std::thread::sleep(Duration::from_secs(1));
    assert!(!c.pane_text(pane, 0).contains("hello"), "typed anyway");

    report(&d, pane, "idle");
    c.wait_model(Duration::from_secs(5), |m| {
        m.session_in(pane)
            .is_some_and(|s| s.activity == termada_proto::AgentState::Idle)
    });
    ok(termada(home, &["agent", "prompt", &id, "hello"]));
    ok(termada(
        home,
        &[
            "pane",
            "wait-output",
            &id,
            "--match",
            "hello",
            "--timeout",
            "3000",
        ],
    ));
}

#[test]
fn agent_start_types_the_agent_into_the_shell_prompt() {
    use std::os::unix::fs::PermissionsExt;
    let d = Daemon::start();
    let home = d.path();
    let tools = home.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    // An agent that shows its arguments, says it is ready, and stays.
    let agent = tools.join("codex");
    std::fs::write(
        &agent,
        "#!/bin/sh\necho \"codex was given: $*\"\n\
         \"$TERMADA_BIN_PATH\" pane report-agent --agent codex --state idle --source t\n\
         sleep 30\n",
    )
    .unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    // Only the login shell finds it.
    std::fs::write(
        home.join(".profile"),
        format!("PATH='{}':$PATH\nexport PATH\nset -m\n", tools.display()),
    )
    .unwrap();
    let mut c = Client::ready(&d.sock());
    let busy = open(&mut c, home, &["sleep", "30"]).to_string();
    let out = termada(
        home,
        &["agent", "start", "busy", "--kind", "codex", "--pane", &busy],
    );
    assert!(!out.status.success(), "typed into a program");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("busy"), "{err}");

    let made = json(
        home,
        &[
            "workspace",
            "new",
            "--cwd",
            home.to_str().unwrap(),
            "--json",
        ],
    );
    let shell = made["pane"].as_str().unwrap().to_owned();
    let got: Value = serde_json::from_str(&ok(termada(
        home,
        &[
            "agent", "start", "rev", "--kind", "codex", "--pane", &shell, "--json", "--", "resume",
            "s9",
        ],
    )))
    .unwrap();
    assert_eq!(got["name"], "rev");
    assert_eq!(got["agent"], "codex");
    ok(termada(
        home,
        &[
            "pane",
            "wait-output",
            &shell,
            "--match",
            "codex was given: resume s9",
            "--timeout",
            "3000",
        ],
    ));
    // The conversation it resumes is its session's.
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let got = json(home, &["agent", "get", "rev", "--json"]);
        if got["agent_session"] == "s9" {
            break;
        }
        assert!(Instant::now() < deadline, "{got}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Regression: `agent start` called an agent ready the moment it showed
/// idle, before its prompt took input, so a prompt sent next lost its
/// Enter and a question the agent asked on starting (Claude Code's
/// folder trust) went unseen. It now waits out the settle delay.
#[test]
fn agent_start_waits_for_the_agent_to_settle() {
    use std::os::unix::fs::PermissionsExt;
    let d = Daemon::start();
    let home = d.path();
    let tools = home.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    // Idle at once, then a question a moment later.
    let agent = tools.join("claude");
    std::fs::write(
        &agent,
        "#!/bin/sh\n\"$TERMADA_BIN_PATH\" pane report-agent --agent claude --state idle --source t\n\
         sleep 1\n\
         \"$TERMADA_BIN_PATH\" pane report-agent --agent claude --state blocked --source t\n\
         sleep 30\n",
    )
    .unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        home.join(".profile"),
        format!("PATH='{}':$PATH\nexport PATH\nset -m\n", tools.display()),
    )
    .unwrap();
    let _c = Client::ready(&d.sock());
    let made = json(
        home,
        &[
            "workspace",
            "new",
            "--cwd",
            home.to_str().unwrap(),
            "--json",
        ],
    );
    let shell = made["pane"].as_str().unwrap().to_owned();
    let out = termada(
        home,
        &[
            "agent", "start", "new", "--kind", "claude", "--pane", &shell,
        ],
    );
    assert!(!out.status.success(), "ready before it settled: {out:?}");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("asking you something"), "{err}");
}

/// Regression: a Codex start whose agent never showed kept its
/// conversation waiting, and the next Codex run in that pane took it.
#[test]
fn a_codex_start_that_never_showed_leaves_no_conversation_behind() {
    use std::os::unix::fs::PermissionsExt;
    let d = Daemon::start();
    let home = d.path();
    let tools = home.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    // Only the test's tools: no Codex installed on this machine is found.
    std::fs::write(
        home.join(".profile"),
        format!(
            "PATH='{}':/usr/bin:/bin\nexport PATH\nset -m\n",
            tools.display()
        ),
    )
    .unwrap();
    let _c = Client::ready(&d.sock());
    let made = json(
        home,
        &[
            "workspace",
            "new",
            "--cwd",
            home.to_str().unwrap(),
            "--json",
        ],
    );
    let shell = made["pane"].as_str().unwrap().to_owned();
    // A codex that never shows: the start gives up.
    let agent = tools.join("codex");
    std::fs::write(&agent, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let started = Instant::now();
    let out = termada(
        home,
        &[
            "agent",
            "start",
            "rev",
            "--kind",
            "codex",
            "--pane",
            &shell,
            "--timeout",
            "3500",
            "--",
            "resume",
            "s9",
        ],
    );
    assert!(!out.status.success(), "{out:?}");
    // Past the wait for the typed agent, a Codex is run by hand.
    std::thread::sleep(Duration::from_secs(33).saturating_sub(started.elapsed()));
    std::fs::write(
        &agent,
        "#!/bin/sh\n\"$TERMADA_BIN_PATH\" pane report-agent --agent codex --state idle --source t\n\
         sleep 30\n",
    )
    .unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    ok(termada(home, &["pane", "run", &shell, "codex"]));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !termada(home, &["agent", "get", "rev", "--json"])
        .status
        .success()
    {
        assert!(
            Instant::now() < deadline,
            "codex never showed: {}",
            ok(termada(home, &["pane", "read", &shell]))
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_secs(1));
    let got = json(home, &["agent", "get", "rev", "--json"]);
    assert_ne!(got["agent_session"], "s9", "{got}");
}

/// Calls `start_agent` for a claude, played by `script`, from a program in a
/// pane, as an agent would; the tool's reply, the caller's pane and a client.
fn start_from_a_lead(d: &Daemon, script: &str) -> (Value, PaneId, Client) {
    start_from_a_lead_with(d, script, serde_json::json!({"agent": "claude"}))
}

fn start_from_a_lead_with(d: &Daemon, script: &str, arguments: Value) -> (Value, PaneId, Client) {
    use std::os::unix::fs::PermissionsExt;
    let home = d.path();
    let tools = home.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    std::fs::write(
        home.join(".profile"),
        format!(
            "PATH='{}':/usr/bin:/bin\nexport PATH\nset -m\n",
            tools.display()
        ),
    )
    .unwrap();
    let agent = tools.join("claude");
    std::fs::write(&agent, script).unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let call = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": "start_agent", "arguments": arguments},
    });
    std::fs::write(home.join("call.json"), format!("{call}\n")).unwrap();
    let mut c = Client::ready(&d.sock());
    let lead_script = format!(
        "\"$TERMADA_BIN_PATH\" mcp < '{0}/call.json' > '{0}/reply.json'; sleep 60",
        home.display()
    );
    let lead = open(&mut c, home, &["sh", "-c", &lead_script]);
    let deadline = Instant::now() + Duration::from_secs(40);
    let reply = loop {
        let text = std::fs::read_to_string(home.join("reply.json")).unwrap_or_default();
        if text.ends_with('\n') {
            break text;
        }
        assert!(Instant::now() < deadline, "start_agent never answered");
        std::thread::sleep(Duration::from_millis(100));
    };
    (serde_json::from_str(&reply).unwrap(), lead, c)
}

/// The worker `lead` started.
fn worker_of(model: &termada_proto::Model, lead: PaneId) -> &termada_proto::Pane {
    model
        .panes
        .values()
        .find(|p| p.lead == Some(termada_proto::Lead::Pane(lead)))
        .expect("no worker pane")
}

/// Regression: when an agent stopped at a screen it shows before its
/// prompt, such as a folder trust question, `start_agent` failed before it
/// made the caller the worker's lead, so the lead could not close it.
#[test]
fn a_start_that_stops_at_a_question_still_has_its_lead() {
    let d = Daemon::start();
    // A claude that asks something before its prompt shows.
    let (reply, lead, mut c) = start_from_a_lead(
        &d,
        "#!/bin/sh\n\"$TERMADA_BIN_PATH\" pane report-agent --agent claude --state blocked \
         --source t\nsleep 60\n",
    );
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert!(text.contains("It is your worker"), "{text}");
    worker_of(&c.snapshot().1, lead);
}

/// Regression: `start_agent` required the calling agent to name its worker,
/// and the pane took that made-up name as if the user had chosen it.
#[test]
fn a_worker_an_agent_starts_takes_no_name_from_it() {
    let d = Daemon::start();
    let (reply, lead, mut c) = start_from_a_lead(
        &d,
        "#!/bin/sh\n\"$TERMADA_BIN_PATH\" pane report-agent --agent claude --state idle \
         --source t\nsleep 60\n",
    );
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    assert_eq!(worker_of(&c.snapshot().1, lead).label, None);
}

/// Regression: a worker that messaged its lead during a turn ended it
/// without its lead hearing, so the lead waited on a turn already over.
#[test]
fn a_lead_hears_a_turn_end_after_its_worker_messaged_it() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let lead = reported_agent(&d, &mut c, "idle");
    let worker = open(&mut c, d.path(), common::STAND_IN);
    let hook = |event: &str, extra: serde_json::Value| {
        let mut payload = serde_json::json!({
            "session_id": "w1",
            "hook_event_name": event,
            "cwd": d.path(),
        });
        for (k, v) in extra.as_object().unwrap() {
            payload[k] = v.clone();
        }
        claude_hook(&d, worker, &payload);
    };
    hook("UserPromptSubmit", serde_json::json!({"prompt": "count"}));
    c.command(Command::PaneLead {
        pane: worker,
        lead: termada_proto::Lead::Pane(lead),
    })
    .unwrap();
    c.command(Command::MessageSend {
        to: lead,
        from: Some(worker),
        far: None,
        text: "5 lines".into(),
        mode: termada_proto::MessageMode::Auto,
        result_schema: None,
    })
    .unwrap();
    hook(
        "Stop",
        serde_json::json!({"last_assistant_message": "5 lines"}),
    );
    c.wait_model(Duration::from_secs(10), |m| {
        m.messages
            .values()
            .any(|x| x.from.is_none() && x.text.contains("finished its turn after messaging you"))
    });
}

#[test]
fn a_worker_joins_its_leads_group_until_it_is_taken_out() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let lead = reported_agent(&d, &mut c, "idle");
    let [first, second] = [(); 2].map(|()| open(&mut c, d.path(), common::STAND_IN));
    let mut led = |pane| {
        let lead = termada_proto::Lead::Pane(lead);
        c.command(Command::PaneLead { pane, lead }).unwrap();
    };
    led(first);
    led(second);
    let group = |c: &mut Client, pane| c.snapshot().1.session_in(pane).unwrap().group.clone();
    let shared = group(&mut c, lead).unwrap();
    assert_eq!(group(&mut c, first).as_ref(), Some(&shared));
    assert_eq!(group(&mut c, second).as_ref(), Some(&shared));

    let first_id = first.to_string();
    ok(termada(d.path(), &["pane", "group", &first_id, "--off"]));
    assert_eq!(group(&mut c, first), None);
    // Its name, in any case, puts it back in the same group.
    let name = shared.name.to_uppercase();
    ok(termada(d.path(), &["pane", "group", &first_id, &name]));
    assert_eq!(group(&mut c, first), Some(shared));
}

#[test]
fn agent_explain_names_the_rule_that_matched() {
    let home = common::home();
    let screen = home.path().join("screen.txt");
    std::fs::write(&screen, "> fix the build\n\n✻ Pondering…\n").unwrap();
    let path = screen.to_str().unwrap();
    let out = ok(termada(
        home.path(),
        &["agent", "explain", "--file", path, "--agent", "claude"],
    ));
    assert!(out.contains("state: working"), "{out}");
    assert!(out.contains("rule: live_turn_working"), "{out}");
    let verbose = ok(termada(
        home.path(),
        &[
            "agent", "explain", "--file", path, "--agent", "claude", "-v",
        ],
    ));
    assert!(verbose.contains("✓ live_turn_working"), "{verbose}");
    assert!(verbose.contains("✗ "), "{verbose}");
}

/// Regression: a `tools/call` without `arguments`, which MCP allows for a
/// tool that needs none, was refused as not an object.
#[test]
fn a_tool_call_without_arguments_runs() {
    use std::io::{BufRead, BufReader, Write};
    let d = Daemon::start();
    let mut mcp = termada_process(d.path(), &["mcp"])
        .env_remove("TERMADA_PANE_ID")
        .env_remove("TERMADA_SOCKET_PATH")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = mcp.stdin.take().unwrap();
    writeln!(
        input,
        r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"list_agents"}}}}"#
    )
    .unwrap();
    drop(input);
    let mut line = String::new();
    BufReader::new(mcp.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    mcp.wait().unwrap();
    let reply: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(reply["result"]["isError"], false, "{reply}");
}

#[test]
fn triage_opens_no_pane_when_no_agent_is_installed() {
    let d = Daemon::start();
    let home = d.path();
    let mut c = Client::ready(&d.sock());
    let out = home.join("triage.out");
    let script = format!(
        "\"$TERMADA_BIN_PATH\" triage > {} 2>&1; sleep 60",
        out.display()
    );
    open(&mut c, home, &["sh", "-c", &script]);
    let started = Instant::now();
    let printed = loop {
        let text = std::fs::read_to_string(&out).unwrap_or_default();
        if text.contains("Its report goes to") || started.elapsed() > Duration::from_secs(10) {
            break text;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(printed.contains("Ask any agent"), "{printed}");
    assert_eq!(c.snapshot().1.panes.len(), 1);
}

#[test]
fn start_agent_detached_starts_standalone_without_lead() {
    let d = Daemon::start();
    let (reply, caller, mut c) = start_from_a_lead_with(
        &d,
        "#!/bin/sh\n\"$TERMADA_BIN_PATH\" pane report-agent --agent claude --state idle \
         --source t\nsleep 60\n",
        serde_json::json!({"agent": "claude", "detached": true}),
    );
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    assert!(text.contains("It is detached"), "{text}");

    let model = c.snapshot().1;
    let started = model
        .panes
        .values()
        .find(|p| p.id != caller)
        .expect("detached pane started");
    assert_eq!(started.lead, None);
    assert_ne!(
        started.tab, model.panes[&caller].tab,
        "detached agent opens in its own tab"
    );
}

#[test]
fn start_agent_refuses_detached_with_result_schema_before_opening_pane() {
    let d = Daemon::start();
    let (reply, _caller, mut c) = start_from_a_lead_with(
        &d,
        "#!/bin/sh\nsleep 60\n",
        serde_json::json!({
            "agent": "claude",
            "detached": true,
            "result_schema": {"type": "object"}
        }),
    );
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert!(
        text.contains("detached cannot be combined with result_schema"),
        "{text}"
    );
    assert_eq!(c.snapshot().1.panes.len(), 1);
}

#[test]
fn detaching_a_worker_clears_its_lead_and_stops_notifications() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let lead = reported_agent(&d, &mut c, "idle");
    let worker = reported_agent(&d, &mut c, "idle");
    let hook = |event: &str, extra: serde_json::Value| {
        let mut payload = serde_json::json!({
            "session_id": "w-detach",
            "hook_event_name": event,
            "cwd": d.path(),
        });
        for (k, v) in extra.as_object().unwrap() {
            payload[k] = v.clone();
        }
        claude_hook(&d, worker, &payload);
    };

    // Attach lead, then detach via CLI `termada agent detach`.
    c.command(Command::PaneLead {
        pane: worker,
        lead: termada_proto::Lead::Pane(lead),
    })
    .unwrap();
    let out = ok(termada(d.path(), &["agent", "detach", &worker.to_string()]));
    assert!(out.contains("Detached"), "{out}");
    assert_eq!(c.snapshot().1.panes[&worker].lead, None);

    // Re-attach and detach via public API `pane.unlead`.
    c.command(Command::PaneLead {
        pane: worker,
        lead: termada_proto::Lead::Pane(lead),
    })
    .unwrap();
    let api_out = ok(termada(
        d.path(),
        &[
            "api",
            "call",
            "pane.unlead",
            &format!(r#"{{"pane_id":"{worker}"}}"#),
        ],
    ));
    let api_reply: Value = serde_json::from_str(&api_out).unwrap();
    assert_eq!(api_reply["result"]["type"], "ok", "{api_out}");
    assert_eq!(c.snapshot().1.panes[&worker].lead, None);

    // A turn finishing after detach does not notify the former lead.
    hook("UserPromptSubmit", serde_json::json!({"prompt": "hi"}));
    hook(
        "Stop",
        serde_json::json!({"last_assistant_message": "done"}),
    );
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        c.snapshot().1.messages.is_empty(),
        "former lead should not be notified after detach"
    );
}

#[test]
fn mcp_detach_agent_allows_lead_or_self_and_refuses_unrelated_caller() {
    let d = Daemon::start();
    let home = d.path();
    let mut c = Client::ready(&d.sock());
    let run_mcp = |c: &mut Client, tag: &str, call: Value| -> (PaneId, Value) {
        let req_path = home.join(format!("req-{tag}.json"));
        let res_path = home.join(format!("res-{tag}.json"));
        std::fs::write(&req_path, format!("{call}\n")).unwrap();
        let script = format!(
            "\"$TERMADA_BIN_PATH\" pane report-agent --agent claude --state idle --source t; \
             \"$TERMADA_BIN_PATH\" mcp < '{}' > '{}'; sleep 60",
            req_path.display(),
            res_path.display()
        );
        let pane = open(c, home, &["sh", "-c", &script]);
        let deadline = Instant::now() + Duration::from_secs(15);
        let text = loop {
            let s = std::fs::read_to_string(&res_path).unwrap_or_default();
            if s.ends_with('\n') {
                break s;
            }
            assert!(Instant::now() < deadline, "mcp {tag} never answered");
            std::thread::sleep(Duration::from_millis(50));
        };
        (pane, serde_json::from_str(&text).unwrap())
    };

    // Start a worker, then have an unrelated pane try to detach it -> refused.
    let lead = reported_agent(&d, &mut c, "idle");
    let worker = reported_agent(&d, &mut c, "idle");
    c.command(Command::PaneLead {
        pane: worker,
        lead: termada_proto::Lead::Pane(lead),
    })
    .unwrap();
    let (_stranger, reply) = run_mcp(
        &mut c,
        "stranger",
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": "detach_agent", "arguments": {"agent": worker.to_string()}},
        }),
    );
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert_eq!(
        c.snapshot().1.panes[&worker].lead,
        Some(termada_proto::Lead::Pane(lead))
    );

    // Lead detaches its own worker -> succeeds and keeps worker running.
    let req_lead = home.join("req-lead.json");
    let res_lead = home.join("res-lead.json");
    std::fs::write(
        &req_lead,
        format!(
            "{}\n",
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {"name": "detach_agent", "arguments": {"agent": worker.to_string()}},
            })
        ),
    )
    .unwrap();
    let lead_script = format!(
        "\"$TERMADA_BIN_PATH\" pane report-agent --agent claude --state idle --source t; \
         while [ ! -f '{0}/go-lead' ]; do sleep 0.05; done; \
         \"$TERMADA_BIN_PATH\" mcp < '{1}' > '{2}'; sleep 60",
        home.display(),
        req_lead.display(),
        res_lead.display()
    );
    let lead_pane = open(&mut c, home, &["sh", "-c", &lead_script]);
    c.wait_model(Duration::from_secs(10), |m| {
        m.session_in(lead_pane)
            .is_some_and(|s| s.agent.as_deref() == Some("claude"))
    });
    c.command(Command::PaneLead {
        pane: worker,
        lead: termada_proto::Lead::Pane(lead_pane),
    })
    .unwrap();
    std::fs::write(home.join("go-lead"), "1").unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    let lead_reply: Value = loop {
        let s = std::fs::read_to_string(&res_lead).unwrap_or_default();
        if s.ends_with('\n') {
            break serde_json::from_str(&s).unwrap();
        }
        assert!(Instant::now() < deadline, "lead detach never answered");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(lead_reply["result"]["isError"], false, "{lead_reply}");
    assert_eq!(c.snapshot().1.panes[&worker].lead, None);
    assert!(matches!(
        c.snapshot().1.panes[&worker].status,
        termada_proto::PaneStatus::Running { .. }
    ));
    // Have the worker detach itself via `detach_agent` with no `agent` arg.
    let req_self = home.join("req-self.json");
    let res_self = home.join("res-self.json");
    std::fs::write(
        &req_self,
        format!(
            "{}\n",
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {"name": "detach_agent", "arguments": {}},
            })
        ),
    )
    .unwrap();
    let self_script = format!(
        "\"$TERMADA_BIN_PATH\" pane report-agent --agent claude --state idle --source t; \
         while [ ! -f '{0}/go' ]; do sleep 0.05; done; \
         \"$TERMADA_BIN_PATH\" mcp < '{1}' > '{2}'; sleep 60",
        home.display(),
        req_self.display(),
        res_self.display()
    );
    let self_worker = open(&mut c, home, &["sh", "-c", &self_script]);
    c.wait_model(Duration::from_secs(10), |m| {
        m.session_in(self_worker)
            .is_some_and(|s| s.agent.as_deref() == Some("claude"))
    });
    c.command(Command::PaneLead {
        pane: self_worker,
        lead: termada_proto::Lead::Pane(lead),
    })
    .unwrap();
    std::fs::write(home.join("go"), "1").unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    let self_reply: Value = loop {
        let s = std::fs::read_to_string(&res_self).unwrap_or_default();
        if s.ends_with('\n') {
            break serde_json::from_str(&s).unwrap();
        }
        assert!(Instant::now() < deadline, "self detach never answered");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(self_reply["result"]["isError"], false, "{self_reply}");
    assert_eq!(c.snapshot().1.panes[&self_worker].lead, None);
    assert!(matches!(
        c.snapshot().1.panes[&self_worker].status,
        termada_proto::PaneStatus::Running { .. }
    ));
}

#[test]
fn mcp_orchestration_queues_reads_inbox_and_wakes_wait_without_deadlock() {
    let d = Daemon::start();
    let home = d.path();
    let mut c = Client::ready(&d.sock());

    // Start two working agents: alpha and beta.
    let alpha_req_wait = home.join("alpha-wait.json");
    let alpha_res_wait = home.join("alpha-wait-res.json");
    let beta_req_read = home.join("beta-read.json");
    let beta_res_read = home.join("beta-read-res.json");
    let beta_req_reply = home.join("beta-reply.json");
    let beta_res_reply = home.join("beta-reply-res.json");
    let alpha_req_queue = home.join("alpha-queue.json");
    let alpha_res_queue = home.join("alpha-queue-res.json");

    let alpha_script = format!(
        "\"$TERMADA_BIN_PATH\" pane report-agent --agent claude --state working --source t; \
         while [ ! -f '{0}/step1' ]; do sleep 0.05; done; \
         \"$TERMADA_BIN_PATH\" mcp < '{1}' > '{2}'; \
         while [ ! -f '{0}/step3' ]; do sleep 0.05; done; \
         \"$TERMADA_BIN_PATH\" mcp < '{3}' > '{4}'; \
         sleep 60",
        home.display(),
        alpha_req_queue.display(),
        alpha_res_queue.display(),
        alpha_req_wait.display(),
        alpha_res_wait.display()
    );
    let beta_script = format!(
        "\"$TERMADA_BIN_PATH\" pane report-agent --agent codex --state working --source t; \
         while [ ! -f '{0}/step2' ]; do sleep 0.05; done; \
         \"$TERMADA_BIN_PATH\" mcp < '{1}' > '{2}'; \
         while [ ! -f '{0}/step4' ]; do sleep 0.05; done; \
         \"$TERMADA_BIN_PATH\" mcp < '{3}' > '{4}'; \
         sleep 60",
        home.display(),
        beta_req_read.display(),
        beta_res_read.display(),
        beta_req_reply.display(),
        beta_res_reply.display()
    );

    // Start Bash directly. On macOS, sh can hand off to Bash after the
    // first observation, clearing the agent that just reported in the pane.
    let alpha = open(&mut c, home, &["bash", "-c", &alpha_script]);
    let beta = open(&mut c, home, &["bash", "-c", &beta_script]);
    c.command(Command::PaneRename {
        pane: alpha,
        label: Some("alpha".into()),
    })
    .unwrap();
    c.command(Command::PaneRename {
        pane: beta,
        label: Some("beta".into()),
    })
    .unwrap();
    c.wait_model(Duration::from_secs(10), |m| {
        m.session_in(alpha)
            .is_some_and(|s| s.activity == termada_proto::AgentState::Working)
            && m.session_in(beta)
                .is_some_and(|s| s.activity == termada_proto::AgentState::Working)
    });

    let read_reply = |path: &std::path::Path, label: &str| -> Value {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let s = std::fs::read_to_string(path).unwrap_or_default();
            if s.ends_with('\n') {
                return serde_json::from_str(&s).unwrap();
            }
            assert!(Instant::now() < deadline, "{label} never answered");
            std::thread::sleep(Duration::from_millis(50));
        }
    };

    // Step 1: alpha queues a message to working beta non-blockingly.
    std::fs::write(
        &alpha_req_queue,
        format!(
            "{}\n",
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "send_message",
                    "arguments": {
                        "agent": "beta",
                        "message": "check the migration file",
                        "mode": "queue"
                    }
                }
            })
        ),
    )
    .unwrap();
    let t0 = Instant::now();
    std::fs::write(home.join("step1"), "1").unwrap();
    let q_reply = read_reply(&alpha_res_queue, "alpha queue send");
    assert!(
        t0.elapsed() < Duration::from_secs(3),
        "queue send should not block for MESSAGE_WATCH"
    );
    assert_eq!(q_reply["result"]["isError"], false, "{q_reply}");
    let q_text = q_reply["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        q_text.contains("Queued:"),
        "expected Queued reply, got {q_text}"
    );

    // Step 2: working beta calls read_messages mid-turn and consumes alpha's message.
    std::fs::write(
        &beta_req_read,
        format!(
            "{}\n",
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "read_messages",
                    "arguments": {}
                }
            })
        ),
    )
    .unwrap();
    std::fs::write(home.join("step2"), "1").unwrap();
    let r_reply = read_reply(&beta_res_read, "beta read_messages");
    assert_eq!(r_reply["result"]["isError"], false, "{r_reply}");
    let r_text = r_reply["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        r_text.contains("check the migration file"),
        "expected unread message in inbox, got {r_text}"
    );
    c.wait_model(Duration::from_secs(5), |m| {
        m.messages
            .values()
            .all(|msg| msg.status == termada_proto::MessageStatus::Delivered)
    });

    // Step 3 & 4: alpha calls wait_for_agent on working beta; beta sends an auto
    // message to alpha. alpha's wait_for_agent wakes immediately with beta's message
    // instead of deadlocking.
    std::fs::write(
        &alpha_req_wait,
        format!(
            "{}\n",
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "wait_for_agent",
                    "arguments": {
                        "agent": "beta",
                        "timeout_seconds": 15
                    }
                }
            })
        ),
    )
    .unwrap();
    std::fs::write(
        &beta_req_reply,
        format!(
            "{}\n",
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "send_message",
                    "arguments": {
                        "agent": "alpha",
                        "message": "migration looks good",
                        "mode": "auto"
                    }
                }
            })
        ),
    )
    .unwrap();
    std::fs::write(home.join("step3"), "1").unwrap();
    std::thread::sleep(Duration::from_millis(250));
    std::fs::write(home.join("step4"), "1").unwrap();

    let wait_reply = read_reply(&alpha_res_wait, "alpha wait_for_agent");
    assert_eq!(wait_reply["result"]["isError"], false, "{wait_reply}");
    let wait_text = wait_reply["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        wait_text.contains("migration looks good"),
        "expected wait_for_agent to wake with beta's message, got {wait_text}"
    );

    let send_reply = read_reply(&beta_res_reply, "beta reply send");
    assert_eq!(send_reply["result"]["isError"], false, "{send_reply}");
    let send_text = send_reply["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        send_text.contains("Steered") || send_text.contains("Delivered"),
        "expected beta's message to confirm delivered, got {send_text}"
    );
}
