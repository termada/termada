//! The review panel's Processes tab: the commands running in the chat,
//! one block each with its command line, how long it has run, the pages
//! it serves with Open, and Stop.

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use termada_proto::{PaneId, Port, ProcessesReply};

use super::panel::{centred, duration};
use super::{dim, fill, put, truncate};
use crate::layout;
use crate::panel::Panel;
use crate::view::ClientView;

/// What the tab says when nothing runs.
const NOTHING: &str = "Nothing running. Servers, watchers and builds the agent starts show here.";

/// The Stop button, at the right of a command's first row.
const STOP: &str = "■ Stop";

/// The Open button, at the right of a page's row.
const OPEN: &str = "Open ↗";

/// One row of the tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// A command's name, running time and Stop.
    Head(usize),
    /// Its command line.
    Command(usize),
    /// A page it serves.
    Page(usize, Port),
    /// The space between two commands.
    Gap,
}

impl Line {
    /// The command this row belongs to.
    fn command(&self) -> Option<usize> {
        match self {
            Self::Head(i) | Self::Command(i) | Self::Page(i, _) => Some(*i),
            Self::Gap => None,
        }
    }
}

/// The tab's rows for `reply`.
fn lines(reply: &ProcessesReply) -> Vec<Line> {
    let mut out = Vec::new();
    for (i, proc) in reply.processes.iter().enumerate() {
        if i > 0 {
            out.push(Line::Gap);
        }
        out.push(Line::Head(i));
        out.push(Line::Command(i));
        out.extend(proc.pages().map(|port| Line::Page(i, port.clone())));
    }
    out
}

/// The commands the tab lists for `pane`.
pub fn reply(view: &ClientView, pane: PaneId) -> Option<&ProcessesReply> {
    view.facts.get(&pane)?.processes.reply.as_ref()
}

/// The rows shown in `body`, each with its line, keeping the cursor's
/// command in sight.
fn shown(reply: &ProcessesReply, cursor: usize, body: Rect) -> Vec<(Rect, Line)> {
    let all = lines(reply);
    let first = all.iter().position(|l| l.command() == Some(cursor));
    let last = all.iter().rposition(|l| l.command() == Some(cursor));
    let rows = usize::from(body.height);
    let skip = match (first, last) {
        (Some(first), Some(last)) => (last + 1).saturating_sub(rows).min(first),
        _ => 0,
    };
    (body.y..body.bottom())
        .zip(all.into_iter().skip(skip))
        .map(|(y, line)| {
            (
                Rect {
                    y,
                    height: 1,
                    ..body
                },
                line,
            )
        })
        .collect()
}

/// The part of `area` below the tab's heading row.
fn body(area: Rect) -> Rect {
    Rect {
        y: area.y + 1,
        height: area.height.saturating_sub(1),
        ..area
    }
}

/// Draws the Processes tab of `panel` in `area`, the space below the tab
/// line, its cursor row in `cursor`.
pub fn draw(buf: &mut Buffer, area: Rect, view: &ClientView, panel: &Panel, cursor: Style) {
    if area.height == 0 {
        return;
    }
    let body = body(area);
    let Some(reply) = reply(view, panel.pane) else {
        return centred(buf, body, "Loading…", dim());
    };
    if let Some(problem) = &reply.problem {
        return centred(buf, body, problem, dim());
    }
    if reply.processes.is_empty() {
        return centred(buf, body, NOTHING, dim());
    }
    let n = u32::try_from(reply.processes.len()).unwrap_or(u32::MAX);
    let heading = format!("{} running", crate::card::count(n, "command"));
    put(buf, Rect { height: 1, ..area }, 1, &heading, dim());
    let p = &view.palette;
    let at = panel.processes.cursor;
    for (line, row) in shown(reply, at, body) {
        let chosen = row.command() == Some(at);
        if chosen {
            fill(buf, line, " ", cursor);
        }
        let base = if chosen { cursor } else { Style::new() };
        let inner = Rect {
            x: line.x + 1,
            width: line.width.saturating_sub(2),
            ..line
        };
        let right = |buf: &mut Buffer, text: &str, style: Style| {
            let x = inner.width.saturating_sub(layout::cols(text));
            put(buf, inner, x, text, style);
            x.saturating_sub(2)
        };
        match &row {
            Line::Head(i) => {
                let proc = &reply.processes[*i];
                let room = right(buf, STOP, base.fg(p.red));
                let ran = proc
                    .started_ms
                    .map(|t| duration(view.now_ms - t))
                    .unwrap_or_default();
                let room = room.saturating_sub(layout::cols(&ran));
                put(buf, inner, room, &ran, base.patch(dim()));
                let name = truncate(&proc.program, usize::from(room.saturating_sub(2)));
                put(buf, inner, 0, &name, base.add_modifier(Modifier::BOLD));
            }
            Line::Command(i) => {
                let text = truncate(&reply.processes[*i].command, usize::from(inner.width));
                put(buf, inner, 0, &text, base.patch(dim()));
            }
            Line::Page(_, port) => {
                let room = right(buf, OPEN, base.fg(p.blue));
                let title = port.page.as_ref().and_then(|w| w.title.clone());
                let address = port.url().trim_start_matches("http://").to_owned();
                let text = match title {
                    Some(t) => format!("↳ {t}  {address}"),
                    None => format!("↳ {address}"),
                };
                put(buf, inner, 0, &truncate(&text, usize::from(room)), base);
            }
            Line::Gap => {}
        }
    }
}

/// What a click at `at` in the tab drawn in `area` lands on.
pub enum Hit {
    /// A command's block: choose it.
    Choose(usize),
    /// A command's Stop.
    Stop(usize),
    /// A page's Open.
    Open(usize, Port),
}

/// What a click at `at` lands on in the tab drawn in `area`.
pub fn hit(view: &ClientView, panel: &Panel, area: Rect, at: Position) -> Option<Hit> {
    let reply = reply(view, panel.pane)?;
    let (line, row) = shown(reply, panel.processes.cursor, body(area))
        .into_iter()
        .find(|(line, _)| line.contains(at))?;
    let from_right = (line.right() - 1).saturating_sub(at.x);
    match row {
        // The buttons end a column short of the line's right edge.
        Line::Head(i) if from_right <= layout::cols(STOP) => Some(Hit::Stop(i)),
        Line::Page(i, port) if from_right <= layout::cols(OPEN) => Some(Hit::Open(i, port)),
        line => line.command().map(Hit::Choose),
    }
}
