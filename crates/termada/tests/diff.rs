//! Diff queries for the review panel, through a real daemon.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::PathBuf;

use common::{Client, Daemon, git, open};
use termada_proto::{Command, DiffReply, DiffScope, FileTones, PaneId, Query, QueryReply, Tone};

fn diff(c: &mut Client, pane: PaneId, scope: DiffScope) -> DiffReply {
    match c
        .query(Query::Diff {
            pane,
            scope,
            place: None,
            open: None,
            hide_whitespace: false,
        })
        .unwrap()
    {
        QueryReply::Diff(reply) => reply,
        other => panic!("{other:?}"),
    }
}

fn tones(c: &mut Client, pane: PaneId, scope: DiffScope, path: &str) -> FileTones {
    let path = PathBuf::from(path);
    match c
        .query(Query::Highlight {
            pane,
            scope,
            path,
            place: None,
        })
        .unwrap()
    {
        QueryReply::Highlight(tones) => tones,
        other => panic!("{other:?}"),
    }
}

fn paths(reply: &DiffReply) -> Vec<PathBuf> {
    reply.view.files.iter().map(|f| f.path.clone()).collect()
}

#[test]
fn diff_scopes_through_the_daemon() {
    let d = Daemon::start();
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(&repo, &["add", "a.txt"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    git(&repo, &["checkout", "-q", "-b", "work"]);
    std::fs::write(repo.join("b.txt"), "b\n").unwrap();
    git(&repo, &["add", "b.txt"]);
    git(&repo, &["commit", "-q", "-m", "second"]);
    std::fs::write(repo.join("a.txt"), "one\ntwo\n").unwrap();

    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, &repo, common::STAND_IN);
    let session = c.snapshot().1.session_in(pane).unwrap().id;

    let uncommitted = diff(&mut c, pane, DiffScope::Uncommitted);
    assert_eq!(uncommitted.problem, None);
    assert_eq!(uncommitted.top, Some(repo.canonicalize().unwrap()));
    assert_eq!(paths(&uncommitted), [PathBuf::from("a.txt")]);
    assert_eq!(uncommitted.view.files[0].added, 1);

    let branch = diff(&mut c, pane, DiffScope::Branch);
    assert_eq!(branch.base.as_deref(), Some("main"));
    assert_eq!(paths(&branch), ["a.txt", "b.txt"].map(PathBuf::from));

    c.command(Command::SessionSetBase {
        session,
        base: Some("gone".into()),
    })
    .unwrap();
    let gone = diff(&mut c, pane, DiffScope::Branch);
    assert!(gone.view.files.is_empty());
    assert!(
        gone.problem.as_deref().unwrap().contains("gone"),
        "{gone:?}"
    );
    assert_eq!(
        c.snapshot().1.sessions[&session].review_base.as_deref(),
        Some("gone")
    );

    let QueryReply::Branches(branches) = c.query(Query::Branches { pane, place: None }).unwrap()
    else {
        panic!()
    };
    assert_eq!(branches, ["main", "work"]);

    let plain = dir.path().join("plain");
    std::fs::create_dir(&plain).unwrap();
    let outside = open(&mut c, &plain, common::STAND_IN);
    let none = diff(&mut c, outside, DiffScope::Uncommitted);
    assert!(
        none.problem
            .as_deref()
            .unwrap()
            .contains("not in a git repository"),
        "{none:?}"
    );

    // Both sides of a file are coloured whole: the old from `HEAD`, the
    // new from the worktree.
    std::fs::create_dir(repo.join("src")).unwrap();
    std::fs::write(repo.join("src/lib.rs"), "pub fn one() -> u32 {\n    1\n}\n").unwrap();
    std::fs::write(repo.join("gone.rs"), "// old\nfn old() {}\n").unwrap();
    git(&repo, &["add", "src/lib.rs", "gone.rs"]);
    git(&repo, &["commit", "-q", "-m", "third"]);
    std::fs::write(
        repo.join("src/lib.rs"),
        "pub fn one() -> u32 {\n    1\n}\npub fn two() -> u32 { 2 }\n",
    )
    .unwrap();
    std::fs::remove_file(repo.join("gone.rs")).unwrap();
    let lib = tones(&mut c, pane, DiffScope::Uncommitted, "src/lib.rs");
    assert_eq!((lib.old.len(), lib.new.len()), (3, 4), "{lib:?}");
    assert!(
        lib.new[3]
            .iter()
            .any(|s| s.start == 0 && s.tone == Tone::Keyword),
        "{lib:?}"
    );
    let deleted = tones(&mut c, pane, DiffScope::Uncommitted, "gone.rs");
    assert!(deleted.new.is_empty(), "{deleted:?}");
    assert_eq!(deleted.old[0].first().map(|s| s.tone), Some(Tone::Comment));
    // The chosen base `gone` does not resolve: no tones, no error.
    assert_eq!(
        tones(&mut c, pane, DiffScope::Branch, "src/lib.rs"),
        FileTones::default()
    );
    assert_eq!(
        tones(&mut c, outside, DiffScope::Uncommitted, "a.txt"),
        FileTones::default()
    );
    assert!(
        c.query(Query::Highlight {
            pane,
            scope: DiffScope::Uncommitted,
            path: PathBuf::from("../outside.rs"),
            place: None,
        })
        .is_err()
    );
}

/// Regression: the branch scope of a branch with no history in common with
/// its base, or of a repository with no commit yet, answered a git error,
/// which the panel repeated on the status line every 2 s. Each is a
/// problem to show.
#[test]
fn a_diff_git_cannot_take_is_a_problem() {
    let d = Daemon::start();
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(&repo, &["add", "a.txt"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    git(&repo, &["checkout", "-q", "--orphan", "fresh"]);
    git(&repo, &["commit", "-q", "-m", "unrelated"]);
    let unborn = dir.path().join("unborn");
    std::fs::create_dir(&unborn).unwrap();
    git(&unborn, &["init", "-q", "-b", "main"]);
    std::fs::write(unborn.join("b.txt"), "b\n").unwrap();

    let mut c = Client::ready(&d.sock());
    let orphan = open(&mut c, &repo, common::STAND_IN);
    let empty = open(&mut c, &unborn, common::STAND_IN);
    for pane in [orphan, empty] {
        let scope = DiffScope::Branch;
        let reply = match c.query(Query::Diff {
            pane,
            scope,
            place: None,
            open: None,
            hide_whitespace: false,
        }) {
            Ok(QueryReply::Diff(reply)) => reply,
            other => panic!("{other:?}"),
        };
        assert!(reply.problem.is_some(), "{reply:?}");
    }
}

/// Regression: a turn no longer kept (only the newest 100 per session are)
/// answered not-found, repeated on the status line every 2 s.
#[test]
fn a_turn_no_longer_kept_is_a_problem() {
    let d = Daemon::start();
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, dir.path(), common::STAND_IN);
    let scope = DiffScope::Turn(termada_proto::TurnId::new());
    let reply = match c.query(Query::Diff {
        pane,
        scope,
        place: None,
        open: None,
        hide_whitespace: false,
    }) {
        Ok(QueryReply::Diff(reply)) => reply,
        other => panic!("{other:?}"),
    };
    assert!(reply.problem.is_some(), "{reply:?}");
}

#[test]
fn a_change_too_large_for_one_message_still_lists_its_files() {
    let d = Daemon::start();
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(&repo, &["add", "a.txt"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    // Five untracked files, each under the capture limit, whose diff is
    // larger than one protocol message.
    let line = "a line of an untracked dump, long enough to add up quickly\n";
    for i in 0..5 {
        std::fs::write(repo.join(format!("dump{i}.txt")), line.repeat(70_000)).unwrap();
    }

    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, &repo, common::STAND_IN);
    let reply = diff(&mut c, pane, DiffScope::Uncommitted);
    assert_eq!(reply.problem, None);
    assert_eq!(reply.view.files.len(), 5, "{:?}", paths(&reply));
    assert!(reply.view.files.iter().all(|f| f.added == 70_000));
    // The connection is still open.
    assert_eq!(
        diff(&mut c, pane, DiffScope::Uncommitted).view.files.len(),
        5
    );
}
