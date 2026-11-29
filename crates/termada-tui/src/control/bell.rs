//! The bell's list: moving through it, opening an item, and marking
//! finished turns read.

use ratatui::layout::{Position, Rect};
use termada_proto::{Command, KeyCode, KeyInput, KeyKind, MouseButton, MouseKind};

use super::{After, Effect};
use crate::bell::{self, BellKind};
use crate::draw::bars::PopupHit;
use crate::draw::bell as bell_draw;
use crate::view::{ClientView, OfferKind, Overlay};

/// Opens the list, or closes it when open.
pub(super) fn toggle(view: &mut ClientView) {
    view.overlay = match view.overlay {
        Some(Overlay::Bell { .. }) => None,
        _ => Some(Overlay::Bell { cursor: 0 }),
    };
}

/// One hour in milliseconds, for quick snooze from the bell.
const SNOOZE_HOUR_MS: i64 = 3_600_000;

/// Up and down move, Enter opens the item (or starts an update/connect/retry),
/// `e` settles a finished/failed session, `s` snoozes a session for an hour,
/// `x` dismisses an offer or acknowledges a finished/failed item, `r` marks
/// unread finished and failed items read, anything else closes.
pub(super) fn key(view: &mut ClientView, cursor: usize, key: &KeyInput) -> Vec<Effect> {
    if key.kind == KeyKind::Release {
        return Vec::new();
    }
    let last = bell::items(view).len().saturating_sub(1);
    let stay = |view: &mut ClientView, cursor: usize| {
        view.overlay = Some(Overlay::Bell { cursor });
    };
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => stay(view, cursor.saturating_sub(1)),
        KeyCode::Down | KeyCode::Char('j') => stay(view, (cursor + 1).min(last)),
        KeyCode::Enter => return open(view, cursor),
        KeyCode::Char('x') => return dismiss(view, cursor),
        KeyCode::Char('e') => return settle(view, cursor),
        KeyCode::Char('s') => return snooze(view, cursor),
        KeyCode::Char('r') => {
            stay(view, 0);
            return mark_all_read(view);
        }
        _ => view.overlay = None,
    }
    Vec::new()
}

/// The machine whose agents item `i` offers to connect or update, and
/// which, when it is an offer.
fn offered(view: &ClientView, i: usize) -> Option<(String, OfferKind)> {
    let item = bell::items(view).into_iter().nth(i)?;
    bell::offer(view, &item).map(|o| (o.machine.clone(), o.what))
}

/// Says not now to the offer at item `i`; the list stays open.
fn not_now(view: &mut ClientView, i: usize) -> Vec<Effect> {
    let Some((machine, what)) = offered(view, i) else {
        return Vec::new();
    };
    view.overlay = Some(Overlay::Bell {
        cursor: i.saturating_sub(1),
    });
    vec![Effect::NotNow(machine, what)]
}

/// Dismisses item `i`: says not now to an offer, acknowledges a failed turn,
/// or marks and settles a finished turn; the list stays open.
fn dismiss(view: &mut ClientView, i: usize) -> Vec<Effect> {
    if offered(view, i).is_some() {
        return not_now(view, i);
    }
    let Some(item) = bell::items(view).into_iter().nth(i) else {
        return Vec::new();
    };
    view.overlay = Some(Overlay::Bell {
        cursor: i.saturating_sub(1),
    });
    match (item.kind, item.session) {
        (BellKind::Failed, Some(session)) => {
            if let Some(s) = view.model.sessions.get(&session) {
                view.seen_failed.insert(session, s.last_change_ms);
            }
            Vec::new()
        }
        (BellKind::Finished, Some(session)) => vec![
            Effect::Command(Command::SessionSeen { session }, After::Nothing),
            Effect::Command(
                Command::SessionSettle {
                    session,
                    settled: true,
                },
                After::Nothing,
            ),
        ],
        _ => Vec::new(),
    }
}

/// Settles the session at item `i` (for finished or failed items) without
/// closing the bell.
fn settle(view: &mut ClientView, i: usize) -> Vec<Effect> {
    let Some(item) = bell::items(view).into_iter().nth(i) else {
        return Vec::new();
    };
    let Some(session) = item.session else {
        return Vec::new();
    };
    if !matches!(item.kind, BellKind::Finished | BellKind::Failed) {
        return Vec::new();
    }
    if item.kind == BellKind::Failed
        && let Some(s) = view.model.sessions.get(&session)
    {
        view.seen_failed.insert(session, s.last_change_ms);
    }
    view.overlay = Some(Overlay::Bell {
        cursor: i.saturating_sub(1),
    });
    vec![
        Effect::Command(Command::SessionSeen { session }, After::Nothing),
        Effect::Command(
            Command::SessionSettle {
                session,
                settled: true,
            },
            After::Nothing,
        ),
    ]
}

/// Snoozes the session at item `i` for one hour without closing the bell.
fn snooze(view: &mut ClientView, i: usize) -> Vec<Effect> {
    let Some(item) = bell::items(view).into_iter().nth(i) else {
        return Vec::new();
    };
    let Some(session) = item.session else {
        return Vec::new();
    };
    view.overlay = Some(Overlay::Bell {
        cursor: i.saturating_sub(1),
    });
    vec![Effect::Command(
        Command::SessionSnooze {
            session,
            until_ms: Some(view.now_ms.saturating_add(SNOOZE_HOUR_MS)),
        },
        After::Nothing,
    )]
}

/// Opens item `i`: an agent's pane shows with the keys, which marks a
/// finished or failed turn seen; a Termada update starts it; an offer connects
/// or updates its agents; trouble with a pane starts triage beside it; a lost
/// machine retries its connection.
fn open(view: &mut ClientView, i: usize) -> Vec<Effect> {
    view.overlay = None;
    if let Some((machine, what)) = offered(view, i) {
        return vec![Effect::Connect(machine, what)];
    }
    let Some(item) = bell::items(view).into_iter().nth(i) else {
        return Vec::new();
    };
    if item.kind == BellKind::SystemUpdate {
        return vec![Effect::Update];
    }
    if let (BellKind::Trouble, Some(pane)) = (item.kind, item.pane) {
        view.tell("Starting triage beside it…".to_owned());
        return vec![Effect::Triage(pane)];
    }
    if item.kind == BellKind::MachineLost
        && let Some(name) = item.machine.as_deref()
        && let Some(index) = view.machines.iter().position(|m| m.name == name)
    {
        return vec![Effect::TryMachine(index)];
    }
    match item.pane {
        Some(pane) => view.reveal(pane),
        None => {
            view.tell(format!(
                "{}: {}",
                item.title,
                item.detail.unwrap_or_default()
            ));
        }
    }
    Vec::new()
}

/// Marks every unread finished turn read on its own machine and acknowledges
/// unread failed turns in this window.
fn mark_all_read(view: &mut ClientView) -> Vec<Effect> {
    let items = bell::items(view);
    for item in &items {
        if item.unread
            && item.kind == BellKind::Failed
            && let Some(session) = item.session
            && let Some(s) = view.model.sessions.get(&session)
        {
            view.seen_failed.insert(session, s.last_change_ms);
        }
    }
    items
        .into_iter()
        .filter(|i| i.unread && i.kind == BellKind::Finished)
        .filter_map(|i| i.session)
        .map(|session| Effect::Command(Command::SessionSeen { session }, After::Nothing))
        .collect()
}

/// A mouse event while the list is open: `mark all read`, the phone's
/// close button, an offer's `Not now`, an item, or a click off the list.
pub(super) fn mouse(
    view: &mut ClientView,
    area: Rect,
    cursor: usize,
    at: Position,
    kind: MouseKind,
) -> Vec<Effect> {
    let l = bell_draw::layout(view, area, cursor);
    match kind {
        MouseKind::ScrollUp => key(view, cursor, &KeyInput::press(KeyCode::Up)),
        MouseKind::ScrollDown => key(view, cursor, &KeyInput::press(KeyCode::Down)),
        MouseKind::Down(MouseButton::Left) => {
            if l.mark_all.contains(at) {
                return mark_all_read(view);
            }
            if l.close.is_some_and(|c| c.contains(at)) {
                view.overlay = None;
                return Vec::new();
            }
            if let Some(&(i, _)) = l.not_now.iter().find(|(_, r)| r.contains(at)) {
                return not_now(view, i);
            }
            match l.hit(at) {
                PopupHit::Row(i) => open(view, i),
                PopupHit::Outside => {
                    // A click on the bell itself closes the list too.
                    view.overlay = None;
                    Vec::new()
                }
                PopupHit::Inside => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}
