//! The event log on a real SQLite file.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use termada_core::store::{Decision, Store, StoreError};
use termada_proto::{
    AgentMessage, Command, CommandError, CommandId, Comment, CommentId, CommentStatus, DiffScope,
    Event, MessageId, MessageStatus, Model, ReplyBody, SessionId, Turn, TurnId, Workspace,
    WorkspaceId,
};

/// A minimal domain: `WorkspaceNew` creates a workspace unless its label is "bad".
fn decide(_model: &Model, command: &Command, _now_ms: i64) -> Result<Decision, CommandError> {
    match command {
        Command::WorkspaceNew { label, cwd, .. } => {
            if label.as_deref() == Some("bad") {
                return Err(CommandError::Invalid {
                    reason: "bad label".into(),
                });
            }
            let workspace = Workspace {
                id: WorkspaceId::new(),
                label: label.clone().unwrap_or_default(),
                cwd: cwd.clone(),
                tabs: vec![],
                tokens: Default::default(),
            };
            Ok(Decision {
                reply: ReplyBody::Done,
                events: vec![Event::WorkspaceCreated { workspace }],
            })
        }
        _ => Err(CommandError::Invalid {
            reason: "unsupported in this test".into(),
        }),
    }
}

fn apply(model: &mut Model, event: &Event) {
    if let Event::WorkspaceCreated { workspace } = event {
        model.workspace_order.push(workspace.id);
        model.workspaces.insert(workspace.id, workspace.clone());
    }
}

fn new_workspace(label: &str) -> Command {
    Command::WorkspaceNew {
        label: Some(label.into()),
        cwd: PathBuf::from("/tmp"),
        argv: vec![],
    }
}

#[tokio::test]
async fn retry_returns_stored_reply_and_writes_no_events() {
    let dir = tempfile::tempdir().unwrap();
    let (store, _, _) = Store::open(&dir.path().join("t.db"), decide, apply).unwrap();
    let id = CommandId::new();
    let first = store.execute(id, new_workspace("a")).await.unwrap();
    assert!(!first.duplicate);
    assert_eq!(first.events.len(), 1);
    let second = store.execute(id, new_workspace("a")).await.unwrap();
    assert!(second.duplicate);
    assert_eq!(second.reply, first.reply);
    assert!(second.events.is_empty());
    assert_eq!(store.events_after(0).await.unwrap().len(), 1);
}

#[tokio::test]
async fn events_after_seq_has_no_gaps() {
    let dir = tempfile::tempdir().unwrap();
    let (store, _, _) = Store::open(&dir.path().join("t.db"), decide, apply).unwrap();
    for i in 0..100 {
        store
            .execute(CommandId::new(), new_workspace(&format!("w{i}")))
            .await
            .unwrap();
    }
    let after = store.events_after(37).await.unwrap();
    let seqs: Vec<u64> = after.iter().map(|e| e.seq).collect();
    assert_eq!(seqs, (38..=100).collect::<Vec<u64>>());
}

/// Regression: a seq past `i64::MAX` wrapped negative in the query, so a
/// client claiming one got the whole log.
#[tokio::test]
async fn nothing_comes_after_a_seq_past_the_log() {
    let dir = tempfile::tempdir().unwrap();
    let (store, _, _) = Store::open(&dir.path().join("t.db"), decide, apply).unwrap();
    store
        .execute(CommandId::new(), new_workspace("a"))
        .await
        .unwrap();
    assert!(store.events_after(u64::MAX).await.unwrap().is_empty());
}

#[tokio::test]
async fn model_reloads_identically_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    let model_before = {
        let (store, _, _) = Store::open(&path, decide, apply).unwrap();
        for label in ["one", "two", "three"] {
            store
                .execute(CommandId::new(), new_workspace(label))
                .await
                .unwrap();
        }
        store.model().await.unwrap()
    };
    let (_, model_after, last_seq) = Store::open(&path, decide, apply).unwrap();
    assert_eq!(model_after, model_before);
    assert_eq!(model_after.workspaces.len(), 3);
    assert_eq!(last_seq, 3);
}

/// Regression: retention ran only when the store opened, so a daemon
/// that kept running kept every event.
#[tokio::test]
async fn retention_runs_while_the_store_stays_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    let (store, _, _) = Store::open(&path, decide, apply).unwrap();
    for i in 0..3 {
        store
            .execute(CommandId::new(), new_workspace(&format!("w{i}")))
            .await
            .unwrap();
    }
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute("UPDATE events SET at_ms = 0 WHERE seq = 1", [])
        .unwrap();
    store.retain().await.unwrap();
    assert!(matches!(
        store.events_after(0).await,
        Err(StoreError::Pruned { .. })
    ));
    assert_eq!(store.events_after(1).await.unwrap().len(), 2);
}

#[tokio::test]
async fn replay_from_before_retention_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    {
        let (store, _, _) = Store::open(&path, decide, apply).unwrap();
        for i in 0..5 {
            store
                .execute(CommandId::new(), new_workspace(&format!("w{i}")))
                .await
                .unwrap();
        }
    }
    // Age every event past the retention.
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute("UPDATE events SET at_ms = 0", [])
        .unwrap();

    let (store, _, last) = Store::open(&path, decide, apply).unwrap();
    assert_eq!(
        last, 5,
        "the newest event is kept, so the last seq is known"
    );
    assert!(matches!(
        store.events_after(2).await,
        Err(StoreError::Pruned { .. })
    ));
    store
        .execute(CommandId::new(), new_workspace("next"))
        .await
        .unwrap();
    let seqs: Vec<u64> = store
        .events_after(4)
        .await
        .unwrap()
        .iter()
        .map(|e| e.seq)
        .collect();
    assert_eq!(seqs, [5, 6]);
}

#[tokio::test]
async fn rejected_command_is_receipted() {
    let dir = tempfile::tempdir().unwrap();
    let (store, _, _) = Store::open(&dir.path().join("t.db"), decide, apply).unwrap();
    let id = CommandId::new();
    let first = store.execute(id, new_workspace("bad")).await.unwrap();
    assert!(first.reply.is_err());
    let second = store.execute(id, new_workspace("bad")).await.unwrap();
    assert!(second.duplicate);
    assert_eq!(second.reply, first.reply);
    assert!(store.events_after(0).await.unwrap().is_empty());
}

#[tokio::test]
async fn record_writes_daemon_facts_without_a_command() {
    let dir = tempfile::tempdir().unwrap();
    let (store, _, _) = Store::open(&dir.path().join("t.db"), decide, apply).unwrap();
    let workspace = Workspace {
        id: WorkspaceId::new(),
        label: "x".into(),
        cwd: PathBuf::from("/"),
        tabs: vec![],
        tokens: Default::default(),
    };
    let written = store
        .record_with(move |_, _| vec![Event::WorkspaceCreated { workspace }])
        .await
        .unwrap();
    assert_eq!(written[0].seq, 1);
    assert_eq!(written[0].command_id, None);
    assert_eq!(store.model().await.unwrap().workspaces.len(), 1);
}

#[test]
fn database_file_is_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    let _ = Store::open(&path, decide, apply).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
}

/// The protocol's own apply, for records the minimal one leaves out.
fn full_apply(model: &mut Model, event: &Event) {
    model.apply(event);
}

#[tokio::test]
async fn turns_and_comments_reload_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    let session = SessionId::new();
    let turn = Turn {
        id: TurnId::new(),
        session,
        number: 1,
        agent_turn_id: None,
        prompt: Some("go".into()),
        started_ms: 1,
        ended_ms: None,
        outcome: None,
        summary: None,
        places: vec![],
        authored: vec![],
        checks: vec![],
        changes_unavailable: false,
        restored: None,
        source: termada_proto::TurnSource::Report,
    };
    let comment = Comment {
        id: CommentId::new(),
        session,
        conversation: None,
        scope: DiffScope::Uncommitted,
        top: PathBuf::from("/srv/demo"),
        path: PathBuf::from("a.rs"),
        lines: None,
        excerpt: vec![],
        text: "why?".into(),
        status: CommentStatus::Queued,
        reason: None,
        created_ms: 1,
        changed_ms: 1,
    };
    let before = {
        let (store, _, _) = Store::open(&path, decide, full_apply).unwrap();
        store
            .record_with(move |_, _| {
                vec![Event::TurnStarted { turn }, Event::CommentAdded { comment }]
            })
            .await
            .unwrap();
        store.model().await.unwrap()
    };
    let (_, after, _) = Store::open(&path, decide, full_apply).unwrap();
    assert_eq!(after.turns.len(), 1);
    assert_eq!(after.comments.len(), 1);
    assert_eq!(after, before);
}

#[tokio::test]
async fn messages_reload_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    let message = AgentMessage {
        id: MessageId::new(),
        from: None,
        from_far: None,
        to: SessionId::new(),
        to_name: "beta".into(),
        conversation: None,
        text: "the tests pass".into(),
        mode: termada_proto::MessageMode::Auto,
        result_schema: None,
        result: None,
        handoff: None,
        status: MessageStatus::Waiting,
        reason: None,
        created_ms: 1,
        changed_ms: 1,
    };
    let before = {
        let (store, _, _) = Store::open(&path, decide, full_apply).unwrap();
        store
            .record_with(move |_, _| vec![Event::MessageQueued { message }])
            .await
            .unwrap();
        store.model().await.unwrap()
    };
    let (_, after, _) = Store::open(&path, decide, full_apply).unwrap();
    assert_eq!(after.messages.len(), 1);
    assert_eq!(after, before);
}

/// Regression: the writer thread could die and nothing noticed, so the
/// daemon kept accepting clients while every command failed.
#[tokio::test]
async fn a_writer_that_dies_is_seen_stopping() {
    fn dies(_model: &Model, _command: &Command, _now_ms: i64) -> Result<Decision, CommandError> {
        panic!("the domain failed");
    }
    let dir = tempfile::tempdir().unwrap();
    let (store, _, _) = Store::open(&dir.path().join("t.db"), dies, apply).unwrap();
    let failed = store.execute(CommandId::new(), new_workspace("a")).await;
    assert!(matches!(failed, Err(StoreError::Closed)), "{failed:?}");
    tokio::time::timeout(std::time::Duration::from_secs(5), store.stopped())
        .await
        .expect("the store says it stopped");
}
