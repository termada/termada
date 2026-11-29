//! Keys in the briefing: the arrows move between items, Enter opens one,
//! Esc closes. Closing either way marks the briefing seen, so the next
//! one starts where this one was built.

use termada_proto::{BriefItem, BriefWhat, Briefing, KeyCode, KeyInput, KeyKind};

use super::{Effect, panel};
use crate::view::{ClientView, Overlay};

/// How often an open briefing is asked for again.
const REFRESH_MS: i64 = 5_000;

/// Opens `briefing` with its first item highlighted, or, when one is open,
/// puts this one in its place with the same session still highlighted.
pub fn show(view: &mut ClientView, briefing: Briefing) {
    let cursor = match &view.overlay {
        Some(Overlay::Briefing {
            briefing: old,
            cursor,
            ..
        }) => old
            .items
            .get(*cursor)
            .and_then(|item| {
                briefing
                    .items
                    .iter()
                    .position(|i| i.session == item.session)
            })
            .unwrap_or_else(|| (*cursor).min(briefing.items.len().saturating_sub(1))),
        _ => 0,
    };
    view.overlay = Some(Overlay::Briefing {
        briefing: Box::new(briefing),
        cursor,
        asked_ms: view.now_ms,
    });
}

/// Asks for the briefing again every `REFRESH_MS` while it is open.
pub fn tick(view: &mut ClientView) -> Vec<Effect> {
    let now = view.now_ms;
    match &mut view.overlay {
        Some(Overlay::Briefing { asked_ms, .. }) if now - *asked_ms >= REFRESH_MS => {
            *asked_ms = now;
            vec![Effect::Briefing]
        }
        _ => Vec::new(),
    }
}

/// A key while the briefing is open, with the item at `cursor`
/// highlighted.
pub(super) fn key(
    view: &mut ClientView,
    briefing: &Briefing,
    cursor: usize,
    asked_ms: i64,
    key: &KeyInput,
) -> Vec<Effect> {
    let stay = |view: &mut ClientView, cursor| {
        view.overlay = Some(Overlay::Briefing {
            briefing: Box::new(briefing.clone()),
            cursor,
            asked_ms,
        });
    };
    let seen = vec![Effect::BriefingSeen];
    if key.kind == KeyKind::Release {
        stay(view, cursor);
        return Vec::new();
    }
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => stay(view, cursor.saturating_sub(1)),
        KeyCode::Down | KeyCode::Char('j') => {
            stay(
                view,
                (cursor + 1).min(briefing.items.len().saturating_sub(1)),
            );
        }
        KeyCode::Esc => {
            view.overlay = None;
            return seen;
        }
        KeyCode::Enter => {
            view.overlay = None;
            let mut effects = seen;
            if let Some(item) = briefing.items.get(cursor) {
                effects.extend(open(view, item));
            }
            return effects;
        }
        _ => stay(view, cursor),
    }
    Vec::new()
}

/// Shows the item's pane, with its turn in the review panel; a closed
/// session's turn says how to see it from the command line.
fn open(view: &mut ClientView, item: &BriefItem) -> Vec<Effect> {
    let turn = match &item.what {
        BriefWhat::Turn(t) => Some(t.turn),
        _ => None,
    };
    let pane = item.pane.filter(|p| view.model.panes.contains_key(p));
    match (pane, turn) {
        (Some(pane), turn) => {
            view.reveal(pane);
            turn.map_or_else(Vec::new, |turn| {
                panel::open(view, pane, termada_proto::DiffScope::Turn(turn))
            })
        }
        (None, Some(turn)) => {
            view.message = Some(format!("this session is closed: termada turn diff {turn}"));
            Vec::new()
        }
        (None, None) => {
            view.message = Some("this session is closed".into());
            Vec::new()
        }
    }
}
