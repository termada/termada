//! The review panel's Processes tab: its keys and clicks. The chat card's
//! tick keeps the list fresh.

use ratatui::layout::{Position, Rect};
use termada_proto::{KeyCode, KeyInput, MouseButton, MouseKind, PaneId, Port};

use super::Effect;
use crate::draw::processes::{Hit, hit, reply};
use crate::view::{ClientView, Confirmed, Prompt};

/// Asks before stopping command `at` of `pane`.
fn ask_stop(view: &mut ClientView, pane: PaneId, at: usize) {
    let Some(proc) = reply(view, pane).and_then(|r| r.processes.get(at)) else {
        return;
    };
    view.prompt = Some(Prompt::Confirm {
        question: format!("stop {} (pid {})?", proc.program, proc.pid),
        on_yes: Confirmed::StopProcess(pane, proc.pid),
    });
}

/// The first page command `at` of `pane` serves.
fn first_page(view: &ClientView, pane: PaneId, at: usize) -> Option<Port> {
    let proc = reply(view, pane)?.processes.get(at)?;
    proc.pages().next().cloned()
}

/// A key on the Processes tab. Returns `None` for `Esc`, so the panel
/// lets go of the keys.
pub(super) fn key(view: &mut ClientView, key: &KeyInput) -> Option<Vec<Effect>> {
    let pane = view.panel()?.pane;
    let n = reply(view, pane).map_or(0, |r| r.processes.len());
    let panel = view.panel_mut()?;
    let at = panel.processes.cursor;
    match key.code {
        KeyCode::Esc => return None,
        KeyCode::Char('j') | KeyCode::Down => {
            panel.processes.cursor = (at + 1).min(n.saturating_sub(1));
        }
        KeyCode::Char('k') | KeyCode::Up => panel.processes.cursor = at.saturating_sub(1),
        KeyCode::Enter | KeyCode::Char('o') => {
            return Some(
                first_page(view, pane, at)
                    .map(|port| vec![Effect::OpenPort { pane, port }])
                    .unwrap_or_default(),
            );
        }
        KeyCode::Char('x') => ask_stop(view, pane, at),
        KeyCode::Char('r') => {
            if let Some(f) = view.facts.get_mut(&pane) {
                f.processes.asked_ms = 0;
            }
        }
        _ => {}
    }
    Some(Vec::new())
}

/// A mouse event over the tab's `body`: a click chooses a command, opens
/// a page, or asks to stop a command.
pub(super) fn mouse(
    view: &mut ClientView,
    body: Rect,
    at: Position,
    kind: MouseKind,
) -> Vec<Effect> {
    if kind != MouseKind::Down(MouseButton::Left) {
        return Vec::new();
    }
    let Some(panel) = view.panel() else {
        return Vec::new();
    };
    let pane = panel.pane;
    let landed = hit(view, panel, body, at);
    let Some(panel) = view.panel_mut() else {
        return Vec::new();
    };
    panel.focused = true;
    match landed {
        Some(Hit::Choose(i)) => panel.processes.cursor = i,
        Some(Hit::Stop(i)) => {
            panel.processes.cursor = i;
            ask_stop(view, pane, i);
        }
        Some(Hit::Open(i, port)) => {
            panel.processes.cursor = i;
            return vec![Effect::OpenPort { pane, port }];
        }
        None => {}
    }
    Vec::new()
}
