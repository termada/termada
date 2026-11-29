//! Searching every pane's history from the client: a prompt, the matches
//! as each machine answers, and Enter opens copy mode on the line.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{render, view_at};
use ratatui::layout::Rect;
use termada_proto::{
    CommandError, KeyCode, KeyInput, PaneId, Query, QueryReply, TextMatch, WorkspaceId,
};
use termada_tui::action::Action;
use termada_tui::control::{self, Effect, QueryFor};
use termada_tui::copy::Landing;
use termada_tui::view::{ClientView, Overlay, Prompt, TextTarget};

const AREA: Rect = Rect {
    x: 0,
    y: 0,
    width: 140,
    height: 40,
};

fn press(view: &mut ClientView, code: KeyCode) -> Vec<Effect> {
    control::key(view, AREA, KeyInput::press(code))
}

fn typed(view: &mut ClientView, text: &str) -> Vec<Effect> {
    for c in text.chars() {
        press(view, KeyCode::Char(c));
    }
    press(view, KeyCode::Enter)
}

fn hit(pane: PaneId, row: u32, line: &str) -> TextMatch {
    TextMatch {
        pane,
        row,
        column: 2,
        line: line.into(),
    }
}

fn answer(view: &mut ClientView, query: &str, machine: &str, matches: Vec<TextMatch>) {
    let what = QueryFor::Search {
        query: query.into(),
        machine: machine.into(),
    };
    let reply = Ok(QueryReply::Found {
        matches,
        more: false,
    });
    assert!(control::on_query(view, what, reply).is_empty());
}

/// A pane outside the shown workspace.
fn far_pane(view: &ClientView) -> PaneId {
    let shown = view.workspace.unwrap();
    view.model
        .panes
        .values()
        .find(|p| view.model.tabs[&p.tab].workspace != shown)
        .unwrap()
        .id
}

#[test]
fn the_palette_lists_both_searches() {
    let view = view_at(140);
    let titles: Vec<String> = termada_tui::palette::entries(&view)
        .into_iter()
        .filter(|e| matches!(e.action, Action::SearchWorkspace | Action::SearchAll))
        .map(|e| e.title)
        .collect();
    assert_eq!(titles, ["Search this project's panes", "Search every pane"]);
}

#[test]
fn a_search_asks_with_the_text_typed() {
    let mut view = view_at(140);
    let shown: WorkspaceId = view.workspace.unwrap();
    control::dispatch(&mut view, AREA, Action::SearchWorkspace);
    assert!(matches!(
        &view.prompt,
        Some(Prompt::Text { target: TextTarget::Search(Some(w)), .. }) if *w == shown
    ));
    assert_eq!(
        typed(&mut view, "needle"),
        vec![Effect::SearchText {
            query: "needle".into(),
            workspace: Some(shown),
        }]
    );

    control::dispatch(&mut view, AREA, Action::SearchAll);
    assert_eq!(
        typed(&mut view, "needle"),
        vec![Effect::SearchText {
            query: "needle".into(),
            workspace: None,
        }]
    );
}

#[test]
fn an_empty_search_sends_nothing() {
    let mut view = view_at(140);
    control::dispatch(&mut view, AREA, Action::SearchAll);
    assert!(typed(&mut view, "  ").is_empty());
    assert_eq!(view.message.as_deref(), Some("give text to search for"));
    assert!(view.overlay.is_none());
}

#[test]
fn matches_list_as_machines_answer() {
    let mut view = view_at(140);
    let first = view.focused().unwrap();
    let far = far_pane(&view);
    control::search_asked(
        &mut view,
        "needle",
        vec!["devbox".into(), "studio".into()],
        vec!["laptop".into()],
    );
    assert!(matches!(view.overlay, Some(Overlay::Found(_))));
    let shown = render(&view, 140, 40);
    assert!(shown.contains("searching devbox, studio…"), "{shown}");
    assert!(shown.contains("not reached: laptop"), "{shown}");

    answer(
        &mut view,
        "needle",
        "devbox",
        vec![hit(first, 4, "a needle-one")],
    );
    let shown = render(&view, 140, 40);
    assert!(shown.contains("searching studio…"), "{shown}");
    assert!(shown.contains("devbox › "), "{shown}");
    assert!(shown.contains("a needle-one"), "{shown}");

    // A machine that drops before answering is named, not waited on.
    control::search_lost(&mut view, "studio");
    let shown = render(&view, 140, 40);
    assert!(!shown.contains("searching"), "{shown}");
    assert!(shown.contains("not reached: laptop, studio"), "{shown}");

    // An answer to an older search is dropped.
    answer(&mut view, "other", "studio", vec![hit(far, 1, "  stale")]);
    assert!(!render(&view, 140, 40).contains("stale"));
}

#[test]
fn a_refused_answer_names_the_machine() {
    let mut view = view_at(140);
    control::search_asked(&mut view, "needle", vec!["devbox".into()], Vec::new());
    let what = QueryFor::Search {
        query: "needle".into(),
        machine: "devbox".into(),
    };
    control::on_query(
        &mut view,
        what,
        Err(CommandError::Invalid {
            reason: "give text to search for".into(),
        }),
    );
    let shown = render(&view, 140, 40);
    assert!(shown.contains("not reached: devbox"), "{shown}");
    assert!(shown.contains("no lines match"), "{shown}");
}

#[test]
fn enter_opens_copy_mode_on_the_line() {
    let mut view = view_at(140);
    let first = view.focused().unwrap();
    let far = far_pane(&view);
    control::search_asked(&mut view, "Needle", vec!["devbox".into()], Vec::new());
    answer(
        &mut view,
        "Needle",
        "devbox",
        vec![hit(first, 4, "a Needle"), hit(far, 120, "b Needle")],
    );
    press(&mut view, KeyCode::Down);
    let effects = press(&mut view, KeyCode::Enter);

    assert!(view.overlay.is_none());
    assert_eq!(view.focused(), Some(far), "the far pane is shown");
    let [Effect::Query(query, what)] = effects.as_slice() else {
        panic!("one query: {effects:?}");
    };
    assert_eq!(
        query,
        &Query::PaneText {
            pane: far,
            scrollback: u32::MAX,
        }
    );
    let QueryFor::CopyMode { pane, at, .. } = what else {
        panic!("copy mode: {what:?}");
    };
    assert_eq!(*pane, far);
    assert_eq!(
        at.as_ref(),
        Some(&Landing {
            row: 120,
            column: 2,
            query: "Needle".into(),
        })
    );

    // The read lands copy mode on the line, with the search set for n.
    let text = (0..200)
        .map(|i| {
            if i == 120 {
                "b Needle".into()
            } else {
                format!("line {i}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    control::on_query(&mut view, what.clone(), Ok(QueryReply::Text(text)));
    let copy = view.copy.as_ref().expect("copy mode opens");
    assert_eq!(copy.cursor, (120, 2));
    assert_eq!(
        copy.search.as_ref().map(|s| s.query.as_str()),
        Some("Needle")
    );
    assert!(copy.top <= 120 && 120 < copy.top + copy.height);
}

#[test]
fn copy_mode_finds_the_line_if_history_moved() {
    // Output since the search pushed the line down two rows.
    let landing = Landing {
        row: 3,
        column: 6,
        query: "needle".into(),
    };
    let text = "a\nb\nc\nd\ne\nfound NEEDLE here\ng";
    let mut copy = termada_tui::copy::CopyState::new(PaneId::new(), text, 3);
    copy.land(&landing);
    assert_eq!(copy.cursor, (5, 6));
}

#[test]
fn two_machines_with_one_name_both_answer() {
    let mut view = view_at(140);
    let far = far_pane(&view);
    control::search_asked(
        &mut view,
        "needle",
        vec!["host".into(), "host".into()],
        Vec::new(),
    );
    answer(&mut view, "needle", "host", Vec::new());
    answer(
        &mut view,
        "needle",
        "host",
        vec![hit(far, 1, "  needle-far")],
    );
    let shown = render(&view, 140, 40);
    assert!(shown.contains("needle-far"), "{shown}");
    assert!(!shown.contains("searching"), "{shown}");
}
