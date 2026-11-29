//! Undo for archive, unpin, and snooze: five seconds to take each back.
//! An archive waits in the client until then; unpin and snooze happen at
//! once and Undo sends the opposite.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{render, view_at};
use ratatui::layout::Rect;
use termada_proto::{
    Command, KeyCode, KeyInput, Mods, MouseButton, MouseInput, MouseKind, SessionId,
};
use termada_tui::action::{Action, Snooze};
use termada_tui::control::{self, After, Effect};
use termada_tui::view::{ClientView, Undoable};

const AREA: Rect = Rect {
    x: 0,
    y: 0,
    width: 160,
    height: 40,
};

fn focused_session(view: &ClientView) -> SessionId {
    view.focused_session().unwrap().id
}

/// Archives the focused session and says yes to the question.
fn archive_confirmed(view: &mut ClientView) -> Vec<Effect> {
    view.model.archive_key_saved = true;
    control::dispatch(view, AREA, Action::ArchiveSession);
    control::key(view, AREA, KeyInput::press(KeyCode::Char('y')))
}

fn sent(command: Command) -> Effect {
    Effect::Command(command, After::Nothing)
}

#[test]
fn archive_waits_five_seconds_and_undo_keeps_it() {
    let mut view = view_at(160);
    let session = focused_session(&view);
    let label = view.pane_label(view.focused().unwrap());
    assert_eq!(archive_confirmed(&mut view), vec![]);
    let held = view.undo.as_ref().expect("the archive is held");
    assert_eq!(held.what, Undoable::Archive(session));
    assert_eq!(held.until_ms, view.now_ms + control::UNDO_MS);

    assert_eq!(control::dispatch(&mut view, AREA, Action::Undo), vec![]);
    assert!(view.undo.is_none());
    assert_eq!(view.note, Some(format!("kept “{label}”")));
    view.now_ms += control::UNDO_MS;
    assert_eq!(control::undo_tick(&mut view), vec![]);
}

#[test]
fn a_held_archive_is_sent_when_time_is_up() {
    let mut view = view_at(160);
    let session = focused_session(&view);
    archive_confirmed(&mut view);
    view.now_ms += control::UNDO_MS - 1;
    assert_eq!(control::undo_tick(&mut view), vec![]);
    view.now_ms += 1;
    assert_eq!(
        control::undo_tick(&mut view),
        vec![sent(Command::SessionArchive { session })]
    );
    assert!(view.undo.is_none());
}

#[test]
fn undo_pins_again() {
    let mut view = view_at(160);
    let session = focused_session(&view);
    view.model.sessions.get_mut(&session).unwrap().pinned = true;
    assert_eq!(
        control::dispatch(&mut view, AREA, Action::PinSession),
        vec![sent(Command::SessionPin {
            session,
            pinned: false
        })]
    );
    assert_eq!(
        control::dispatch(&mut view, AREA, Action::Undo),
        vec![sent(Command::SessionPin {
            session,
            pinned: true
        })]
    );
    assert!(view.undo.is_none());
}

#[test]
fn pinning_is_not_undoable() {
    let mut view = view_at(160);
    control::dispatch(&mut view, AREA, Action::PinSession);
    assert!(view.undo.is_none());
    assert_eq!(control::dispatch(&mut view, AREA, Action::Undo), vec![]);
    assert_eq!(view.message.as_deref(), Some("nothing to undo"));
}

#[test]
fn undo_restores_the_snooze() {
    let mut view = view_at(160);
    let session = focused_session(&view);
    let before = Some(view.now_ms + 600_000);
    view.model
        .sessions
        .get_mut(&session)
        .unwrap()
        .snoozed_until_ms = before;
    control::dispatch(&mut view, AREA, Action::SnoozeSession(Snooze::UntilNeeded));
    assert_eq!(
        control::dispatch(&mut view, AREA, Action::Undo),
        vec![sent(Command::SessionSnooze {
            session,
            until_ms: before
        })]
    );
}

#[test]
fn a_second_action_sends_the_held_archive() {
    let mut view = view_at(160);
    let session = focused_session(&view);
    archive_confirmed(&mut view);
    view.model.sessions.get_mut(&session).unwrap().pinned = true;
    assert_eq!(
        control::dispatch(&mut view, AREA, Action::PinSession),
        vec![
            sent(Command::SessionArchive { session }),
            sent(Command::SessionPin {
                session,
                pinned: false
            }),
        ]
    );
    assert_eq!(
        view.undo.as_ref().map(|u| &u.what),
        Some(&Undoable::Unpin(session))
    );
}

#[test]
fn detach_sends_the_held_archive() {
    let mut view = view_at(160);
    let session = focused_session(&view);
    archive_confirmed(&mut view);
    assert_eq!(
        control::dispatch(&mut view, AREA, Action::Detach),
        vec![sent(Command::SessionArchive { session }), Effect::Quit]
    );
}

#[test]
fn the_status_line_shows_undo() {
    let mut view = view_at(160);
    let label = view.pane_label(view.focused().unwrap());
    archive_confirmed(&mut view);
    let prefix = view.keymap.prefix_cap();
    let shown = render(&view, 160, 40);
    let want = format!("archiving “{label}” · {prefix} u undo · 5 s");
    assert!(shown.contains(&want), "{want:?} missing:\n{shown}");
    view.now_ms += 1_200;
    assert!(render(&view, 160, 40).contains("undo · 4 s"));
}

#[test]
fn a_click_on_the_undo_notice_undoes() {
    let mut view = view_at(160);
    archive_confirmed(&mut view);
    // The notice is on the bar over the panes' last row, right of the
    // sidebar.
    let click = MouseInput {
        kind: MouseKind::Down(MouseButton::Left),
        col: 40,
        row: AREA.height - 1,
        mods: Mods::NONE,
    };
    assert_eq!(control::mouse(&mut view, AREA, click), vec![]);
    assert!(view.undo.is_none());
    assert!(view.note.as_deref().is_some_and(|m| m.starts_with("kept")));
}

#[test]
fn undo_has_a_key_and_a_palette_entry() {
    let view = view_at(160);
    assert_eq!(
        view.keymap.keys_for(Action::Undo),
        vec!["prefix u".to_owned(), "cmd+z".to_owned()]
    );
    assert!(
        termada_tui::palette::entries(&view)
            .iter()
            .any(|e| e.action == Action::Undo && e.title == "Undo")
    );
}

#[test]
fn a_kept_archive_is_said_in_plain_text() {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    let mut view = view_at(160);
    archive_confirmed(&mut view);
    control::dispatch(&mut view, AREA, Action::Undo);
    let mut term = Terminal::new(TestBackend::new(160, 40)).unwrap();
    term.draw(|f| {
        termada_tui::draw::frame(f, &view);
    })
    .unwrap();
    let buf = term.backend().buffer();
    let row: Vec<_> = (0..160).map(|x| &buf[(x, 39)]).collect();
    let line: String = row.iter().map(|c| c.symbol()).collect();
    let at = line.find("kept").expect("the bottom line says kept");
    let start = line[..at].chars().count();
    assert_ne!(row[start].fg, view.palette.red, "{line}");
}
