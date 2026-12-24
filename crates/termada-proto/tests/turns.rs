//! Turn records built from events.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use termada_proto::{
    Checkpoint, Event, FileChange, Model, SessionId, TURNS_KEPT, Turn, TurnEdge, TurnId,
    TurnOutcome, TurnPlace,
};

fn started(session: SessionId, number: u32, at: i64) -> Turn {
    Turn {
        id: TurnId::new(),
        session,
        number,
        agent_turn_id: None,
        prompt: Some(format!("prompt {number}")),
        started_ms: at,
        ended_ms: None,
        outcome: None,
        summary: None,
        places: vec![],
        authored: vec![],
        checks: vec![],
        changes_unavailable: false,
        restored: None,
        source: termada_proto::TurnSource::Report,
    }
}

fn checkpoint(commit: &str) -> Checkpoint {
    Checkpoint {
        opened_from: None,
        top: PathBuf::from("/srv/app"),
        commit: commit.into(),
        head: Some("h".into()),
        captured_ms: 5,
        skipped: vec![],
        repo: None,
    }
}

fn change(path: &str) -> FileChange {
    FileChange {
        path: path.into(),
        added: 1,
        removed: 0,
    }
}

#[test]
fn turns_follow_their_events() {
    let mut model = Model::default();
    let session = SessionId::new();
    let turn = started(session, 1, 10);
    let id = turn.id;
    model.apply(&Event::TurnStarted { turn });
    model.apply(&Event::TurnAuthored {
        turn: id,
        paths: vec!["/srv/app/b.rs".into(), "/srv/app/a.rs".into()],
    });
    model.apply(&Event::TurnAuthored {
        turn: id,
        paths: vec!["/srv/app/a.rs".into()],
    });
    model.apply(&Event::TurnCheckpointed {
        turn: id,
        edge: TurnEdge::Start,
        checkpoint: checkpoint("s"),
    });
    model.apply(&Event::TurnEnded {
        turn: id,
        outcome: TurnOutcome::Finished,
        summary: Some("done".into()),
        at_ms: 20,
    });
    model.apply(&Event::TurnCheckpointed {
        turn: id,
        edge: TurnEdge::End,
        checkpoint: checkpoint("e"),
    });
    model.apply(&Event::TurnSummarized {
        turn: id,
        files: vec![change("a.rs"), change("c.rs")],
        top: Some(PathBuf::from("/srv/app")),
    });

    let turn = &model.turns[&id];
    assert_eq!(
        turn.authored,
        vec![
            PathBuf::from("/srv/app/a.rs"),
            PathBuf::from("/srv/app/b.rs")
        ]
    );
    assert_eq!(turn.places.len(), 1);
    assert_eq!(turn.places[0].start.as_ref().unwrap().commit, "s");
    assert_eq!(turn.places[0].end.as_ref().unwrap().commit, "e");
    assert_eq!(turn.ended_ms, Some(20));
    assert_eq!(turn.outcome, Some(TurnOutcome::Finished));
    assert_eq!(turn.summary.as_deref(), Some("done"));
    let (mine, also) = turn.scope();
    assert_eq!(mine, vec![&change("a.rs")]);
    assert_eq!(also, vec![&change("c.rs")]);
    assert_eq!(
        Event::TurnStarted { turn: turn.clone() }.kind(),
        "turn.started"
    );
    assert_eq!(
        Event::TurnSummarized {
            turn: id,
            files: vec![],
            top: None,
        }
        .entity(),
        id.to_string()
    );
}

#[test]
fn old_turns_drop_past_the_cap() {
    let mut model = Model::default();
    let session = SessionId::new();
    let other = SessionId::new();
    model.apply(&Event::TurnStarted {
        turn: started(other, 1, 0),
    });
    let count = u32::try_from(TURNS_KEPT).unwrap() + 1;
    for n in 1..=count {
        model.apply(&Event::TurnStarted {
            turn: started(session, n, i64::from(n)),
        });
    }
    let kept = model.turns_of(session);
    assert_eq!(kept.len(), TURNS_KEPT);
    assert_eq!(kept[0].number, count);
    assert_eq!(kept[TURNS_KEPT - 1].number, 2);
    assert_eq!(model.turns_of(other).len(), 1);
}

#[test]
fn open_turn_is_the_newest_unended() {
    let mut model = Model::default();
    let session = SessionId::new();
    assert!(model.open_turn(session).is_none());
    let first = started(session, 1, 1);
    let first_id = first.id;
    model.apply(&Event::TurnStarted { turn: first });
    assert_eq!(model.open_turn(session).unwrap().id, first_id);
    model.apply(&Event::TurnEnded {
        turn: first_id,
        outcome: TurnOutcome::Interrupted,
        summary: None,
        at_ms: 2,
    });
    assert!(model.open_turn(session).is_none());
    let second = started(session, 2, 3);
    let second_id = second.id;
    model.apply(&Event::TurnStarted { turn: second });
    assert_eq!(model.open_turn(session).unwrap().id, second_id);
    assert!(model.open_turn(SessionId::new()).is_none());
}

#[test]
fn review_follows_the_panes_repository_over_a_busier_one() {
    let place = |top: &str, files: &[&str]| TurnPlace {
        files: Some(files.iter().map(|f| change(f)).collect()),
        ..TurnPlace::new(Checkpoint {
            top: PathBuf::from(top),
            repo: Some(top.into()),
            ..checkpoint("c")
        })
    };
    let mut turn = started(SessionId::new(), 1, 1);
    turn.places = vec![
        place("/home/me/app", &["a.rs"]),
        place("/home/me/.settings", &["one.md", "two.md"]),
    ];
    turn.authored = [
        "/home/me/app/a.rs",
        "/home/me/.settings/one.md",
        "/home/me/.settings/two.md",
    ]
    .map(PathBuf::from)
    .to_vec();
    assert_eq!(
        turn.followed_place(Path::new("/home/me/app/src"))
            .map(|p| p.top.as_path()),
        Some(Path::new("/home/me/app"))
    );
}
