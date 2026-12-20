//! Pane reports and the Claude Code integration, through the real binary and
//! a real daemon.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::io::Write;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Output, Stdio};
use std::time::{Duration, Instant};

use common::{BIN, Client, Daemon, open, pane_cmd};
use termada_proto::{
    AgentState, CheckKind, Model, PaneId, PaneReport, PendingKind, ReportAck, ReportBody, Session,
    StateSource, StepStatus, read_frame, write_frame,
};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/claude-hooks");

fn pane_sock(d: &Daemon) -> PathBuf {
    d.path().join("run/pane.sock")
}

fn session(model: &Model, pane: PaneId) -> &Session {
    model.session_in(pane).unwrap()
}

/// The middle run, since a loaded system delays single process starts and
/// a report that blocks slows every run.
fn median(mut runs: Vec<Duration>) -> Duration {
    runs.sort_unstable();
    runs[runs.len() / 2]
}

fn timed(mut p: Process) -> (Duration, Output) {
    let start = Instant::now();
    let out = p.output().unwrap();
    (start.elapsed(), out)
}

#[test]
fn report_without_daemon_exits_silently_within_50ms() {
    common::warm_up();
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("pane.sock");
    // A daemon that takes each report and never answers. How long a report
    // holds on to it is timed here, apart from the time the system takes
    // to start the process, which on macOS grows under load.
    let silent = dir.path().join("silent.sock");
    let listener = UnixListener::bind(&silent).unwrap();
    let (held_tx, held) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for mut report in listener.incoming().map_while(Result::ok) {
            let reached = Instant::now();
            let _ = std::io::copy(&mut report, &mut std::io::sink());
            let _ = held_tx.send(reached.elapsed());
        }
    });
    let pane = PaneId::new().to_string();
    let args = [
        "pane",
        "report-agent",
        "--agent",
        "claude",
        "--state",
        "working",
    ];
    let mut reports = Vec::new();
    let mut holds = Vec::new();
    for i in 0..20 {
        let sock = if i % 2 == 0 { &missing } else { &silent };
        let (took, out) = timed(pane_cmd(sock, &pane, &args));
        assert!(out.status.success(), "run {i}: {:?}", out.status);
        assert!(out.stdout.is_empty(), "run {i} stdout: {:?}", out.stdout);
        assert!(out.stderr.is_empty(), "run {i} stderr: {:?}", out.stderr);
        if sock == &missing {
            reports.push(took);
            continue;
        }
        holds.push(
            held.recv_timeout(Duration::from_secs(5))
                .expect("the report reached the silent daemon"),
        );
    }
    // Outside a Termada pane there is nothing to report to.
    let mut outside = Process::new(BIN);
    outside.args(args).env_clear().stdin(Stdio::null());
    let (took, out) = timed(outside);
    assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty());
    reports.push(took);
    let limit = Duration::from_millis(50);
    assert!(median(holds.clone()) < limit, "held for {holds:?}");
    assert!(median(reports.clone()) < limit, "took {reports:?}");
}

#[test]
fn stale_seq_is_dropped() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), common::STAND_IN);
    let sock = pane_sock(&d);
    let id = pane.to_string();
    let report = |state: &str, seq: &str| {
        let out = pane_cmd(
            &sock,
            &id,
            &[
                "pane",
                "report-agent",
                "--agent",
                "claude",
                "--state",
                state,
                "--source",
                "test",
                "--seq",
                seq,
            ],
        )
        .output()
        .unwrap();
        assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    };

    report("working", "10");
    let model = c.wait_model(Duration::from_secs(2), |m| {
        m.session_in(pane)
            .is_some_and(|s| s.activity == AgentState::Working)
    });
    assert_eq!(session(&model, pane).state_source, StateSource::Report);
    assert_eq!(session(&model, pane).agent.as_deref(), Some("claude"));

    // Older and equal reports from the same source change nothing.
    report("idle", "5");
    report("idle", "10");
    let (_, model) = c.snapshot();
    assert_eq!(session(&model, pane).activity, AgentState::Working);

    report("idle", "11");
    c.wait_model(Duration::from_secs(2), |m| {
        m.session_in(pane)
            .is_some_and(|s| s.activity == AgentState::Idle)
    });
}

#[test]
fn report_for_unknown_pane_is_answered_as_unknown() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let known = open(&mut c, d.path(), common::STAND_IN);
    let ack = |pane: PaneId| -> ReportAck {
        let mut stream = std::os::unix::net::UnixStream::connect(pane_sock(&d)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let report = PaneReport {
            pane,
            source: "test".into(),
            seq: 1,
            body: ReportBody::Metadata {
                title: Some("t".into()),
                display_agent: None,
                tokens: Default::default(),
                ttl_ms: None,
            },
            unplaced: None,
        };
        write_frame(&mut stream, &report).unwrap();
        read_frame(&mut stream).unwrap()
    };
    assert_eq!(ack(PaneId::new()), ReportAck::UnknownPane);
    assert_eq!(ack(known), ReportAck::Recorded);
}

/// The command Claude Code would run for `event`, read from the settings.
fn hook_command(settings: &Path, event: &str) -> String {
    let text = std::fs::read_to_string(settings).unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    let entries = value["hooks"][event].as_array().unwrap();
    let command = entries
        .iter()
        .flat_map(|e| e["hooks"].as_array().unwrap())
        .map(|h| h["command"].as_str().unwrap())
        .find(|c| c.contains("termada"))
        .unwrap_or_else(|| panic!("no termada hook for {event}"));
    command.to_owned()
}

/// Feeds a recorded hook payload to the installed hook, as Claude Code does.
fn fire(settings: &Path, sock: &Path, pane: PaneId, event: &str) {
    let out = start_hook(settings, sock, pane, event)
        .wait_with_output()
        .unwrap();
    assert!(out.status.success(), "{event} hook failed: {out:?}");
    // A hook that prints would be read by Claude Code as a decision.
    assert!(
        out.stdout.is_empty(),
        "{event} hook printed {:?}",
        out.stdout
    );
}

/// Starts the installed hook with the recorded payload `fixture`: an event
/// name, or an event and the tool it ran (`PostToolUse-TodoWrite`).
fn start_hook(settings: &Path, sock: &Path, pane: PaneId, fixture: &str) -> std::process::Child {
    let payload = std::fs::read(Path::new(FIXTURES).join(format!("{fixture}.json"))).unwrap();
    let event = fixture.split('-').next().unwrap();
    let mut child = Process::new("sh")
        .args(["-c", &hook_command(settings, event)])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("TERMADA_ENV", "1")
        .env("TERMADA_SOCKET_PATH", sock)
        .env("TERMADA_PANE_ID", pane.to_string())
        .env("TERMADA_BIN_PATH", BIN)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&payload).unwrap();
    child
}

/// Connects Claude Code through a settings file in `d`.
fn install_claude(d: &Daemon) -> PathBuf {
    let settings = d.path().join("claude/settings.json");
    let install = Process::new(BIN)
        .args(["connect", "claude", "--settings"])
        .arg(&settings)
        .env("TERMADA_HOME", d.path())
        // Never the real Herdr: its socket, and the folder a pane looks in
        // once the keeper drops HERDR_*, stay in the test home.
        .env("HERDR_SOCKET_PATH", d.path().join("no-herdr.sock"))
        .env("XDG_CONFIG_HOME", d.path().join("xdg"))
        // Never the real Claude Code: its user config, where the tools
        // entry goes, stays in the test home.
        .env("HOME", d.path())
        .env("CLAUDE_CONFIG_DIR", d.path().join("claude"))
        .output()
        .unwrap();
    assert!(install.status.success(), "{install:?}");
    settings
}

#[test]
fn claude_hook_fixtures_drive_states() {
    let d = Daemon::start();
    let settings = install_claude(&d);

    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), common::STAND_IN);
    let sock = pane_sock(&d);
    let wait = |c: &mut Client, what: &str, pred: &dyn Fn(&Session) -> bool| -> Model {
        let start = Instant::now();
        loop {
            let (_, model) = c.snapshot();
            if model.session_in(pane).is_some_and(pred) {
                return model;
            }
            assert!(
                start.elapsed() < Duration::from_secs(3),
                "{what}: {:?}",
                model.session_in(pane)
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };

    fire(&settings, &sock, pane, "SessionStart");
    let model = wait(&mut c, "identified", &|s| s.agent_session_id.is_some());
    let s = session(&model, pane);
    assert_eq!(s.agent.as_deref(), Some("claude"));
    assert_eq!(
        s.agent_session_id.as_deref(),
        Some("5f0c2d4e-8a1b-4c3d-9e7f-1a2b3c4d5e6f")
    );

    fire(&settings, &sock, pane, "UserPromptSubmit");
    let model = wait(&mut c, "working", &|s| s.activity == AgentState::Working);
    let s = session(&model, pane);
    assert_eq!(s.state_source, StateSource::Report);
    assert_eq!(
        s.resume_argv.as_deref(),
        Some(
            &[
                "claude".to_owned(),
                "--resume".to_owned(),
                "5f0c2d4e-8a1b-4c3d-9e7f-1a2b3c4d5e6f".to_owned()
            ][..]
        )
    );

    // The permission hook waits for an answer; the user answers in the
    // pane, so the tool runs and its PostToolUse lets the hook go.
    let asked = start_hook(&settings, &sock, pane, "PermissionRequest");
    let model = wait(&mut c, "asked", &|s| {
        s.pending
            .as_ref()
            .is_some_and(|p| p.message.as_deref() == Some("Bash: cargo test"))
    });
    let s = session(&model, pane);
    assert_eq!(s.activity, AgentState::Blocked);
    assert_eq!(s.pending.as_ref().unwrap().kind, PendingKind::Permission);

    fire(&settings, &sock, pane, "PostToolUse");
    let model = wait(&mut c, "working again", &|s| {
        s.activity == AgentState::Working
    });
    assert_eq!(session(&model, pane).pending, None);
    let (_, printed) = finished(asked, Duration::from_secs(2));
    assert_eq!(printed, "", "the pane's own answer stands");

    // The Bash calls' exit codes become the turn's checks.
    fire(&settings, &sock, pane, "PostToolUseFailure");
    let id = session(&model, pane).id;
    let start = Instant::now();
    let turn = loop {
        let (_, model) = c.snapshot();
        let turn = model.open_turn(id).cloned().unwrap();
        if turn.latest_check(CheckKind::Lint).is_some() {
            break turn;
        }
        assert!(start.elapsed() < Duration::from_secs(3), "{turn:?}");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(turn.latest_check(CheckKind::Test).unwrap().passed());
    assert_eq!(turn.latest_check(CheckKind::Lint).unwrap().exit_code, 101);

    fire(&settings, &sock, pane, "Stop");
    let model = wait(&mut c, "idle", &|s| s.activity == AgentState::Idle);
    let s = session(&model, pane);
    assert!(s.finished_unseen);
    assert_eq!(
        s.last_summary.as_deref(),
        Some("Added a parser test; all 3 tests pass.")
    );

    fire(&settings, &sock, pane, "UserPromptSubmit");
    wait(&mut c, "working for the next turn", &|s| {
        s.activity == AgentState::Working
    });
    // A usage limit pauses the turn: the row waits for the reset instead
    // of showing a failure.
    fire(&settings, &sock, pane, "StopFailure");
    wait(&mut c, "limited", &|s| {
        s.activity == AgentState::Idle
            && s.usage
                .as_ref()
                .is_some_and(|u| u.limit_resets_at.is_some())
    });
}

#[test]
fn todo_write_fixture_sets_the_plan() {
    let mut d = Daemon::start();
    let settings = install_claude(&d);
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), common::STAND_IN);
    let sock = pane_sock(&d);
    fire(&settings, &sock, pane, "SessionStart");
    fire(&settings, &sock, pane, "PostToolUse-TodoWrite");
    let planned = |m: &Model| {
        m.session_in(pane)
            .and_then(|s| s.plan.as_ref())
            .is_some_and(|p| p.steps.len() == 3)
    };
    let model = c.wait_model(Duration::from_secs(3), planned);
    let plan = session(&model, pane).plan.clone().unwrap();
    assert_eq!(plan.steps[1].text, "Add a parser test");
    assert_eq!(plan.steps[1].status, StepStatus::Active);
    assert_eq!(plan.done(), 1);
    // The plan comes back with the session after a restart.
    d.kill9();
    d.restart();
    let mut c = Client::ready(&d.sock());
    let model = c.wait_model(Duration::from_secs(3), planned);
    assert_eq!(session(&model, pane).plan.as_ref(), Some(&plan));
}

#[test]
fn request_report_round_trip() {
    use termada_proto::{AnswerBy, RequestKind, RequestMatch, RequestStatus};
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), common::STAND_IN);
    let mut stream = std::os::unix::net::UnixStream::connect(pane_sock(&d)).unwrap();
    let report = PaneReport {
        pane,
        source: "test".into(),
        seq: 1,
        body: ReportBody::Request {
            kind: RequestKind::Permission,
            title: "Bash: date".into(),
            body: None,
            tool: Some("Bash".into()),
            tool_input: Some(r#"{"command":"date"}"#.into()),
            questions: vec![],
            answer_by: AnswerBy::Reply,
            matcher: RequestMatch::default(),
            wait_s: None,
        },
        unplaced: None,
    };
    write_frame(&mut stream, &report).unwrap();
    let ReportAck::Opened(id) = read_frame(&mut stream).unwrap() else {
        panic!("an opened request expected")
    };
    let model = c.wait_model(Duration::from_secs(2), |m| m.requests.contains_key(&id));
    let r = &model.requests[&id];
    assert_eq!(r.status, RequestStatus::Pending);
    assert_eq!(r.title, "Bash: date");
    assert_eq!(
        session(&model, pane).pending.as_ref().map(|p| p.kind),
        Some(PendingKind::Permission)
    );
}

/// Starts `termada pane request --wait <secs>` for a Bash permission in
/// `pane`; its stdout is the decision.
fn held(sock: &Path, pane: PaneId, wait: &str) -> std::process::Child {
    let mut p = pane_cmd(
        sock,
        &pane.to_string(),
        &[
            "pane",
            "request",
            "--kind",
            "permission",
            "--title",
            "Bash: date",
            "--tool",
            "Bash",
            "--digest",
            "d1",
            "--wait",
            wait,
        ],
    );
    p.stdout(Stdio::piped()).stderr(Stdio::piped());
    p.spawn().unwrap()
}

/// The one open request in the model, once there is one.
fn open_request(c: &mut Client) -> termada_proto::RequestId {
    let model = c.wait_model(Duration::from_secs(3), |m| {
        m.requests.values().any(|r| r.status.is_open())
    });
    model
        .requests
        .values()
        .find(|r| r.status.is_open())
        .unwrap()
        .id
}

/// Waits for `child` to exit, at most `limit`, and returns its stdout.
fn finished(child: std::process::Child, limit: Duration) -> (Duration, String) {
    let start = Instant::now();
    let mut child = child;
    loop {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        assert!(start.elapsed() < limit, "the held command did not finish");
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    (start.elapsed(), String::from_utf8(out.stdout).unwrap())
}

fn answer_allow(
    c: &mut Client,
    request: termada_proto::RequestId,
) -> Result<termada_proto::ReplyBody, termada_proto::CommandError> {
    c.command(termada_proto::Command::RequestAnswer {
        request,
        answer: termada_proto::Answer::Allow,
        surface: "cli".into(),
        device: None,
    })
}

#[test]
fn held_request_gets_the_answer() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), common::STAND_IN);
    let child = held(&pane_sock(&d), pane, "3900");
    let id = open_request(&mut c);
    answer_allow(&mut c, id).unwrap();
    let (took, out) = finished(child, Duration::from_secs(3));
    assert!(took < Duration::from_secs(1), "{took:?}");
    assert_eq!(out.trim(), r#"{"decision":"allow"}"#);
}

#[test]
fn held_request_released_when_answered_in_agent() {
    use termada_proto::{CommandError, RequestStatus};
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), common::STAND_IN);
    let child = held(&pane_sock(&d), pane, "3900");
    let id = open_request(&mut c);
    let out = pane_cmd(
        &pane_sock(&d),
        &pane.to_string(),
        &[
            "pane",
            "request-resolved",
            "--tool",
            "Bash",
            "--digest",
            "d1",
            "--how",
            "in-agent",
        ],
    )
    .output()
    .unwrap();
    assert!(out.status.success(), "{out:?}");
    let (took, out) = finished(child, Duration::from_secs(3));
    assert!(took < Duration::from_secs(1), "{took:?}");
    assert_eq!(out, "");
    assert!(matches!(
        answer_allow(&mut c, id),
        Err(CommandError::AlreadyResolved {
            status: RequestStatus::AnsweredInAgent,
            ..
        })
    ));
}

#[test]
fn held_request_released_before_its_limit() {
    use termada_proto::RequestStatus;
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), common::STAND_IN);
    // A 16 s limit leaves one second before the 15 s margin.
    let child = held(&pane_sock(&d), pane, "16");
    let id = open_request(&mut c);
    let (took, out) = finished(child, Duration::from_secs(4));
    assert_eq!(out, "");
    assert!(
        took > Duration::from_millis(500) && took < Duration::from_millis(1500),
        "{took:?}"
    );
    let model = c.wait_model(Duration::from_secs(2), |m| {
        m.requests.get(&id).is_some_and(|r| !r.status.is_open())
    });
    assert_eq!(model.requests[&id].status, RequestStatus::Released);
}

#[test]
fn restart_releases_held_requests() {
    use termada_proto::RequestStatus;
    let mut d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), common::STAND_IN);
    let child = held(&pane_sock(&d), pane, "3900");
    let id = open_request(&mut c);
    d.kill9();
    let (_, out) = finished(child, Duration::from_secs(3));
    assert_eq!(out, "");
    d.restart();
    let mut c = Client::ready(&d.sock());
    let model = c.wait_model(Duration::from_secs(3), |m| {
        m.requests.get(&id).is_some_and(|r| !r.status.is_open())
    });
    assert_eq!(model.requests[&id].status, RequestStatus::Released);
}

#[test]
fn no_daemon_no_wait() {
    common::warm_up();
    let dir = tempfile::tempdir().unwrap();
    let start = Instant::now();
    let child = held(&dir.path().join("pane.sock"), PaneId::new(), "3900");
    let (_, out) = finished(child, Duration::from_secs(1));
    assert_eq!(out, "");
    // A release build ends in about 5 ms; a debug build on a hosted macOS
    // runner took up to 170 ms. Waiting would take the 3900 s asked for.
    assert!(
        start.elapsed() < Duration::from_millis(500),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn claude_hook_waits_and_replies() {
    let d = Daemon::start();
    let settings = install_claude(&d);
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), common::STAND_IN);
    let asked = start_hook(&settings, &pane_sock(&d), pane, "PermissionRequest");
    let id = open_request(&mut c);
    let (_, model) = c.snapshot();
    let request = &model.requests[&id];
    assert_eq!(request.title, "Bash: cargo test");
    assert_eq!(
        request
            .hold_until_ms
            .map(|t| t > request.opened_ms + 3_800_000),
        Some(true)
    );
    answer_allow(&mut c, id).unwrap();
    let (took, out) = finished(asked, Duration::from_secs(3));
    assert!(took < Duration::from_secs(1), "{took:?}");
    let reply: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(
        reply,
        serde_json::json!({"hookSpecificOutput": {"hookEventName": "PermissionRequest", "decision": {"behavior": "allow"}}})
    );
}

/// Sends one line the way Herdr's integrations do and returns the reply line.
fn herdr_line(sock: &Path, line: &str) -> String {
    use std::io::{BufRead, BufReader};
    let mut stream = std::os::unix::net::UnixStream::connect(sock).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    stream.write_all(format!("{line}\n").as_bytes()).unwrap();
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).unwrap();
    reply
}

#[test]
fn herdr_json_report_is_recorded() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), common::STAND_IN);
    let line = serde_json::json!({
        "id": "herdr:gemini:1",
        "method": "pane.report_agent",
        "params": {
            "pane_id": pane.to_string(),
            "source": "herdr:gemini",
            "agent": "gemini",
            "state": "working",
            "seq": 1,
            "extra": "ignored",
        },
    });
    let reply = herdr_line(&pane_sock(&d), &line.to_string());
    let reply: serde_json::Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(reply["id"], "herdr:gemini:1");
    assert_eq!(reply["result"]["type"], "ok", "{reply}");
    let model = c.wait_model(Duration::from_secs(3), |m| {
        m.session_in(pane)
            .is_some_and(|s| s.activity == AgentState::Working)
    });
    let s = session(&model, pane);
    assert_eq!(s.agent.as_deref(), Some("gemini"));
    assert_eq!(s.report_source.as_deref(), Some("herdr:gemini"));
}

/// Runs `termada pane hook <args>` as an agent's hook would in `pane`.
fn pane_hook(sock: &Path, pane: PaneId, args: &[&str], payload: &str) -> Output {
    let mut child = Process::new(BIN)
        .args(["pane", "hook"])
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("TERMADA_ENV", "1")
        .env("TERMADA_SOCKET_PATH", sock)
        .env("TERMADA_PANE_ID", pane.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn hook_reports_a_letta_session() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), common::STAND_IN);
    // Letta puts a SessionStart hook's output into the conversation.
    let out = pane_hook(
        &pane_sock(&d),
        pane,
        &["letta", "session"],
        r#"{"conversation_id":"c9"}"#,
    );
    assert!(out.status.success(), "{out:?}");
    assert!(out.stdout.is_empty() && out.stderr.is_empty(), "{out:?}");
    let model = c.wait_model(Duration::from_secs(3), |m| {
        m.session_in(pane)
            .is_some_and(|s| s.agent_session_id.as_deref() == Some("c9"))
    });
    let s = session(&model, pane);
    assert_eq!(s.agent.as_deref(), Some("letta"));
    assert_eq!(
        s.resume_argv.as_deref(),
        Some(
            &[
                "letta".to_owned(),
                "--conversation".to_owned(),
                "c9".to_owned()
            ][..]
        )
    );
    // An action this Termada does not know is ignored quietly.
    let out = pane_hook(&pane_sock(&d), pane, &["letta", "dance"], "{}");
    assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty());
}

#[test]
fn herdr_json_unknown_method_is_an_error() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), common::STAND_IN);
    let line = serde_json::json!({
        "id": "x1",
        "method": "pane.explode",
        "params": { "pane_id": pane.to_string(), "source": "s" },
    });
    let reply = herdr_line(&pane_sock(&d), &line.to_string());
    let reply: serde_json::Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(reply["id"], "x1");
    assert!(
        reply["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("pane.explode")),
        "{reply}"
    );
    std::thread::sleep(Duration::from_millis(300));
    let model = c.wait_model(Duration::from_secs(1), |_| true);
    assert_eq!(session(&model, pane).report_source, None);
}

#[test]
fn omp_reports_the_current_sessions_prompt_at_turn_start() {
    use termada_proto::{Event, ServerMsg, TurnOutcome};

    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), common::STAND_IN);
    let mut timeline = Client::ready(&d.sock());
    timeline.snapshot();
    let driver = r#"
import { EventEmitter } from "node:events";
import connect from "./termada-omp-agent-state.ts";

const agent = new EventEmitter();
agent.events = new EventEmitter();
connect(agent);
const session = id => ({
  hasUI: true,
  sessionManager: {
    getSessionId: () => id,
    getSessionFile: () => `/home/me/${id}.jsonl`,
  },
});
const previous = session("previous");
agent.emit("session_start", {}, previous);
agent.emit("before_agent_start", { reason: "prompt", prompt: "Review delivery" }, previous);
agent.emit("agent_start", {}, previous);
agent.emit("agent_end", { messages: [{ role: "assistant", content: "Delivered" }] }, previous);
agent.emit("before_agent_start", { reason: "prompt", prompt: "Check delivery" }, previous);
agent.emit("agent_start", {}, previous);
agent.emit("agent_end", { messages: [{ role: "assistant", content: "Confirmed" }] }, previous);
agent.emit("before_agent_start", { reason: "prompt", prompt: "Check storage limits" }, previous);
const ctx = session("current");
agent.emit("session_switch", { reason: "resume" }, ctx);
const limited = { messages: [{ role: "assistant", stopReason: "error", errorMessage: "429" }] };
agent.emit("before_agent_start", { reason: "prompt", prompt: "Check invoice history" }, ctx);
agent.emit("agent_start", {}, ctx);
agent.emit("agent_end", limited, ctx);
agent.emit("agent_start", {}, ctx);
agent.emit("agent_end", { willContinue: true }, ctx);
agent.emit("agent_start", {}, ctx);
agent.emit("agent_end", limited, ctx);
agent.emit("before_agent_start", { reason: "prompt", prompt: "Review invoice settings" }, ctx);
agent.emit("agent_start", {}, ctx);
"#;
    let out = Process::new("node")
        .current_dir(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../termada-agents/integrations/omp"),
        )
        .args(["--input-type=module", "-e", driver])
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", d.path())
        .env("TERMADA_ENV", "1")
        .env("TERMADA_OMP_IDLE_DEBOUNCE_MS", "5000")
        .env("TERMADA_SOCKET_PATH", pane_sock(&d))
        .env("TERMADA_PANE_ID", pane.to_string())
        .output()
        .expect("running the OMP extension requires Node.js 22.18 or newer");
    assert!(out.status.success(), "{out:?}");
    // Even a switch during the idle delay belongs after the old reply.
    let mut replies = Vec::new();
    while let ServerMsg::Event(event) = timeline.recv() {
        match event.event {
            Event::TurnEnded { summary, .. } => replies.extend(summary),
            Event::SessionIdentified {
                agent_session_id, ..
            } if agent_session_id.as_deref() == Some("current") => break,
            _ => {}
        }
    }
    assert_eq!(replies, ["Delivered", "Confirmed"]);
    let model = c.wait_model(Duration::from_secs(3), |m| {
        m.open_turn(session(m, pane).id).is_some()
    });
    let current = session(&model, pane);
    assert_eq!(current.agent_session_id.as_deref(), Some("current"));
    assert_eq!(
        current.agent_session_path.as_deref(),
        Some(Path::new("/home/me/current.jsonl"))
    );
    assert_eq!(
        model.open_turn(current.id).unwrap().prompt.as_deref(),
        Some("Review invoice settings")
    );
    let failed: Vec<_> = model
        .turns
        .values()
        .filter(|t| t.outcome == Some(TurnOutcome::Failed))
        .map(|t| t.prompt.as_deref())
        .collect();
    assert_eq!(failed, [Some("Check invoice history")]);
}

/// Regression: the Hermes plugin passed a prompt as the word after
/// `--prompt`, so one starting with `-` read as an option and the turn
/// was never reported.
#[test]
fn a_hermes_prompt_starting_with_a_dash_is_reported() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), common::STAND_IN);
    let plugin = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../termada-agents/integrations/hermes/__init__.py"
    );
    let driver = r#"
import importlib.util, sys
spec = importlib.util.spec_from_file_location("plugin", sys.argv[1])
p = importlib.util.module_from_spec(spec)
spec.loader.exec_module(p)
p._turn_started(platform="cli", session_id="s", user_message="-v keeps its dash")
"#;
    let status = Process::new("python3")
        .args(["-I", "-B", "-c", driver, plugin])
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("TERMADA_ENV", "1")
        .env("TERMADA_SOCKET_PATH", pane_sock(&d))
        .env("TERMADA_PANE_ID", pane.to_string())
        .env("TERMADA_BIN_PATH", BIN)
        .status()
        .unwrap();
    assert!(status.success());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let (_, model) = c.snapshot();
        let prompts: Vec<_> = model
            .turns
            .values()
            .filter_map(|t| t.prompt.clone())
            .collect();
        if prompts.iter().any(|p| p == "-v keeps its dash") {
            break;
        }
        assert!(Instant::now() < deadline, "turns: {prompts:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}
