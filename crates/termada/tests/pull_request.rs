//! The PR tab's query through a real daemon, with a fake `gh` on its
//! `PATH` that logs where it ran and what it was asked.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use common::{Client, Daemon, git, open};
use termada_proto::{Query, QueryReply};

const VIEW: &str = r#"{"number":12,"title":"Refactor the store","url":"https://example.com/pull/12",
"state":"OPEN","isDraft":false,"baseRefName":"main","headRefName":"work",
"reviewDecision":"","statusCheckRollup":[],
"reviews":[{"author":{"login":"rev"},"body":"Looks close.","submittedAt":"2026-10-19T10:00:00Z"}]}"#;

const COMMENTS: &str = r#"[{"user":{"login":"rev"},"body":"Off by one.","path":"src/store.rs",
"line":12,"diff_hunk":"@@ -1 +1 @@\n-a\n+b","created_at":"2026-10-19T10:05:00Z",
"html_url":"https://example.com/pull/12#r1"}]"#;

/// Writes a fake `gh` in `bin` that logs to `log` and prints the fixtures.
fn fake_gh(bin: &Path, log: &Path) {
    std::fs::write(bin.join("view.json"), VIEW).unwrap();
    std::fs::write(bin.join("comments.json"), COMMENTS).unwrap();
    let script = format!(
        "#!/bin/sh\npwd >> '{log}'\necho \"$@\" >> '{log}'\n\
         case \"$1\" in pr) cat '{bin}/view.json' ;; api) cat '{bin}/comments.json' ;; esac\n",
        log = log.display(),
        bin = bin.display(),
    );
    let gh = bin.join("gh");
    std::fs::write(&gh, script).unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn pull_request_reads_the_branch_pr() {
    let bin = tempfile::tempdir().unwrap();
    let log = bin.path().join("log");
    fake_gh(bin.path(), &log);
    let repo = tempfile::tempdir().unwrap();
    let top = repo.path().canonicalize().unwrap();
    git(&top, &["init", "-q", "-b", "work"]);
    let inside = top.join("src");
    std::fs::create_dir(&inside).unwrap();

    let d = Daemon::start_with_path(bin.path());
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, &inside, common::STAND_IN);
    let reply = match c.query(Query::PullRequest { pane }).unwrap() {
        QueryReply::PullRequest(reply) => reply,
        other => panic!("{other:?}"),
    };

    assert_eq!(reply.problem, None);
    assert_eq!(reply.top.as_deref(), Some(top.as_path()));
    let pr = reply.pr.unwrap();
    assert_eq!(pr.number, 12);
    assert_eq!(pr.review, None);
    assert_eq!(pr.comments.len(), 2);
    let logged = std::fs::read_to_string(&log).unwrap();
    let lines: Vec<&str> = logged.lines().collect();
    assert_eq!(lines[0], top.to_str().unwrap());
    assert!(
        lines[1].starts_with("pr view --json number,title,url"),
        "{logged}"
    );
    assert_eq!(lines[2], top.to_str().unwrap());
    assert_eq!(
        lines[3],
        "api repos/{owner}/{repo}/pulls/12/comments?per_page=100&sort=created&direction=desc"
    );
}

/// A slow question does not hold up the ones asked after it on the same
/// connection: with `gh` taking seconds, the model still comes at once.
#[test]
fn a_slow_query_does_not_hold_up_the_next() {
    let bin = tempfile::tempdir().unwrap();
    let gh = bin.path().join("gh");
    std::fs::write(&gh, "#!/bin/sh\nsleep 4\n").unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "work"]);

    let d = Daemon::start_with_path(bin.path());
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, repo.path(), common::STAND_IN);
    c.send(&termada_proto::ClientMsg::Query {
        id: termada_proto::CommandId::new(),
        query: Query::PullRequest { pane },
    });
    let asked = std::time::Instant::now();
    assert!(matches!(
        c.query(Query::Model),
        Ok(QueryReply::Model { .. })
    ));
    let waited = asked.elapsed();
    assert!(
        waited < std::time::Duration::from_secs(2),
        "the model waited {waited:?} behind gh"
    );
}
