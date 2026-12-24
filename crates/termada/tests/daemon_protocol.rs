//! The daemon's protocol: one daemon per home, version checks, durable replies,
//! and gap-free resubscription.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{Client, Daemon, claude_hook, open, sleeper_workspace, termada};
use serde_json::json;
use termada_proto::{
    ClientKind, ClientMsg, Command, Event, Hello, MAX_FRAME, ReplyBody, ServerMsg,
};

#[test]
fn second_daemon_refuses_to_start() {
    let d = Daemon::start();
    let out = d.spawn().wait_with_output().unwrap();
    assert!(!out.status.success());
    let log = d.log();
    assert!(
        log.contains("already running") && log.contains(&d.pid().to_string()),
        "{log}"
    );
    // The first daemon still answers.
    Client::ready(&d.sock());
}

#[test]
fn wrong_major_is_refused_with_message() {
    let d = Daemon::start();
    let mut c = Client::connect(&d.sock());
    c.send(&ClientMsg::Hello(Hello {
        major: 99,
        minor: 0,
        client: ClientKind::Cli,
        name: "future".into(),
        machine: None,
        view_only: false,
        link_peer: None,
        away: false,
        acting_for: None,
    }));
    match c.recv() {
        ServerMsg::Refused { reason } => {
            assert!(reason.contains("99") && reason.contains("1."), "{reason}");
        }
        other => panic!("expected refusal, got {other:?}"),
    }
}

#[test]
fn reply_arrives_after_event_is_durable() {
    let mut d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let reply = c.command(sleeper_workspace("durable", d.path())).unwrap();
    let ReplyBody::Workspace { workspace, .. } = reply else {
        panic!("workspace reply expected, got {reply:?}")
    };
    d.kill9();
    d.restart();
    let (_, model) = Client::ready(&d.sock()).snapshot();
    assert_eq!(model.workspaces[&workspace].label, "durable");
}

#[test]
fn opening_a_folder_again_adds_a_tab_to_its_workspace() {
    let d = Daemon::start();
    let dir = tempfile::tempdir().unwrap();
    let (folder, link) = (dir.path().join("api"), dir.path().join("link"));
    std::fs::create_dir(&folder).unwrap();
    std::os::unix::fs::symlink(&folder, &link).unwrap();
    let mut c = Client::ready(&d.sock());
    let mut open = |cwd: &std::path::Path, label: Option<&str>| {
        let new = Command::WorkspaceNew {
            label: label.map(str::to_owned),
            cwd: cwd.to_path_buf(),
            argv: vec!["sleep".into(), "60".into()],
        };
        match c.command(new).unwrap() {
            ReplyBody::Workspace { workspace, .. } => workspace,
            other => panic!("workspace reply expected, got {other:?}"),
        }
    };
    let first = open(&folder, None);
    assert_eq!(open(&link, None), first, "the same folder by another path");
    assert_eq!(open(&folder, Some("api")), first, "under the name it has");
    let second = open(&folder, Some("api review"));
    assert_ne!(second, first, "another name is another workspace");
    let (_, model) = Client::ready(&d.sock()).snapshot();
    assert_eq!(model.workspaces[&first].tabs.len(), 3);
    assert_eq!(model.workspaces.len(), 2);
}

#[test]
fn resubscribe_from_seq_has_no_gap() {
    let d = Daemon::start();
    let mut b = Client::ready(&d.sock());
    let ReplyBody::Workspace { workspace, .. } =
        b.command(sleeper_workspace("gaps", d.path())).unwrap()
    else {
        panic!("workspace reply expected")
    };

    let mut a = Client::ready(&d.sock());
    let (seen, _) = a.snapshot();
    drop(a);

    for _ in 0..5 {
        b.command(Command::TabNew {
            workspace,
            cwd: None,
            argv: vec!["sh".into(), "-c".into(), "sleep 60".into()],
            label: None,
        })
        .unwrap();
    }

    let mut a = Client::ready(&d.sock());
    a.send(&ClientMsg::Subscribe {
        from_seq: Some(seen),
    });
    let mut next = seen + 1;
    let mut tabs = 0;
    while tabs < 5 {
        match a.recv() {
            ServerMsg::Event(env) => {
                assert_eq!(env.seq, next, "gap or repeat in replay");
                next += 1;
                if matches!(env.event, Event::TabCreated { .. }) {
                    tabs += 1;
                }
            }
            other => panic!("expected events, got {other:?}"),
        }
    }
}

#[test]
fn resubscribe_from_before_retention_gets_a_snapshot() {
    let mut d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    for label in ["one", "two", "three"] {
        c.command(sleeper_workspace(label, d.path())).unwrap();
    }
    let (head, _) = c.snapshot();
    drop(c);
    d.kill9();
    // Age every event past the 90-day retention; the next start prunes them.
    rusqlite::Connection::open(d.path().join("data/termada.db"))
        .unwrap()
        .execute("UPDATE events SET at_ms = 0", [])
        .unwrap();
    d.restart();

    let mut c = Client::ready(&d.sock());
    c.send(&ClientMsg::Subscribe { from_seq: Some(1) });
    match c.recv() {
        ServerMsg::Snapshot { model, seq } => {
            assert!(seq >= head, "snapshot at {seq}, log head was {head}");
            assert_eq!(model.workspaces.len(), 3);
        }
        other => panic!("a snapshot was expected, got {other:?}"),
    }
}

/// Regression: a dropped window connection stayed open while its reader
/// held a copy of the socket, so the daemon kept serving a window that
/// was gone (and over Termada Link, kept the link up).
#[test]
fn a_dropped_window_connection_ends() {
    let d = Daemon::start();
    let hello = Hello {
        major: termada_proto::PROTOCOL_MAJOR,
        minor: termada_proto::PROTOCOL_MINOR,
        client: ClientKind::Tui,
        name: "window".into(),
        machine: None,
        view_only: false,
        link_peer: None,
        away: false,
        acting_for: None,
    };
    let (conn, _reader) = termada_tui::Conn::open(&d.sock(), &hello).unwrap();
    let mut c = Client::ready(&d.sock());
    let attached = |c: &mut Client| {
        c.send(&ClientMsg::Steer {
            id: 1,
            steer: termada_proto::Steer::Detach,
        });
        loop {
            if let ServerMsg::Steered { clients, .. } = c.recv() {
                return clients;
            }
        }
    };
    assert_eq!(attached(&mut c), 1);
    drop(conn);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while attached(&mut c) != 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "the window still counts"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[test]
fn script_prompt_round_trips_through_attached_window() {
    use termada_proto::{Steer, UiPrompt, UiPromptAnswer, UiPromptKind, read_frame};

    let d = Daemon::start();
    // Without an attached TUI window, ClientMsg::Prompt fails cleanly.
    let mut cli = Client::ready(&d.sock());
    let prompt = UiPrompt {
        title: "Deploy?".into(),
        message: Some("Confirm rollout".into()),
        kind: UiPromptKind::Confirm,
    };
    cli.send(&ClientMsg::Prompt {
        id: 1,
        prompt: prompt.clone(),
    });
    match cli.recv() {
        ServerMsg::PromptResult {
            id: 1,
            answer: Err(reason),
        } => assert!(
            reason.contains("no terminal client is attached"),
            "{reason}"
        ),
        other => panic!("expected error without TUI, got {other:?}"),
    }

    // With an attached TUI window, the daemon forwards Steer::Prompt and returns the answer.
    let hello = Hello {
        major: termada_proto::PROTOCOL_MAJOR,
        minor: termada_proto::PROTOCOL_MINOR,
        client: ClientKind::Tui,
        name: "window".into(),
        machine: None,
        view_only: false,
        link_peer: None,
        away: false,
        acting_for: None,
    };
    let (tui_conn, mut tui_reader) = termada_tui::Conn::open(&d.sock(), &hello).unwrap();
    cli.send(&ClientMsg::Prompt { id: 2, prompt });
    let steer_id = loop {
        if let ServerMsg::Steer(Steer::Prompt { id, prompt }) =
            read_frame::<_, ServerMsg>(&mut tui_reader).unwrap()
        {
            assert_eq!(prompt.title, "Deploy?");
            break id;
        }
    };
    tui_conn
        .send(&ClientMsg::PromptAnswer {
            id: steer_id,
            answer: UiPromptAnswer::Confirmed(true),
        })
        .unwrap();
    match cli.recv() {
        ServerMsg::PromptResult {
            id: 2,
            answer: Ok(UiPromptAnswer::Confirmed(true)),
        } => {}
        other => panic!("expected confirmed prompt answer, got {other:?}"),
    }
}

#[test]
fn a_model_too_large_to_send_says_so() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let said = "a long answer ".repeat(MAX_FRAME / 14 / 4);
    for session in ["s1", "s2", "s3", "s4", "s5"] {
        let pane = open(&mut c, d.path(), common::STAND_IN);
        for payload in [
            json!({"hook_event_name": "UserPromptSubmit", "session_id": session, "prompt": "Why does checkout time out?"}),
            json!({"hook_event_name": "Stop", "session_id": session, "last_assistant_message": said}),
        ] {
            claude_hook(&d, pane, &payload);
        }
    }
    let mut late = Client::ready(&d.sock());
    late.send(&ClientMsg::Subscribe { from_seq: None });
    match late.recv() {
        ServerMsg::Refused { reason } => {
            assert!(reason.contains("chats are still running"), "{reason}");
        }
        other => panic!("a reason expected, got {other:?}"),
    }
    let doctor = termada(d.path(), &["doctor", "--json"]);
    let report: serde_json::Value = serde_json::from_slice(&doctor.stdout).unwrap();
    assert_eq!(report["daemon"]["running"], true);
    let problem = report["daemon"]["problem"].as_str().unwrap();
    assert!(problem.contains("more than one message"), "{problem}");
    assert!(!doctor.status.success());
}
