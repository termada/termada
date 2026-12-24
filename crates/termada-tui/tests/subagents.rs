//! Subagents under their session in the navigator.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{render, view_at};
use ratatui::layout::Rect;
use termada_proto::{KeyCode, KeyInput, PaneId, Subagent};
use termada_tui::action::Action;
use termada_tui::control;
use termada_tui::navigator::{self, NavRow};
use termada_tui::view::ClientView;

const AREA: Rect = Rect {
    x: 0,
    y: 0,
    width: 140,
    height: 40,
};

/// Gives the session in `pane` two subagents, the second in a worktree.
fn with_subagents(view: &mut ClientView, pane: PaneId) {
    let session = view.model.panes[&pane].session;
    let s = view.model.sessions.get_mut(&session).unwrap();
    s.subagents = vec![
        Subagent {
            id: "a1".into(),
            kind: Some("Explore".into()),
            worktree: None,
            started_ms: view.now_ms - 60_000,
        },
        Subagent {
            id: "a2".into(),
            kind: Some("Plan".into()),
            worktree: Some("/srv/api/.claude/worktrees/feature-x".into()),
            started_ms: view.now_ms - 120_000,
        },
    ];
}

fn session_at(rows: &[NavRow], pane: PaneId) -> usize {
    rows.iter()
        .position(|r| matches!(r, NavRow::Session { pane: p, .. } if *p == pane))
        .unwrap()
}

#[test]
fn subagents_list_right_under_their_session() {
    let mut view = view_at(140);
    let pane = view.focused().unwrap();
    with_subagents(&mut view, pane);
    let rows = navigator::rows(&view, view.now_ms);
    let at = session_at(&rows, pane);
    let titles: Vec<&str> = rows[at + 1..at + 3]
        .iter()
        .map(|r| match r {
            NavRow::Subagent { pane: p, title, .. } => {
                assert_eq!(*p, pane);
                title.as_str()
            }
            other => panic!("a subagent row expected, got {other:?}"),
        })
        .collect();
    assert_eq!(titles, ["↳ Explore", "↳ Plan · worktree feature-x"]);

    let shown = render(&view, 140, 40);
    assert!(shown.contains("↳ Explore"), "{shown}");
    // The sidebar is narrow: the long title is cut at its end.
    assert!(shown.contains("↳ Plan · worktree feat…"), "{shown}");
}

#[test]
fn opening_a_subagent_row_shows_its_parent() {
    let mut view = view_at(140);
    let pane = view.focused().unwrap();
    with_subagents(&mut view, pane);
    // Focus another pane, then open the subagent's row.
    let other = view
        .model
        .panes
        .keys()
        .copied()
        .find(|p| *p != pane)
        .unwrap();
    view.reveal(other);
    control::dispatch(&mut view, AREA, Action::OpenNavigator);
    let rows = navigator::rows(&view, view.now_ms);
    view.nav.cursor = session_at(&rows, pane) + 1;
    control::key(&mut view, AREA, KeyInput::press(KeyCode::Enter));
    assert_eq!(view.focused(), Some(pane));
}

#[test]
fn a_folded_workspace_hides_subagents() {
    let mut view = view_at(140);
    let pane = view.focused().unwrap();
    with_subagents(&mut view, pane);
    let workspace = view.workspace.unwrap();
    // Nothing in it may need the user, or it would not fold.
    for s in view.model.sessions.values_mut() {
        s.pending = None;
        s.activity = termada_proto::AgentState::Idle;
    }
    view.nav.collapsed.insert(workspace);
    let rows = navigator::rows(&view, view.now_ms);
    assert!(!rows.iter().any(|r| matches!(r, NavRow::Subagent { .. })));
}
