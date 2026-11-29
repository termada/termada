//! The command palette, one search for everything: the chats, the
//! projects, every action by name, custom commands, the shown project's
//! actions, and move targets, filtered as you type. Pure, but for reading
//! git's files to find the shown project's repository.

use termada_proto::MoveTarget;

use crate::action::Action;
use crate::menu::{self, MenuItem};
use crate::view::ClientView;

/// One line of the palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteEntry {
    /// What it says.
    pub title: String,
    /// Shown dim on the right: the keys that do the same, as the help
    /// screen writes them, or a chat's project and state.
    pub hint: Vec<String>,
    /// What choosing it runs.
    pub action: Action,
}

/// Every entry for the current view.
pub fn entries(view: &ClientView) -> Vec<PaletteEntry> {
    let entry = |title: String, action: Action| PaletteEntry {
        title,
        hint: view.keymap.shown_for(action),
        action,
    };
    let project = |ws: Option<termada_proto::WorkspaceId>| {
        ws.and_then(|w| view.model.workspaces.get(&w))
            .map(|w| w.label.clone())
    };
    // Every chat, most urgent first, then every project.
    let chats = crate::navigator::agent_panes(view)
        .into_iter()
        .filter_map(|pane| {
            let session = view.model.session_in(pane)?;
            let status = crate::theme::session_status(session, view.now_ms);
            let state = crate::theme::state_word(session, status);
            Some(PaletteEntry {
                title: crate::navigator::title(view, pane, session),
                hint: project(view.model.workspace_of(pane))
                    .into_iter()
                    .chain(Some(state).filter(|s| !s.is_empty()))
                    .collect(),
                action: Action::ShowChat(pane),
            })
        });
    let projects = view.model.workspace_order.iter().filter_map(|ws| {
        Some(PaletteEntry {
            title: project(Some(*ws))?,
            hint: vec!["project".to_owned()],
            action: Action::ShowProject(*ws),
        })
    });
    let found: Vec<PaletteEntry> = chats.chain(projects).collect();
    let named = Action::palette_actions()
        .into_iter()
        .map(|action| entry(action.title(), action));
    let custom = view
        .config
        .config
        .keys
        .command
        .iter()
        .zip(0u16..)
        .map(|(c, i)| {
            let name = c.description.clone().unwrap_or_else(|| c.command.clone());
            entry(name, Action::RunCommand(i))
        });
    // The shown project's actions.
    let actions: Vec<PaletteEntry> = view
        .workspace
        .map(|ws| crate::control::custom::project_actions(view, ws).1)
        .unwrap_or_default()
        .iter()
        .zip(0u16..)
        .map(|(a, i)| entry(format!("Run: {}", a.name), Action::RunProjectAction(i)))
        .collect();
    // Plugin actions, by title, with their plugin's name; an action for
    // selected text only while there is some.
    let selected = crate::plugin_actions::selected_text(view).is_some();
    let plugins: Vec<PaletteEntry> = crate::plugin_actions::offered(view)
        .iter()
        .zip(0u16..)
        .filter(|(o, _)| {
            use termada_proto::plugin::PluginActionContext as C;
            [C::Global, C::Workspace, C::Tab, C::Pane]
                .into_iter()
                .any(|c| o.offered_in(c))
                || selected && o.offered_in(C::Selection)
        })
        .map(|(o, i)| PaletteEntry {
            title: o.action.title.clone(),
            hint: vec![o.plugin.name.clone()],
            action: Action::PluginAction(i, crate::plugin_actions::Source::Palette),
        })
        .collect();
    let ws = view.workspace;
    let tab = view.tab().map(|t| t.id);
    let moves = |prefix: &str, items: Vec<MenuItem>| -> Vec<PaletteEntry> {
        items
            .into_iter()
            .filter_map(|item| Some(entry(format!("{prefix}: {}", item.label), item.action?)))
            .collect()
    };
    let mut targets = Vec::new();
    if let (Some(ws), Some(tab)) = (ws, tab) {
        let to_tab = |t| Action::MovePane(MoveTarget::Tab(t));
        targets.extend(moves(
            "Move pane to tab",
            menu::other_tabs(view, ws, tab, to_tab),
        ));
        targets.extend(moves(
            "Join tab into",
            menu::other_tabs(view, ws, tab, Action::JoinTab),
        ));
    }
    let to_ws = |w| Action::MovePane(MoveTarget::Workspace(w));
    targets.extend(moves(
        "Move pane to project",
        menu::other_workspaces(view, ws, to_ws),
    ));
    targets.extend(moves(
        "Move tab to project",
        menu::other_workspaces(view, ws, Action::MoveTabTo),
    ));
    // An archived session's row menu, by title: "Unarchive: Fix the parser".
    let mut archived: Vec<_> = view.model.archived.values().collect();
    archived.sort_by_key(|a| std::cmp::Reverse(a.entry.created_ms));
    for a in archived {
        let title = crate::navigator::archived_title(a);
        targets.extend(
            menu::items(view, menu::MenuTarget::Archived(a.session.id))
                .into_iter()
                .filter_map(|item| Some(entry(format!("{}: {title}", item.label), item.action?))),
        );
    }
    // Only while an agent saves no transcript.
    let saving = crate::draw::saving::label(&view.model).map(|_| {
        let a = Action::SaveNotSaving;
        entry(a.title(), a)
    });
    found
        .into_iter()
        .chain(named)
        .chain(custom)
        .chain(actions)
        .chain(plugins)
        .chain(targets)
        .chain(saving)
        .collect()
}

/// How well `title` matches `query`, lower first; `None` when its letters
/// are not all there in order. A run of the query's letters together wins,
/// earlier wins, then a tighter spread, then a shorter title.
fn rank(title: &str, query: &str) -> Option<(usize, usize, usize, usize)> {
    let title = title.to_lowercase();
    let query = query.to_lowercase();
    let mut positions = Vec::new();
    let mut from = 0;
    for q in query.chars() {
        let at = title[from..].find(q)? + from;
        positions.push(at);
        from = at + q.len_utf8();
    }
    let first = positions.first().copied().unwrap_or(0);
    let spread = positions.last().copied().unwrap_or(0) - first;
    let together = title.find(&query).unwrap_or(usize::MAX);
    Some((together, first, spread, title.len()))
}

/// The entries whose title holds `query`'s letters in order, best first.
pub fn filter<'a>(entries: &'a [PaletteEntry], query: &str) -> Vec<&'a PaletteEntry> {
    if query.is_empty() {
        return entries.iter().collect();
    }
    let mut ranked: Vec<_> = entries
        .iter()
        .filter_map(|e| Some((rank(&e.title, query)?, e)))
        .collect();
    // Stable, so equal ranks keep the palette's order.
    ranked.sort_by_key(|(r, _)| *r);
    ranked.into_iter().map(|(_, e)| e).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::WidthClass;

    fn view() -> ClientView {
        ClientView::new(Default::default(), WidthClass::Docked, "h".into())
    }

    #[test]
    fn palette_lists_every_action() {
        let all = entries(&view());
        for action in Action::palette_actions() {
            let n = all.iter().filter(|e| e.action == action).count();
            assert_eq!(n, 1, "{action:?} listed {n} times");
        }
        let split = all
            .iter()
            .find(|e| e.action == Action::SplitVertical)
            .unwrap();
        assert_eq!(split.hint, vec!["ctrl b v".to_owned(), "cmd d".to_owned()]);
    }

    #[test]
    fn filter_ranks_prefix_matches_first() {
        let all = entries(&view());
        let found = filter(&all, "spl");
        let at = |t: &str| found.iter().position(|e| e.title == t);
        assert!(at("Split side by side").unwrap() < at("Swap pane left").unwrap());
        assert!(filter(&all, "zzzq").is_empty());
        assert_eq!(filter(&all, "").len(), all.len());
    }
}
