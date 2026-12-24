//! Groups of related chats.

use termada_proto::{CommandError, Event, Group, Model, Session, SessionId};

use super::{done, invalid};
use crate::store::Decision;

/// The longest a group's name may be, in characters.
const NAME_MAX: usize = 80;

/// Puts `session` in `group`, or takes it out with `None`.
pub(super) fn put(session: &Session, group: Option<&Group>) -> Result<Decision, CommandError> {
    let group = group.map(tidy).transpose()?;
    if session.group == group {
        return Ok(done(Vec::new()));
    }
    Ok(done(vec![Event::SessionGrouped {
        session: session.id,
        group,
    }]))
}

/// `group` with its name on one trimmed line.
fn tidy(group: &Group) -> Result<Group, CommandError> {
    let name: String = group.name.chars().filter(|c| !c.is_control()).collect();
    let name: String = name.trim().chars().take(NAME_MAX).collect();
    if name.is_empty() {
        return Err(invalid("a group needs a name"));
    }
    Ok(Group { id: group.id, name })
}

/// Puts `session`, which `from` started or was forked into, in the group
/// of `from`; one in no group starts one named after it.
pub(super) fn join(model: &Model, from: &Session, session: SessionId) -> Vec<Event> {
    let group = Group::of(model, from);
    let group = tidy(&group).unwrap_or(group);
    from.group
        .is_none()
        .then_some(from.id)
        .into_iter()
        .chain([session])
        .map(|session| Event::SessionGrouped {
            session,
            group: Some(group.clone()),
        })
        .collect()
}
