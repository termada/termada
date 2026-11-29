//! Archived sessions in the model.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use ciborium::Value;

use termada_proto::{
    ArchiveEntry, ArchivedSession, Event, Model, PaneId, Session, SessionId, Upload,
};

fn archived(session: SessionId) -> ArchivedSession {
    ArchivedSession {
        session: Session::new(session, PaneId::new(), 10),
        project: PathBuf::from("/srv/demo"),
        title: Some("Fix the parser".into()),
        first_ms: Some(10),
        last_ms: Some(20),
        summary: Some("Done.".into()),
        turns: 2,
        base: None,
        entry: ArchiveEntry {
            bundle: PathBuf::from("/srv/archive/a.termada"),
            size: 42,
            sha256: "ab".repeat(32),
            created_ms: 30,
        },
        uploads: [("box".to_owned(), Upload::waiting("termada/a.termada"))].into(),
        bundle_removed_ms: None,
        files: Vec::new(),
        freed_ms: None,
        worktree: None,
    }
}

#[test]
fn archived_events_move_the_session() {
    let id = SessionId::new();
    let mut model = Model::default();
    let record = archived(id);
    model.apply(&Event::SessionArchived {
        archived: record.clone(),
    });
    assert_eq!(model.archived.get(&id), Some(&record));
    model.apply(&Event::SessionUnarchived { session: id });
    assert!(model.archived.is_empty());
}

#[test]
fn archived_newest_lists_the_newest_bundle_first() {
    let mut model = Model::default();
    let (old, new) = (SessionId::new(), SessionId::new());
    let mut older = archived(old);
    older.entry.created_ms = 5;
    let mut newer = archived(new);
    newer.entry.created_ms = 50;
    for a in [older, newer] {
        model.apply(&Event::SessionArchived { archived: a });
    }
    let order: Vec<SessionId> = model
        .archived_newest()
        .iter()
        .map(|a| a.session.id)
        .collect();
    assert_eq!(order, vec![new, old]);
}

#[test]
fn key_saved_is_remembered() {
    let mut model = Model::default();
    assert!(!model.archive_key_saved);
    model.apply(&Event::ArchiveKeySaved);
    assert!(model.archive_key_saved);
}

#[test]
fn old_models_read_without_archives() {
    // A model saved before archives existed, as the store keeps it (CBOR).
    let old = Value::Map(
        ["workspaces", "workspace_order", "tabs", "panes", "sessions"]
            .into_iter()
            .map(|k| {
                let empty = if k == "workspace_order" {
                    Value::Array(vec![])
                } else {
                    Value::Map(vec![])
                };
                (Value::Text(k.into()), empty)
            })
            .collect(),
    );
    let mut bytes = Vec::new();
    ciborium::into_writer(&old, &mut bytes).unwrap();
    let model: Model = ciborium::from_reader(bytes.as_slice()).unwrap();
    assert!(model.archived.is_empty());
    assert!(!model.archive_key_saved);
}

#[test]
fn upload_events_track_progress() {
    let id = SessionId::new();
    let mut model = Model::default();
    model.apply(&Event::SessionArchived {
        archived: archived(id),
    });
    assert_eq!(model.pending_uploads(), vec![(id, "box".to_owned())]);
    let store = || "box".to_owned();
    let part = |part: u32, id_: &str| Event::ArchivePartUploaded {
        session: id,
        store: store(),
        part,
        id: id_.into(),
    };
    model.apply(&Event::ArchiveUploadStarted {
        session: id,
        store: store(),
        upload_id: Some("u1".into()),
    });
    for event in [part(1, "p1"), part(3, "p3"), part(2, "p2")] {
        model.apply(&event);
    }
    let upload = |m: &Model| m.archived[&id].uploads["box"].clone();
    assert_eq!(upload(&model).upload_id.as_deref(), Some("u1"));
    assert_eq!(upload(&model).parts, vec!["p1", "p2"]);
    model.apply(&Event::ArchiveUploadFailed {
        session: id,
        store: store(),
        reason: "cannot reach it".into(),
        at_ms: 40,
    });
    assert_eq!(upload(&model).error.as_deref(), Some("cannot reach it"));
    assert_eq!(upload(&model).parts, vec!["p1", "p2"]);
    assert_eq!(model.pending_uploads(), vec![(id, "box".to_owned())]);
    model.apply(&Event::ArchiveUploadVerified {
        session: id,
        store: store(),
        at_ms: 50,
    });
    let done = upload(&model);
    assert_eq!(done.verified_ms, Some(50));
    assert_eq!(
        (done.upload_id, done.parts, done.error),
        (None, Vec::<String>::new(), None)
    );
    assert!(model.pending_uploads().is_empty());
    // A new start forgets an old upload's parts.
    model.apply(&Event::ArchiveUploadStarted {
        session: id,
        store: store(),
        upload_id: None,
    });
    assert_eq!(upload(&model).verified_ms, None);
}
