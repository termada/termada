//! Turns get checkpoints and changed files, through the real binary and a
//! real daemon.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::PathBuf;
use std::time::Duration;

use common::{Client, Daemon, claude_hook, git, mcp_tool, ok, open, termada};
use serde_json::json;
use termada_proto::{DiffScope, FileChange, Model, Query, QueryReply, SessionId, Turn};

fn change(path: &str, added: u32, removed: u32) -> FileChange {
    FileChange {
        path: path.into(),
        added,
        removed,
    }
}

/// A daemon whose one turn edited `a.txt` through its agent while
/// something else created `b.txt`, summarized.
struct Finished {
    d: Daemon,
    _dir: tempfile::TempDir,
    repo: PathBuf,
    model: Model,
    session: SessionId,
    /// The repository's index before the turn.
    index: Vec<u8>,
}

impl Finished {
    /// The turn as its daemon keeps it, with its files.
    fn full_turn(&self) -> Turn {
        let id = self.model.turns_of(self.session)[0].id;
        match Client::ready(&self.d.sock()).query(Query::Turn(id)) {
            Ok(QueryReply::Turn(turn)) => *turn,
            other => panic!("turn expected, got {other:?}"),
        }
    }
}

fn finished_turn() -> Finished {
    let d = Daemon::start();
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(&repo, &["add", "a.txt"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    let index = std::fs::read(repo.join(".git/index")).unwrap();
    // The agent sees the repository through a link, as on a machine whose
    // temporary folder is one.
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&repo, &link).unwrap();

    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, &link, common::STAND_IN);
    let session = c.snapshot().1.session_in(pane).unwrap().id;
    let hook = |event: &str, extra: serde_json::Value| {
        let mut payload = json!({
            "session_id": "s1",
            "hook_event_name": event,
            "cwd": link,
        });
        for (k, v) in extra.as_object().unwrap() {
            payload[k] = v.clone();
        }
        claude_hook(&d, pane, &payload);
    };

    hook("UserPromptSubmit", json!({"prompt": "add a line"}));
    c.wait_model(Duration::from_secs(5), |m| {
        m.open_turn(session)
            .is_some_and(|t| t.places.iter().any(|p| p.start.is_some()))
    });
    std::fs::write(repo.join("a.txt"), "one\ntwo\n").unwrap();
    std::fs::write(repo.join("b.txt"), "new\n").unwrap();
    hook(
        "PostToolUse",
        json!({"tool_name": "Edit", "tool_input": {"file_path": "a.txt"}}),
    );
    hook("Stop", json!({"last_assistant_message": "added"}));

    let model = c.wait_model(Duration::from_secs(5), |m| {
        m.turns_of(session)
            .first()
            .is_some_and(|t| t.changed().is_some())
    });
    Finished {
        d,
        _dir: dir,
        repo,
        model,
        session,
        index,
    }
}

#[test]
fn turns_get_checkpoints_and_files() {
    let f = finished_turn();
    let turn = f.full_turn();
    let place = &turn.places[0];
    let (start, end) = (place.start.as_ref().unwrap(), place.end.as_ref().unwrap());
    assert_eq!(start.top, f.repo.canonicalize().unwrap());
    assert_ne!(start.commit, end.commit);
    assert_eq!(
        place.files.as_deref(),
        Some(&[change("a.txt", 1, 0), change("b.txt", 1, 0)][..])
    );
    let (mine, also) = turn.scope();
    assert_eq!(mine, vec![&change("a.txt", 1, 0)]);
    assert_eq!(also, vec![&change("b.txt", 1, 0)]);
    assert_eq!(std::fs::read(f.repo.join(".git/index")).unwrap(), f.index);
}

#[test]
fn a_window_gets_a_turns_file_counts_and_not_the_list() {
    let f = finished_turn();
    let shown = &f.model.turns_of(f.session)[0].places[0];
    assert_eq!(shown.files, None);
    assert_eq!((shown.changed(), shown.lines()), (2, Some((2, 0))));
    let kept = f.full_turn();
    assert_eq!(kept.places[0].files.as_ref().map(Vec::len), Some(2));
    assert_eq!(kept.places[0].counts, None);
}

#[test]
fn a_window_gets_the_opening_of_older_turns_last_messages() {
    let d = Daemon::start();
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, dir.path(), common::STAND_IN);
    let session = c.snapshot().1.session_in(pane).unwrap().id;
    let said = "é".repeat(5000);
    for prompt in ["first", "second", "third"] {
        for event in ["UserPromptSubmit", "Stop"] {
            claude_hook(
                &d,
                pane,
                &json!({
                    "session_id": "s1",
                    "hook_event_name": event,
                    "cwd": dir.path(),
                    "prompt": prompt,
                    "last_assistant_message": said,
                }),
            );
        }
    }
    c.wait_model(Duration::from_secs(5), |m| {
        let turns = m.turns_of(session);
        turns.len() == 3 && turns.iter().all(|t| t.ended_ms.is_some())
    });
    let model = match c.query(Query::Model) {
        Ok(QueryReply::Model { model, .. }) => model,
        other => panic!("model expected, got {other:?}"),
    };
    let chars: Vec<usize> = model
        .turns_of(session)
        .iter()
        .map(|t| t.summary.as_ref().unwrap().chars().count())
        .collect();
    assert_eq!(chars, [5000, 5000, 200]);
    let listed = common::ok(common::termada(d.path(), &["turn", "list", "--json"]));
    let listed: Vec<serde_json::Value> = serde_json::from_str(&listed).unwrap();
    assert!(listed.iter().all(|t| t["summary"] == said.as_str()));
}

#[test]
fn turn_list_and_diff() {
    let f = finished_turn();
    let home = f.d.path();
    let id = f.model.turns_of(f.session)[0].id.to_string();
    let listed: serde_json::Value =
        serde_json::from_str(&ok(termada(home, &["turn", "list", "--json"]))).unwrap();
    let turns = listed.as_array().unwrap();
    assert_eq!(turns.len(), 1, "{listed}");
    assert_eq!(turns[0]["id"], id.as_str());
    assert_eq!(turns[0]["places"][0]["files"].as_array().unwrap().len(), 2);
    let text = ok(termada(home, &["turn", "list"]));
    assert!(
        text.contains(&id) && text.contains("#1") && text.contains("2 files +2 −0"),
        "{text}"
    );

    let short = &id[..id.len() - 4];
    let mine = ok(termada(home, &["turn", "diff", short]));
    assert!(
        mine.contains("+++ b/a.txt") && mine.contains("+two"),
        "{mine}"
    );
    assert!(!mine.contains("b/b.txt"), "{mine}");
    let all = ok(termada(home, &["turn", "diff", &id, "--also"]));
    // The panel's turn scope: the agent's file first, the rest marked.
    let mut c = Client::ready(&f.d.sock());
    let turn = f.model.turns_of(f.session)[0].id;
    let pane = f.model.sessions[&f.session].pane;
    let QueryReply::Diff(reply) = c
        .query(Query::Diff {
            pane,
            scope: DiffScope::Turn(turn),
            place: None,
            open: None,
            hide_whitespace: false,
        })
        .unwrap()
    else {
        panic!()
    };
    let files: Vec<(String, bool)> = reply
        .view
        .files
        .iter()
        .map(|f| (f.path.display().to_string(), f.also))
        .collect();
    assert_eq!(files, [("a.txt".into(), false), ("b.txt".into(), true)]);
    assert!(
        all.contains("+++ b/a.txt") && all.contains("+++ b/b.txt"),
        "{all}"
    );
}

/// Regression: a lead reading its worker's diff saw only the files the
/// worker's edit tools wrote, so a change made from its shell, or committed,
/// read as no change at all.
#[test]
fn read_agent_shows_every_file_the_turn_changed() {
    let f = finished_turn();
    let pane = f.model.sessions[&f.session].pane.to_string();
    let (text, error) = mcp_tool(
        f.d.path(),
        "read_agent",
        json!({"agent": pane, "diff": true, "lines": 0}),
    );
    assert!(!error, "{text}");
    assert!(
        text.contains("+++ b/a.txt") && text.contains("+++ b/b.txt"),
        "{text}"
    );
}
