//! The sidebar's archived rows.

use super::*;

/// The Archived group: its heading, then its sessions newest first unless
/// folded; a search shows its matches.
pub(super) fn archived_rows(view: &ClientView, query: Option<&str>) -> Vec<NavRow> {
    let shown: Vec<&ArchivedSession> = view
        .model
        .archived_newest()
        .into_iter()
        .filter(|a| query.is_none_or(|q| archived_matches(a, q)))
        .collect();
    if shown.is_empty() {
        return Vec::new();
    }
    let collapsed = !view.nav.archived_open && query.is_none();
    let mut out = vec![NavRow::ArchivedHeading {
        count: shown.len(),
        collapsed,
    }];
    if collapsed {
        return out;
    }
    out.extend(shown.into_iter().map(|a| NavRow::Archived {
        session: a.session.id,
        title: archived_title(a),
    }));
    out
}

/// An archived session's title: its own, the agent, then the folder.
pub fn archived_title(a: &ArchivedSession) -> String {
    a.title
        .clone()
        .or_else(|| a.session.agent.clone())
        .unwrap_or_else(|| folder_name(a))
}

pub(super) fn folder_name(a: &ArchivedSession) -> String {
    a.project
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub(super) fn archived_matches(a: &ArchivedSession, query: &str) -> bool {
    [
        Some(archived_title(a)),
        Some(a.project.to_string_lossy().into_owned()),
        a.session.agent.clone(),
    ]
    .into_iter()
    .flatten()
    .any(|text| text.to_lowercase().contains(query))
}

/// `shown` in its order, but with each fork right after the session it came
/// from, deepest last; true marks a fork. A fork whose parent is not shown
/// keeps its own place.
pub(super) fn fork_order<'a>(
    shown: &[&(PaneId, &'a Session)],
) -> Vec<((PaneId, &'a Session), bool)> {
    let listed: HashSet<SessionId> = shown.iter().map(|(_, s)| s.id).collect();
    let parent = |s: &Session| s.forked_from.filter(|p| listed.contains(p));
    fn under<'a>(
        shown: &[&(PaneId, &'a Session)],
        of: Option<SessionId>,
        parent: &dyn Fn(&Session) -> Option<SessionId>,
        out: &mut Vec<((PaneId, &'a Session), bool)>,
    ) {
        for (pane, s) in shown.iter().copied().filter(|(_, s)| parent(s) == of) {
            out.push(((*pane, *s), of.is_some()));
            under(shown, Some(s.id), parent, out);
        }
    }
    let mut out = Vec::new();
    under(shown, None, &parent, &mut out);
    out
}
