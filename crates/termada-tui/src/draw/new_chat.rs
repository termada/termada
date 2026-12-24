//! New chat in the main area, beside the sidebar: what was typed, every
//! machine with its projects and home folder, or one machine's folders,
//! with a preview of where the highlighted row starts a chat, and the agent
//! and the checkout on a line of their own at the bottom; or the machines
//! page, which adds machines.

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::Style;

use super::bars::PopupHit;
use super::{fill, popup, put};
use crate::action::{AgentKind, chosen_agent};
use crate::layout;
use crate::navigator::{age, ago, home_short, shorten_middle};
use crate::new_chat::{self, MachineRow, Row, RunRow};
use crate::view::{ClientView, KnownMachine, MachineState, NewChat, NewChatPage};
use termada_proto::Tool;

const PLACEHOLDER: &str = "find a project on any machine, or type a folder (~/…) or git URL";
const PLACEHOLDER_NARROW: &str = "project, folder (~/…), or git URL";
const FILTER: &str = "type to narrow these folders";
const HELP: &str = "enter start here · tab or → open folder · ← back · ^a agent · ^o machine · ^t worktree · esc close";
const HELP_NARROW: &str = "enter start · tab open · ← back · ^a agent · ^o machine";
const HELP_PHONE: &str = "enter · tab open · ^a agent · ^o machine";
const MACHINES_HELP: &str = "enter add · esc back";
const RUN_ON_HELP: &str = "enter choose · type to find · esc back";
const AGENT_HELP: &str = "enter use · → machines · type to find · esc back";
const HAND_OFF_HELP: &str = "enter hand off · type to find · esc close";
const AGENT_ON_HELP: &str = "enter use · i install · u update · ← back";
const ADD_HELP: &str = "enter add · esc close";
/// The narrowest inside width that has room for the preview.
const PREVIEW_FROM: u16 = 90;
/// The cells at a folder row's right, its `›`, that a click opens it from.
pub const INTO_COLS: u16 = 4;

/// `wide` when it fits `width` columns, else `narrow`.
fn fitting<'a>(wide: &'a str, narrow: &'a str, width: u16) -> &'a str {
    if layout::cols(wide) + 2 <= width {
        wide
    } else {
        narrow
    }
}

/// The keys under the projects page, naming the machine Enter starts on
/// when several show and there is room.
fn help(view: &ClientView, nc: &NewChat, width: u16) -> String {
    let machine = (view.machines.len() > 1)
        .then(|| new_chat::chat_machine(view, nc))
        .flatten();
    let wordings = match machine {
        None => vec![HELP.to_owned(), HELP_NARROW.to_owned()],
        Some(machine) => {
            let on = format!("enter start on {machine}");
            vec![
                HELP.replacen("enter start here", &on, 1),
                HELP_NARROW.replacen("enter start", &on, 1),
                format!("{on} · ^a agent"),
            ]
        }
    };
    wordings
        .into_iter()
        .find(|h| layout::cols(h) + 2 <= width)
        .unwrap_or_else(|| HELP_PHONE.to_owned())
}

/// Where each part of New chat lies; drawing and the mouse share it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// The whole of it, border included.
    pub outer: Rect,
    /// Inside the border.
    pub inner: Rect,
    /// Each row shown, by its index, and where.
    pub shown: Vec<(usize, Rect)>,
    /// Where the line saying a machine is being added, or why something
    /// could not be done, goes.
    pub adding: Option<Rect>,
    /// Where the highlighted row is described, when there is room.
    pub preview: Option<Rect>,
    /// The agent chip under the search; a click changes the agent.
    pub agent: Rect,
    /// The machine chip; a click chooses another machine.
    pub machine: Rect,
    /// The checkout chip, while a project is highlighted; a click
    /// changes it.
    pub checkout: Option<Rect>,
    /// Where the key hints go.
    pub help: Rect,
}

impl Layout {
    /// Where `at` lands.
    pub fn hit(&self, at: Position) -> PopupHit {
        if !self.outer.contains(at) {
            return PopupHit::Outside;
        }
        self.shown
            .iter()
            .find(|(_, r)| r.contains(at))
            .map_or(PopupHit::Inside, |(i, _)| PopupHit::Row(*i))
    }
}

/// The main area: the tab line, the panes, and the review panel, all but
/// the sidebar and the status bar.
fn main_area(view: &ClientView, screen: Rect) -> Rect {
    let r = super::regions(view, screen);
    let parts = std::iter::once(r.panes)
        .chain((r.tabs.height > 0).then_some(r.tabs))
        .chain(r.panel);
    parts.reduce(|a, b| a.union(b)).unwrap_or(screen)
}

/// New chat's parts for `nc` on `screen`.
pub fn layout(view: &ClientView, screen: Rect, nc: &NewChat) -> Layout {
    let outer = main_area(view, screen);
    let inner = Rect {
        x: outer.x + 1,
        y: outer.y + 1,
        width: outer.width.saturating_sub(2),
        height: outer.height.saturating_sub(2),
    };
    let line = |y: u16, width: u16| Rect {
        x: inner.x,
        y,
        width,
        height: 1,
    };
    let help = line(inner.bottom().saturating_sub(1), inner.width);
    let projects = nc.page == NewChatPage::Projects;
    let chip_rects = if projects {
        place_chips(&chips(view, nc), inner, inner.y + 1)
    } else {
        Vec::new()
    };
    let chips_h = chip_rects.iter().map(|r| r.y - inner.y).max().unwrap_or(0);
    let (listed, head, cursor) = match nc.page {
        NewChatPage::Projects => (new_chat::rows(view, nc).len(), 2 + chips_h, nc.cursor),
        NewChatPage::Machines => (new_chat::machine_rows(view, nc).len(), 0, nc.cursor),
        NewChatPage::RunOn => (new_chat::run_rows(view, nc).len(), 3, nc.run_on.cursor),
        NewChatPage::Agent => (new_chat::agent_rows(view, nc).len(), 2, nc.picker.cursor),
        NewChatPage::AgentOn(_) => (
            new_chat::agent_machines(view, nc).len(),
            2,
            nc.run_on.cursor,
        ),
    };
    let adding_h = match (&nc.adding, &nc.problem) {
        (Some(_), _) => 1,
        (None, Some(why)) => {
            let room = usize::from(inner.width.saturating_sub(2).max(1));
            layout::cells(super::wrap(why, room).len().clamp(1, 3))
        }
        (None, None) => 0,
    };
    // From the bottom: the key hints, what Enter does under a rule, why
    // adding failed; the list fills what is left.
    let settings_h = match nc.page {
        NewChatPage::Projects => 2,
        NewChatPage::Machines => 0,
        NewChatPage::RunOn => 1 + layout::cells(run_says(view, nc, inner.width).0.len()),
        NewChatPage::Agent => 1 + layout::cells(agent_says(view, nc, inner.width).0.len()),
        NewChatPage::AgentOn(kind) => {
            1 + layout::cells(agent_on_says(view, nc, kind, inner.width).0.len())
        }
    };
    let settings = line(help.y.saturating_sub(1), inner.width);
    let bottom = help.y.saturating_sub(1 + settings_h + adding_h);
    let top = inner.y + head;
    let list_h = bottom.saturating_sub(top).max(1);
    let wide = inner.width >= PREVIEW_FROM && nc.page == NewChatPage::Projects;
    let list_w = if wide {
        inner.width * 3 / 5
    } else {
        inner.width
    };
    let preview = wide.then(|| Rect {
        x: inner.x + list_w + 1,
        y: top,
        width: inner.width - list_w - 1,
        height: list_h,
    });
    let cursor_in_list = cursor.min(listed.saturating_sub(1));
    let first = cursor_in_list.saturating_sub(usize::from(list_h).saturating_sub(1));
    let shown: Vec<(usize, Rect)> = (first..listed)
        .take(usize::from(list_h))
        .enumerate()
        .map(|(n, i)| (i, line(top + layout::cells(n), list_w)))
        .collect();
    let adding = (adding_h > 0).then_some(Rect {
        y: bottom + 1,
        height: adding_h,
        ..help
    });
    let none = Rect {
        width: 0,
        ..settings
    };
    let agent = chip_rects.first().copied().unwrap_or(none);
    let machine = chip_rects.get(1).copied().unwrap_or(none);
    let checkout = chip_rects.get(2).copied();
    Layout {
        outer,
        inner,
        shown,
        adding,
        preview,
        agent,
        machine,
        checkout,
        help,
    }
}

/// The chips under the search: the agent, the machine, and, while a
/// project is highlighted, its checkout, each as (lead, value).
fn chips(view: &ClientView, nc: &NewChat) -> Vec<(&'static str, String)> {
    let mut out = vec![
        ("", agent_kind(view, nc).label()),
        (
            "on ",
            new_chat::chat_machine(view, nc).unwrap_or_else(|| "no machine".into()),
        ),
    ];
    let project = new_chat::rows(view, nc)
        .get(nc.cursor)
        .is_some_and(|r| matches!(r, Row::Project(_)));
    if project {
        let checkout = if view.new_worktree {
            "new worktree"
        } else {
            "project folder"
        };
        out.push(("in ", checkout.to_owned()));
    }
    out
}

/// Where each chip goes from row `y` of `inner`, left to right, a chip
/// that does not fit starting the next row.
fn place_chips(chips: &[(&str, String)], inner: Rect, y: u16) -> Vec<Rect> {
    let mut at = (inner.x + 1, y);
    chips
        .iter()
        .map(|(lead, value)| {
            let width = layout::cols(lead) + layout::cols(value) + 2;
            if at.0 > inner.x + 1 && at.0 + width > inner.right() {
                at = (inner.x + 1, at.1 + 1);
            }
            let rect = Rect {
                x: at.0,
                y: at.1,
                width: width.min(inner.width.saturating_sub(1)),
                height: 1,
            };
            at.0 += width + 3;
            rect
        })
        .collect()
}

/// The popup styles, with the highlighted row in bold accent on the
/// panel rather than filled, which some themes make hard to read.
fn styles(view: &ClientView) -> popup::Styles {
    let s = popup::styles(&view.palette);
    popup::Styles {
        selected: s.heading,
        ..s
    }
}

/// `›` in the margin of the highlighted row.
fn mark(buf: &mut Buffer, line: Rect, selected: bool, s: popup::Styles) {
    if selected {
        put(buf, line, 0, "›", s.selected);
    }
}

/// What a chat from the highlighted row runs.
fn agent_kind(view: &ClientView, nc: &NewChat) -> AgentKind {
    chosen_agent(view, new_chat::chat_machine(view, nc).as_deref())
}

/// Says when that agent is missing on the chat's machine, and whether
/// Enter installs it, in the wording that fits `room` columns.
fn agent_note(view: &ClientView, nc: &NewChat, room: u16) -> Option<String> {
    let machine = new_chat::chat_machine(view, nc)?;
    let tool = new_chat::missing_agent(view, &machine)?;
    let agent = &tool.name;
    let (wide, narrow) = if tool.can_install {
        (
            format!("{agent} is not on {machine}: Enter installs it first"),
            format!("Enter installs {agent} first"),
        )
    } else {
        (
            format!("{agent} is not on {machine}, and Termada cannot install it there"),
            format!("{agent} is not on {machine}"),
        )
    };
    [wide, narrow].into_iter().find(|n| layout::cols(n) <= room)
}

/// Draws New chat.
pub fn draw(buf: &mut Buffer, screen: Rect, view: &ClientView, nc: &NewChat) {
    let at = layout(view, screen, nc);
    let s = styles(view);
    if popup::frame(buf, at.outer, &view.palette).is_none() {
        return;
    }
    let title = match nc.page {
        NewChatPage::Projects => " New chat ".to_owned(),
        NewChatPage::Machines => " Add a machine ".to_owned(),
        NewChatPage::RunOn => " New chat › Run on ".to_owned(),
        NewChatPage::Agent if nc.hand_off.is_some() => " Hand this chat to ".to_owned(),
        NewChatPage::Agent => match new_chat::chat_machine(view, nc) {
            Some(m) => format!(" New chat › Agent on {m} "),
            None => " New chat › Agent ".to_owned(),
        },
        NewChatPage::AgentOn(kind) => format!(" New chat › {} on each machine ", kind.label()),
    };
    put(buf, at.outer, 2, &title, s.heading);
    match nc.page {
        NewChatPage::Projects => {
            let typed = Rect {
                height: 1,
                ..at.inner
            };
            let col = put(buf, typed, 1, "> ", s.heading);
            let folder = match new_chat::typed(&nc.query) {
                new_chat::Typed::Folder { dir, leaf } => Some((dir, leaf)),
                _ => None,
            };
            match folder {
                // In a folder: where, dim, then what narrows its folders.
                Some((dir, leaf)) => {
                    let room = usize::from(typed.width.saturating_sub(col + 2));
                    let col = put(buf, typed, col, &tail(&dir, room / 2), s.dim);
                    let col = put(buf, typed, col, &leaf, s.base);
                    let col = put(buf, typed, col, "█", s.base);
                    if leaf.is_empty() {
                        put(buf, typed, col + 1, FILTER, s.dim);
                    }
                }
                None if nc.query.is_empty() => {
                    put(buf, typed, col, "█", s.base);
                    let hint = fitting(PLACEHOLDER, PLACEHOLDER_NARROW, typed.width - col);
                    put(buf, typed, col + 1, hint, s.dim);
                }
                None => {
                    let room = usize::from(typed.width.saturating_sub(col + 2));
                    let text = tail(&nc.query, room);
                    let col = put(buf, typed, col, &text, s.base);
                    put(buf, typed, col, "█", s.base);
                }
            }
            let rows = new_chat::rows(view, nc);
            let here = match new_chat::typed(&nc.query) {
                new_chat::Typed::Folder { dir, .. } => Some(dir),
                _ => None,
            };
            // Rows under a heading sit in from it; others leave room for
            // the highlight's mark.
            let indent = if rows
                .iter()
                .any(|r| matches!(r, Row::Section(_) | Row::Heading(_)))
            {
                3
            } else {
                2
            };
            for (i, rect) in &at.shown {
                if let Some(row) = rows.get(*i) {
                    let place = Place {
                        here: here.as_deref(),
                        repos: nc.listed.as_ref().map_or(&[], |l| l.repos.as_slice()),
                        indent,
                        selected: *i == nc.cursor,
                    };
                    project_row(buf, *rect, view, row, &place);
                }
            }
            let chip_rects = [Some(at.agent), Some(at.machine), at.checkout];
            for ((lead, value), rect) in
                chips(view, nc).iter().zip(chip_rects.into_iter().flatten())
            {
                let col = put(buf, rect, 0, lead, s.dim);
                let col = put(
                    buf,
                    rect,
                    col,
                    value,
                    s.base.add_modifier(ratatui::style::Modifier::BOLD),
                );
                put(buf, rect, col + 1, "▾", s.dim);
            }
            let top = at.shown.first().map_or(at.help.y, |(_, r)| r.y);
            fill(
                buf,
                Rect {
                    y: top - 1,
                    ..at.help
                },
                "─",
                s.dim,
            );
            let says = Rect {
                y: at.help.y - 1,
                ..at.help
            };
            fill(
                buf,
                Rect {
                    y: says.y - 1,
                    ..at.help
                },
                "─",
                s.dim,
            );
            let room = says.width.saturating_sub(2);
            match agent_note(view, nc, says.width.saturating_sub(2)) {
                Some(note) => {
                    put(buf, says, 1, &note, s.warn);
                }
                None => {
                    if let Some(then) = rows.get(nc.cursor).and_then(|r| enter_says(view, nc, r)) {
                        let first = then.split(" · ").next().unwrap_or(&then);
                        let line = if layout::cols(&then) <= room {
                            &then
                        } else {
                            first
                        };
                        put(
                            buf,
                            says,
                            1,
                            &shorten_middle(line, usize::from(room)),
                            s.base,
                        );
                    }
                }
            }
            if let (Some(rect), Some(row)) = (at.preview, rows.get(nc.cursor)) {
                preview(buf, rect, view, nc, row);
            }
            put(buf, at.help, 1, &help(view, nc, at.help.width), s.dim);
        }
        NewChatPage::RunOn => run_on(buf, &at, view, nc),
        NewChatPage::Agent => agent_page(buf, &at, view, nc),
        NewChatPage::AgentOn(kind) => agent_on_page(buf, &at, view, nc, kind),
        NewChatPage::Machines => {
            let rows = new_chat::machine_rows(view, nc);
            for (i, rect) in &at.shown {
                if let Some(row) = rows.get(*i) {
                    machine_row(buf, *rect, view, row, *i == nc.cursor);
                }
            }
            let help = if nc.add_only { ADD_HELP } else { MACHINES_HELP };
            put(buf, at.help, 1, help, s.dim);
        }
    }
    if let Some(rect) = at.adding {
        match (&nc.adding, &nc.problem) {
            (Some(host), _) => {
                put(buf, rect, 1, &format!("adding {host}…"), s.warn);
            }
            (None, Some(why)) => {
                let room = usize::from(rect.width.saturating_sub(2)).max(1);
                for (n, part) in super::wrap(why, room)
                    .iter()
                    .take(usize::from(rect.height))
                    .enumerate()
                {
                    let line = Rect {
                        y: rect.y + layout::cells(n),
                        height: 1,
                        ..rect
                    };
                    put(buf, line, 1, part, s.error);
                }
            }
            (None, None) => {}
        }
    }
}

/// The machine chooser: what was typed, what it chooses for, the
/// machines, and what Enter does on the highlighted one.
fn run_on(buf: &mut Buffer, at: &Layout, view: &ClientView, nc: &NewChat) {
    let s = styles(view);
    let line = |y: u16| Rect {
        y,
        height: 1,
        ..at.help
    };
    find_line(
        buf,
        line(at.inner.y),
        view,
        &nc.run_on.find,
        "find a machine",
    );
    let rows = new_chat::run_rows(view, nc);
    let machine = match rows.get(nc.run_on.cursor) {
        Some(RunRow::Machine(i)) => view.machines.get(*i).map(|m| m.name.as_str()),
        _ => None,
    };
    let agent = match machine {
        Some(m) => chosen_agent(view, Some(m)).label(),
        None => agent_kind(view, nc).label(),
    };
    let about = line(at.inner.y + 1);
    let col = put(buf, about, 1, "for ", s.dim);
    let col = put(buf, about, col, &run_subject(view, nc), s.heading);
    put(buf, about, col, &format!(" with {agent}"), s.dim);
    let name_w = rows
        .iter()
        .filter_map(|r| match r {
            RunRow::Machine(i) => view.machines.get(*i).map(|m| layout::cols(&m.name)),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    let indent = if rows.iter().any(|r| matches!(r, RunRow::Heading(_))) {
        3
    } else {
        2
    };
    let middle = (indent + name_w + 3).min(at.help.width / 2);
    for (i, rect) in &at.shown {
        if let Some(row) = rows.get(*i) {
            let selected = *i == nc.run_on.cursor;
            run_row(buf, *rect, view, nc, row, (indent, middle), selected);
        }
    }
    footer(
        buf,
        at,
        view,
        run_says(view, nc, at.help.width),
        RUN_ON_HELP,
    );
}

/// A chooser's line of what was typed, or `hint` while nothing is.
fn find_line(buf: &mut Buffer, line: Rect, view: &ClientView, find: &str, hint: &str) {
    let s = styles(view);
    let col = put(buf, line, 1, "> ", s.heading);
    if find.is_empty() {
        put(buf, line, col, "█", s.base);
        put(buf, line, col + 2, hint, s.dim);
    } else {
        let room = usize::from(line.width.saturating_sub(col + 2));
        let col = put(buf, line, col, &tail(find, room), s.base);
        put(buf, line, col, "█", s.base);
    }
}

/// A chooser's foot: a rule, what Enter does (`says`, a warning when it
/// cannot), and the keys.
fn footer(buf: &mut Buffer, at: &Layout, view: &ClientView, says: (Vec<String>, bool), keys: &str) {
    let s = styles(view);
    let line = |y: u16| Rect {
        y,
        height: 1,
        ..at.help
    };
    let (lines, warn) = says;
    let top = at.help.y.saturating_sub(layout::cells(lines.len()));
    fill(buf, line(top.saturating_sub(1)), "─", s.dim);
    let style = if warn { s.warn } else { s.base };
    for (n, part) in lines.iter().enumerate() {
        put(buf, line(top + layout::cells(n)), 1, part, style);
    }
    put(buf, at.help, 1, keys, s.dim);
}

/// The agent picker: what was typed, the agents on the chat's machine
/// grouped by what Enter does, and what Enter does on the highlighted one.
fn agent_page(buf: &mut Buffer, at: &Layout, view: &ClientView, nc: &NewChat) {
    let line = Rect {
        height: 1,
        ..at.help
    };
    let find = Rect {
        y: at.inner.y,
        ..line
    };
    find_line(buf, find, view, &nc.picker.find, "find an agent");
    let rows = new_chat::agent_rows(view, nc);
    let machine = new_chat::chat_machine(view, nc).unwrap_or_default();
    let name_w = rows
        .iter()
        .filter_map(|r| match r {
            new_chat::AgentRow::Agent(kind) => Some(layout::cols(&kind.label())),
            new_chat::AgentRow::Heading(_) => None,
        })
        .max()
        .unwrap_or(0);
    let middle = (3 + name_w + 3).min(at.help.width / 2);
    for (i, rect) in &at.shown {
        if let Some(row) = rows.get(*i) {
            let selected = *i == nc.picker.cursor;
            agent_row(buf, *rect, view, &machine, row, middle, selected);
        }
    }
    footer(
        buf,
        at,
        view,
        agent_says(view, nc, at.help.width),
        if nc.hand_off.is_some() {
            HAND_OFF_HELP
        } else {
            AGENT_HELP
        },
    );
}

/// What installs an agent, in words: `npm`, `mise`, or its script.
fn how_words(how: Option<&str>) -> String {
    match how {
        Some("script") => " with its script".to_owned(),
        Some(how) => format!(" with {how}"),
        None => String::new(),
    }
}

/// Where an agent stands on a machine, as a row says it: in full, in a
/// word when the full one does not fit, and on the right.
struct Standing {
    full: String,
    short: String,
    style: Style,
    right: String,
    right_style: Style,
}

/// Where agent `tool` stands, as its machine last said, with why its last
/// install there failed when it did.
fn standing(view: &ClientView, tool: Option<&Tool>, failed: Option<&str>) -> Standing {
    let s = styles(view);
    let say = |full: String, short: &str, style: Style| Standing {
        full,
        short: short.to_owned(),
        style,
        right: String::new(),
        right_style: s.dim,
    };
    let Some(t) = tool else {
        return say(String::new(), "", s.dim);
    };
    if let Some(why) = failed.filter(|_| !t.installed && !t.installing) {
        return Standing {
            right: "i tries again".to_owned(),
            ..say(format!("install failed: {why}"), "failed", s.error)
        };
    }
    let mut out = if t.installing {
        say("installing…".to_owned(), "installing…", s.warn)
    } else if t.installed {
        say("ready".to_owned(), "ready", s.base.fg(view.palette.green))
    } else if t.can_install {
        say(
            format!("Enter installs it{}", how_words(t.how.as_deref())),
            "installs",
            s.dim,
        )
    } else {
        say(
            t.why_not.as_deref().map_or_else(
                || "Termada cannot install it".to_owned(),
                |why| why.strip_prefix("installing it ").unwrap_or(why).to_owned(),
            ),
            "cannot install",
            s.error,
        )
    };
    if t.behind() {
        out.right = format!(
            "{} · {} is out",
            t.version.as_deref().unwrap_or("?"),
            t.latest.as_deref().unwrap_or("?")
        );
        out.right_style = s.warn;
    } else {
        out.right = t.version.clone().unwrap_or_default();
    }
    out
}

/// A row of a name, where something stands from column `middle`, and a
/// note on the right; the note, then the full wording, give way first.
fn standing_row(
    buf: &mut Buffer,
    line: Rect,
    view: &ClientView,
    name: (&str, Style),
    standing: Standing,
    middle: u16,
    selected: bool,
) {
    let s = styles(view);
    let paint = |style: Style| if selected { s.selected } else { style };
    fill(buf, line, " ", paint(s.base));
    mark(buf, line, selected, s);
    let end = put(buf, line, 3, name.0, paint(name.1));
    let x = line.width.saturating_sub(layout::cols(&standing.right) + 1);
    let fits = !standing.right.is_empty() && x >= end + 2;
    if fits {
        put(buf, line, x, &standing.right, paint(standing.right_style));
    }
    let at = middle.max(end + 1);
    let stop = if fits { x } else { line.width };
    if let Some(text) = [standing.full, standing.short]
        .into_iter()
        .find(|text| layout::cols(text) + at + 2 <= stop)
    {
        put(buf, line, at, &text, paint(standing.style));
    }
}

/// One row of the agent picker: a heading, or an agent and where it stands
/// on `machine`.
fn agent_row(
    buf: &mut Buffer,
    line: Rect,
    view: &ClientView,
    machine: &str,
    row: &new_chat::AgentRow,
    middle: u16,
    selected: bool,
) {
    let s = styles(view);
    let kind = match row {
        new_chat::AgentRow::Heading(text) => {
            fill(buf, line, " ", s.base);
            put(buf, line, 1, text, s.heading);
            return;
        }
        new_chat::AgentRow::Agent(kind) => *kind,
    };
    let failed = failed_on(view, machine, kind);
    let standing = standing(view, new_chat::tool_on(view, machine, kind), failed);
    let label = kind.label();
    standing_row(
        buf,
        line,
        view,
        (&label, s.base),
        standing,
        middle,
        selected,
    );
}

/// Why the last install of agent `kind` on `machine` failed, when it did.
fn failed_on<'a>(view: &'a ClientView, machine: &str, kind: AgentKind) -> Option<&'a str> {
    view.install_failed
        .get(&(machine.to_owned(), kind.name().to_owned()))
        .map(String::as_str)
}

/// Agent `kind` on every machine: what was typed, a row per machine with
/// where the agent stands there, and what Enter does on the highlighted one.
fn agent_on_page(buf: &mut Buffer, at: &Layout, view: &ClientView, nc: &NewChat, kind: AgentKind) {
    let s = styles(view);
    let find = Rect {
        y: at.inner.y,
        height: 1,
        ..at.help
    };
    find_line(buf, find, view, &nc.run_on.find, "find a machine");
    let rows = new_chat::agent_machines(view, nc);
    let name_w = rows
        .iter()
        .map(|&i| layout::cols(&view.machines[i].name))
        .max()
        .unwrap_or(0);
    let middle = (3 + name_w + 2).min(at.help.width / 2);
    for (i, rect) in &at.shown {
        let Some(m) = rows.get(*i).map(|&m| &view.machines[m]) else {
            continue;
        };
        let selected = *i == nc.run_on.cursor;
        let standing = if m.state == MachineState::Online {
            standing(
                view,
                new_chat::tool_on(view, &m.name, kind),
                failed_on(view, &m.name, kind),
            )
        } else {
            Standing {
                full: String::new(),
                short: String::new(),
                style: s.dim,
                right: format!("○ {}", state_word(m.state)),
                right_style: s.dim,
            }
        };
        let style = if m.state == MachineState::Online {
            s.base
        } else {
            s.dim
        };
        standing_row(
            buf,
            *rect,
            view,
            (&m.name, style),
            standing,
            middle,
            selected,
        );
    }
    footer(
        buf,
        at,
        view,
        agent_on_says(view, nc, kind, at.help.width),
        AGENT_ON_HELP,
    );
}

/// What Enter does with agent `kind` on the highlighted machine, in lines
/// that fit `width`, and whether it cannot.
fn agent_on_says(
    view: &ClientView,
    nc: &NewChat,
    kind: AgentKind,
    width: u16,
) -> (Vec<String>, bool) {
    let Some(m) = new_chat::agent_machines(view, nc)
        .get(nc.run_on.cursor)
        .map(|&i| &view.machines[i])
    else {
        return (
            vec![format!("no machine is called {}", nc.run_on.find)],
            false,
        );
    };
    let label = kind.label();
    let name = &m.name;
    let tool = new_chat::tool_on(view, name, kind);
    let (text, warn) = match tool {
        _ if m.state != MachineState::Online => (new_chat::not_ready(m), true),
        Some(t) if failed_on(view, name, kind).is_some() && !t.installed && !t.installing => {
            (format!("i tries installing {label} on {name} again"), false)
        }
        Some(t) if t.installing => (format!("{label} is installing on {name}"), false),
        Some(t) if !t.installed && t.can_install => (
            format!(
                "Enter installs {label} on {name}{}, then starts it",
                how_words(t.how.as_deref())
            ),
            false,
        ),
        Some(t) if !t.installed => (
            format!(
                "{label}: {}",
                t.why_not
                    .as_deref()
                    .unwrap_or("Termada cannot install it here")
            ),
            true,
        ),
        Some(t) if t.behind() && t.can_update => (
            format!(
                "Enter starts {label} on {name} · u updates it to {}",
                t.latest.as_deref().unwrap_or("the newest")
            ),
            false,
        ),
        _ => (format!("Enter starts {label} on {name}"), false),
    };
    let room = usize::from(width.saturating_sub(2)).max(1);
    (super::wrap(&text, room).into_iter().take(2).collect(), warn)
}

/// What Enter does on the picker's highlighted agent, in lines that fit
/// `width`, and whether it cannot.
fn agent_says(view: &ClientView, nc: &NewChat, width: u16) -> (Vec<String>, bool) {
    let machine = new_chat::chat_machine(view, nc).unwrap_or_default();
    let kind = match new_chat::agent_rows(view, nc).get(nc.picker.cursor) {
        Some(new_chat::AgentRow::Agent(kind)) => *kind,
        None if nc.hand_off.is_some() && nc.picker.find.is_empty() => {
            return (vec!["No other agent is installed here".into()], false);
        }
        _ => return (Vec::new(), false),
    };
    let label = kind.label();
    let (text, warn) = match new_chat::tool_on(view, &machine, kind) {
        _ if kind == AgentKind::Shell => {
            (format!("Enter starts your login shell on {machine}"), false)
        }
        _ if nc.hand_off.is_some() => (
            format!(
                "{label} reads the whole conversation and carries on in its own tab. \
                 This chat settles once it has"
            ),
            false,
        ),
        None => (format!("Enter starts {label} on {machine}"), false),
        Some(t) if t.installing => (
            format!("{label} is installing on {machine}; Enter starts it once it is in"),
            false,
        ),
        Some(t) if t.installed => {
            let others: Vec<&str> = view
                .machines
                .iter()
                .map(|m| m.name.as_str())
                .filter(|m| *m != machine)
                .collect();
            let ready = others
                .iter()
                .filter(|m| new_chat::tool_on(view, m, kind).is_some_and(|t| t.installed))
                .count();
            let text = if others.is_empty() {
                format!("{label}: ready on {machine}")
            } else {
                format!(
                    "{label}: ready here, and on {ready} of {} other machines",
                    others.len()
                )
            };
            (text, false)
        }
        Some(t) if t.can_install => (
            format!(
                "Enter installs {label} on {machine}{}, then starts it",
                how_words(t.how.as_deref())
            ),
            false,
        ),
        Some(t) => (
            format!(
                "{label}: {}",
                t.why_not
                    .as_deref()
                    .unwrap_or("Termada cannot install it here")
            ),
            true,
        ),
    };
    let room = usize::from(width.saturating_sub(2)).max(1);
    (super::wrap(&text, room).into_iter().take(2).collect(), warn)
}

/// What the chooser chooses a machine for: the project, else folders.
fn run_subject(view: &ClientView, nc: &NewChat) -> String {
    nc.run_on
        .head
        .and_then(|head| view.model.workspaces.get(&head))
        .map_or_else(
            || "folders and clones you type".to_owned(),
            |w| w.label.clone(),
        )
}

/// One row of the machine chooser: a heading, or a machine's name, what it
/// holds or lacks in the column at `cols.1`, and how it is connected.
fn run_row(
    buf: &mut Buffer,
    line: Rect,
    view: &ClientView,
    nc: &NewChat,
    row: &RunRow,
    cols: (u16, u16),
    selected: bool,
) {
    let s = styles(view);
    let (base, dim, warn) = if selected {
        (s.selected, s.selected, s.selected)
    } else {
        (s.base, s.dim, s.warn)
    };
    fill(buf, line, " ", base);
    mark(buf, line, selected, s);
    let (indent, middle) = cols;
    let m = match row {
        RunRow::Heading(text) => {
            let end = put(buf, line, 1, text, s.heading);
            if text == "Other machines" && nc.run_on.head.is_some() {
                let words = format!("Enter copies {} there", run_subject(view, nc));
                right_label(buf, line, end, &words, dim);
            }
            return;
        }
        RunRow::AddMachine => {
            let end = put(buf, line, indent, "+ Add a machine", base);
            right_label(buf, line, end, "tailnet, ssh, or a code", dim);
            return;
        }
        RunRow::Machine(i) => match view.machines.get(*i) {
            Some(m) => (*i, m),
            None => return,
        },
    };
    let (i, m) = m;
    let online = m.state == MachineState::Online;
    let end = put(buf, line, indent, &m.name, if online { base } else { dim });
    let state = state_word(m.state);
    let x = line.width.saturating_sub(layout::cols(state) + 3);
    let fits = x >= end + 2;
    if fits {
        let col = put(buf, line, x, "● ", dot(view, Some(m.state), selected));
        put(buf, line, col, state, dim);
    }
    let at = middle.max(end + 2);
    let stop = if fits { x } else { line.width };
    let (wide, narrow, warns) = run_note(view, nc, i, m);
    let note = [wide, narrow]
        .into_iter()
        .find(|n| layout::cols(n) + at + 2 <= stop)
        .unwrap_or_default();
    put(buf, line, at, &note, if warns { warn } else { dim });
}

/// What machine `i` holds or lacks for the chooser's chat, wide and
/// narrow, and whether it is a warning.
fn run_note(view: &ClientView, nc: &NewChat, i: usize, m: &KnownMachine) -> (String, String, bool) {
    let place = nc
        .run_on
        .head
        .map(|head| crate::projects::place_on(view, head, m));
    if let Some(crate::projects::Place::Not(_)) = place {
        return ("cannot copy it here".into(), "cannot".into(), true);
    }
    if let Some(tool) = new_chat::missing_agent(view, &m.name) {
        let name = &tool.name;
        return if tool.can_install {
            (
                format!("no {name}; Enter installs it"),
                format!("installs {name}"),
                true,
            )
        } else {
            (
                format!("no {name}; Termada cannot install it"),
                format!("no {name}"),
                true,
            )
        };
    }
    if i == 0 && view.can_add_machines {
        return ("this computer".into(), "this computer".into(), false);
    }
    match place {
        Some(crate::projects::Place::Open(ws)) => {
            let path = view
                .model
                .workspaces
                .get(&ws)
                .map(|w| new_chat::short_path(Some(m), &w.cwd))
                .unwrap_or_default();
            (path.clone(), path, false)
        }
        _ => (String::new(), String::new(), false),
    }
}

/// What Enter does on the chooser's highlighted row, in lines that fit
/// `width`, and whether it cannot.
fn run_says(view: &ClientView, nc: &NewChat, width: u16) -> (Vec<String>, bool) {
    let rows = new_chat::run_rows(view, nc);
    let says = match rows.get(nc.run_on.cursor) {
        Some(RunRow::AddMachine) => Says::one("Enter adds a machine".into(), false),
        Some(RunRow::Machine(i)) => match view.machines.get(*i) {
            Some(m) => machine_says(view, nc, m),
            None => Says::one(String::new(), false),
        },
        Some(RunRow::Heading(_)) | None => Says::one(String::new(), false),
    };
    let room = usize::from(width.saturating_sub(2)).max(1);
    let wide = super::wrap(&says.wide, room);
    let lines = if wide.len() <= 2 {
        wide
    } else {
        super::wrap(&says.narrow, room)
    };
    (lines.into_iter().take(2).collect(), says.warn)
}

/// What Enter does, with a shorter wording for a narrow box.
struct Says {
    /// In full.
    wide: String,
    /// Without the folder.
    narrow: String,
    /// It says why Enter cannot.
    warn: bool,
}

impl Says {
    /// The same words at every width.
    fn one(text: String, warn: bool) -> Self {
        Self {
            narrow: text.clone(),
            wide: text,
            warn,
        }
    }
}

/// What Enter on machine `m` does, and whether it cannot.
fn machine_says(view: &ClientView, nc: &NewChat, m: &KnownMachine) -> Says {
    if m.state != MachineState::Online {
        return Says::one(new_chat::not_ready(m), true);
    }
    let agent = chosen_agent(view, Some(&m.name)).label();
    if let Some(tool) = new_chat::missing_agent(view, &m.name).filter(|t| !t.can_install) {
        return Says::one(
            format!(
                "{} is not on {}, and Termada cannot install it there",
                tool.name, m.name
            ),
            true,
        );
    }
    let name = &m.name;
    let Some(head) = nc.run_on.head else {
        return Says::one(
            format!("Enter puts folders and clones you type on {name}"),
            false,
        );
    };
    match crate::projects::place_on(view, head, m) {
        crate::projects::Place::Open(ws) => {
            let path = view
                .model
                .workspaces
                .get(&ws)
                .map(|w| new_chat::short_path(Some(m), &w.cwd))
                .unwrap_or_default();
            Says {
                wide: format!("Enter starts {agent} in {path} on {name}"),
                narrow: format!("Enter starts {agent} on {name}"),
                warn: false,
            }
        }
        crate::projects::Place::Clone { dest, .. } => {
            let dest = new_chat::short_path(Some(m), &dest);
            Says {
                wide: format!("Enter copies it to {dest} on {name}, then starts {agent} there"),
                narrow: format!("Enter copies it to {name} and starts {agent}"),
                warn: false,
            }
        }
        crate::projects::Place::Not(why) => Says::one(why, true),
    }
}

/// How machine `state` stands, in a word or two.
fn state_word(state: MachineState) -> &'static str {
    match state {
        MachineState::Online => "online",
        MachineState::Connecting => "connecting…",
        MachineState::Reconnecting => "reconnecting…",
        MachineState::Offline => "offline",
        MachineState::Updating => "updating…",
        MachineState::Attention => "not answering",
        MachineState::Newer => "newer Termada",
    }
}

/// The end of `text` that fits `width` columns.
fn tail(text: &str, width: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    let skip = chars.len().saturating_sub(width);
    chars[skip..].iter().collect()
}

/// Where a row of the projects page is drawn.
struct Place<'a> {
    /// The folder listed, which a machine's name says it is in.
    here: Option<&'a str>,
    /// The folders listed that are git repositories.
    repos: &'a [termada_proto::Repo],
    /// The column rows under a heading start at.
    indent: u16,
    /// It is highlighted.
    selected: bool,
}

/// One row of the projects page.
fn project_row(buf: &mut Buffer, line: Rect, view: &ClientView, row: &Row, place: &Place) {
    let (here, indent, selected) = (place.here, place.indent, place.selected);
    let s = styles(view);
    let (base, dim) = if selected {
        (s.selected, s.selected)
    } else {
        (s.base, s.dim)
    };
    fill(buf, line, " ", base);
    mark(buf, line, selected, s);
    let width = usize::from(line.width);
    match row {
        Row::Heading(i) => {
            let Some(m) = view.machines.get(*i) else {
                return;
            };
            let col = put(buf, line, 1, "● ", dot(view, Some(m.state), selected));
            let heading = if selected { base } else { s.heading };
            let end = put(buf, line, col, &m.name, heading);
            match here {
                Some(dir) => {
                    let end = put(buf, line, end, "  ›  ", dim);
                    let room = width.saturating_sub(usize::from(end) + 1);
                    put(buf, line, end, &shorten_middle(dir, room), base);
                }
                None => right_label(buf, line, end, machine_words(view, *i), dim),
            }
        }
        Row::Section(name) => {
            put(buf, line, 1, name, s.heading);
        }
        Row::Recent {
            machine,
            path,
            last_ms,
        } => {
            let name = path
                .file_name()
                .map_or_else(|| home_short(path), |n| n.to_string_lossy().into_owned());
            let col = put(buf, line, indent, &name, base);
            let m = view.machines.get(*machine);
            let place = match m {
                Some(m) if view.machines.len() > 1 => m.name.clone(),
                _ => new_chat::short_path(m, path),
            };
            let age = age(view.now_ms, *last_ms);
            let full = format!("{place} · {age}");
            let room = width.saturating_sub(usize::from(col) + 3);
            let words = if usize::from(layout::cols(&full)) <= room {
                full
            } else {
                age
            };
            right_label(buf, line, col, &words, dim);
        }
        Row::Project(ws) => {
            let (label, path, machines) = new_chat::project_words(view, *ws);
            let col = put(buf, line, indent, &label, base);
            let room = width.saturating_sub(usize::from(col) + 3);
            let right = match machines {
                Some(names) if view.machines.len() > 1 => machine_list(&names, room),
                _ => shorten_middle(&path, room),
            };
            right_label(buf, line, col, &right, dim);
        }
        Row::Home(i) => {
            let m = view.machines.get(*i);
            let text = match m.filter(|m| m.projects.is_some()) {
                Some(m) => format!("{}  projects", new_chat::first_folder(m)),
                None => "~  home folder".to_owned(),
            };
            let col = put(buf, line, indent, &text, base);
            right_label(buf, line, col, "›", dim);
        }
        Row::Up => {
            put(buf, line, indent, "‹ ..", base);
        }
        Row::Start { path, create } => {
            let text = if *create {
                format!("+ Make {path} and start there")
            } else {
                format!("▸ Start here  {path}")
            };
            put(buf, line, indent, &shorten_middle(&text, width - 2), base);
        }
        Row::Folder(path) => {
            let name = path
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or(path);
            let col = put(buf, line, indent, &format!("{name}/"), base);
            let right = place.repos.iter().find(|r| r.name == name).map_or_else(
                || "›".to_owned(),
                |repo| {
                    let branch = repo.branch.as_deref().unwrap_or("no branch");
                    match repo.changed_ms {
                        Some(ms) => format!("{branch} · {}  ›", age(view.now_ms, ms)),
                        None => format!("{branch}  ›"),
                    }
                },
            );
            if layout::cols(&right) + col + 3 <= line.width {
                right_label(buf, line, col, &right, dim);
            } else {
                right_label(buf, line, col, "›", dim);
            }
        }
        Row::NewProject(i) => {
            let col = put(buf, line, indent, "+ New project", base);
            if let Some(m) = view.machines.get(*i) {
                let into = format!("in {}", new_chat::first_folder(m));
                right_label(buf, line, col, &into, dim);
            }
        }
        Row::Clone { dest, .. } => {
            let text = format!("⇣ Clone into {}", home_short(dest));
            put(buf, line, indent, &shorten_middle(&text, width - 2), base);
        }
        Row::Note(text) => {
            put(buf, line, 1, &shorten_middle(text, width - 2), dim);
        }
        Row::AddMachine => {
            let col = put(buf, line, 1, "+ Add a machine", base);
            right_label(buf, line, col, "tailnet, ssh, or a code", dim);
        }
    }
}

/// Says where the highlighted row starts a chat: the machine, the folder,
/// its branch and chats, and what Enter does.
fn preview(buf: &mut Buffer, area: Rect, view: &ClientView, nc: &NewChat, row: &Row) {
    let s = styles(view);
    for y in area.y..area.bottom() {
        let line = Rect {
            y,
            height: 1,
            ..area
        };
        put(buf, line, 0, "│", s.dim);
    }
    let text = Rect {
        x: area.x + 2,
        width: area.width.saturating_sub(3),
        ..area
    };
    let machine = new_chat::row_machine(view, nc, row);
    let mut lines: Vec<(String, Style)> = Vec::new();
    let mut fact = |label: &str, value: String| {
        lines.push((format!("{label:<8}{value}"), s.base));
    };
    let title: Option<String>;
    match row {
        Row::Project(ws) => {
            let w = view.model.workspaces.get(ws);
            let folder = w
                .map(|w| new_chat::short_path(machine, &w.cwd))
                .unwrap_or_default();
            title = w.map(|w| w.label.clone());
            fact("folder", folder);
            if let Some(git) = view.model.git.get(ws) {
                let mut branch = git.branch.clone();
                if git.ahead > 0 {
                    branch.push_str(&format!("  ↑{}", git.ahead));
                }
                if git.behind > 0 {
                    branch.push_str(&format!("  ↓{}", git.behind));
                }
                fact("branch", branch);
            }
            let chats = chats_in(view, *ws);
            fact(
                "chats",
                match chats {
                    0 => "none yet".into(),
                    1 => "1 here".into(),
                    n => format!("{n} here"),
                },
            );
        }
        Row::Home(_) => {
            let projects = machine.and_then(|m| m.projects.as_deref());
            title = Some(
                if projects.is_some() {
                    "Projects folder"
                } else {
                    "Home folder"
                }
                .into(),
            );
            if let Some(folder) = projects.or_else(|| machine.and_then(|m| m.home.as_deref())) {
                fact("folder", folder.display().to_string());
            }
        }
        Row::Up => {
            title = Some("Back".into());
        }
        Row::Start { path, .. } => {
            title = Some(path.clone());
        }
        Row::Recent { path, last_ms, .. } => {
            let folder = new_chat::short_path(machine, path);
            title = path.file_name().map(|n| n.to_string_lossy().into_owned());
            fact("folder", folder);
            fact("last", ago(view.now_ms, *last_ms));
        }
        Row::Folder(path) => {
            let path = path.trim_end_matches('/');
            title = Some(path.to_owned());
        }
        Row::NewProject(_) => {
            let folder = machine.map_or_else(|| "~".into(), new_chat::first_folder);
            title = Some("New project".into());
            fact("in", folder);
        }
        Row::Clone { url, dest } => {
            title = Some("Clone".into());
            fact("from", url.clone());
            fact("into", home_short(dest));
        }
        Row::Heading(_) => {
            title = None;
        }
        Row::AddMachine => {
            title = Some("Add a machine".into());
        }
        Row::Note(_) | Row::Section(_) => return,
    }
    let mut y = text.y;
    if let Some(title) = title {
        say(buf, text, &mut y, &title, s.heading);
    }
    if let Some(m) = machine {
        let at = view.machines.iter().position(|k| k.name == m.name);
        machine_line(buf, text, &mut y, view, m, at);
    }
    for (line, style) in &lines {
        say(buf, text, &mut y, line, *style);
    }
    if let Some(then) = enter_says(view, nc, row) {
        y += 1;
        for part in super::wrap(&then, usize::from(text.width).max(1)) {
            say(buf, text, &mut y, &part, s.dim);
        }
    }
}

/// What Enter does on `row`, in a sentence; a `·` sets off what `→` does.
fn enter_says(view: &ClientView, nc: &NewChat, row: &Row) -> Option<String> {
    let machine = new_chat::row_machine(view, nc, row);
    let agent = agent_kind(view, nc).label();
    let first = || machine.map_or_else(|| "~".into(), new_chat::first_folder);
    Some(match row {
        Row::Project(ws) => {
            let folder = view
                .model
                .workspaces
                .get(ws)
                .map(|w| new_chat::short_path(machine, &w.cwd))
                .unwrap_or_default();
            if view.new_worktree {
                format!("Enter starts {agent} in a new worktree of {folder}")
            } else {
                format!("Enter starts {agent} in {folder}")
            }
        }
        Row::Home(_) => format!(
            "Enter starts {agent} in {} · → shows the folders in it",
            first()
        ),
        Row::Up => "Enter or ← goes up a folder".into(),
        Row::Start { path, create: true } => {
            format!("Enter makes {path}, then starts {agent} there")
        }
        Row::Start { path, .. } => format!("Enter starts {agent} in {path}"),
        Row::Recent { path, .. } => format!(
            "Enter starts {agent} in {}",
            new_chat::short_path(machine, path)
        ),
        Row::Folder(path) => format!(
            "Enter starts {agent} in {} · → shows the folders in it",
            path.trim_end_matches('/')
        ),
        Row::NewProject(_) => format!(
            "Enter asks its name, makes it in {} with a git repository, and starts {agent} there",
            first()
        ),
        Row::Clone { .. } => {
            format!("Enter clones it, then starts {agent} there · → picks another folder")
        }
        Row::AddMachine => "Pair a machine on your tailnet, a host in ~/.ssh/config, or one \
                            showing a code from termada machine invite"
            .into(),
        Row::Heading(_) | Row::Note(_) | Row::Section(_) => return None,
    })
}

/// `line` on row `y` of `text`, which it moves down, while there is room.
fn say(buf: &mut Buffer, text: Rect, y: &mut u16, line: &str, style: Style) {
    if *y < text.bottom() {
        let at = Rect {
            y: *y,
            height: 1,
            ..text
        };
        put(
            buf,
            at,
            0,
            &shorten_middle(line, usize::from(text.width)),
            style,
        );
        *y += 1;
    }
}

/// The preview's machine line, at `y`, which it moves down.
fn machine_line(
    buf: &mut Buffer,
    text: Rect,
    y: &mut u16,
    view: &ClientView,
    m: &KnownMachine,
    at: Option<usize>,
) {
    if *y >= text.bottom() {
        return;
    }
    let s = styles(view);
    let line = Rect {
        y: *y,
        height: 1,
        ..text
    };
    let col = put(buf, line, 0, "machine ", s.base);
    let col = put(buf, line, col, "● ", dot(view, Some(m.state), false));
    let col = put(buf, line, col, &m.name, s.base);
    if let Some(at) = at {
        put(
            buf,
            line,
            col,
            &format!("  {}", machine_words(view, at)),
            s.dim,
        );
    }
    *y += 1;
}

/// How many chats with an agent workspace `ws` has.
fn chats_in(view: &ClientView, ws: termada_proto::WorkspaceId) -> usize {
    view.model
        .tabs
        .values()
        .filter(|t| t.workspace == ws)
        .flat_map(|t| t.layout.panes())
        .filter_map(|p| view.model.session_in(p))
        .filter(|s| s.agent.is_some())
        .count()
}

/// One row of the machines page.
fn machine_row(buf: &mut Buffer, line: Rect, view: &ClientView, row: &MachineRow, selected: bool) {
    let s = styles(view);
    let (base, dim) = if selected {
        (s.selected, s.selected)
    } else {
        (s.base, s.dim)
    };
    fill(buf, line, " ", base);
    mark(buf, line, selected, s);
    let (left, right) = match row {
        MachineRow::Add(m) => (
            format!("+ {}", m.name),
            match (m.tailnet, m.windows) {
                (_, true) => "Windows: needs WSL",
                (true, false) => "on your tailnet",
                (false, false) => "in ~/.ssh/config",
            },
        ),
        MachineRow::AddCode => (
            "+ Pair with a code…".to_owned(),
            "from termada machine invite",
        ),
    };
    let end = put(buf, line, 1, &left, base);
    right_label(buf, line, end, right, dim);
}

/// The machines a project is on, `names` joined by ` · `, as `worker+2`
/// when that is wider than `room`.
fn machine_list(names: &str, room: usize) -> String {
    let all: Vec<&str> = names.split(" · ").collect();
    match all.as_slice() {
        [first, _, ..] if usize::from(layout::cols(names)) > room => {
            format!("{first}+{}", all.len() - 1)
        }
        _ => names.to_owned(),
    }
}

/// `text` at the right of `line`, when it fits after column `end`.
fn right_label(buf: &mut Buffer, line: Rect, end: u16, text: &str, style: Style) {
    let x = line.width.saturating_sub(layout::cols(text) + 1);
    if x >= end + 2 {
        put(buf, line, x, text, style);
    }
}

/// What machine `i` is to this window: this computer, or how its
/// connection stands.
fn machine_words(view: &ClientView, i: usize) -> &'static str {
    if i == 0 && view.can_add_machines {
        return "this computer";
    }
    match view.machines.get(i).map(|m| m.state) {
        Some(MachineState::Online) | None => "connected",
        Some(MachineState::Connecting) => "connecting…",
        Some(MachineState::Reconnecting) => "reconnecting…",
        Some(MachineState::Offline) => "offline; connects when it is back",
        Some(MachineState::Updating) => "updating…",
        Some(MachineState::Attention) => "not answering",
        Some(MachineState::Newer) => "newer Termada; update this window",
    }
}

/// The dot before a machine's name, in its state's colour.
fn dot(view: &ClientView, state: Option<MachineState>, selected: bool) -> Style {
    let s = styles(view);
    if selected {
        return s.selected;
    }
    let p = &view.palette;
    let colour = match state {
        Some(MachineState::Online) => p.green,
        Some(MachineState::Attention) => p.red,
        Some(MachineState::Offline) => p.overlay0,
        Some(_) => p.yellow,
        None => p.overlay0,
    };
    s.base.fg(colour)
}
