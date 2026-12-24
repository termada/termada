//! The navigator's sidebar: its tabs, the search, then one scrolling list.
//! One line map, [`lines`], places everything, so drawing and clicks agree.
//!
//! Adapted from Herdr 0.9.3 (`src/client/shell/sidebar.rs`,
//! `agent_sidebar.rs`, `endpoint_sidebar.rs`, `src/ui/sidebar.rs`;
//! Apache-2.0). Changed: rows come from Termada's navigator model, which
//! adds the Archived group, subagents, and search, in two tabs: the Inbox by
//! section, and Projects.

mod controls;
mod map;
mod paint;
mod rows;
mod update;

use std::ops::Range;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use termada_proto::{StateSource, WorkspaceId};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::bars::Chip;
use super::{fill, put, truncate};
use crate::layout;
use crate::layout::WidthClass;
use crate::navigator::{self, NavRow, Shape};
use crate::theme::{Palette, Status, agent_icon, branch_icon, status_icon};
use crate::view::{ClientView, MachineState, Overlay};
pub use controls::{Tab, buttons, tabs, tools};
use controls::{fold_icon, heading_line};
pub use map::{lines, row_at, row_line, scroll_by};
use paint::{Token, machine_signal};
pub use paint::{draw, draw_tabs};
use termada_proto::attention::Sort;

/// What a click on one of the navigator's buttons does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavTarget {
    /// Type into the search again.
    Search,
    /// Start a chat in the current project, or add a project.
    NewChat,
    /// Start a chat in this project.
    NewChatIn(WorkspaceId),
    /// Open New chat on this machine, by its index in the window's
    /// machines.
    NewChatOn(usize),
    /// Open the short menu: settings, keys, all commands, detach.
    Menu,
    /// Open the settings.
    Settings,
    /// Show the keys.
    Keys,
    /// Collapse the sidebar to the compact strip.
    Collapse,
    /// Bring the sidebar back beside the panes (the switcher of a window
    /// wide enough for it).
    Expand,
    /// Open one of the first line's tabs.
    Tab(Tab),
    /// Restart the agents that save no transcript.
    NotSaving,
    /// Open the filter menu: which agents, machine, and project show.
    FilterMenu,
    /// Open row `n`'s menu, as a right-click does on a desktop (the
    /// phone switcher's `⋯`).
    RowMenu(usize),
    /// Update Termada, as the build notice offers.
    Update,
    /// Try this machine now, by its index in the window's machines: its
    /// heading's word while the window is trying to reach it.
    TryMachine(usize),
}

/// Cells a project row keeps at its right for its `+` button, its fold
/// mark where it folds, and the gap before the scrollbar.
fn new_chat_cols(view: &ClientView) -> u16 {
    if view.width_class == WidthClass::Phone {
        4
    } else {
        6
    }
}

/// The column from which a click on a project's row in a sidebar `width`
/// wide is on its fold mark.
pub fn fold_mark_from(view: &ClientView, width: u16) -> u16 {
    content_width(view, width).saturating_sub(3)
}

/// The `⋯` that opens a row's menu on a phone, which has no right-click.
const ROW_MENU: &str = " ⋯ ";

/// Whether `row` ends in a `⋯` that opens its menu: on a phone, for the
/// rows that have one. A workspace's takes the place of its `×`, whose
/// menu closes it.
fn has_row_menu(view: &ClientView, row: &NavRow) -> bool {
    view.width_class == WidthClass::Phone
        && view.mouse_capture
        && matches!(
            row,
            NavRow::Project { .. }
                | NavRow::Group { .. }
                | NavRow::Session { .. }
                | NavRow::Subagent { .. }
                | NavRow::Archived { .. }
        )
}

/// Cells row `row`'s first line leaves at its right for its `⋯`, beyond
/// what it keeps already.
fn row_menu_room(view: &ClientView, row: &NavRow) -> u16 {
    match row {
        _ if has_row_menu(view, row) => layout::cols(ROW_MENU),
        _ => 0,
    }
}

/// One line of the navigator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Line {
    /// Line `part` of row `row`.
    Row {
        /// The row's index in [`navigator::rows`].
        row: usize,
        /// Which of its lines.
        part: u16,
    },
    /// The blank line before a row, by the row's index.
    Gap(usize),
    /// Line `part` of the build notice's words, over the last line.
    Update { part: usize },
    /// The build notice's button.
    UpdateButton,
    /// Quick actions on the sidebar's last line: settings, keys, and the
    /// menu, beside the collapse button.
    Footer,
    /// The tabs.
    Tabs,
    /// Under the tabs and a blank line: the search, the filter, and `+`.
    Tools,
}

/// One scrolling list: where it is and how far it is scrolled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Body {
    /// Its first line, from the top of the navigator.
    pub top: u16,
    /// Its height.
    pub height: u16,
    /// Lines scrolled past.
    pub offset: u16,
    /// Lines its rows take.
    pub total: u16,
    /// Its first row shown, counted from its first row.
    pub first: usize,
    /// The furthest down `first` goes: from there its last row shows at
    /// the bottom.
    pub last_first: usize,
}

impl Body {
    /// True when its rows do not all fit, so it shows a scrollbar.
    pub fn scrolls(&self) -> bool {
        self.total > self.height
    }
}

/// The navigator laid out: its rows, where each line goes (from the top of
/// its area), and its two lists.
#[derive(Debug, Clone)]
pub struct NavLayout {
    /// [`navigator::rows`].
    pub rows: Vec<NavRow>,
    /// (line, what is there).
    pub lines: Vec<(u16, Line)>,
    /// The list of rows.
    pub body: Body,
}

/// The least sidebar height with a line of quick actions at the bottom.
const FOOTER_FROM: u16 = 12;

/// Where the sidebar is drawn, when shown: beside the panes, or over a
/// phone's screen in its switcher.
pub fn area(view: &ClientView, screen: Rect) -> Option<Rect> {
    if view.width_class == WidthClass::Phone {
        return super::phone::list(view, screen);
    }
    super::regions(view, screen).sidebar
}

/// True for the sidebar beside the panes, which has a separator, an edge
/// to drag, and a collapse button; the phone's switcher fills the screen.
fn docked(view: &ClientView) -> bool {
    view.width_class == WidthClass::Docked
}

/// The columns of a sidebar `width` wide left for its rows: all but the
/// separator, which only the sidebar beside the panes has.
fn content_width(view: &ClientView, width: u16) -> u16 {
    width.saturating_sub(u16::from(docked(view)))
}

/// Fills `area` with the sidebar colour, and with `separator` draws its
/// separator on the right.
pub fn background(buf: &mut Buffer, area: Rect, p: &Palette, separator: bool) {
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            buf[(x, y)].set_bg(p.sidebar_bg);
        }
    }
    if !separator {
        return;
    }
    let rule = Rect {
        x: area.right().saturating_sub(1),
        width: area.width.min(1),
        ..area
    };
    fill(
        buf,
        rule,
        "│",
        Style::new().fg(p.surface_dim).bg(p.sidebar_bg),
    );
}

/// Lines a row takes, without the blank one before it: as its
/// `[ui.sidebar]` layout draws it, else two for an unfolded project that
/// shows its path, two or three for a session's card, else one.
pub fn row_height(view: &ClientView, row: &NavRow) -> u16 {
    if let Some((lines, gap)) = laid_out(view, row) {
        return layout::cells(lines.len()).max(1) + gap;
    }
    match row {
        NavRow::Session {
            shape: Shape::Card,
            pane,
            branch,
            ..
        } => 2 + u16::from(branch.is_some() || rows::open_pr(view, *pane).is_some()),
        NavRow::Project { path: Some(_), .. } => 2,
        _ => 1,
    }
}

/// Blank lines before a row. A phone's short list keeps only those between
/// sections and projects.
fn row_gap(view: &ClientView, row: &NavRow) -> u16 {
    let wide = view.width_class != WidthClass::Phone && laid_out(view, row).is_none();
    u16::from(match row {
        NavRow::Section { gap, .. } | NavRow::Project { gap, .. } => *gap,
        NavRow::Group { .. } => wide,
        NavRow::Session { shape, .. } => wide && *shape == Shape::Card,
        _ => false,
    })
}

/// The widest a plugin view's label shows on its tab.
const VIEW_LABEL_COLS: usize = 12;

/// A layout token's value in a row: its parts, each styled.
type TokenValue<'a> = dyn Fn(&str) -> Vec<(String, Style)> + 'a;

/// A row drawn as its `[ui.sidebar]` layout says: the lines that have a
/// value, each its tokens, and the blank lines after them. `None` for a
/// row drawn Termada's own way: an agent in the Projects order, under
/// its project in one line, or any row with no layout set.
fn laid_out(view: &ClientView, row: &NavRow) -> Option<(Vec<Vec<Token>>, u16)> {
    let ui = &view.config.config.ui;
    let p = &view.palette;
    let indicators = ui.status_indicators;
    let is_current = current(view, row);
    let secondary = Style::new().fg(p.overlay0);
    let strong = if is_current {
        Style::new().fg(p.text).add_modifier(Modifier::BOLD)
    } else {
        Style::new().fg(p.subtext0)
    };
    let branch_style = Style::new().fg(if is_current { p.mauve } else { p.overlay0 });
    let text = |text: String, style: Style| vec![(text, style)];
    // A `$name` token: the value a plugin reported under that name.
    let reported = |kept: Option<&termada_proto::Tokens>, token: &str| {
        let value = token
            .strip_prefix('$')
            .and_then(|name| termada_proto::token_value(kept?, name, termada_proto::now_ms()));
        text(value.unwrap_or_default().to_owned(), secondary)
    };
    let (layout, value): (_, Box<TokenValue>) = match row {
        NavRow::Session {
            pane,
            status,
            title,
            machine,
            workspace,
            agent,
            word,
            level: 0,
            ..
        } => {
            let layout = ui.sidebar_agents.as_ref()?;
            let pane_model = view.model.panes.get(pane);
            let terminal_title = view
                .screens
                .get(pane)
                .and_then(|s| s.title.clone())
                .unwrap_or_else(|| title.clone());
            let colour = match status {
                Status::Idle | Status::Unknown => p.overlay0,
                other => p.status(*other),
            };
            let icon = agent_icon(*status, view.effective_icons(), indicators);
            (
                layout.rows_for(agent.as_deref()),
                Box::new(move |token: &str| match token {
                    "state_icon" => text(icon.into(), Style::new().fg(colour)),
                    "state_text" if !word.is_empty() => text(word.clone(), secondary),
                    "state_text" => {
                        text(crate::theme::status_text(*status).to_lowercase(), secondary)
                    }
                    "machine" => text(machine.clone().unwrap_or_default(), secondary),
                    "workspace" => text(workspace.clone(), secondary),
                    "tab" => text(
                        pane_model
                            .and_then(|m| view.model.tabs.get(&m.tab))
                            .map(|t| view.tab_label(t))
                            .unwrap_or_default(),
                        secondary,
                    ),
                    "pane" => text(
                        pane_model.and_then(|m| m.label.clone()).unwrap_or_default(),
                        strong,
                    ),
                    "agent" => text(agent.clone().unwrap_or_default(), strong),
                    "terminal_title" => text(terminal_title.clone(), strong),
                    "terminal_title_stripped" => text(stripped(&terminal_title).to_owned(), strong),
                    other => reported(view.model.session_in(*pane).map(|s| &s.tokens), other),
                }),
            )
        }
        NavRow::Project {
            id,
            label,
            status,
            branch,
            behind,
            ahead,
            ..
        } => {
            let layout = ui.sidebar_spaces.as_ref()?;
            let icon = branch_icon(view.effective_icons());
            (
                layout.rows.as_slice(),
                Box::new(move |token: &str| match token {
                    "state_icon" => text(
                        status_icon(*status, indicators).into(),
                        Style::new().fg(p.status(*status)),
                    ),
                    "state_text" => {
                        text(crate::theme::status_text(*status).to_lowercase(), secondary)
                    }
                    "workspace" => text(label.clone(), strong),
                    "branch" => text(
                        branch
                            .as_deref()
                            .map(|b| format!("{icon} {b}"))
                            .unwrap_or_default(),
                        branch_style,
                    ),
                    "git_status" => [(*ahead, "↑", p.green), (*behind, "↓", p.red)]
                        .into_iter()
                        .filter(|(n, _, _)| *n > 0)
                        .map(|(n, mark, colour)| (format!("{mark}{n}"), Style::new().fg(colour)))
                        .collect(),
                    other => reported(view.model.workspaces.get(id).map(|w| &w.tokens), other),
                }),
            )
        }
        _ => return None,
    };
    let gap = match row {
        NavRow::Project { .. } => ui.sidebar_spaces.as_ref()?.row_gap,
        _ => ui.sidebar_agents.as_ref()?.row_gap,
    };
    let lines = layout
        .iter()
        .map(|tokens| {
            // Values apart by ` · `, but one space after the state's icon
            // and between the parts of one value.
            let mut out: Vec<Token> = Vec::new();
            let mut after_icon = false;
            for token in tokens {
                let parts = value(&token.name);
                for (i, (text, style)) in
                    parts.into_iter().filter(|(t, _)| !t.is_empty()).enumerate()
                {
                    let sep = match (out.is_empty(), i > 0 || after_icon) {
                        (true, _) => "",
                        (false, true) => " ",
                        (false, false) => " · ",
                    };
                    out.push(Token {
                        fixed: matches!(token.name.as_str(), "state_icon" | "git_status"),
                        style: restyled(style, token),
                        text,
                        sep,
                    });
                    after_icon = token.name == "state_icon";
                }
            }
            out
        })
        .filter(|tokens| !tokens.is_empty())
        .collect();
    Some((lines, gap))
}

/// `style` with what `token` changes of it.
fn restyled(style: Style, token: &termada_config::RowToken) -> Style {
    let mut style = match token.fg.as_deref().and_then(crate::theme::parse_colour) {
        Some(fg) => style.fg(fg),
        None => style,
    };
    for (on, modifier) in [(token.bold, Modifier::BOLD), (token.dim, Modifier::DIM)] {
        style = match on {
            Some(true) => style.add_modifier(modifier),
            Some(false) => style.remove_modifier(modifier),
            None => style,
        };
    }
    style
}

/// A terminal title without one leading activity mark or spinner frame
/// and the space after it.
fn stripped(title: &str) -> &str {
    let mut chars = title.chars();
    let Some(first) = chars.next() else {
        return title;
    };
    let spinner = ('\u{2800}'..='\u{28ff}').contains(&first) || "✳✶✻✽✢✦·*●○◐◑◒◓⏺".contains(first);
    let rest = chars.as_str();
    if spinner && rest.starts_with(char::is_whitespace) {
        rest.trim_start()
    } else {
        title
    }
}

/// The highlighted row: the cursor while the navigator has the keys, else
/// the focused pane's row, else the shown project's.
pub fn highlight(view: &ClientView, rows: &[NavRow]) -> Option<usize> {
    if view.overlay == Some(Overlay::Navigator) {
        return (!rows.is_empty()).then(|| view.nav.cursor.min(rows.len() - 1));
    }
    current_row(view, rows)
}

/// The focused pane's row, else the shown project's.
pub fn current_row(view: &ClientView, rows: &[NavRow]) -> Option<usize> {
    rows.iter()
        .position(|r| matches!(r, NavRow::Session { .. }) && current(view, r))
        .or_else(|| {
            let shown = view.workspace?;
            let heading = |ws: WorkspaceId| {
                rows.iter()
                    .position(|r| matches!(r, NavRow::Project { id, .. } if *id == ws))
            };
            // A worktree that lists agents has no row of its own.
            heading(shown).or_else(|| {
                crate::projects::families(view)
                    .into_iter()
                    .find(|family| family.contains(&shown))?
                    .into_iter()
                    .find_map(heading)
            })
        })
}

/// True for the shown project's row and the focused pane's row.
fn current(view: &ClientView, row: &NavRow) -> bool {
    match row {
        NavRow::Project { id, .. } => view.workspace == Some(*id),
        NavRow::Session { pane, .. } => view.focused() == Some(*pane),
        _ => false,
    }
}
