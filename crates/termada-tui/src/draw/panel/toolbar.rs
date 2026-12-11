//! The panel's tabs, scope buttons and toolbar.

use super::*;

pub(in crate::draw) fn tab_line(buf: &mut Buffer, area: Rect, p: &Palette, panel: &Panel) {
    let style = if panel.focused {
        popup::styles(p).selected
    } else {
        Style::new().add_modifier(Modifier::BOLD)
    };
    let mut end = 0;
    for (tab, from, _) in tab_columns_for(panel) {
        let style = if tab == panel.tab { style } else { dim() };
        let label = panel.tab_label(tab);
        end = put(buf, area, from, &format!(" {label} "), style);
    }
    if panel.tab == PanelTab::Diff && panel.loading && panel.reply.is_some() {
        put(buf, area, end + 1, "refreshing…", dim());
    }
    let (close, _) = close_columns(area);
    put(
        buf,
        area,
        close,
        " × ",
        Style::new().add_modifier(Modifier::BOLD),
    );
}

/// The columns of the `×` that closes the panel, from the panel's left
/// edge.
pub fn close_columns(area: Rect) -> (u16, u16) {
    (area.width.saturating_sub(3), area.width)
}

/// Each tab's columns on the tab line for `panel`, from the panel's left
/// edge: its first column and the one after its label. `PR #N` is included
/// only while inspecting a pull request.
pub fn tab_columns_for(panel: &Panel) -> Vec<(PanelTab, u16, u16)> {
    let mut col = 1u16;
    panel
        .tabs()
        .into_iter()
        .map(|tab| {
            let label = panel.tab_label(tab);
            let width = layout::cells(label.width() + 2);
            let span = (tab, col, col + width);
            col += width + 1;
            span
        })
        .collect()
}

/// Columns of the always-visible tabs (`Diff`, `Files`, `Processes`).
pub fn tab_columns() -> Vec<(PanelTab, u16, u16)> {
    let mut col = 1u16;
    PanelTab::ALL
        .into_iter()
        .map(|tab| {
            let width = layout::cells(tab.label().width() + 2);
            let span = (tab, col, col + width);
            col += width + 1;
            span
        })
        .collect()
}

/// Longest branch name shown on the Branch scope button before truncation.
const BRANCH_NAME_MAX: usize = 24;

/// What the scope button says: `Latest turn`, `Turn 3`, `Uncommitted`,
/// `<branch> vs <base>` (or `Changes vs <base>` when the branch is unknown).
pub fn scope_label(view: &ClientView, panel: &Panel) -> String {
    match panel.scope {
        DiffScope::Turn(_) if panel.follow => "Latest turn".into(),
        DiffScope::Turn(id) => {
            let number = view.model.turns.get(&id).map_or(0, |t| t.number);
            format!("Turn {number}")
        }
        DiffScope::Session => "All turns".into(),
        DiffScope::Uncommitted => "Uncommitted".into(),
        DiffScope::Branch => {
            let base = branch_base(view, panel);
            match branch_name(view, panel) {
                Some(branch) => {
                    let short = super::super::truncate(&branch, BRANCH_NAME_MAX);
                    format!("{short} vs {base}")
                }
                None => format!("Changes vs {base}"),
            }
        }
    }
}

/// The current branch name for `panel`'s pane, when known from the chat card
/// or git watcher.
fn branch_name(view: &ClientView, panel: &Panel) -> Option<String> {
    view.facts
        .get(&panel.pane)
        .and_then(|f| f.status())
        .and_then(|s| s.branch.clone())
        .or_else(|| view.model.pane_git.get(&panel.pane).cloned())
        .or_else(|| {
            let ws = view.model.workspace_of(panel.pane)?;
            view.model.git.get(&ws).map(|g| g.branch.clone())
        })
        .filter(|b| !b.is_empty())
}

/// The longest worktree name the worktree button shows.
pub(in crate::draw) const WORKTREE_NAME_MAX: usize = 24;

/// What the worktree button says: the folder name of the worktree shown,
/// else of the one picked, else of the agent's folder.
pub fn worktree_label(view: &ClientView, panel: &Panel) -> String {
    let shown = crate::control::shown_top(panel)
        .or_else(|| view.model.panes.get(&panel.pane).map(|p| p.cwd.clone()));
    let name = shown.map_or_else(
        || "worktree".to_owned(),
        |top| crate::control::worktree_name(&top),
    );
    super::super::truncate(&name, WORKTREE_NAME_MAX)
}

/// The worktree button's columns, from the panel's left edge: none (an
/// empty span) while there is no other worktree or agent to pick.
pub fn worktree_button(view: &ClientView, panel: &Panel) -> (u16, u16) {
    if !crate::control::worktree_choice(view, panel) {
        return (1, 1);
    }
    let width = layout::cells(worktree_label(view, panel).width() + 6);
    (1, 1 + width)
}

/// The scope button's columns, from the panel's left edge, after the
/// worktree button when it shows.
pub fn scope_button(view: &ClientView, panel: &Panel) -> (u16, u16) {
    let from = match worktree_button(view, panel) {
        (from, to) if from == to => from,
        (_, to) => to + 1,
    };
    let width = layout::cells(scope_label(view, panel).width() + 4);
    (from, from + width)
}

/// A button at the right of the Diff tab's header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    /// Opens every file, or closes them all; shorter as the panel narrows.
    FoldAll(Fit),
    /// Shows the diff in one column, or side by side.
    Layout(DiffMode),
}

/// How much of a button's label fits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    /// Every word.
    Full,
    /// Its verb alone.
    Short,
    /// Its glyph and a word, where nothing longer fits.
    Least,
}

impl Tool {
    /// The label, with the glyphs a file heading shows open and closed.
    pub(in crate::draw) fn label(self, panel: &Panel) -> &'static str {
        match self {
            Self::FoldAll(Fit::Full) if panel.all_open => " ▸ Collapse all ",
            Self::FoldAll(Fit::Full) => " ▾ Expand all ",
            Self::FoldAll(Fit::Short) if panel.all_open => " ▸ Collapse ",
            Self::FoldAll(Fit::Short) => " ▾ Expand ",
            Self::FoldAll(Fit::Least) if panel.all_open => " ▸ All ",
            Self::FoldAll(Fit::Least) => " ▾ All ",
            Self::Layout(DiffMode::Unified) => " Unified ",
            Self::Layout(DiffMode::SideBySide) => " Split ",
        }
    }

    pub(in crate::draw) fn width(self, panel: &Panel) -> u16 {
        layout::cells(self.label(panel).width())
    }
}

/// One thing the header says after its buttons.
#[derive(Debug)]
pub(in crate::draw) struct Part {
    pub(in crate::draw) text: String,
    pub(in crate::draw) style: Style,
    /// 0 for what must show if anything does; higher goes first when short
    /// of room.
    pub(in crate::draw) rank: u8,
}

/// Ranks at or under this must fit before a fuller set of buttons is
/// chosen over a leaner one.
pub(in crate::draw) const MUST_SHOW: u8 = 1;

/// A header button and its columns, `from..to`.
pub type Placed = (Tool, u16, u16);

/// The Diff tab's header row laid out: each button and each part shown,
/// with its columns from the panel's left edge. Drawing and clicks both
/// read it.
#[derive(Debug)]
pub struct Toolbar {
    pub tools: Vec<Placed>,
    pub(in crate::draw) parts: Vec<(Part, u16)>,
}

/// Lays out the header in `width` columns: the fullest set of buttons
/// that leaves room for every part ranked `MUST_SHOW` or under, then as
/// many parts as fit, the lowest ranks first, in their own order.
pub fn toolbar(view: &ClientView, panel: &Panel, width: u16) -> Toolbar {
    let (_, scope_end) = scope_button(view, panel);
    let parts = header_parts(view, panel);
    let fold = Tool::FoldAll;
    let layouts = [DiffMode::Unified, DiffMode::SideBySide].map(Tool::Layout);
    let sets: Vec<Vec<Tool>> = if panel.rows.is_empty() {
        vec![Vec::new()]
    } else {
        // Two sides need a panel wide enough to show them.
        let wide = (width >= TREE_MIN).then(|| [layouts.to_vec(), vec![fold(Fit::Full)]].concat());
        wide.into_iter()
            .chain([Fit::Full, Fit::Short, Fit::Least].map(|f| vec![fold(f)]))
            .chain([Vec::new()])
            .collect()
    };
    let right = width.saturating_sub(1);
    let laid: Vec<(Vec<Placed>, Vec<bool>)> = sets
        .into_iter()
        .filter_map(|set| {
            let tools = place_from(right, &set, panel)?;
            // The parts stop a column short of the first button.
            let limit = tools
                .first()
                .map_or(width, |(_, from, _)| from.saturating_sub(1));
            let room = limit.checked_sub(scope_end + 1)?;
            Some((tools, fit(&parts, room)))
        })
        .collect();
    let must = |shown: &[bool]| {
        parts
            .iter()
            .zip(shown)
            .all(|(part, shown)| *shown || part.rank > MUST_SHOW)
    };
    let (tools, shown) = laid
        .iter()
        .find(|(_, shown)| must(shown))
        .or(laid.last())
        .cloned()
        .unwrap_or_default();
    let mut col = scope_end + 1;
    let parts = parts
        .into_iter()
        .zip(shown)
        .filter_map(|(part, shown)| shown.then_some(part))
        .enumerate()
        .map(|(i, part)| {
            if i > 0 {
                col += 3;
            }
            let at = col;
            col += layout::cells(part.text.width());
            (part, at)
        })
        .collect();
    Toolbar { tools, parts }
}

/// `set` placed side by side in its order, ending at column `right`, with
/// a gap before the fold button; `None` when it does not fit.
pub(in crate::draw) fn place_from(right: u16, set: &[Tool], panel: &Panel) -> Option<Vec<Placed>> {
    let gap = |i: usize, tool: &Tool| u16::from(i > 0 && matches!(tool, Tool::FoldAll(_)));
    let total: u16 = set
        .iter()
        .enumerate()
        .map(|(i, tool)| gap(i, tool) + tool.width(panel))
        .sum();
    let mut col = right.checked_sub(total)?;
    Some(
        set.iter()
            .enumerate()
            .map(|(i, tool)| {
                col += gap(i, tool);
                let placed = (*tool, col, col + tool.width(panel));
                col = placed.2;
                placed
            })
            .collect(),
    )
}

/// Which of `parts` fit in `room` columns, ` · ` between them: the lowest
/// ranks first, and earlier parts first within a rank.
pub(in crate::draw) fn fit(parts: &[Part], room: u16) -> Vec<bool> {
    let mut order: Vec<usize> = (0..parts.len()).collect();
    order.sort_by_key(|&i| parts[i].rank);
    let mut shown = vec![false; parts.len()];
    let mut used = 0usize;
    for i in order {
        let sep = if used == 0 { 0 } else { 3 };
        let width = parts[i].text.width();
        if used + sep + width <= usize::from(room) {
            used += sep + width;
            shown[i] = true;
        }
    }
    shown
}

/// True when a branch answer found no base to compare against: the chosen
/// one does not resolve, or none was found. Outside a repository there is
/// no `top`, and no base to pick.
pub fn base_missing(reply: &DiffReply) -> bool {
    reply.problem.is_some() && reply.top.is_some()
}

/// What the header says after its buttons, in order: the turn followed,
/// the counts, how many files were viewed, and for a turn how long it
/// took, how it ended, its checks, and a restore.
pub(in crate::draw) fn header_parts(view: &ClientView, panel: &Panel) -> Vec<Part> {
    let part = |text: String, style: Style, rank: u8| Part { text, style, rank };
    let mut parts = Vec::new();
    let reply = panel.reply.as_ref().filter(|r| r.problem.is_none());
    let turn = match panel.scope {
        DiffScope::Turn(id) => view.model.turns.get(&id),
        _ => None,
    };
    // Latest turn says which turn that is.
    if let Some(turn) = turn.filter(|_| panel.follow) {
        let bold = Style::new().add_modifier(Modifier::BOLD);
        parts.push(part(format!("Turn {}", turn.number), bold, 2));
    }
    // Before the first answer, the turn's own counts; an answer with a
    // problem has none.
    let counts = match (reply, turn) {
        (Some(r), _) => Some(r.view.files.iter().fold((0, 0, 0), |(n, a, d), f| {
            (n + 1, a + f.added, d + f.removed)
        })),
        (None, Some(t)) if panel.reply.is_none() => {
            let place = view
                .model
                .panes
                .get(&panel.pane)
                .and_then(|p| t.followed_place(&p.cwd));
            place.and_then(|p| p.files.as_ref()).map(|files| {
                files.iter().fold((0, 0, 0), |(n, a, d), f| {
                    (n + 1, a + f.added, d + f.removed)
                })
            })
        }
        (None, _) => None,
    };
    if let Some((files, added, removed)) = counts {
        parts.push(part(
            format!("{files} file{}", plural(files)),
            Style::new(),
            1,
        ));
        parts.push(part(format!("+{added} −{removed}"), Style::new(), 1));
    }
    let (viewed, shown) = panel.viewed_count();
    if viewed > 0 && reply.is_some() {
        let green = Style::new().fg(Color::Green);
        parts.push(part(format!("{viewed}/{shown} viewed"), green, 2));
    }
    if view.review_hide_whitespace {
        let dim = Style::new().fg(Color::DarkGray);
        parts.push(part("no whitespace".into(), dim, 0));
    }
    if let Some(turn) = turn {
        let ended = turn.ended_ms.unwrap_or(view.now_ms);
        parts.push(part(duration(ended - turn.started_ms), Style::new(), 3));
        let (state, colour) = match turn.outcome {
            None => ("running", Color::Yellow),
            Some(TurnOutcome::Finished) => ("finished", Color::Green),
            Some(TurnOutcome::Interrupted) => ("interrupted", Color::DarkGray),
            Some(TurnOutcome::Failed) => ("failed", Color::Red),
        };
        parts.push(part(state.into(), Style::new().fg(colour), 0));
        for (label, passed) in check_labels(turn) {
            let colour = if passed { Color::Green } else { Color::Red };
            parts.push(part(label, Style::new().fg(colour), 0));
        }
        let shown = crate::control::shown_top(panel);
        let restored_here = turn
            .restored
            .as_ref()
            .is_some_and(|r| shown.as_ref().is_none_or(|top| *top == r.point.top));
        if restored_here {
            let yellow = Style::new().fg(Color::Yellow);
            parts.push(part("restored".into(), yellow, 0));
        }
    }
    parts
}

/// The header: the worktree and scope buttons, what the scope holds, and
/// the buttons at the right.
pub(in crate::draw) fn header(buf: &mut Buffer, area: Rect, view: &ClientView, panel: &Panel) {
    let p = &view.palette;
    let mut button = Style::new().fg(p.text).bg(p.surface0);
    if panel.focused {
        button = button.add_modifier(Modifier::BOLD);
    }
    let (at, end) = worktree_button(view, panel);
    if at < end {
        put(
            buf,
            area,
            at,
            &format!(" ⌂ {} ▾ ", worktree_label(view, panel)),
            button,
        );
    }
    let (from, _) = scope_button(view, panel);
    put(
        buf,
        area,
        from,
        &format!(" {} ▾ ", scope_label(view, panel)),
        button,
    );
    let bar = toolbar(view, panel, area.width);
    for (tool, from, _) in &bar.tools {
        let on = match tool {
            Tool::FoldAll(_) => true,
            Tool::Layout(mode) => *mode == panel.mode,
        };
        let style = if on { button } else { dim().bg(p.surface0) };
        put(buf, area, *from, tool.label(panel), style);
    }
    for (i, (part, at)) in bar.parts.iter().enumerate() {
        if i > 0 {
            put(buf, area, at - 3, " · ", dim());
        }
        put(buf, area, *at, &part.text, part.style);
    }
}

/// The newest test and lint result of a turn, as `✓ tests` or `✗ lint`,
/// and whether it passed; tests first.
pub(in crate::draw) fn check_labels(turn: &Turn) -> Vec<(String, bool)> {
    [(CheckKind::Test, "tests"), (CheckKind::Lint, "lint")]
        .into_iter()
        .filter_map(|(kind, name)| {
            let check = turn.latest_check(kind)?;
            let mark = if check.passed() { '✓' } else { '✗' };
            Some((format!("{mark} {name}"), check.passed()))
        })
        .collect()
}

/// `45 s`, `3 min`, `2 h 5 min`.
pub(in crate::draw) fn duration(ms: i64) -> String {
    let secs = ms.max(0) / 1000;
    match secs {
        0..60 => format!("{secs} s"),
        60..3600 => format!("{} min", secs / 60),
        _ => format!("{} h {} min", secs / 3600, secs / 60 % 60),
    }
}

pub(in crate::draw) fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// `text` wrapped to `area` and centred in it, so a long message shows
/// whole.
pub(in crate::draw) fn centred(buf: &mut Buffer, area: Rect, text: &str, style: Style) {
    centred_lines(buf, area, &[(text, style)]);
}

/// Each of `parts` wrapped to `area` less a column each side, every row
/// centred, and the whole block centred top to bottom; a block taller
/// than `area` keeps its first rows.
pub(in crate::draw) fn centred_lines(buf: &mut Buffer, area: Rect, parts: &[(&str, Style)]) {
    let room = area.width.saturating_sub(2).max(1);
    let rows: Vec<(String, Style)> = parts
        .iter()
        .flat_map(|(text, style)| {
            // An empty part is a blank row between the others.
            let rows = if text.is_empty() {
                vec![String::new()]
            } else {
                wrap_text(text, room)
            };
            rows.into_iter()
                .map(move |row| (row.trim_end().to_owned(), *style))
        })
        .collect();
    let top = area.height.saturating_sub(layout::cells(rows.len())) / 2;
    for ((text, style), y) in rows.iter().zip(area.y + top..area.bottom()) {
        let line = Rect {
            y,
            height: 1,
            ..area
        };
        let width = layout::cells(text.width());
        put(
            buf,
            line,
            area.width.saturating_sub(width) / 2,
            text,
            *style,
        );
    }
}
