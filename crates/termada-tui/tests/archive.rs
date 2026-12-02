//! Archiving from the sidebar: the confirm step, the recovery key, the
//! Archived group, and search over it, with no daemon.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::PathBuf;

use common::{NOW_MS, render, view_at};
use ratatui::layout::Rect;
use termada_proto::{
    ArchiveEntry, ArchivedSession, Command, KeyCode, KeyInput, PaneId, Session, SessionId,
};
use termada_tui::action::Action;
use termada_tui::control::{self, After, Effect};
use termada_tui::menu::{self, MenuTarget};
use termada_tui::navigator::{self, NavRow};
use termada_tui::view::{ClientView, Overlay, Prompt};

const AREA: Rect = Rect {
    x: 0,
    y: 0,
    width: 140,
    height: 40,
};

const DAY_MS: i64 = 86_400_000;

fn press(view: &mut ClientView, code: KeyCode) -> Vec<Effect> {
    control::key(view, AREA, KeyInput::press(code))
}

/// The action of the menu item labelled `label`.
fn item(view: &ClientView, target: MenuTarget, label: &str) -> Action {
    menu::items(view, target)
        .into_iter()
        .find(|i| i.label == label)
        .and_then(|i| i.action)
        .unwrap_or_else(|| panic!("no {label} item"))
}

/// An archived session titled `title`, archived `days` ago.
fn archived(title: &str, project: &str, days: i64) -> ArchivedSession {
    let id = SessionId::new();
    let mut session = Session::new(id, PaneId::new(), 0);
    session.agent = Some("claude".into());
    session.title = Some(title.into());
    ArchivedSession {
        session,
        project: PathBuf::from(project),
        title: Some(title.into()),
        first_ms: None,
        last_ms: None,
        summary: None,
        turns: 2,
        base: None,
        entry: ArchiveEntry {
            bundle: PathBuf::from(format!("/archive/{id}.termada")),
            size: 1,
            sha256: String::new(),
            created_ms: NOW_MS - days * DAY_MS,
        },
        uploads: Default::default(),
        bundle_removed_ms: None,
        files: Vec::new(),
        freed_ms: None,
        worktree: None,
    }
}

fn with_archive(view: &mut ClientView) -> Vec<SessionId> {
    [
        archived("Fix the parser", "/srv/parser", 2),
        archived("Upgrade the store", "/srv/store", 9),
    ]
    .into_iter()
    .map(|a| {
        let id = a.session.id;
        view.model.archived.insert(id, a);
        id
    })
    .collect()
}

#[test]
fn archive_from_the_menu_confirms_first() {
    let mut view = view_at(140);
    view.model.archive_key_saved = true;
    let pane = view.focused().unwrap();
    let session = view.focused_session().unwrap().id;

    let action = item(&view, MenuTarget::Pane(pane), "Archive");
    assert_eq!(control::dispatch(&mut view, AREA, action), vec![]);
    let Some(Prompt::Confirm { question, .. }) = &view.prompt else {
        panic!("a question expected, got {:?}", view.prompt);
    };
    assert!(question.contains("archive closes this pane"), "{question}");

    // The archive goes once Undo's five seconds are up.
    assert_eq!(press(&mut view, KeyCode::Char('y')), vec![]);
    view.now_ms += control::UNDO_MS;
    assert_eq!(
        control::undo_tick(&mut view),
        vec![Effect::Command(
            Command::SessionArchive { session },
            After::Nothing
        )]
    );
    assert!(Action::palette_actions().contains(&Action::ArchiveSession));
}

#[test]
fn unsaved_key_shows_the_recovery_key() {
    let mut view = view_at(140);
    let session = view.focused_session().unwrap().id;

    let effects = control::dispatch(&mut view, AREA, Action::ArchiveSession);
    assert_eq!(
        effects,
        vec![Effect::Command(
            Command::ArchiveKeyCreate,
            After::RecoveryKey(Some(session))
        )]
    );
    assert_eq!(view.prompt, None);

    let key = "AGE-SECR ET-KEY-1 QQQQQQQQ QQQQQQQQ";
    control::recovery_key(&mut view, key.into(), Some(session));
    assert!(matches!(view.overlay, Some(Overlay::RecoveryKey { .. })));
    let shown = render(&view, 140, 40);
    assert!(shown.contains(key), "{shown}");
    assert!(shown.contains("y saved it"), "{shown}");

    assert_eq!(
        press(&mut view, KeyCode::Char('y')),
        vec![Effect::Command(Command::ArchiveKeySaved, After::Nothing)]
    );
    assert_eq!(view.overlay, None);
    // The archive asked for goes on to its question.
    assert!(matches!(view.prompt, Some(Prompt::Confirm { .. })));
}

#[test]
fn archived_group_lists_and_unarchives() {
    let mut view = view_at(140);
    let ids = with_archive(&mut view);
    let rows = navigator::rows(&view, NOW_MS);
    let heading = rows
        .iter()
        .position(|r| {
            matches!(
                r,
                NavRow::ArchivedHeading {
                    count: 2,
                    collapsed: true
                }
            )
        })
        .unwrap();
    assert_eq!(heading, rows.len() - 1, "the group is last and folded");

    control::dispatch(&mut view, AREA, Action::OpenNavigator);
    view.nav.cursor = heading;
    press(&mut view, KeyCode::Char(' '));
    let rows = navigator::rows(&view, NOW_MS);
    assert!(rows.iter().any(
        |r| matches!(r, NavRow::Archived { session, title, .. } if *session == ids[0] && title == "Fix the parser")
    ));
    view.overlay = None;
    let shown = render(&view, 140, 40);
    assert!(shown.contains("Fix the parser"), "{shown}");

    let action = item(&view, MenuTarget::Archived(ids[0]), "Unarchive");
    assert_eq!(
        control::dispatch(&mut view, AREA, action),
        vec![Effect::Command(
            Command::SessionUnarchive { session: ids[0] },
            After::Reveal
        )]
    );
}

#[test]
fn search_finds_archived_sessions() {
    let mut view = view_at(140);
    let ids = with_archive(&mut view);
    view.nav.search = Some("parser".into());

    let rows = navigator::rows(&view, NOW_MS);
    let found: Vec<SessionId> = rows
        .iter()
        .filter_map(|r| match r {
            NavRow::Archived { session, .. } => Some(*session),
            _ => None,
        })
        .collect();
    assert_eq!(found, vec![ids[0]]);

    view.nav.search = Some("nothing like it".into());
    assert!(navigator::rows(&view, NOW_MS).is_empty());
}

#[test]
fn delete_waits_five_seconds_and_undo_keeps_it() {
    let mut view = view_at(140);
    let ids = with_archive(&mut view);
    let action = item(&view, MenuTarget::Archived(ids[0]), "Delete record");
    assert_eq!(control::dispatch(&mut view, AREA, action), vec![]);
    let Some(Prompt::Confirm { question, .. }) = &view.prompt else {
        panic!("a question expected, got {:?}", view.prompt);
    };
    assert_eq!(
        question,
        "delete the record of “Fix the parser”? its bundle files stay"
    );
    assert_eq!(press(&mut view, KeyCode::Char('y')), vec![]);
    assert!(render(&view, 140, 40).contains("deleting “Fix the parser” · ctrl b u undo · 5 s"));
    assert_eq!(control::dispatch(&mut view, AREA, Action::Undo), vec![]);
    assert_eq!(view.note.as_deref(), Some("kept “Fix the parser”"));

    // Again, and the time runs out.
    control::dispatch(&mut view, AREA, action);
    press(&mut view, KeyCode::Char('y'));
    view.now_ms += control::UNDO_MS;
    assert_eq!(
        control::undo_tick(&mut view),
        vec![Effect::Command(
            Command::SessionDelete { session: ids[0] },
            After::Nothing
        )]
    );
}

#[test]
fn the_palette_unarchives_and_deletes_by_title() {
    let mut view = view_at(140);
    let ids = with_archive(&mut view);
    let entries = termada_tui::palette::entries(&view);
    let action = |title: &str| {
        entries
            .iter()
            .find(|e| e.title == title)
            .map(|e| e.action)
            .unwrap_or_else(|| panic!("{title:?} is not in the palette"))
    };
    assert_eq!(
        action("Unarchive: Fix the parser"),
        Action::UnarchiveSession(ids[0])
    );
    assert_eq!(
        action("Delete record: Upgrade the store"),
        Action::DeleteArchived(ids[1])
    );
}
