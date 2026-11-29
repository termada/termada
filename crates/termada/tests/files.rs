//! The Files tab's queries through a real daemon: listing a repository at
//! the worktree, a turn, and a commit; reading a file; the history.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::{Path, PathBuf};

use common::agent::Agent;
use common::git;
use termada_proto::{
    CommandError, FILES_LIMIT, FileText, FilesAt, FilesReply, History, Query, QueryReply,
};

fn files(a: &mut Agent, at: FilesAt) -> FilesReply {
    let pane = a.pane;
    match a.c.query(Query::Files { pane, at }).unwrap() {
        QueryReply::Files(reply) => reply,
        other => panic!("{other:?}"),
    }
}

fn text(a: &mut Agent, at: FilesAt, path: &str) -> Result<FileText, CommandError> {
    let pane = a.pane;
    let path = PathBuf::from(path);
    a.c.query(Query::FileText { pane, at, path })
        .map(|reply| match reply {
            QueryReply::FileText(text) => text,
            other => panic!("{other:?}"),
        })
}

fn history(a: &mut Agent) -> History {
    let pane = a.pane;
    match a.c.query(Query::History { pane }).unwrap() {
        QueryReply::History(history) => history,
        other => panic!("{other:?}"),
    }
}

fn rel(names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(PathBuf::from).collect()
}

fn head(repo: &Path) -> String {
    git(repo, &["rev-parse", "HEAD"]).trim().to_owned()
}

#[test]
fn files_at_worktree_turn_and_commit() {
    let mut a = Agent::start("");
    let first = head(&a.repo);
    let turn = a.turn(
        |repo| std::fs::write(repo.join("b.txt"), "b\n").unwrap(),
        &["b.txt"],
    );
    std::fs::write(a.repo.join("a.txt"), "one\ntwo\n").unwrap();
    std::fs::write(a.repo.join("c.txt"), "c\n").unwrap();

    let now = files(&mut a, FilesAt::Worktree);
    assert_eq!(now.problem, None);
    assert_eq!(now.label, "worktree");
    assert_eq!(now.files, rel(&["a.txt", "b.txt", "c.txt"]));
    assert_eq!(now.changed, rel(&["a.txt", "b.txt", "c.txt"]));
    assert!(!now.truncated);

    let at_turn = files(&mut a, FilesAt::Turn(turn));
    assert_eq!(at_turn.label, "turn 1");
    assert_eq!(at_turn.files, rel(&["a.txt", "b.txt"]));
    assert_eq!(at_turn.changed, rel(&["b.txt"]));

    let at_commit = files(&mut a, FilesAt::Commit(first.clone()));
    assert_eq!(at_commit.files, rel(&["a.txt"]));
    assert_eq!(at_commit.changed, rel(&["a.txt"]));
    assert!(
        at_commit.label.starts_with(&first[..7]),
        "{}",
        at_commit.label
    );
    assert!(at_commit.label.ends_with("first"), "{}", at_commit.label);

    let at_branch = files(&mut a, FilesAt::Commit("main".into()));
    assert_eq!(at_branch.label, "main");

    let gone = files(&mut a, FilesAt::Commit("nope".into()));
    assert_eq!(
        gone.problem.as_deref(),
        Some("nope is not a commit in this repository")
    );
}

#[test]
fn file_text_reads_both_sides() {
    let mut a = Agent::start("");
    let first = head(&a.repo);
    std::fs::write(a.repo.join("a.txt"), "one\ntwo\n").unwrap();
    std::fs::write(a.repo.join("lib.rs"), "fn main() {}\n").unwrap();

    let now = text(&mut a, FilesAt::Worktree, "a.txt").unwrap();
    assert_eq!(now.lines, ["one", "two"]);
    assert_eq!(now.note, None);
    let then = text(&mut a, FilesAt::Commit(first), "a.txt").unwrap();
    assert_eq!(then.lines, ["one"]);
    let rust = text(&mut a, FilesAt::Worktree, "lib.rs").unwrap();
    assert_eq!(rust.tones.len(), 1);
    assert!(!rust.tones[0].is_empty());

    let missing = text(&mut a, FilesAt::Worktree, "gone.txt").unwrap();
    assert_eq!(missing.note.as_deref(), Some("not in the worktree"));
}

#[test]
fn file_text_notes_binary_and_large() {
    let mut a = Agent::start("");
    std::fs::write(a.repo.join("bin.dat"), b"ab\0cd").unwrap();
    std::fs::write(a.repo.join("big.txt"), "x".repeat(2 << 20)).unwrap();
    git(&a.repo, &["add", "bin.dat", "big.txt"]);
    git(&a.repo, &["commit", "-q", "-m", "data"]);
    for at in [FilesAt::Worktree, FilesAt::Commit("HEAD".into())] {
        let bin = text(&mut a, at.clone(), "bin.dat").unwrap();
        assert!(bin.lines.is_empty());
        assert_eq!(bin.note.as_deref(), Some("binary file"));
        let big = text(&mut a, at, "big.txt").unwrap();
        assert!(big.lines.is_empty());
        assert_eq!(big.note.as_deref(), Some("over 1 MiB, not shown"));
    }
}

#[test]
fn files_list_is_capped() {
    let mut a = Agent::start("");
    let many = a.repo.join("many");
    std::fs::create_dir(&many).unwrap();
    for i in 0..FILES_LIMIT + 5 {
        std::fs::write(many.join(format!("{i:05}")), "").unwrap();
    }
    let reply = files(&mut a, FilesAt::Worktree);
    assert_eq!(reply.files.len(), FILES_LIMIT);
    assert!(reply.truncated);
}

#[test]
fn file_text_refuses_paths_outside() {
    let mut a = Agent::start("");
    for path in ["../x", "/etc/hostname"] {
        let err = text(&mut a, FilesAt::Worktree, path).unwrap_err();
        assert!(
            matches!(&err, CommandError::Invalid { reason } if reason.contains(path)),
            "{err:?}"
        );
    }
}

#[test]
fn history_lists_branches_and_commits() {
    let mut a = Agent::start("");
    std::fs::write(a.repo.join("a.txt"), "two\n").unwrap();
    git(&a.repo, &["commit", "-q", "-am", "second"]);
    git(&a.repo, &["branch", "work"]);
    let h = history(&mut a);
    assert!(h.branches.contains(&"main".to_owned()), "{h:?}");
    assert!(h.branches.contains(&"work".to_owned()), "{h:?}");
    let subjects: Vec<&str> = h.commits.iter().map(|c| c.subject.as_str()).collect();
    assert_eq!(subjects, ["second", "first"]);
    assert!(h.commits[0].at_ms > 1_600_000_000_000);
}

/// Regression: a symlink in the worktree to a file outside the repository
/// showed that file's text in the Files tab (to view-only devices too).
#[test]
fn a_link_out_of_the_repository_is_not_read() {
    let mut a = Agent::start("");
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.txt"), "private\n").unwrap();
    std::os::unix::fs::symlink(outside.path().join("secret.txt"), a.repo.join("link.txt")).unwrap();
    std::fs::create_dir(a.repo.join("sub")).unwrap();
    std::fs::write(a.repo.join("sub/inner.txt"), "inner\n").unwrap();
    std::os::unix::fs::symlink("sub/inner.txt", a.repo.join("near.txt")).unwrap();

    let got = text(&mut a, FilesAt::Worktree, "link.txt").unwrap();
    assert!(got.lines.is_empty(), "{got:?}");
    assert!(got.note.unwrap().contains("outside the repository"));
    let near = text(&mut a, FilesAt::Worktree, "near.txt").unwrap();
    assert_eq!(near.lines, ["inner"], "a link inside the repository reads");
}
