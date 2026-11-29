//! The chooser a new split opens, as a centred list.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use termada_proto::SplitDirection;
use unicode_width::UnicodeWidthStr;

use super::bars::{self, ListArea};
use crate::control::chooser::{AGENTS_KEY, agents, kinds};
use crate::view::ClientView;

/// The columns a row's name and its key share.
const ROW: usize = 36;

/// The rows: each kind of new pane and the way to an agent, with their
/// keys; or the agents in other tabs, with their projects.
fn labels(view: &ClientView, agents_list: bool) -> Vec<String> {
    let keyed = |name: &str, key: char| {
        let pad = ROW.saturating_sub(name.width() + 1);
        format!("{name}{}{key}", " ".repeat(pad))
    };
    if !agents_list {
        return kinds(view)
            .iter()
            .map(|(kind, key)| keyed(&kind.label(), *key))
            .chain([keyed("An agent you already have…", AGENTS_KEY)])
            .collect();
    }
    agents(view)
        .into_iter()
        .map(|pane| {
            let title = view
                .model
                .session_in(pane)
                .map(|s| crate::navigator::title(view, pane, s))
                .unwrap_or_default();
            let project = view
                .model
                .workspace_of(pane)
                .and_then(|w| view.model.workspaces.get(&w))
                .map(|w| w.label.as_str())
                .unwrap_or_default();
            // The title gives way so the project shows.
            let room = ROW.saturating_sub(project.width() + 3);
            format!("{} · {project}", super::truncate(&title, room))
        })
        .collect()
}

fn title(direction: SplitDirection, agents_list: bool) -> &'static str {
    match (agents_list, direction) {
        (true, _) => "Bring an agent here (esc goes back)",
        (false, SplitDirection::SideBySide) => "New pane on the right",
        (false, SplitDirection::Stacked) => "New pane below",
    }
}

/// Draws the chooser.
pub fn draw(
    buf: &mut Buffer,
    screen: Rect,
    view: &ClientView,
    (direction, agents_list, cursor): (SplitDirection, bool, usize),
) {
    bars::list(
        buf,
        screen,
        (title(direction, agents_list), &view.palette),
        &labels(view, agents_list),
        cursor,
    );
}

/// The chooser's area, scrolled so row `cursor` shows, for the mouse.
pub fn area(view: &ClientView, screen: Rect, agents_list: bool, cursor: usize) -> ListArea {
    bars::list_area(screen, labels(view, agents_list).len(), cursor)
}
