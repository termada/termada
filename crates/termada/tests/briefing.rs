//! The briefing: what happened since the user last looked, built by the
//! daemon from its saved state and event log.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::archive::{Agent, WAIT};
use common::{Client, Daemon, claude_hook, ok, open, termada};
use serde_json::json;
use termada_proto::{
    BRIEFING_DEFAULT_MS, BriefSection, BriefWhat, Briefing, Command, ExitReason, Query, QueryReply,
};

fn brief(c: &mut Client, since_ms: Option<i64>) -> Briefing {
    match c.query(Query::Briefing { since_ms }).unwrap() {
        QueryReply::Briefing(b) => b,
        other => panic!("a briefing expected, got {other:?}"),
    }
}

#[test]
fn a_finished_turn_and_an_exit_are_briefed() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let agent = Agent::start(&d, &mut c);
    agent.finish_turn(&d, &mut c);

    // A second agent whose program exits 3 once told to.
    let dir = tempfile::tempdir().unwrap();
    let pane = open(
        &mut c,
        dir.path(),
        &["sh", "-c", "while [ ! -e go ]; do sleep 0.1; done; exit 3"],
    );
    let session = c.snapshot().1.session_in(pane).unwrap().id;
    claude_hook(
        &d,
        pane,
        &json!({"session_id": "s2", "hook_event_name": "SessionStart", "cwd": dir.path()}),
    );
    c.wait_model(WAIT, |m| {
        m.sessions.get(&session).is_some_and(|s| s.agent.is_some())
    });
    std::fs::write(dir.path().join("go"), "").unwrap();
    c.wait_model(WAIT, |m| {
        m.panes
            .get(&pane)
            .is_some_and(|p| p.status.ended_unexpectedly())
    });

    let b = brief(&mut c, Some(0));

    let finished = b.items.iter().find(|i| i.session == agent.session).unwrap();
    assert_eq!(finished.section, BriefSection::Finished);
    let BriefWhat::Turn(turn) = &finished.what else {
        panic!("a turn expected, got {:?}", finished.what);
    };
    assert_eq!((turn.number, turn.files, turn.added), (1, 1, 1));
    assert!(
        finished.place.ends_with("Fix the parser"),
        "{}",
        finished.place
    );

    let stopped = b.items.iter().find(|i| i.session == session).unwrap();
    assert_eq!(stopped.section, BriefSection::Stopped);
    assert_eq!(
        stopped.what,
        BriefWhat::Exited {
            code: Some(3),
            reason: ExitReason::ProcessEnded
        }
    );
    assert!(stopped.at_ms > 0 && stopped.at_ms <= b.now_ms);
    assert_eq!(b.projects.iter().map(|p| p.turns).sum::<u32>(), 1);
}

#[test]
fn seen_moves_the_start_and_survives_a_restart() {
    let mut d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let agent = Agent::start(&d, &mut c);
    agent.finish_turn(&d, &mut c);

    let first = brief(&mut c, None);
    assert_eq!(first.since_ms, first.now_ms - BRIEFING_DEFAULT_MS);
    assert!(
        first
            .items
            .iter()
            .any(|i| i.section == BriefSection::Finished)
    );

    let seen = first.now_ms;
    c.command(Command::BriefingSeen { at_ms: seen }).unwrap();
    // An older mark, from a slower device, never moves it back.
    c.command(Command::BriefingSeen { at_ms: seen - 1000 })
        .unwrap();
    let after = brief(&mut c, None);
    assert_eq!(after.since_ms, seen);
    assert!(
        after
            .items
            .iter()
            .all(|i| i.section != BriefSection::Finished),
        "{:?}",
        after.items
    );

    drop(c);
    d.kill9();
    d.restart();
    let mut c = Client::ready(&d.sock());
    assert_eq!(brief(&mut c, None).since_ms, seen);
}

#[test]
fn the_cli_prints_the_briefing() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let agent = Agent::start(&d, &mut c);
    agent.finish_turn(&d, &mut c);

    let text = ok(termada(d.path(), &["briefing", "--since", "1d"]));
    assert!(text.starts_with("While you were away · since "), "{text}");
    assert!(text.lines().next().unwrap().ends_with("(1 d)"), "{text}");
    assert!(text.contains("FINISHED (1)"), "{text}");
    assert!(text.contains("Fix the parser"), "{text}");
    assert!(text.contains("Turn 1 · 1 file +1 −0 · no checks"), "{text}");
    assert!(text.contains("CHANGES BY PROJECT"), "{text}");

    let json = ok(termada(d.path(), &["briefing", "--json"]));
    let b: Briefing = serde_json::from_str(&json).unwrap();
    assert_eq!(b.items.len(), 1);

    let bad = termada(d.path(), &["briefing", "--since", "5x"]);
    assert!(!bad.status.success());
    let err = String::from_utf8_lossy(&bad.stderr);
    assert!(err.contains("30m, 2h, or 1d"), "{err}");
    for odd in ["2é", "-5m", "h"] {
        let out = termada(d.path(), &["briefing", &format!("--since={odd}")]);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("30m, 2h, or 1d"), "{odd}: {err}");
    }
}
