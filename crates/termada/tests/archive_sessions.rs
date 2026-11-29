//! Archiving a session to this machine: the recovery key first, then a
//! bundle of the agent's transcript and Termada's records, and the pane
//! closed.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use common::archive::{Agent, WAIT, archived, codex_session, export, save_key, shell};
use common::{Client, Daemon, ok, termada, termada_with_input};
use termada_proto::{ArchivedSession, Command, CommandError, PaneId, ReplyBody, SessionId};

fn archive_dir(d: &Daemon) -> PathBuf {
    d.path().join("data/archive")
}

/// The files in the archive folder.
fn archived_files(d: &Daemon) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(archive_dir(d))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn refusal(result: Result<ReplyBody, CommandError>) -> String {
    match result {
        Err(e) => e.to_string(),
        Ok(reply) => panic!("expected a refusal, got {reply:?}"),
    }
}

#[test]
fn archive_needs_a_saved_recovery_key() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let (_dir, pane, session) = shell(&d, &mut c);

    let before = refusal(c.command(Command::SessionArchive { session }));
    assert!(before.contains("termada archive key"), "{before}");
    c.command(Command::ArchiveKeyCreate).unwrap();
    let unsaved = refusal(c.command(Command::SessionArchive { session }));
    assert!(unsaved.contains("termada archive key"), "{unsaved}");

    assert!(archived_files(&d).is_empty());
    assert!(c.snapshot().1.panes.contains_key(&pane));
}

#[test]
fn archive_bundles_and_closes_the_pane() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let agent = Agent::start(&d, &mut c);
    agent.finish_turn(&d, &mut c);
    save_key(&mut c);

    assert_eq!(
        c.command(Command::SessionArchive {
            session: agent.session
        })
        .unwrap(),
        ReplyBody::Done
    );

    let mode = std::fs::metadata(archive_dir(&d))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o700);
    let bundle = archive_dir(&d).join(format!("{}.termada", agent.session));
    assert_eq!(
        archived_files(&d),
        vec![format!("{}.termada", agent.session)]
    );
    let list = archived(&mut c);
    assert_eq!(list.len(), 1);
    let entry = &list[0];
    assert_eq!(entry.session.id, agent.session);
    assert_eq!(entry.title.as_deref(), Some("Fix the parser"));
    assert_eq!(entry.summary.as_deref(), Some("added"));
    assert_eq!(entry.turns, 1);
    assert_eq!(entry.project, agent.repo());
    assert_eq!(entry.entry.bundle, bundle);
    assert_eq!(entry.entry.size, std::fs::metadata(&bundle).unwrap().len());
    let model = c.wait_model(WAIT, |m| !m.panes.contains_key(&agent.pane));
    assert!(!model.sessions.contains_key(&agent.session));
    assert!(model.archived.contains_key(&agent.session));

    let out = export(&d, &bundle);
    let files = out.path().join("files");
    assert_eq!(
        std::fs::read(files.join("agent/s1.jsonl")).unwrap(),
        std::fs::read(&agent.transcript).unwrap()
    );
    assert_eq!(
        std::fs::read_to_string(files.join("agent/s1/subagents/a.jsonl")).unwrap(),
        "{\"sub\":1}\n"
    );
    assert!(files.join("termada/checkpoints.bundle").is_file());
    assert!(files.join("termada/records.cbor").is_file());
    let transcript = std::fs::read_to_string(files.join("transcript.md")).unwrap();
    assert!(transcript.starts_with("# Fix the parser"), "{transcript}");
    // The agent's own files stay where they are.
    assert!(agent.transcript.is_file());
}

#[test]
fn archive_waits_for_an_idle_agent() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let agent = Agent::start(&d, &mut c);
    save_key(&mut c);
    agent.prompt(&d, &mut c);

    let busy = refusal(c.command(Command::SessionArchive {
        session: agent.session,
    }));
    assert!(busy.contains("wait until it is idle"), "{busy}");
    assert!(archived_files(&d).is_empty());
    let model = c.snapshot().1;
    assert!(model.panes.contains_key(&agent.pane));
    assert!(model.archived.is_empty());
}

#[test]
fn shell_sessions_archive_records_only() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let (dir, pane, session) = shell(&d, &mut c);
    save_key(&mut c);

    c.command(Command::SessionArchive { session }).unwrap();

    c.wait_model(WAIT, |m| !m.panes.contains_key(&pane));
    let list = archived(&mut c);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].turns, 0);
    assert_eq!(list[0].project, dir.path());
    let out = export(&d, &list[0].entry.bundle);
    let files = out.path().join("files");
    assert!(!files.join("agent").exists());
    assert!(files.join("termada/records.cbor").is_file());
    assert!(files.join("transcript.md").is_file());
}

#[test]
fn a_partial_bundle_is_replaced() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let (_dir, _pane, session) = shell(&d, &mut c);
    save_key(&mut c);
    // Left by a daemon that stopped while writing, and by one that stopped
    // after writing but before recording it.
    let bundle = archive_dir(&d).join(format!("{session}.termada"));
    std::fs::write(
        archive_dir(&d).join(format!("{session}.termada.partial")),
        "junk",
    )
    .unwrap();
    std::fs::write(&bundle, "junk").unwrap();

    c.command(Command::SessionArchive { session }).unwrap();

    assert_eq!(archived_files(&d), vec![format!("{session}.termada")]);
    let out = export(&d, &bundle);
    assert!(out.path().join("files/transcript.md").is_file());
}

#[test]
fn recovery_key_is_offered_until_saved() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());

    let early = refusal(c.command(Command::ArchiveKeySaved));
    assert!(early.contains("termada archive key"), "{early}");
    let key = |c: &mut Client| match c.command(Command::ArchiveKeyCreate).unwrap() {
        ReplyBody::RecoveryKey(key) => key,
        other => panic!("a recovery key expected, got {other:?}"),
    };
    let first = key(&mut c);
    assert_eq!(key(&mut c), first);
    termada_archive::keys::parse_recovery_key(&first).unwrap();
    assert!(!c.snapshot().1.archive_key_saved);

    assert_eq!(
        c.command(Command::ArchiveKeySaved).unwrap(),
        ReplyBody::Done
    );
    assert!(c.snapshot().1.archive_key_saved);
    let again = refusal(c.command(Command::ArchiveKeyCreate));
    assert!(again.contains("already saved"), "{again}");
    assert_eq!(
        c.command(Command::ArchiveKeySaved).unwrap(),
        ReplyBody::Done
    );
}

/// A folder holding a fake `claude` that shows how it was started.
fn fake_claude() -> tempfile::TempDir {
    let bin = tempfile::tempdir().unwrap();
    let script = bin.path().join("claude");
    std::fs::write(&script, "#!/bin/sh\necho \"resumed $*\"\nsleep 60\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

fn unarchived(reply: ReplyBody) -> (PaneId, Vec<String>) {
    match reply {
        ReplyBody::Unarchived { pane, notes, .. } => (pane, notes),
        other => panic!("an unarchive reply expected, got {other:?}"),
    }
}

/// An idle Claude session with one turn, archived.
fn archived_agent(d: &Daemon, c: &mut Client) -> Agent {
    let agent = Agent::start(d, c);
    agent.finish_turn(d, c);
    save_key(c);
    c.command(Command::SessionArchive {
        session: agent.session,
    })
    .unwrap();
    let pane = agent.pane;
    c.wait_model(WAIT, |m| !m.panes.contains_key(&pane));
    agent
}

#[test]
fn unarchive_restores_and_resumes() {
    let bin = fake_claude();
    let d = Daemon::start_with_path(bin.path());
    let mut c = Client::ready(&d.sock());
    let agent = archived_agent(&d, &mut c);
    let bytes = std::fs::read(&agent.transcript).unwrap();
    let companion = agent.transcript.with_extension("");
    std::fs::remove_file(&agent.transcript).unwrap();
    std::fs::remove_dir_all(&companion).unwrap();

    let (pane, notes) = unarchived(
        c.command(Command::SessionUnarchive {
            session: agent.session,
        })
        .unwrap(),
    );

    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(std::fs::read(&agent.transcript).unwrap(), bytes);
    assert_eq!(
        std::fs::read_to_string(companion.join("subagents/a.jsonl")).unwrap(),
        "{\"sub\":1}\n"
    );
    let model = c.snapshot().1;
    assert_eq!(model.panes[&pane].cwd, agent.repo());
    assert_eq!(model.session_in(pane).unwrap().id, agent.session);
    assert!(model.archived.is_empty());
    assert!(archived(&mut c).is_empty());
    c.attach(pane, common::SMALL);
    c.wait_screen(pane, WAIT, |s| s.shows("resumed --resume s1"));
}

#[test]
fn unarchive_never_overwrites() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let agent = archived_agent(&d, &mut c);
    std::fs::write(&agent.transcript, "other\n").unwrap();
    let panes = c.snapshot().1.panes.len();

    let refused = refusal(c.command(Command::SessionUnarchive {
        session: agent.session,
    }));

    assert!(
        refused.contains(&agent.transcript.display().to_string()),
        "{refused}"
    );
    assert_eq!(
        std::fs::read_to_string(&agent.transcript).unwrap(),
        "other\n"
    );
    let model = c.snapshot().1;
    assert!(model.archived.contains_key(&agent.session));
    assert_eq!(model.panes.len(), panes);
}

#[test]
fn unarchive_accepts_an_identical_file() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let agent = archived_agent(&d, &mut c);

    let (pane, _) = unarchived(
        c.command(Command::SessionUnarchive {
            session: agent.session,
        })
        .unwrap(),
    );

    assert_eq!(c.snapshot().1.session_in(pane).unwrap().id, agent.session);
}

#[test]
fn codex_base_comes_back_first() {
    let d = Daemon::start();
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
    for session in [base, fork] {
        c.command(Command::SessionArchive { session }).unwrap();
    }
    let list = archived(&mut c);
    let fork_entry = list.iter().find(|a| a.session.id == fork).unwrap();
    assert_eq!(fork_entry.base.as_deref(), Some("base-1"));
    let base_bytes = std::fs::read(&base_file).unwrap();
    std::fs::remove_file(&base_file).unwrap();
    std::fs::remove_file(&fork_file).unwrap();
    // An index Termada cannot read does not stop the unarchive.
    std::fs::write(d.path().join("codex/thread_history_1.sqlite"), "not sqlite").unwrap();

    let (_, notes) = unarchived(
        c.command(Command::SessionUnarchive { session: fork })
            .unwrap(),
    );

    assert_eq!(std::fs::read(&base_file).unwrap(), base_bytes);
    assert!(fork_file.is_file());
    assert!(notes.iter().any(|n| n.contains("not checked")), "{notes:?}");
    let left: Vec<SessionId> = archived(&mut c).iter().map(|a| a.session.id).collect();
    assert_eq!(left, vec![base]);
}

#[test]
fn codex_stale_copy_is_refused() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let dir = tempfile::tempdir().unwrap();
    save_key(&mut c);
    let (_, session, rollout) =
        codex_session(&d, &mut c, dir.path(), "t-1", "{\"type\":\"session_meta\"}");
    c.command(Command::SessionArchive { session }).unwrap();
    std::fs::remove_file(&rollout).unwrap();
    // Codex recorded more of the conversation than the bundle holds.
    let index = rusqlite::Connection::open(d.path().join("codex/thread_history_1.sqlite")).unwrap();
    index
        .execute_batch(
            "CREATE TABLE thread_history_projection_state (
                 thread_id TEXT PRIMARY KEY,
                 next_rollout_byte_offset INTEGER NOT NULL,
                 next_rollout_ordinal INTEGER NOT NULL
             );
             INSERT INTO thread_history_projection_state VALUES ('t-1', 100000, 9);",
        )
        .unwrap();
    drop(index);

    let refused = refusal(c.command(Command::SessionUnarchive { session }));

    assert!(refused.contains("stale"), "{refused}");
    assert!(!rollout.exists());
    assert!(c.snapshot().1.archived.contains_key(&session));
}

#[test]
fn cli_key_add_list_unarchive() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let agent = Agent::start(&d, &mut c);
    agent.finish_turn(&d, &mut c);

    let shown = ok(termada_with_input(d.path(), &["archive", "key"], "y\n"));
    assert!(shown.contains("Saved it somewhere safe? [y/N]"), "{shown}");
    let key = shown.lines().next().unwrap();
    assert_eq!(key.split(' ').count(), 4, "{shown}");
    assert!(c.snapshot().1.archive_key_saved);

    ok(termada(
        d.path(),
        &["archive", "add", &agent.pane.to_string()],
    ));
    let pane = agent.pane;
    c.wait_model(WAIT, |m| !m.panes.contains_key(&pane));
    let list = ok(termada(d.path(), &["archive", "list"]));
    assert!(list.contains("Fix the parser"), "{list}");
    assert!(list.contains(&agent.session.to_string()), "{list}");
    let json: Vec<ArchivedSession> =
        serde_json::from_str(&ok(termada(d.path(), &["archive", "list", "--json"]))).unwrap();
    assert_eq!(json.len(), 1);

    let id = agent.session.to_string();
    let back = ok(termada(d.path(), &["archive", "unarchive", &id[..10]]));
    assert!(back.contains("unarchived"), "{back}");
    let session = agent.session;
    c.wait_model(WAIT, |m| m.sessions.contains_key(&session));
    assert!(ok(termada(d.path(), &["archive", "list"])).contains("nothing archived"));
}

#[test]
fn delete_keeps_the_bundle_file() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let (_dir, pane, session) = shell(&d, &mut c);
    save_key(&mut c);
    c.command(Command::SessionArchive { session }).unwrap();
    c.wait_model(WAIT, |m| !m.panes.contains_key(&pane));
    let bundle = archived(&mut c)[0].entry.bundle.clone();

    let id = session.to_string();
    ok(termada(d.path(), &["archive", "delete", &id[..10]]));
    c.wait_model(WAIT, |m| !m.archived.contains_key(&session));
    assert!(bundle.is_file(), "the bundle stays");
    assert!(ok(termada(d.path(), &["archive", "list"])).contains("nothing archived"));
    let again = termada(d.path(), &["archive", "delete", &id[..10]]);
    assert!(!again.status.success());
}

#[test]
fn cli_key_without_yes_saves_nothing() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());

    let shown = ok(termada_with_input(d.path(), &["archive", "key"], "\n"));

    assert!(shown.contains("termada archive key"), "{shown}");
    assert!(!c.snapshot().1.archive_key_saved);
}

#[test]
fn a_lost_archive_key_comes_back_from_the_recovery_key() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let (_kept, _pane, first) = shell(&d, &mut c);
    let ReplyBody::RecoveryKey(recovery) = c.command(Command::ArchiveKeyCreate).unwrap() else {
        panic!("a recovery key expected");
    };
    c.command(Command::ArchiveKeySaved).unwrap();
    c.command(Command::SessionArchive { session: first })
        .unwrap();
    std::fs::remove_file(d.path().join("secrets.toml")).unwrap();

    let (_dir, _pane, second) = shell(&d, &mut c);
    let why = refusal(c.command(Command::SessionArchive { session: second }));
    assert!(why.contains("termada archive key --import"), "{why}");

    let keys = tempfile::tempdir().unwrap();
    let other = keys.path().join("other.txt");
    let other_key = termada_archive::keys::recovery_key(&termada_archive::keys::generate());
    std::fs::write(&other, &other_key).unwrap();
    let saved = keys.path().join("saved.txt");
    std::fs::write(&saved, &recovery).unwrap();
    ok(termada(
        d.path(),
        &["archive", "key", "--import", saved.to_str().unwrap()],
    ));
    // A different key never replaces the one kept.
    let out = termada(
        d.path(),
        &["archive", "key", "--import", other.to_str().unwrap()],
    );
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("a different archive key"), "{err}");

    c.command(Command::SessionArchive { session: second })
        .unwrap();
    // Sessions archived before the key went missing open again.
    unarchived(
        c.command(Command::SessionUnarchive { session: first })
            .unwrap(),
    );
}

#[test]
fn the_archive_survives_a_restart() {
    let mut d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let (_dir, _pane, session) = shell(&d, &mut c);
    save_key(&mut c);
    c.command(Command::SessionArchive { session }).unwrap();
    drop(c);
    d.kill9();
    d.restart();

    let mut c = Client::ready(&d.sock());
    let (_, model) = c.snapshot();
    assert!(
        model.archive_key_saved,
        "the saved recovery key was forgotten"
    );
    let list = archived(&mut c);
    assert_eq!(list.len(), 1, "the archive was forgotten");
    assert_eq!(list[0].session.id, session);
    unarchived(c.command(Command::SessionUnarchive { session }).unwrap());
}

#[test]
fn unarchive_checks_a_removed_worktree_out_again() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let repo = tempfile::tempdir().unwrap();
    let main = repo.path().join("main");
    std::fs::create_dir(&main).unwrap();
    common::git(&main, &["init", "-q", "-b", "main"]);
    common::git(&main, &["commit", "-q", "--allow-empty", "-m", "one"]);
    let tree = repo.path().join("feature");
    common::git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature",
            tree.to_str().unwrap(),
        ],
    );
    let tree = tree.canonicalize().unwrap();
    let pane = common::open(&mut c, &tree, common::STAND_IN);
    let session = c.snapshot().1.session_in(pane).unwrap().id;
    save_key(&mut c);
    c.command(Command::SessionArchive { session }).unwrap();
    c.wait_model(WAIT, |m| !m.panes.contains_key(&pane));
    common::git(&main, &["worktree", "remove", tree.to_str().unwrap()]);

    let (pane, _) = unarchived(c.command(Command::SessionUnarchive { session }).unwrap());

    assert_eq!(c.snapshot().1.panes[&pane].cwd, tree);
    assert_eq!(
        common::git(&tree, &["branch", "--show-current"]).trim(),
        "feature"
    );
}
