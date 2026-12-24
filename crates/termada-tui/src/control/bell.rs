//! The bell's list: moving through it and opening an item.

use ratatui::layout::{Position, Rect};
use termada_proto::{KeyCode, KeyInput, KeyKind, MouseButton, MouseKind};

use super::Effect;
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

/// Up and down move, Enter opens the item (or starts a connect, update or
/// retry), `x` says not now to an offer, anything else closes.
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
        KeyCode::Char('x') => return not_now(view, cursor),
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

/// Opens item `i`: an offer connects or updates its agents; trouble with a
/// pane starts triage beside it; a lost machine retries its connection.
fn open(view: &mut ClientView, i: usize) -> Vec<Effect> {
    view.overlay = None;
    if let Some((machine, what)) = offered(view, i) {
        return vec![Effect::Connect(machine, what)];
    }
    let Some(item) = bell::items(view).into_iter().nth(i) else {
        return Vec::new();
    };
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
    view.tell(format!(
        "{}: {}",
        item.title,
        item.detail.unwrap_or_default()
    ));
    Vec::new()
}

/// A mouse event while the list is open: the phone's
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
