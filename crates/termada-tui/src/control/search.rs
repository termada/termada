//! Searching the panes' history: the prompt's text goes to each
//! machine, the lines fill in as they answer, and Enter opens copy mode
//! on the line with the search set.

use ratatui::layout::Rect;
use termada_proto::{CommandError, KeyCode, KeyInput, KeyKind, Query, QueryReply, WorkspaceId};

use super::{Effect, QueryFor};
use crate::copy::Landing;
use crate::draw;
use crate::view::{ClientView, Found, Overlay};

/// Enter at the search prompt.
pub(super) fn entered(
    view: &mut ClientView,
    workspace: Option<WorkspaceId>,
    text: &str,
) -> Vec<Effect> {
    if text.trim().is_empty() {
        view.message = Some("give text to search for".into());
        return Vec::new();
    }
    vec![Effect::SearchText {
        query: text.to_owned(),
        workspace,
    }]
}

/// Opens the results for `query`, sent to the machines in `waiting`;
/// `unreached` names those it could not go to.
pub fn asked(view: &mut ClientView, query: &str, waiting: Vec<String>, unreached: Vec<String>) {
    view.overlay = Some(Overlay::Found(Box::new(Found {
        query: query.to_owned(),
        machines: waiting.len() + unreached.len(),
        waiting,
        unreached,
        lines: Vec::new(),
        more: false,
        cursor: 0,
    })));
}

/// Machine `machine` dropped: the search stops waiting for it.
pub fn lost(view: &mut ClientView, machine: &str) {
    if let Some(Overlay::Found(found)) = view.overlay.as_mut()
        && stop_waiting(found, machine)
    {
        found.unreached.push(machine.to_owned());
    }
}

/// Takes one `machine` off the waiting list; two machines can share a
/// name. False when it was not waited on.
fn stop_waiting(found: &mut Found, machine: &str) -> bool {
    let Some(at) = found.waiting.iter().position(|m| m == machine) else {
        return false;
    };
    found.waiting.remove(at);
    true
}

/// One machine's answer; an answer to a search no longer shown is dropped.
pub(super) fn on_found(
    view: &mut ClientView,
    query: &str,
    machine: String,
    result: Result<QueryReply, CommandError>,
) {
    let Some(Overlay::Found(found)) = view.overlay.as_mut() else {
        return;
    };
    if found.query != query || !stop_waiting(found, &machine) {
        return;
    }
    match result {
        Ok(QueryReply::Found { matches, more }) => {
            found.more |= more;
            found
                .lines
                .extend(matches.into_iter().map(|m| (machine.clone(), m)));
        }
        _ => found.unreached.push(machine),
    }
}

/// A key while the results are open.
pub(super) fn key(view: &mut ClientView, area: Rect, found: Found, key: &KeyInput) -> Vec<Effect> {
    if key.kind == KeyKind::Release {
        return Vec::new();
    }
    let last = found.lines.len().saturating_sub(1);
    let stay = |view: &mut ClientView, cursor: usize| {
        view.overlay = Some(Overlay::Found(Box::new(Found {
            cursor,
            ..found.clone()
        })));
    };
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => stay(view, found.cursor.saturating_sub(1)),
        KeyCode::Down | KeyCode::Char('j') => stay(view, (found.cursor + 1).min(last)),
        KeyCode::Esc => view.overlay = None,
        KeyCode::Enter => {
            view.overlay = None;
            if let Some((_, line)) = found.lines.get(found.cursor) {
                return open(view, area, line, &found.query);
            }
        }
        _ => {}
    }
    Vec::new()
}

/// Shows the line's pane and reads its history for copy mode there.
fn open(
    view: &mut ClientView,
    area: Rect,
    line: &termada_proto::TextMatch,
    query: &str,
) -> Vec<Effect> {
    if !view.model.panes.contains_key(&line.pane) {
        view.message = Some("that pane has closed".into());
        return Vec::new();
    }
    view.reveal(line.pane);
    let regions = draw::regions(view, area);
    let height = draw::pane_rects(view, regions.panes)
        .into_iter()
        .find(|(p, _)| *p == line.pane)
        .map_or(regions.panes.height, |(_, r)| r.height);
    let as_index = |n: u32| usize::try_from(n).unwrap_or(usize::MAX);
    vec![Effect::Query(
        Query::PaneText {
            pane: line.pane,
            scrollback: u32::MAX,
        },
        QueryFor::CopyMode {
            pane: line.pane,
            height,
            at: Some(Landing {
                row: as_index(line.row),
                column: as_index(line.column),
                query: query.to_owned(),
            }),
        },
    )]
}
