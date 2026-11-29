//! Undo for archive, unpin, and snooze. An archive closes its pane, so it
//! waits here until the time is up; unpin and snooze happen at once and
//! Undo sends the opposite.

use termada_proto::Command;

use super::{After, Effect, command};
use crate::navigator;
use crate::view::{ClientView, Undo, Undoable};

/// How long Undo works after an action.
pub const UNDO_MS: i64 = 5_000;

/// Holds `what` for Undo, first sending an action still held.
pub(super) fn hold(view: &mut ClientView, what: Undoable) -> Vec<Effect> {
    let effects = flush(view);
    let label = match what {
        Undoable::Delete(session) => view
            .model
            .archived
            .get(&session)
            .map(navigator::archived_title),
        Undoable::Archive(session)
        | Undoable::Unpin(session)
        | Undoable::Snooze { session, .. } => view
            .model
            .sessions
            .get(&session)
            .map(|s| view.pane_label(s.pane)),
    }
    .unwrap_or_default();
    view.undo = Some(Undo {
        what,
        label,
        until_ms: view.now_ms.saturating_add(UNDO_MS),
    });
    effects
}

/// Takes back the held action.
pub(super) fn undo(view: &mut ClientView) -> Vec<Effect> {
    let Some(Undo { what, label, .. }) = view.undo.take() else {
        view.message = Some("nothing to undo".into());
        return Vec::new();
    };
    match what {
        Undoable::Archive(_) | Undoable::Delete(_) => {
            view.tell(format!("kept “{label}”"));
            Vec::new()
        }
        Undoable::Unpin(session) => command(
            Command::SessionPin {
                session,
                pinned: true,
            },
            After::Nothing,
        ),
        Undoable::Snooze { session, before } => command(
            Command::SessionSnooze {
                session,
                until_ms: before,
            },
            After::Nothing,
        ),
    }
}

/// Once the time is up, sends a held archive and forgets the action.
pub fn undo_tick(view: &mut ClientView) -> Vec<Effect> {
    match &view.undo {
        Some(u) if view.now_ms >= u.until_ms => flush(view),
        _ => Vec::new(),
    }
}

/// Ends the Undo window now: a held archive or delete is sent.
pub(super) fn flush(view: &mut ClientView) -> Vec<Effect> {
    match view.undo.take().map(|u| u.what) {
        Some(Undoable::Archive(session)) => {
            command(Command::SessionArchive { session }, After::Nothing)
        }
        Some(Undoable::Delete(session)) => {
            command(Command::SessionDelete { session }, After::Nothing)
        }
        _ => Vec::new(),
    }
}

/// The status line's words while Undo works: `archiving “api” · ctrl+b u
/// undo · 4 s`; `keys` is how Undo is reached.
pub fn status_text(undo: &Undo, now_ms: i64, keys: Option<&str>) -> String {
    let did = match undo.what {
        Undoable::Archive(_) => "archiving",
        Undoable::Delete(_) => "deleting",
        Undoable::Unpin(_) => "unpinned",
        Undoable::Snooze { .. } => "snoozed",
    };
    let left = ((undo.until_ms - now_ms).max(0) + 999) / 1000;
    let how = keys.map_or_else(|| "Undo in the palette".to_owned(), |k| format!("{k} undo"));
    format!("{did} “{}” · {how} · {left} s", undo.label)
}
