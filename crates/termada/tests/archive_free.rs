//! Freeing local transcripts: only after a checked upload, only when the
//! rule asks, after a confirmed dry run, never a transcript that changed
//! since it was archived, and Codex families together.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::archive::{Agent, WAIT, archived, codex_session, compress, rule_config, save_key};
use common::{Client, Daemon, ok, open, pane_cmd, termada, termada_with_input};
use termada_fake_s3::{FakeS3, Fault};
use termada_proto::{Command, Query, QueryReply, ReplyBody, SessionId};

const FREE: &str = "free_transcripts = true\n";

/// Archives `sessions` and waits until every upload is checked.
fn archive_checked(c: &mut Client, sessions: &[SessionId]) {
    for &session in sessions {
        c.command(Command::SessionArchive { session }).unwrap();
    }
    c.wait_model(WAIT, |m| {
        sessions.iter().all(|s| {
            m.archived
                .get(s)
                .is_some_and(|a| a.uploads.values().all(|u| u.verified_ms.is_some()))
        })
    });
}

/// A daemon whose default rule sends to `s3` with `extra` rule lines, and
/// a Claude session archived there.
fn claude_archived(s3: &FakeS3, extra: &str) -> (Daemon, Client, Agent) {
    let d = Daemon::start_with(|home| rule_config(home, &[("box", s3)], extra));
    let mut c = Client::ready(&d.sock());
    let agent = Agent::start(&d, &mut c);
    save_key(&mut c);
    (d, c, agent)
}

#[test]
fn freeing_removes_transcripts_after_a_checked_upload() {
    let s3 = FakeS3::start("archive");
    let (mut d, mut c, agent) = claude_archived(&s3, FREE);
    archive_checked(&mut c, &[agent.session]);
    let companion = agent.transcript.with_extension("");

    let out = ok(termada_with_input(d.path(), &["archive", "free"], "y\n"));

    assert!(out.contains("2 files"), "{out}");
    assert!(out.contains("freed"), "{out}");
    assert!(!agent.transcript.exists());
    assert!(!companion.exists(), "the emptied companion folder goes too");
    assert!(archived(&mut c)[0].freed_ms.is_some());
    drop(c);
    d.kill9();
    d.restart();
    let mut c = Client::ready(&d.sock());
    let kept = &archived(&mut c)[0];
    assert!(kept.freed_ms.is_some());
    assert_eq!(kept.files.len(), 2);
    c.command(Command::SessionUnarchive {
        session: agent.session,
    })
    .unwrap();
    assert!(agent.transcript.is_file());
    assert!(companion.join("subagents/a.jsonl").is_file());
}

#[test]
fn answering_no_removes_nothing() {
    let s3 = FakeS3::start("archive");
    let (d, mut c, agent) = claude_archived(&s3, FREE);
    archive_checked(&mut c, &[agent.session]);

    let out = ok(termada_with_input(d.path(), &["archive", "free"], "n\n"));

    assert!(out.contains("nothing was removed"), "{out}");
    assert!(agent.transcript.is_file());
    assert_eq!(archived(&mut c)[0].freed_ms, None);
}

#[test]
fn a_session_without_a_checked_upload_is_refused() {
    let s3 = FakeS3::start("archive");
    s3.fault(Fault::All {
        status: 403,
        code: "AccessDenied",
    });
    let (d, mut c, agent) = claude_archived(&s3, FREE);
    let session = agent.session;
    c.command(Command::SessionArchive { session }).unwrap();
    c.wait_model(WAIT, |m| {
        m.archived
            .get(&session)
            .is_some_and(|a| a.uploads["box"].error.is_some())
    });

    let out = ok(termada(d.path(), &["archive", "free"]));

    assert!(out.contains("no store has a checked copy"), "{out}");
    assert!(agent.transcript.is_file());
}

#[test]
fn a_rule_that_keeps_transcripts_is_not_listed() {
    let s3 = FakeS3::start("archive");
    let (d, mut c, agent) = claude_archived(&s3, "");
    archive_checked(&mut c, &[agent.session]);

    let out = ok(termada(d.path(), &["archive", "free"]));

    assert!(out.contains("nothing to free"), "{out}");
    assert!(agent.transcript.is_file());
}

#[test]
fn a_transcript_changed_since_archiving_is_not_freed() {
    let s3 = FakeS3::start("archive");
    let (d, mut c, agent) = claude_archived(&s3, FREE);
    archive_checked(&mut c, &[agent.session]);
    // The conversation went on outside Termada.
    let mut text = std::fs::read_to_string(&agent.transcript).unwrap();
    text.push_str("{\"type\":\"user\"}\n");
    std::fs::write(&agent.transcript, text).unwrap();

    let out = ok(termada_with_input(d.path(), &["archive", "free"], "y\n"));

    assert!(out.contains("changed since it was archived"), "{out}");
    assert!(agent.transcript.is_file());
    assert_eq!(archived(&mut c)[0].freed_ms, None);
}

#[test]
fn a_codex_base_goes_only_with_its_forks() {
    let s3 = FakeS3::start("archive");
    let d = Daemon::start_with(|home| rule_config(home, &[("box", &s3)], FREE));
    let mut c = Client::ready(&d.sock());
    let dir = tempfile::tempdir().unwrap();
    save_key(&mut c);
    let (_, base, base_file) = codex_session(
        &d,
        &mut c,
        dir.path(),
        "base-1",
        "{\"type\":\"session_meta\"}",
    );
    let (_, fork, fork_file) = codex_session(
        &d,
        &mut c,
        dir.path(),
        "fork-1",
        "{\"payload\":{\"history_base\":{\"thread_id\":\"base-1\"}}}",
    );
    archive_checked(&mut c, &[base, fork]);
    let QueryReply::FreePlan(plan) = c.query(Query::ArchiveFreePlan).unwrap() else {
        panic!("a free plan expected");
    };
    assert_eq!(plan.sessions.len(), 2, "{plan:?}");

    let reply = c
        .command(Command::ArchiveFree {
            sessions: vec![base],
        })
        .unwrap();
    let ReplyBody::Freed { files, refused, .. } = reply else {
        panic!("a freed reply expected, got {reply:?}");
    };
    assert_eq!(files, 0);
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(
        refused[0].reason.contains(fork_file.to_str().unwrap()),
        "{}",
        refused[0].reason
    );
    assert!(base_file.is_file());

    let reply = c
        .command(Command::ArchiveFree {
            sessions: vec![base, fork],
        })
        .unwrap();
    let ReplyBody::Freed { files, refused, .. } = reply else {
        panic!("a freed reply expected, got {reply:?}");
    };
    assert_eq!((files, refused.len()), (2, 0), "{refused:?}");
    assert!(!base_file.exists() && !fork_file.exists());
}

#[test]
fn a_codex_base_stays_while_a_compressed_fork_needs_it() {
    let s3 = FakeS3::start("archive");
    let d = Daemon::start_with(|home| rule_config(home, &[("box", &s3)], FREE));
    let mut c = Client::ready(&d.sock());
    let dir = tempfile::tempdir().unwrap();
    save_key(&mut c);
    let meta = "{\"type\":\"session_meta\"}";
    let (_, base, base_file) = codex_session(&d, &mut c, dir.path(), "base-1", meta);
    let from_base = "{\"payload\":{\"history_base\":{\"thread_id\":\"base-1\"}}}";
    let (_, _, fork_file) = codex_session(&d, &mut c, dir.path(), "fork-1", from_base);
    let fork_file = compress(&fork_file);
    archive_checked(&mut c, &[base]);

    let reply = c
        .command(Command::ArchiveFree {
            sessions: vec![base],
        })
        .unwrap();

    let ReplyBody::Freed { refused, .. } = reply else {
        panic!("a freed reply expected, got {reply:?}");
    };
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(
        refused[0].reason.contains(fork_file.to_str().unwrap()),
        "{}",
        refused[0].reason
    );
    assert!(base_file.is_file());
}

#[test]
fn a_transcript_an_open_session_uses_is_not_freed() {
    let s3 = FakeS3::start("archive");
    let (d, mut c, agent) = claude_archived(&s3, FREE);
    archive_checked(&mut c, &[agent.session]);
    // The conversation was resumed in a new pane outside unarchive.
    let pane = open(&mut c, &agent.repo(), common::STAND_IN);
    let status = pane_cmd(
        &d.path().join("run/pane.sock"),
        &pane.to_string(),
        &[
            "pane",
            "report-agent-session",
            "--agent",
            "claude",
            "--agent-session-id",
            "s1",
            "--agent-session-path",
            agent.transcript.to_str().unwrap(),
            "--source",
            "claude",
        ],
    )
    .status()
    .unwrap();
    assert!(status.success());
    c.wait_model(WAIT, |m| {
        m.session_in(pane)
            .is_some_and(|s| s.agent_session_path.is_some())
    });

    let out = ok(termada_with_input(d.path(), &["archive", "free"], "y\n"));

    assert!(out.contains("open in Termada"), "{out}");
    assert!(agent.transcript.is_file());
}
