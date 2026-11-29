//! Archiving from the sidebar: the confirm step, the recovery key shown
//! until the user saves it, and unarchiving.

use termada_proto::{Command, KeyCode, KeyInput, SessionId};

use super::{After, Effect, command};
use crate::view::{ClientView, Confirmed, Overlay, Prompt};

/// Archives the focused pane's session after asking; while the recovery
/// key is not saved, asks the daemon for it first.
pub(super) fn archive(view: &mut ClientView) -> Vec<Effect> {
    let Some(session) = view.focused_session().map(|s| s.id) else {
        view.message = Some("no session in this pane".into());
        return Vec::new();
    };
    if !view.model.archive_key_saved {
        return command(Command::ArchiveKeyCreate, After::RecoveryKey(Some(session)));
    }
    ask(view, session);
    Vec::new()
}

/// Asks before archiving `session`, which closes its pane.
fn ask(view: &mut ClientView, session: SessionId) {
    let Some(pane) = view.model.sessions.get(&session).map(|s| s.pane) else {
        return;
    };
    let label = view.pane_label(pane);
    view.prompt = Some(Prompt::Confirm {
        question: format!("archive closes this pane: archive {label}?"),
        on_yes: Confirmed::ArchiveSession(session),
    });
}

/// Shows the recovery key the daemon sent; `then` is the session to ask
/// about archiving once it is saved.
pub fn recovery_key(view: &mut ClientView, key: String, then: Option<SessionId>) {
    view.overlay = Some(Overlay::RecoveryKey { key, then });
}

/// A key while the recovery key is shown: `y` records that it is saved,
/// `n` or `Esc` puts it off, anything else keeps it shown.
pub(super) fn recovery_key_key(
    view: &mut ClientView,
    key: String,
    then: Option<SessionId>,
    input: &KeyInput,
) -> Vec<Effect> {
    match input.code {
        KeyCode::Char('y' | 'Y') => {
            view.overlay = None;
            view.tell("archiving is ready");
            if let Some(session) = then {
                ask(view, session);
            }
            command(Command::ArchiveKeySaved, After::Nothing)
        }
        KeyCode::Char('n') | KeyCode::Esc => {
            view.overlay = None;
            view.message = Some("the recovery key is not saved yet; nothing was archived".into());
            Vec::new()
        }
        _ => {
            view.overlay = Some(Overlay::RecoveryKey { key, then });
            Vec::new()
        }
    }
}

/// Brings an archived session back; its new pane is shown.
pub(super) fn unarchive(session: SessionId) -> Vec<Effect> {
    command(Command::SessionUnarchive { session }, After::Reveal)
}
