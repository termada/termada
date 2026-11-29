//! The chooser a new split opens: a shell, a new agent, or an agent the
//! user already has, moved in beside the focused pane.

use std::cmp::Reverse;

use termada_proto::{Command, Direction, KeyCode, KeyInput, PaneId, SplitDirection};

use super::{After, Effect, command};
use crate::action::{AgentKind, agent_choices};
use crate::view::{ClientView, Overlay};

/// What the first list offers, in order, with the key that picks each:
/// the login shell, then the new agents on offer on the focused pane's
/// machine, numbered; its last row opens the list of agents.
pub fn kinds(view: &ClientView) -> Vec<(AgentKind, char)> {
    let machine = view
        .focused()
        .and_then(|pane| view.model.workspace_of(pane))
        .and_then(|ws| crate::projects::machine_name(view, ws));
    let agents = agent_choices(view, machine)
        .into_iter()
        .filter(|kind| *kind != AgentKind::Shell);
    std::iter::once((AgentKind::Shell, '↵'))
        .chain(agents.zip('1'..='9'))
        .collect()
}

/// The key that opens the list of agents.
pub const AGENTS_KEY: char = 'a';

/// Opens the chooser for a split of the focused pane.
pub(super) fn open(view: &mut ClientView, direction: SplitDirection) {
    view.overlay = Some(Overlay::SplitChooser {
        direction,
        agents: false,
        cursor: 0,
    });
}

/// The agents that can move in beside the focused pane: those in other
/// tabs on its machine, the newest change first.
pub fn agents(view: &ClientView) -> Vec<PaneId> {
    let Some(focused) = view.focused() else {
        return Vec::new();
    };
    let tab = view.model.panes.get(&focused).map(|p| p.tab);
    let machine_of = |pane: PaneId| {
        view.model
            .workspace_of(pane)
            .and_then(|w| view.machine_of.get(&w))
    };
    let mut found: Vec<(PaneId, i64)> = view
        .model
        .panes
        .values()
        .filter(|p| Some(p.tab) != tab && machine_of(p.id) == machine_of(focused))
        .filter_map(|p| {
            let session = view.model.sessions.get(&p.session)?;
            session.agent.as_ref()?;
            Some((p.id, crate::navigator::changed_at(session)))
        })
        .collect();
    found.sort_by_key(|(pane, at)| (Reverse(*at), *pane));
    found.into_iter().map(|(pane, _)| pane).collect()
}

/// A key while the chooser is open: Up and Down move, Enter takes the
/// highlighted row, a row's own key takes it, Esc closes the first list
/// and goes back from the agents.
pub(super) fn key(
    view: &mut ClientView,
    (direction, agents, cursor): (SplitDirection, bool, usize),
    key: &KeyInput,
) -> Vec<Effect> {
    let kinds = kinds(view);
    let count = if agents {
        self::agents(view).len()
    } else {
        kinds.len() + 1
    };
    let at = |cursor| Overlay::SplitChooser {
        direction,
        agents,
        cursor,
    };
    let pick = match key.code {
        KeyCode::Up | KeyCode::Char('k') => {
            view.overlay = Some(at(cursor.saturating_sub(1)));
            return Vec::new();
        }
        KeyCode::Down | KeyCode::Char('j') => {
            view.overlay = Some(at((cursor + 1).min(count.saturating_sub(1))));
            return Vec::new();
        }
        KeyCode::Esc if agents => {
            view.overlay = Some(Overlay::SplitChooser {
                direction,
                agents: false,
                cursor: kinds.len(),
            });
            return Vec::new();
        }
        KeyCode::Esc => {
            view.overlay = None;
            return Vec::new();
        }
        KeyCode::Enter => cursor,
        KeyCode::Char(c) if !agents && c == AGENTS_KEY => kinds.len(),
        KeyCode::Char(c) if !agents => match kinds.iter().position(|(_, k)| *k == c) {
            Some(i) => i,
            None => return Vec::new(),
        },
        _ => return Vec::new(),
    };
    if agents {
        return bring(view, direction, pick);
    }
    match kinds.get(pick) {
        Some((kind, _)) => split(view, direction, kind.argv()),
        None if self::agents(view).is_empty() => {
            view.message = Some("no agent in another tab to bring here".into());
            Vec::new()
        }
        None => {
            view.overlay = Some(Overlay::SplitChooser {
                direction,
                agents: true,
                cursor: 0,
            });
            Vec::new()
        }
    }
}

/// Splits the focused pane, the new pane running `argv`.
pub(super) fn split(
    view: &mut ClientView,
    direction: SplitDirection,
    argv: Vec<String>,
) -> Vec<Effect> {
    view.overlay = None;
    let Some(pane) = view.focused() else {
        return Vec::new();
    };
    view.zoomed = false;
    command(
        Command::PaneSplit {
            pane,
            direction,
            cwd: None,
            argv,
            temporary: false,
        },
        After::Reveal,
    )
}

/// Moves the `pick`th agent in beside the focused pane, where the split
/// would have put the new pane.
fn bring(view: &mut ClientView, direction: SplitDirection, pick: usize) -> Vec<Effect> {
    view.overlay = None;
    let (Some(focused), Some(pane)) = (view.focused(), agents(view).get(pick).copied()) else {
        return Vec::new();
    };
    let side = match direction {
        SplitDirection::SideBySide => Direction::Right,
        SplitDirection::Stacked => Direction::Down,
    };
    super::move_beside(view, pane, focused, side)
}
