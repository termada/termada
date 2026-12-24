//! How each kind of row in the navigator is drawn.

use termada_proto::{PaneId, TrackedPr};

use super::*;

/// What every row kind's drawing shares, worked out once per row.
#[derive(Clone, Copy)]
pub(super) struct Look {
    pub(super) p: Palette,
    pub(super) indicators: termada_config::StatusIndicators,
    pub(super) is_current: bool,
    pub(super) secondary: Style,
    /// Columns its text starts in, under the headings it is under.
    pub(super) under: u16,
    pub(super) line: Rect,
}

pub(super) fn machine(look: Look, buf: &mut Buffer, view: &ClientView, row: &NavRow, part: u16) {
    let Look { p, line, .. } = look;
    let (NavRow::Machine { name, state }, _) = (row, part) else {
        return;
    };
    // A machine's row: its name, and on the right how a paired machine's connection stands, before the
    // `+` of a machine this window can start chats on.
    let line = if view.machines.iter().any(|m| m.name == *name) {
        Rect {
            width: line.width.saturating_sub(new_chat_cols(view)),
            ..line
        }
    } else {
        line
    };
    let (signal, colour) = machine_signal(*state, &p);
    let signal_width = layout::cols(signal).min(line.width);
    let room = line.width.saturating_sub(signal_width + 1);
    put(
        buf,
        Rect {
            width: room,
            ..line
        },
        0,
        &truncate(&format!(" {name}"), usize::from(room)),
        Style::new().fg(p.text).add_modifier(Modifier::BOLD),
    );
    put(
        buf,
        line,
        line.width - signal_width,
        signal,
        Style::new().fg(colour),
    );
}

pub(super) fn section(look: Look, buf: &mut Buffer, view: &ClientView, row: &NavRow) {
    let NavRow::Section {
        section,
        count,
        folded,
        ..
    } = row
    else {
        return;
    };
    let p = &view.palette;
    let colour = match section {
        navigator::Section::Working => p.status(Status::Working),
        _ => p.text,
    };
    let label = (section.label(), *count, colour);
    heading_line(buf, look.line, view, label, *folded);
}

/// The column a project's name starts at.
const NAME_COL: u16 = 1;

/// The column of what stands under a project's name.
const UNDER_COL: u16 = 3;

/// The colour a name always has.
fn name_colour(p: &Palette, name: &str) -> Color {
    let colours = [p.teal, p.mauve, p.peach, p.blue, p.green, p.yellow, p.red];
    let hash = name
        .bytes()
        .fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(b.into()));
    colours[hash % colours.len()]
}

/// The colour of the line down the side of a group's chats, for one of
/// their rows.
pub(super) fn group_rail(view: &ClientView, row: &NavRow) -> Option<Color> {
    let (NavRow::Session { pane, level, .. } | NavRow::Subagent { pane, level, .. }) = row else {
        return None;
    };
    // In Projects, a row's level is its project's.
    if *level == 0 || view.nav.sort == termada_proto::attention::Sort::Manual {
        return None;
    }
    let group = view.model.session_in(*pane)?.group.as_ref()?;
    Some(name_colour(&view.palette, &group.name))
}

/// The column `row`'s highlight starts at: past its group's line.
pub(super) fn fill_from(view: &ClientView, row: &NavRow) -> u16 {
    if group_rail(view, row).is_some() {
        2
    } else {
        0
    }
}

pub(super) fn project_detail(look: Look, buf: &mut Buffer, row: &NavRow, part: u16) {
    let Look {
        secondary, line, ..
    } = look;
    let (NavRow::Project { path, .. }, 1) = (row, part) else {
        return;
    };
    let room = usize::from(line.width.saturating_sub(NAME_COL + 1));
    let path = path.as_deref().unwrap_or_default();
    put(
        buf,
        line,
        NAME_COL,
        &navigator::shorten_middle(path, room),
        secondary,
    );
}

/// A project's fold mark, at the end of its row; none when it lists nothing,
/// or on a phone, where projects never fold.
pub(super) fn fold_mark(
    buf: &mut Buffer,
    line: Rect,
    view: &ClientView,
    row: &NavRow,
    style: Style,
) {
    let NavRow::Project {
        holds: true,
        folded,
        ..
    } = row
    else {
        return;
    };
    if view.width_class != WidthClass::Phone {
        let mark = fold_icon(view, *folded);
        put(buf, line, line.width.saturating_sub(2), mark, style);
    }
}

/// A project's badge and name; folded, how many chats it hides and the
/// state of the most urgent. A checkout without chats shows its branch or
/// machine under its project.
pub(super) fn project_title(
    look: Look,
    buf: &mut Buffer,
    view: &ClientView,
    row: &NavRow,
    part: u16,
) {
    let Look {
        p, secondary, line, ..
    } = look;
    let (
        NavRow::Project {
            label,
            status,
            machine,
            nested,
            folded,
            count,
            ..
        },
        0,
    ) = (row, part)
    else {
        return;
    };
    fold_mark(buf, line, view, row, Style::new().fg(p.overlay1));
    // The project's `+` button and fold mark take the last cells.
    let mut right = line.width.saturating_sub(new_chat_cols(view));
    if *folded && *count > 0 {
        let count = count.to_string();
        right = right.saturating_sub(layout::cols(&count));
        put(buf, line, right, &count, secondary);
        if !matches!(status, Status::Idle | Status::Unknown) {
            right = right.saturating_sub(2);
            put(buf, line, right, "●", Style::new().fg(p.status(*status)));
        }
    }
    let (at, name, style) = if *nested {
        let icon = branch_icon(view.effective_icons());
        (UNDER_COL, format!("{icon} {label}"), secondary)
    } else {
        let style = Style::new().fg(p.text).add_modifier(Modifier::BOLD);
        (NAME_COL, label.clone(), style)
    };
    if let Some((machine, state)) = machine {
        // Grey while it answers; a machine not answering says so in its
        // colour, with its mark.
        let (mark, colour) = match state {
            None | Some(MachineState::Online | MachineState::Newer) => ("", p.overlay0),
            Some(MachineState::Connecting | MachineState::Reconnecting) => ("◐ ", p.yellow),
            Some(MachineState::Updating) => ("◐ ", p.accent),
            Some(MachineState::Offline) => ("○ ", p.overlay0),
            Some(MachineState::Attention) => ("! ", p.red),
        };
        // Shown only when the name still fits whole beside it.
        let tag = format!("{mark}{machine}");
        let start = right.saturating_sub(1 + layout::cols(&tag));
        if start > at + layout::cols(&name) && *machine != *label {
            put(buf, line, start, &tag, Style::new().fg(colour));
            right = start;
        }
    }
    let room = usize::from(right.saturating_sub(at + 1));
    put(buf, line, at, &truncate(&name, room), style);
}

pub(super) fn more(look: Look, buf: &mut Buffer, row: &NavRow) {
    let NavRow::More { hidden, .. } = row else {
        return;
    };
    let text = format!("Show {hidden} more");
    put(buf, look.line, UNDER_COL, &text, look.secondary);
}

/// A group's name after a mark in its colour, its chats counted on the
/// right; folded, its most urgent chat's state before the count.
pub(super) fn group(look: Look, buf: &mut Buffer, view: &ClientView, row: &NavRow) {
    let Look {
        p,
        indicators,
        secondary,
        line,
        ..
    } = look;
    let NavRow::Group {
        name,
        count,
        folded,
        status,
        ..
    } = row
    else {
        return;
    };
    let mark = fold_icon(view, *folded);
    let count = count.to_string();
    let fold_at = line.width.saturating_sub(2);
    put(buf, line, fold_at, mark, Style::new().fg(p.overlay1));
    let mut right = fold_at.saturating_sub(layout::cols(&count) + 1);
    put(buf, line, right, &count, secondary);
    if *folded && !matches!(status, Status::Idle | Status::Unknown) {
        let icon = agent_icon(*status, view.effective_icons(), indicators);
        right = right.saturating_sub(layout::cols(icon) + icon_gap(view, true));
        put(buf, line, right, icon, Style::new().fg(p.status(*status)));
    }
    put(buf, line, 1, "◆", Style::new().fg(name_colour(&p, name)));
    put(
        buf,
        line,
        3,
        &truncate(name, usize::from(right.saturating_sub(4))),
        Style::new().fg(p.text).add_modifier(Modifier::BOLD),
    );
}

/// Cells between a state's icon, when `icon`, or other text and what
/// follows: a Nerd icon before a space takes two in the terminal.
fn icon_gap(view: &ClientView, icon: bool) -> u16 {
    1 + u16::from(icon && view.effective_icons() == termada_config::Icons::Nerd)
}

pub(super) fn settled(look: Look, buf: &mut Buffer, view: &ClientView, row: &NavRow) {
    let Look {
        secondary, line, ..
    } = look;
    let NavRow::Settled { count, folded, .. } = row else {
        return;
    };
    let mark = fold_icon(view, *folded);
    let text = format!("{count} settled");
    put(buf, line, UNDER_COL, &text, secondary);
    put(buf, line, line.width.saturating_sub(2), mark, secondary);
}

/// Draws a session's state at the right of `line`: its icon and word while
/// it waits on the user, failed or finished unseen, its icon and age while
/// it works, else, once seen, its age alone. The word gives way when it would leave under
/// `title_cols` columns. A state read off the screen, a best guess, starts
/// with `~`. Returns the column it starts at.
fn state(look: Look, buf: &mut Buffer, view: &ClientView, row: &NavRow, title_cols: u16) -> u16 {
    let Look {
        p,
        indicators,
        line,
        ..
    } = look;
    let NavRow::Session {
        pane,
        status,
        word,
        at_ms,
        aged,
        unread,
        shape,
        ..
    } = row
    else {
        return line.width;
    };
    if let Some((mark, colour)) = super::super::saving::mark(view, *pane) {
        let at = line.width.saturating_sub(layout::cols(&mark) + 1);
        put(buf, line, at, &mark, Style::new().fg(colour));
        return at;
    }
    let seen = *status == Status::Done && !unread;
    let resting = seen || matches!(status, Status::Idle | Status::Unknown);
    // What still runs, such as `2 shells`, where there is room.
    let counted = *shape == Shape::Card && word != crate::theme::status_word(*status);
    let icon = agent_icon(*status, view.effective_icons(), indicators);
    let guess = view
        .model
        .session_in(*pane)
        .is_some_and(|s| s.state_source == StateSource::ScreenGuess);
    let guess = if guess { "~" } else { "" };
    let alone = line.width.saturating_sub(layout::cols(icon) + 1);
    let text = if (!aged && !seen) || *unread || counted {
        let taken = layout::cols(word) + icon_gap(view, true) + 1;
        if *aged && !resting && alone.saturating_sub(taken) < title_cols {
            let at = alone.saturating_sub(icon_gap(view, true) - 1);
            put(buf, line, at, icon, Style::new().fg(p.status(*status)));
            return at;
        }
        format!("{guess}{word}")
    } else {
        format!("{guess}{}", navigator::age(view.now_ms, *at_ms))
    };
    let colour = Style::new().fg(if resting {
        p.overlay0
    } else {
        p.status(*status)
    });
    let text_at = line.width.saturating_sub(layout::cols(&text) + 1);
    put(buf, line, text_at, &text, colour);
    if resting {
        return text_at;
    }
    let at = text_at.saturating_sub(layout::cols(icon) + icon_gap(view, true));
    put(buf, line, at, icon, colour);
    at
}

/// Draws line `part` of a session's row in its [`Shape`].
pub(super) fn session(look: Look, buf: &mut Buffer, view: &ClientView, row: &NavRow, part: u16) {
    let Look {
        p,
        is_current,
        secondary,
        under,
        line,
        ..
    } = look;
    let NavRow::Session {
        pane,
        title,
        unread,
        fork,
        machine,
        workspace,
        branch,
        shape,
        ..
    } = row
    else {
        return;
    };
    // A card's fill marks it alone, where the theme has one.
    if is_current && (*shape != Shape::Card || p.active_row_bg == Color::Reset) {
        put(
            buf,
            line,
            fill_from(view, row),
            "▎",
            Style::new().fg(p.accent),
        );
    }
    let title_style = if is_current || *unread {
        Style::new().fg(p.text).add_modifier(Modifier::BOLD)
    } else {
        Style::new().fg(p.subtext0)
    };
    let title = if *fork {
        format!("↳ {title}")
    } else {
        title.clone()
    };
    let left = 1 + under;
    let put_title = |buf: &mut Buffer, at: u16, end: u16| {
        let room = usize::from(end.saturating_sub(at));
        put(buf, line, at, &truncate(&title, room), title_style)
    };
    match (shape, part) {
        (Shape::Card, 0) => {
            let end = state(look, buf, view, row, 0).saturating_sub(1);
            let place: Vec<&str> = [Some(workspace.as_str()), machine.as_deref()]
                .into_iter()
                .flatten()
                .collect();
            let room = usize::from(end.saturating_sub(left));
            put(
                buf,
                line,
                left,
                &truncate(&place.join(" · "), room),
                Style::new().fg(p.overlay1),
            );
        }
        (Shape::Card, 1) => {
            put_title(buf, left, line.width.saturating_sub(1));
        }
        (Shape::Card, _) => {
            // The branch, cut to leave the pull request whole.
            let pr = open_pr(view, *pane);
            let mut end = line.width.saturating_sub(1);
            if let Some((pill, colour)) = &pr {
                let at = match branch {
                    Some(_) => end.saturating_sub(layout::cols(pill)),
                    None => left,
                };
                put(buf, line, at, pill, Style::new().fg(*colour));
                end = at.saturating_sub(1);
            }
            if let Some(branch) = branch {
                let icon = branch_icon(view.effective_icons());
                let room = usize::from(end.saturating_sub(left));
                let text = truncate(&format!("{icon} {branch}"), room);
                put(buf, line, left, &text, secondary);
            }
        }
        (Shape::Line | Shape::Bare, _) => {
            let at = left;
            let wanted = at + layout::cols(&title) + 1;
            let mut end = state(look, buf, view, row, wanted).saturating_sub(1);
            // The pull request shows when the title still fits whole.
            if let Some((pill, colour)) = open_pr(view, *pane) {
                let pill_at = end.saturating_sub(layout::cols(&pill));
                if at + layout::cols(&title) < pill_at {
                    put(buf, line, pill_at, &pill, Style::new().fg(colour));
                    end = pill_at.saturating_sub(1);
                }
            }
            // Outside its project, its name, where the title still fits whole.
            // Under a project's heading, what sets a chat apart from the main
            // checkout's: its machine, cut to a third of the row, and a
            // branch mark.
            if *shape == Shape::Line {
                let place_at = end.saturating_sub(layout::cols(workspace));
                if at + layout::cols(&title) < place_at {
                    put(buf, line, place_at, workspace, secondary);
                    end = place_at.saturating_sub(1);
                }
            } else {
                let icon = branch_icon(view.effective_icons());
                let room = usize::from(end.saturating_sub(at)) / 3;
                let place = [
                    machine.as_ref().map(|m| truncate(m, room)),
                    branch.as_ref().map(|_| icon.to_owned()),
                ];
                let place: Vec<String> = place.into_iter().flatten().collect();
                let place = place.join(" ");
                if !place.is_empty() {
                    let place_at = end.saturating_sub(layout::cols(&place));
                    put(buf, line, place_at, &place, secondary);
                    end = place_at.saturating_sub(1);
                }
            }
            put_title(buf, at, end);
        }
    }
}

pub(super) fn subagent(look: Look, buf: &mut Buffer, row: &NavRow, part: u16) {
    let Look {
        secondary,
        under,
        line,
        ..
    } = look;
    let (NavRow::Subagent { title, .. }, _) = (row, part) else {
        return;
    };
    let at = 1 + under + u16::from(under > 0);
    let room = usize::from(line.width.saturating_sub(at + 1));
    put(buf, line, at, &truncate(title, room), secondary);
}

pub(super) fn archived_heading(look: Look, buf: &mut Buffer, view: &ClientView, row: &NavRow) {
    let NavRow::ArchivedHeading { count, collapsed } = row else {
        return;
    };
    heading_line(
        buf,
        look.line,
        view,
        ("Archived", *count, view.palette.text),
        *collapsed,
    );
}

pub(super) fn archived(look: Look, buf: &mut Buffer, row: &NavRow, part: u16) {
    let Look {
        secondary, line, ..
    } = look;
    let (NavRow::Archived { title, .. }, _) = (row, part) else {
        return;
    };
    let room = usize::from(line.width.saturating_sub(2));
    put(buf, line, 1, &truncate(title, room), secondary);
}

/// The first open pull request of the chat in `pane`, such as `⑂ #12`, in
/// the colour of its checks.
pub(super) fn open_pr(view: &ClientView, pane: PaneId) -> Option<(String, Color)> {
    let p = &view.palette;
    let is_open = |pr: &TrackedPr| pr.state.as_deref() == Some("OPEN");
    let tracked = view
        .model
        .session_in(pane)
        .and_then(|s| s.prs.iter().find(|pr| is_open(pr)).cloned());
    let pr = tracked.or_else(|| {
        let found = view.facts.get(&pane)?.pr()?;
        Some(TrackedPr::from_pull_request(found, view.now_ms)).filter(is_open)
    })?;
    let colour = if pr.checks_failed > 0 {
        p.red
    } else if pr.checks_pending > 0 {
        p.yellow
    } else if pr.checks_passed > 0 {
        p.green
    } else {
        p.overlay1
    };
    let glyph = if view.effective_icons() == termada_config::Icons::Nerd {
        "\u{f407}"
    } else {
        "⑂"
    };
    Some((format!("{glyph} #{}", pr.number), colour))
}
