//! The briefing overlay: asked for from the palette, drawn in
//! sections, and each line opens its pane or turn. Closing it marks it
//! seen, so the next one starts there.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{render, view_at};
use ratatui::layout::Rect;
use termada_proto::{
    BriefItem, BriefSection, BriefWhat, Briefing, DiffScope, KeyCode, KeyInput, PaneId,
    PendingKind, ProjectChanges, Query, SessionId, TurnBrief, TurnId,
};
use termada_tui::action::Action;
use termada_tui::control::{self, Effect};
use termada_tui::view::{ClientView, Overlay};

const AREA: Rect = Rect {
    x: 0,
    y: 0,
    width: 140,
    height: 40,
};
const HOUR: i64 = 3_600_000;

fn turn(turn: TurnId) -> BriefWhat {
    BriefWhat::Turn(TurnBrief {
        turn,
        number: 14,
        turns: 1,
        changes_unavailable: false,
        files: 6,
        added: 120,
        removed: 34,
        checks: Vec::new(),
        failed: false,
        summary: None,
    })
}

/// A briefing with a waiting session in `waiting`, a finished turn in
/// `finished` (`None`: a closed session), and one project.
fn sample(view: &ClientView, waiting: PaneId, finished: Option<PaneId>, t: TurnId) -> Briefing {
    let session = |p: PaneId| view.model.panes[&p].session;
    let now = view.now_ms;
    Briefing {
        since_ms: now - 2 * HOUR,
        now_ms: now,
        items: vec![
            BriefItem {
                section: BriefSection::NeedsYou,
                session: session(waiting),
                pane: Some(waiting),
                place: "api › Runtime spec".into(),
                what: BriefWhat::Waiting {
                    kind: PendingKind::Permission,
                    text: Some("cargo bench".into()),
                },
                at_ms: now - 60_000,
            },
            BriefItem {
                section: BriefSection::Finished,
                session: finished.map_or_else(SessionId::new, session),
                pane: finished,
                place: "web › Analytics".into(),
                what: turn(t),
                at_ms: now - 8 * 60_000,
            },
        ],
        projects: vec![ProjectChanges {
            project: "web".into(),
            files: 6,
            added: 120,
            removed: 34,
            turns: 1,
        }],
        unreached: Vec::new(),
    }
}

fn two_panes(view: &ClientView) -> (PaneId, PaneId) {
    let mut panes = view.model.panes.keys().copied();
    (panes.next().unwrap(), panes.next().unwrap())
}

/// The overlay open on `b`, as the machines' answers open it.
fn opened(view: &mut ClientView, b: Briefing) {
    control::show_briefing(view, b);
}

#[test]
fn the_palette_asks_for_the_briefing() {
    let mut view = view_at(140);
    let found = termada_tui::palette::entries(&view)
        .into_iter()
        .any(|e| e.action == Action::Briefing && e.title == "While you were away");
    assert!(found);
    assert_eq!(
        control::dispatch(&mut view, AREA, Action::Briefing),
        vec![Effect::Briefing]
    );
}

#[test]
fn the_briefing_overlay_lists_sections() {
    let mut view = view_at(140);
    let (a, b) = two_panes(&view);
    let briefing = sample(&view, a, Some(b), TurnId::new());
    opened(&mut view, briefing);
    assert!(matches!(
        view.overlay,
        Some(Overlay::Briefing { cursor: 0, .. })
    ));
    let shown = render(&view, 140, 40);
    for text in [
        "While you were away · since",
        "NEEDS YOU (1)",
        "api › Runtime spec  permission: cargo bench",
        "FINISHED (1)",
        "Turn 14 · 6 files +120 −34 · no checks",
        "CHANGES BY PROJECT",
        "Enter open · Esc dismiss",
    ] {
        assert!(shown.contains(text), "{text:?} missing:\n{shown}");
    }
    let row = |text: &str| shown.lines().position(|l| l.contains(text)).unwrap();
    assert_eq!(
        row("NEEDS YOU (1)"),
        row("While you were away") + 2,
        "one row between the title and the first section:\n{shown}"
    );
}

#[test]
fn enter_on_a_turn_opens_its_diff() {
    let mut view = view_at(140);
    let (a, b) = two_panes(&view);
    let t = TurnId::new();
    let briefing = sample(&view, a, Some(b), t);
    opened(&mut view, briefing);
    control::key(
        &mut view,
        AREA,
        termada_proto::KeyInput::press(termada_proto::KeyCode::Down),
    );
    let effects = control::key(
        &mut view,
        AREA,
        termada_proto::KeyInput::press(termada_proto::KeyCode::Enter),
    );

    assert!(view.overlay.is_none());
    assert_eq!(view.focused(), Some(b));
    let panel = view.panel().expect("the review panel opens");
    assert_eq!((panel.pane, panel.scope), (b, DiffScope::Turn(t)));
    assert!(effects.contains(&Effect::BriefingSeen));
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::Query(Query::Diff { .. }, _)))
    );
}

#[test]
fn esc_marks_the_briefing_seen() {
    let mut view = view_at(140);
    let (a, b) = two_panes(&view);
    let briefing = sample(&view, a, Some(b), TurnId::new());
    opened(&mut view, briefing);
    let effects = control::key(
        &mut view,
        AREA,
        termada_proto::KeyInput::press(termada_proto::KeyCode::Esc),
    );
    assert!(view.overlay.is_none());
    assert_eq!(effects, vec![Effect::BriefingSeen]);
}

#[test]
fn a_closed_sessions_turn_says_how_to_see_it() {
    let mut view = view_at(140);
    let (a, _) = two_panes(&view);
    let t = TurnId::new();
    let briefing = sample(&view, a, None, t);
    opened(&mut view, briefing);
    control::key(
        &mut view,
        AREA,
        termada_proto::KeyInput::press(termada_proto::KeyCode::Down),
    );
    control::key(
        &mut view,
        AREA,
        termada_proto::KeyInput::press(termada_proto::KeyCode::Enter),
    );
    assert!(view.panel().is_none());
    assert_eq!(
        view.message.as_deref(),
        Some(format!("this session is closed: termada turn diff {t}").as_str())
    );
}

#[test]
fn an_open_briefing_refreshes_in_place() {
    let mut view = view_at(140);
    let (a, b) = two_panes(&view);
    let first = sample(&view, a, Some(b), TurnId::new());
    let finished = first.items[1].session;
    opened(&mut view, first.clone());
    control::key(&mut view, AREA, KeyInput::press(KeyCode::Down));
    assert!(control::briefing_tick(&mut view).is_empty());

    view.now_ms += 5_000;
    assert_eq!(control::briefing_tick(&mut view), vec![Effect::Briefing]);
    // Asked once until the answer comes.
    assert!(control::briefing_tick(&mut view).is_empty());

    // The answer lists the finished turn first: it stays highlighted.
    let mut again = first;
    again.items.reverse();
    control::show_briefing(&mut view, again);
    match &view.overlay {
        Some(Overlay::Briefing {
            briefing, cursor, ..
        }) => assert_eq!(briefing.items[*cursor].session, finished),
        other => panic!("briefing closed: {other:?}"),
    }
}
