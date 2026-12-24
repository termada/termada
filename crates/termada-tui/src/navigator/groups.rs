//! Groups of related chats, in the inbox.

use termada_proto::Group;

use super::*;

/// The section each of `agents` shows in: its own, except that a running
/// chat of a group with a chat in Active stays there with it, so a group
/// does not come apart while part of it runs.
pub(super) fn places(agents: &[(PaneId, &Session)], now_ms: i64) -> Vec<Section> {
    let own: Vec<Section> = agents.iter().map(|(_, s)| section_of(s, now_ms)).collect();
    let active: HashSet<GroupId> = agents
        .iter()
        .zip(&own)
        .filter(|(_, place)| **place == Section::Active)
        .filter_map(|((_, s), _)| s.group.as_ref())
        .map(|g| g.id)
        .collect();
    agents
        .iter()
        .zip(own)
        .map(|((_, s), place)| match &s.group {
            Some(g) if place == Section::Working && active.contains(&g.id) => Section::Active,
            _ => place,
        })
        .collect()
}

/// A section's chats: the groups and the chats in none, those that need the
/// user or failed first, groups above single chats, else in `shown`'s order.
pub(super) fn grouped_rows(
    view: &ClientView,
    shown: &[&(PaneId, &Session)],
    now_ms: i64,
) -> Vec<NavRow> {
    let mut groups: Vec<(&Group, Vec<&(PaneId, &Session)>)> = Vec::new();
    let mut single = Vec::new();
    for agent in shown.iter().copied() {
        let Some(group) = &agent.1.group else {
            single.push(agent);
            continue;
        };
        match groups.iter_mut().find(|(g, _)| g.id == group.id) {
            Some((_, chats)) => chats.push(agent),
            None => groups.push((group, vec![agent])),
        }
    }
    let (first, rest): (Vec<_>, Vec<_>) = groups
        .into_iter()
        .partition(|(_, chats)| chats.iter().any(|(_, s)| urgent(s, now_ms)));
    let (first_single, rest_single) = urgent_first(&single, now_ms);
    let mut out = Vec::new();
    for (groups, single) in [(first, first_single), (rest, rest_single)] {
        for (group, chats) in groups {
            out.extend(group_rows(view, group, &chats, now_ms));
        }
        for ((pane, session), fork) in single {
            out.push(session_row(
                view,
                (pane, session, fork),
                (0, Shape::Card),
                now_ms,
            ));
            out.extend(subagent_rows(pane, session, 0));
        }
    }
    out
}

/// `group`'s heading and its `chats`; the heading alone when folded.
fn group_rows(
    view: &ClientView,
    group: &Group,
    chats: &[&(PaneId, &Session)],
    now_ms: i64,
) -> Vec<NavRow> {
    let folded = view.nav.search.is_none() && view.nav.folded_groups.contains(&group.id);
    let mut out = vec![NavRow::Group {
        id: group.id,
        name: group.name.clone(),
        count: chats.len(),
        folded,
        status: chats
            .iter()
            .map(|(_, s)| match session_status(s, now_ms) {
                Status::Done if !s.finished_unseen => Status::Idle,
                status => status,
            })
            .max()
            .unwrap_or(Status::Unknown),
    }];
    if folded {
        return out;
    }
    let (first, rest) = urgent_first(chats, now_ms);
    for ((pane, session), fork) in first.into_iter().chain(rest) {
        out.push(session_row(
            view,
            (pane, session, fork),
            (1, Shape::Card),
            now_ms,
        ));
        out.extend(subagent_rows(pane, session, 1));
    }
    out
}

/// Every group with a chat in the window, by name.
pub fn groups(view: &ClientView) -> Vec<Group> {
    let mut out: Vec<Group> = Vec::new();
    for group in view
        .model
        .sessions
        .values()
        .filter_map(|s| s.group.as_ref())
    {
        if !out.iter().any(|g| g.id == group.id) {
            out.push(group.clone());
        }
    }
    out.sort_by_key(|g| (g.name.to_lowercase(), g.id));
    out
}

/// The chats of group `id`, on every machine the window shows.
pub fn group_chats(view: &ClientView, id: GroupId) -> impl Iterator<Item = &Session> {
    view.model
        .sessions
        .values()
        .filter(move |s| s.group.as_ref().is_some_and(|g| g.id == id))
}
