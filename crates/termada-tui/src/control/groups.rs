//! Changing groups of chats: each chat carries its own group, so a change to
//! a group is one command for each of its chats, on that chat's machine.

use termada_proto::{Group, GroupId, SessionId};

use super::*;
use crate::action::GroupAction;
use crate::navigator::{group_chats, groups};
use crate::view::TextTarget;

/// Runs `change`.
pub(super) fn change(view: &mut ClientView, change: GroupAction) -> Vec<Effect> {
    match change {
        GroupAction::New => {
            let Some((pane, session)) = view.focused().zip(view.focused_session()) else {
                return Vec::new();
            };
            let (id, text) = (session.id, crate::navigator::title(view, pane, session));
            ask(view, TextTarget::NewGroup(id), text)
        }
        GroupAction::Rename(id) => {
            let name = group(view, id).map(|g| g.name).unwrap_or_default();
            ask(view, TextTarget::Group(id), name)
        }
        GroupAction::Join(id) => {
            let group = group(view, id);
            match (view.focused_session().map(|s| s.id), group) {
                (Some(session), Some(group)) => put([session], Some(&group)),
                _ => Vec::new(),
            }
        }
        GroupAction::Leave => put(view.focused_session().map(|s| s.id), None),
        GroupAction::Ungroup(id) => put(group_chats(view, id).map(|s| s.id), None),
        GroupAction::Pin(id) => {
            let pinned = !group_chats(view, id).all(|s| s.pinned);
            each(view, id, |session| Command::SessionPin { session, pinned })
        }
        GroupAction::Settle(id) => each(view, id, |session| Command::SessionSettle {
            session,
            settled: true,
        }),
        GroupAction::Snooze(id, snooze) => {
            let until_ms = snooze.until(view.now_ms);
            each(view, id, |session| Command::SessionSnooze {
                session,
                until_ms,
            })
        }
    }
}

/// Names the group a prompt was opened for. An empty name changes nothing.
pub(super) fn named(view: &ClientView, target: &TextTarget, text: &str) -> Vec<Effect> {
    let name = text.trim().to_owned();
    if name.is_empty() {
        return Vec::new();
    }
    match target {
        TextTarget::NewGroup(session) => put(
            [*session],
            Some(&Group {
                id: GroupId::new(),
                name,
            }),
        ),
        TextTarget::Group(id) => put(
            group_chats(view, *id).map(|s| s.id),
            Some(&Group { id: *id, name }),
        ),
        _ => Vec::new(),
    }
}

fn group(view: &ClientView, id: GroupId) -> Option<Group> {
    groups(view).into_iter().find(|g| g.id == id)
}

fn ask(view: &mut ClientView, target: TextTarget, text: String) -> Vec<Effect> {
    view.prompt = Some(Prompt::Text {
        target,
        text,
        at: None,
    });
    Vec::new()
}

fn put(sessions: impl IntoIterator<Item = SessionId>, group: Option<&Group>) -> Vec<Effect> {
    sessions
        .into_iter()
        .map(|session| Command::SessionGroup {
            session,
            group: group.cloned(),
        })
        .map(|command| Effect::Command(command, After::Nothing))
        .collect()
}

fn each(view: &ClientView, id: GroupId, command: impl Fn(SessionId) -> Command) -> Vec<Effect> {
    group_chats(view, id)
        .map(|s| Effect::Command(command(s.id), After::Nothing))
        .collect()
}
