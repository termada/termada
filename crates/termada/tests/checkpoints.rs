//! Turn checkpoints through a real daemon and a real repository:
//! restoring a turn's files, undoing it, and pruning past the size cap.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::PathBuf;
use std::time::Duration;

use common::Client;
use common::agent::Agent;
use serde_json::json;
use termada_proto::{Command, CommandError, Query, QueryReply, ReplyBody, RestorePlan, TurnId};

fn plan(a: &mut Agent, turn: TurnId) -> RestorePlan {
    match a.c.query(Query::RestorePlan { turn, place: None }).unwrap() {
        QueryReply::RestorePlan(plan) => plan,
        other => panic!("{other:?}"),
    }
}

fn paths(names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(PathBuf::from).collect()
}

#[test]
fn a_turn_whose_end_was_not_captured_leaves_later_edits_out() {
    let mut a = Agent::start("");
    a.hook(
        "UserPromptSubmit",
        json!({"prompt": "Fix the login timeout"}),
    );
    let session = a.session;
    let model = a.c.wait_model(Duration::from_secs(5), |m| {
        m.open_turn(session).is_some_and(|t| !t.places.is_empty())
    });
    let id = model.open_turn(session).unwrap().id;
    let (git, away) = (a.repo.join(".git"), a.repo.join("away"));
    std::fs::rename(&git, &away).unwrap();
    a.hook("Stop", json!({}));
    a.c.wait_model(Duration::from_secs(5), |m| m.turns[&id].changes_unavailable);
    std::fs::rename(&away, &git).unwrap();
    std::fs::write(a.repo.join("a.txt"), "a later edit\n").unwrap();

    let diff = common::termada(a.d.path(), &["turn", "diff", &id.to_string(), "--also"]);
    assert!(!diff.status.success());
    assert!(diff.stdout.is_empty());
    let said = String::from_utf8_lossy(&diff.stderr);
    assert!(said.contains("changes unavailable"), "{said}");
}

#[test]
fn restore_and_undo() {
    let mut a = Agent::start("");
    let turn = a.turn(
        |repo| {
            std::fs::write(repo.join("a.txt"), "one\ntwo\n").unwrap();
            std::fs::write(repo.join("c.txt"), "new\n").unwrap();
        },
        &["a.txt", "c.txt"],
    );
    let plan = plan(&mut a, turn);
    assert_eq!(plan.files, paths(&["a.txt", "c.txt"]));
    assert!(plan.unrestorable.is_empty());
    assert!(!plan.head_moved);
    let index = std::fs::read(a.repo.join(".git/index")).unwrap();

    let restore = Command::TurnRestore {
        turn,
        files: plan.files,
        place: None,
    };
    assert_eq!(a.c.command(restore), Ok(ReplyBody::Done));
    assert_eq!(a.read("a.txt").as_deref(), Some("one\n"));
    assert_eq!(a.read("c.txt"), None);
    assert_eq!(std::fs::read(a.repo.join(".git/index")).unwrap(), index);
    a.c.wait_model(Duration::from_secs(5), |m| {
        m.turns[&turn].restored.is_some()
    });

    assert_eq!(
        a.c.command(Command::TurnRestoreUndo { turn }),
        Ok(ReplyBody::Done)
    );
    assert_eq!(a.read("a.txt").as_deref(), Some("one\ntwo\n"));
    assert_eq!(a.read("c.txt").as_deref(), Some("new\n"));
    let session = a.session;
    // The undo and its notice are two events; wait for both.
    let model = a.c.wait_model(Duration::from_secs(5), |m| {
        m.turns[&turn].restored.is_none() && m.sessions[&session].notice.is_some()
    });
    let notice = model.sessions[&session].notice.clone().unwrap();
    assert!(
        notice.contains("to how they were before turn 1")
            && notice.contains("Termada undid that restore"),
        "{notice}"
    );

    // The next prompt carries the notice to the agent, once.
    let printed = a.hook("UserPromptSubmit", json!({"prompt": "go on"}));
    let reply: serde_json::Value = serde_json::from_str(&printed).unwrap();
    assert_eq!(
        reply["hookSpecificOutput"]["hookEventName"],
        "UserPromptSubmit"
    );
    assert_eq!(reply["hookSpecificOutput"]["additionalContext"], notice);
    a.hook("Stop", json!({}));
    assert_eq!(a.hook("UserPromptSubmit", json!({"prompt": "more"})), "");
}

#[test]
fn restore_refuses_a_file_too_large_to_save() {
    let mut a = Agent::start("");
    let turn = a.turn(
        |repo| std::fs::write(repo.join("big.bin"), "small\n").unwrap(),
        &["big.bin"],
    );
    let big = vec![b'x'; 6 * 1024 * 1024];
    std::fs::write(a.repo.join("big.bin"), &big).unwrap();
    let plan = plan(&mut a, turn);
    assert!(plan.files.is_empty(), "{plan:?}");
    assert_eq!(plan.unrestorable, paths(&["big.bin"]));

    // A client that asked before the file grew still cannot overwrite it.
    let refused = a.c.command(Command::TurnRestore {
        turn,
        files: paths(&["big.bin"]),
        place: None,
    });
    assert_eq!(
        refused,
        Err(CommandError::Invalid {
            reason: "big.bin is too large to save before restoring".into()
        })
    );
    assert_eq!(std::fs::read(a.repo.join("big.bin")).unwrap(), big);
}

/// `len` bytes git cannot compress, different for each `seed`.
fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x.to_le_bytes()[0]
        })
        .collect()
}

#[test]
fn checkpoints_over_the_size_cap_are_pruned_oldest_first() {
    let mut a = Agent::start("[review]\ncheckpoint_max_mb = 1\n");
    let mut turns = Vec::new();
    for seed in 1..=3 {
        let name = format!("blob{seed}.bin");
        let data = noise(seed, 2 * 1024 * 1024);
        turns.push(a.turn(|repo| std::fs::write(repo.join(&name), data).unwrap(), &[]));
    }
    // Pruning runs when the daemon starts, and then daily.
    a.d.kill9();
    a.d.restart();
    let mut c = Client::ready(&a.d.sock());
    let [first, second, newest] = turns[..] else {
        panic!("{turns:?}")
    };
    let held = |t: &termada_proto::Turn| t.places.iter().any(|p| p.start.is_some());
    let model = c.wait_model(Duration::from_secs(20), |m| {
        !held(&m.turns[&first]) && !held(&m.turns[&second])
    });
    let kept = &model.turns[&newest].places[0];
    assert!(kept.start.is_some() && kept.end.is_some(), "{kept:?}");
    assert!(
        model.turns[&first].changed().is_some(),
        "the turn record stays"
    );
}

#[cfg(unix)]
#[test]
fn a_turn_starts_while_older_checkpoints_are_packed() {
    use std::os::unix::fs::PermissionsExt;

    let mut a = Agent::start("");
    a.hook("UserPromptSubmit", json!({"prompt": "first"}));
    std::fs::write(a.repo.join("a.txt"), "two\n").unwrap();
    a.hook("Stop", json!({}));
    a.c.wait_model(Duration::from_secs(5), |m| {
        m.turns.values().any(|t| t.changed().is_some())
    });

    // A daemon packs when it starts; its git takes long over that.
    let bin = tempfile::tempdir().unwrap();
    let packing = bin.path().join("packing");
    let path = std::env::var("PATH").unwrap();
    let script = format!(
        "#!/bin/sh\ncase \"$*\" in *pack-objects*) touch '{}'; sleep 4;; esac\nPATH='{path}' exec git \"$@\"\n",
        packing.display()
    );
    let git = bin.path().join("git");
    std::fs::write(&git, script).unwrap();
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
    let slow = format!("{}:{path}", bin.path().display());
    a.d.restart_with_env(&[("PATH", &slow)]);
    a.c = Client::ready(&a.d.sock());
    let since = std::time::Instant::now();
    while !packing.exists() {
        assert!(
            since.elapsed() < Duration::from_secs(5),
            "nothing is packed"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    a.hook("UserPromptSubmit", json!({"prompt": "second"}));
    a.c.wait_model(Duration::from_secs(2), |m| {
        m.turns
            .values()
            .any(|t| t.number == 2 && t.places.iter().any(|p| p.start.is_some()))
    });
}

#[test]
fn restore_leaves_a_file_both_sessions_wrote_alone() {
    let mut a = Agent::start("");
    let other = common::open(&mut a.c, &a.repo, common::STAND_IN);
    let edit = |file: &str| json!({"tool_name":"Edit","tool_input":{"file_path":file}});
    let hook = |event: &str, mut body: serde_json::Value| {
        body["cwd"] = json!(a.repo);
        body["session_id"] = json!("other");
        body["hook_event_name"] = json!(event);
        common::claude_hook(&a.d, other, &body);
    };
    a.hook("UserPromptSubmit", json!({"prompt":"write"}));
    hook("UserPromptSubmit", json!({"prompt":"write"}));
    a.c.wait_model(Duration::from_secs(5), |m| {
        let started = |t: &termada_proto::Turn| t.places.iter().any(|p| p.start.is_some());
        m.turns.len() == 2 && m.turns.values().all(started)
    });
    std::fs::write(a.repo.join("own.txt"), "first").unwrap();
    a.hook("PostToolUse", edit("own.txt"));
    std::fs::write(a.repo.join("a.txt"), "first").unwrap();
    a.hook("PostToolUse", edit("a.txt"));
    std::fs::write(a.repo.join("a.txt"), "second").unwrap();
    hook("PostToolUse", edit("a.txt"));
    hook("Stop", json!({}));
    a.hook("Stop", json!({}));
    let model = a.c.wait_model(Duration::from_secs(5), |m| {
        m.turns.len() == 2 && m.turns.values().all(|t| t.changed().is_some())
    });

    let turn = model
        .turns
        .values()
        .find(|t| t.session == a.session)
        .unwrap()
        .id;
    let restore = plan(&mut a, turn);
    assert_eq!(restore.files, paths(&["own.txt"]));
    assert_eq!(restore.shared, paths(&["a.txt"]));
    let forced = a.c.command(Command::TurnRestore {
        turn,
        files: paths(&["a.txt"]),
        place: None,
    });
    assert!(forced.is_err(), "{forced:?}");
    assert_eq!(a.read("a.txt").as_deref(), Some("second"));
}

#[test]
fn a_shell_edit_in_a_linked_worktree_restores_the_preexisting_changes() {
    let mut a = Agent::start("");
    let parent = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        // The pane can name the checkout through a link while Git reports its real path.
        let alias = parent.path().join("app");
        std::os::unix::fs::symlink(&a.repo, &alias).unwrap();
        a.pane = common::open(&mut a.c, &alias, common::STAND_IN);
        a.session = a.c.snapshot().1.session_in(a.pane).unwrap().id;
    }
    let linked = parent.path().join("billing work");
    common::git(
        &a.repo,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            linked.to_str().unwrap(),
            "HEAD",
        ],
    );
    let file = linked.join("a.txt");
    std::fs::write(&file, "local\n").unwrap();
    let command = format!("cd '{}' && printf 'edit\\n' >> a.txt", linked.display());
    let call = json!({"tool_name":"Bash", "tool_input":{"command":command}});
    a.hook("UserPromptSubmit", json!({"prompt":"edit billing"}));
    a.hook("PreToolUse", call.clone());
    assert!(
        std::process::Command::new("sh")
            .current_dir(&a.repo)
            .args(["-c", &command])
            .status()
            .unwrap()
            .success()
    );
    a.hook("PostToolUse", call);
    a.hook("Stop", json!({"last_assistant_message":"done"}));
    let session = a.session;
    let model = a.c.wait_model(Duration::from_secs(5), |m| {
        m.turns_of(session)
            .first()
            .is_some_and(|t| t.ended_ms.is_some() && t.changed().is_some())
    });
    let t = model.turns_of(session)[0];
    assert_eq!(t.changed(), Some(1));
    assert!(t.authored.is_empty());
    let turn = t.id;
    let restore = plan(&mut a, turn);
    assert_eq!(restore.files, paths(&["a.txt"]));
    assert_eq!(
        a.c.command(Command::TurnRestore {
            turn,
            files: restore.files,
            place: None
        }),
        Ok(ReplyBody::Done)
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "local\n");
    assert_eq!(a.read("a.txt").as_deref(), Some("one\n"));
    a.c.wait_model(Duration::from_secs(5), |m| {
        m.turns[&turn].restored.is_some()
    });
    assert_eq!(
        a.c.command(Command::TurnRestoreUndo { turn }),
        Ok(ReplyBody::Done)
    );
    assert_eq!(std::fs::read_to_string(file).unwrap(), "local\nedit\n");
}
