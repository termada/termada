//! How each kind of row in the navigator is drawn.

use super::*;

/// What every row kind's drawing shares, worked out once per row.
#[derive(Clone, Copy)]
pub(super) struct Look {
    pub(super) p: Palette,
    pub(super) indicators: termada_config::StatusIndicators,
    pub(super) is_current: bool,
    pub(super) secondary: Style,
    pub(super) nest: u16,
    pub(super) under: u16,
    pub(super) line: Rect,
    pub(super) name_style: Style,
}

pub(super) fn machine(look: Look, buf: &mut Buffer, view: &ClientView, row: &NavRow, part: u16) {
    let Look { p, line, .. } = look;
    let (
        NavRow::Machine {
            name,
            folded,
            state,
        },
        _,
    ) = (row, part)
    else {
        return;
    };
    // A machine's row: the fold marker and name, and on the
    // right how a paired machine's connection stands, before the
    // `+` of a machine this window can start chats on.
    let line = if view.machines.iter().any(|m| m.name == *name) {
        Rect {
            width: line.width.saturating_sub(NEW_CHAT_COLS),
            ..line
        }
    } else {
        line
    };
    let (signal, colour) = machine_signal(*state, &p);
    let signal_width = layout::cols(signal).min(line.width);
    let marker = if *folded { "▸" } else { "▾" };
    let room = line.width.saturating_sub(signal_width + 1);
    put(
        buf,
        Rect {
            width: room,
            ..line
        },
        0,
        &truncate(&format!(" {marker} {name}"), usize::from(room)),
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

pub(super) fn workspace_title(
    look: Look,
    buf: &mut Buffer,
    view: &ClientView,
    row: &NavRow,
    part: u16,
) {
    let Look {
        p,
        indicators,
        is_current,
        secondary,
        nest,
        line,
        name_style,
        ..
    } = look;
    let icon = |status| Token {
        text: status_icon(status, indicators).into(),
        style: Style::new().fg(p.status(status)),
        sep: "",
        fixed: true,
    };
    let (
        NavRow::Workspace {
            label,
            status,
            collapsed,
            ..
        },
        0,
    ) = (row, part)
    else {
        return;
    };
    let mut tokens = vec![
        icon(*status),
        Token {
            text: label.clone(),
            style: name_style,
            sep: " ",
            fixed: false,
        },
    ];
    // Its agents are left out of the agents list.
    if *collapsed {
        tokens.push(Token {
            text: "▸".into(),
            style: secondary,
            sep: " ",
            fixed: true,
        });
    }
    let end = line.width.saturating_sub(CLOSE_ROOM);
    put_tokens(buf, line, (nest + 1, end), &tokens, secondary);
    if is_current && view.mouse_capture && line.width > CLOSE_ROOM && !has_row_menu(view, row) {
        put(buf, line, line.width - 2, "×", Style::new().fg(p.overlay1));
    }
}

pub(super) fn workspace_detail(
    look: Look,
    buf: &mut Buffer,
    view: &ClientView,
    row: &NavRow,
    part: u16,
) {
    let Look {
        p,
        is_current,
        secondary,
        nest,
        line,
        ..
    } = look;
    let (
        NavRow::Workspace {
            branch,
            behind,
            ahead,
            ..
        },
        _,
    ) = (row, part)
    else {
        return;
    };
    let icon = branch_icon(view.effective_icons());
    let mut tokens = vec![Token {
        text: branch
            .as_deref()
            .map(|b| format!("{icon} {b}"))
            .unwrap_or_default(),
        style: Style::new().fg(if is_current { p.mauve } else { p.overlay0 }),
        sep: "",
        fixed: false,
    }];
    // The git status: ↑ahead in green, then ↓behind in red.
    for (n, mark, colour) in [(*ahead, "↑", p.green), (*behind, "↓", p.red)] {
        if n > 0 {
            tokens.push(Token {
                text: format!("{mark}{n}"),
                style: Style::new().fg(colour),
                sep: " ",
                fixed: true,
            });
        }
    }
    let end = line.width.saturating_sub(2);
    put_tokens(buf, line, (nest + 3, end), &tokens, secondary);
}

pub(super) fn section(look: Look, buf: &mut Buffer, row: &NavRow, part: u16) {
    let Look { p, line, .. } = look;
    let (
        NavRow::Section {
            section,
            count,
            folded,
            gap,
        },
        part,
    ) = (row, part)
    else {
        return;
    };
    if *gap && part == 0 {
        return;
    }
    let fold = section.foldable().then_some(*folded);
    heading_line(buf, line, &p, (section.label(), *count), fold);
}

pub(super) fn project_detail(look: Look, buf: &mut Buffer, row: &NavRow, part: u16) {
    let Look {
        secondary,
        nest,
        line,
        ..
    } = look;
    let (NavRow::Project { path, .. }, 1) = (row, part) else {
        return;
    };
    let at = nest + 3;
    let room = usize::from(line.width.saturating_sub(at + 1));
    let path = path.as_deref().unwrap_or_default();
    put(
        buf,
        line,
        at,
        &navigator::shorten_middle(path, room),
        secondary,
    );
}

pub(super) fn project_title(
    look: Look,
    buf: &mut Buffer,
    view: &ClientView,
    row: &NavRow,
    part: u16,
) {
    let Look {
        p,
        indicators,
        is_current,
        secondary,
        nest,
        line,
        ..
    } = look;
    let (
        NavRow::Project {
            label,
            folded,
            holds,
            status,
            branch,
            behind,
            ahead,
            at_ms,
            machine,
            ..
        },
        _,
    ) = (row, part)
    else {
        return;
    };
    // The fold marker (none when it lists no agent), the name, and
    // its branch; on the right its machine's tag, its most urgent
    // agent's icon while one is busy or waiting, and how long ago
    // its newest agent changed.
    let marker = match (holds, folded) {
        (false, _) => " ",
        (true, true) => "▸",
        (true, false) => "▾",
    };
    put(buf, line, nest + 1, marker, secondary);
    let when = at_ms
        .map(|at| navigator::age(view.now_ms, at))
        .unwrap_or_default();
    // The project's `+` button takes the last cells.
    let mut right = line
        .width
        .saturating_sub(layout::cols(&when) + NEW_CHAT_COLS);
    put(buf, line, right, &when, secondary);
    if !matches!(status, Status::Idle | Status::Unknown) {
        let mark = agent_icon(*status, view.effective_icons(), indicators);
        // A Nerd icon takes two cells before a space.
        right = right.saturating_sub(3);
        put(buf, line, right, mark, Style::new().fg(p.status(*status)));
    }
    let mut tokens = vec![Token {
        text: label.clone(),
        style: Style::new()
            .fg(if is_current { p.text } else { p.subtext0 })
            .add_modifier(Modifier::BOLD),
        sep: "",
        fixed: false,
    }];
    if let Some(branch) = branch {
        // The icon is part of the name so it never shows alone.
        let icon = branch_icon(view.effective_icons());
        tokens.push(Token {
            text: format!("{icon} {branch}"),
            style: Style::new().fg(if is_current { p.mauve } else { p.overlay0 }),
            sep: "  ",
            fixed: false,
        });
    }
    for (n, mark, colour) in [(*ahead, "↑", p.green), (*behind, "↓", p.red)] {
        if n > 0 {
            tokens.push(Token {
                text: format!("{mark}{n}"),
                style: Style::new().fg(colour),
                sep: " ",
                fixed: true,
            });
        }
    }
    if let Some((name, state)) = machine {
        // Grey while it answers; a machine not answering says so
        // in its colour, with its mark.
        let (mark, colour) = match state {
            None | Some(MachineState::Online | MachineState::Newer) => ("", p.overlay0),
            Some(MachineState::Connecting | MachineState::Reconnecting) => ("◐ ", p.yellow),
            Some(MachineState::Updating) => ("◐ ", p.accent),
            Some(MachineState::Offline) => ("○ ", p.overlay0),
            Some(MachineState::Attention) => ("! ", p.red),
        };
        // Tags line up in one column, left of the icon's and the
        // age's places, and show only when the name, branch, and
        // counts still fit whole beside them.
        let tag = format!("{mark}{name}");
        let end = right.min(line.width.saturating_sub(7)).saturating_sub(1);
        let start = end.saturating_sub(layout::cols(&tag));
        let name_width: usize = tokens.iter().map(|t| t.sep.width() + t.text.width()).sum();
        if usize::from(start) > usize::from(nest + 3) + name_width {
            put(buf, line, start, &tag, Style::new().fg(colour));
            right = start;
        }
    }
    put_tokens(
        buf,
        line,
        (nest + 3, right.saturating_sub(1)),
        &tokens,
        secondary,
    );
}

pub(super) fn more(look: Look, buf: &mut Buffer, row: &NavRow, part: u16) {
    let Look {
        secondary,
        under,
        line,
        ..
    } = look;
    let (NavRow::More { hidden, .. }, _) = (row, part) else {
        return;
    };
    put(buf, line, 3 + under, &format!("{hidden} more"), secondary);
}

pub(super) fn session_title(
    look: Look,
    buf: &mut Buffer,
    view: &ClientView,
    row: &NavRow,
    part: u16,
) {
    let Look {
        p,
        indicators,
        is_current,
        secondary,
        under,
        line,
        ..
    } = look;
    let (
        NavRow::Session {
            pane,
            status,
            title,
            unread,
            fork,
            tree,
            at_ms,
            agent,
            branch,
            ..
        },
        0,
    ) = (row, part)
    else {
        return;
    };
    // The state's icon and the title on the first line; in the
    // Projects order an agent's age follows on the right, its icon
    // giving the state, so the title keeps the room. What
    // needs you, failed, or finished unseen reads bold and bright;
    // resting agents recede.
    let title_style = match (is_current, *unread, status) {
        (true, _, _) | (false, true, _) => Style::new().fg(p.text).add_modifier(Modifier::BOLD),
        (false, false, Status::Idle | Status::Unknown) => Style::new().fg(p.overlay1),
        (false, false, _) => Style::new().fg(p.subtext0),
    };
    let icons = view.effective_icons();
    let icon_colour = match status {
        Status::Idle | Status::Unknown => p.overlay0,
        other => p.status(*other),
    };
    let mut tokens = vec![Token {
        text: agent_icon(*status, icons, indicators).into(),
        style: Style::new().fg(icon_colour),
        sep: "",
        fixed: true,
    }];
    if *fork {
        tokens.push(Token {
            text: "↳".into(),
            style: secondary,
            sep: " ",
            fixed: true,
        });
    }
    // A Nerd icon before a space takes two cells in the terminal.
    tokens.push(Token {
        text: title.clone(),
        style: title_style,
        sep: if icons == termada_config::Icons::Nerd {
            "  "
        } else {
            " "
        },
        fixed: false,
    });
    let mut end = if *tree && agent.is_some() {
        state_and_age(buf, line, view, (*pane, *status, "", Some(*at_ms))).saturating_sub(1)
    } else {
        line.width.saturating_sub(1)
    };
    // Subtle `⑂ #N` pill for sessions with an open PR on desktop widths that
    // leave comfortable room for the session title (never crushing a narrow
    // sidebar title or 46-col phone row).
    if view.width_class != crate::layout::WidthClass::Phone
        && let Some((pill, colour)) = open_pr_pill(view, *pane, &p)
    {
        let pill_w = layout::cols(&pill);
        let prefix_w: u16 = tokens
            .iter()
            .map(|t| layout::cols(t.sep) + layout::cols(&t.text))
            .sum();
        let title_fits_whole = 1 + under + prefix_w + 2 + pill_w <= end;
        let wide_sidebar = line.width >= 34 && end > 1 + under + pill_w + 2 + 16;
        if title_fits_whole || wide_sidebar {
            let at = end.saturating_sub(pill_w);
            put(buf, line, at, &pill, Style::new().fg(colour));
            end = at.saturating_sub(1);
        }
    }
    // An agent on its own branch, such as in a worktree, after its
    // name; it takes at most a third of the row, so the name keeps
    // the room, and none when that is too little to read.
    let room = usize::from(end.saturating_sub(1 + under)) / 3;
    if let Some(branch) = branch.as_ref().filter(|_| room > 3) {
        let icon = branch_icon(icons);
        tokens.push(Token {
            text: truncate(&format!("{icon} {branch}"), room),
            style: Style::new().fg(if is_current { p.mauve } else { p.overlay0 }),
            sep: "  ",
            fixed: false,
        });
    }
    put_tokens(buf, line, (1 + under, end), &tokens, secondary);
    if is_current {
        put(buf, line, 0, "▎", Style::new().fg(p.accent));
    } else if view
        .model
        .session_in(*pane)
        .is_some_and(|s| s.state_source == StateSource::ScreenGuess)
    {
        // A state read off the screen is a best guess.
        put(buf, line, 0, "~", secondary);
    }
}

pub(super) fn session_detail(
    look: Look,
    buf: &mut Buffer,
    view: &ClientView,
    row: &NavRow,
    part: u16,
) {
    let Look {
        p,
        is_current,
        under,
        line,
        ..
    } = look;
    let (
        NavRow::Session {
            pane,
            status,
            word,
            machine,
            workspace,
            at_ms,
            aged,
            ..
        },
        _,
    ) = (row, part)
    else {
        return;
    };
    // Which project, and which machine when several show, on the
    // left; never the tab, whose name is the agent's when it is
    // alone there. On the right its state and age.
    if is_current {
        put(buf, line, 0, "▎", Style::new().fg(p.accent));
    }
    let at_ms = aged.then_some(*at_ms);
    let right_at = state_and_age(buf, line, view, (*pane, *status, word, at_ms));
    let place: Vec<&str> = [Some(workspace.as_str()), machine.as_deref()]
        .into_iter()
        .flatten()
        .collect();
    let nerd = view.effective_icons() == termada_config::Icons::Nerd;
    let indent = under + if nerd { 4 } else { 3 };
    let room = usize::from(right_at.saturating_sub(indent + 1));
    put(
        buf,
        line,
        indent,
        &truncate(&place.join(" · "), room),
        Style::new().fg(p.overlay0),
    );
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
    let at = 5 + under;
    let room = usize::from(line.width.saturating_sub(at + 1));
    put(buf, line, at, &truncate(title, room), secondary);
}

pub(super) fn archived_heading(look: Look, buf: &mut Buffer, row: &NavRow, part: u16) {
    let Look {
        secondary, line, ..
    } = look;
    let (NavRow::ArchivedHeading { count, collapsed }, _) = (row, part) else {
        return;
    };
    let mark = if *collapsed { "▸" } else { "▾" };
    put(buf, line, 1, &format!("{mark} archived {count}"), secondary);
}

pub(super) fn archived(look: Look, buf: &mut Buffer, row: &NavRow, part: u16) {
    let Look {
        secondary, line, ..
    } = look;
    let (NavRow::Archived { title, .. }, _) = (row, part) else {
        return;
    };
    let room = usize::from(line.width.saturating_sub(3));
    put(buf, line, 3, &truncate(title, room), secondary);
}

/// Returns a compact `⑂ #N` pill and status colour for the first open pull
/// request attached to `pane`, or `None` when none is open.
fn open_pr_pill(
    view: &ClientView,
    pane: termada_proto::PaneId,
    p: &Palette,
) -> Option<(String, ratatui::style::Color)> {
    let glyph = if view.effective_icons() == termada_config::Icons::Nerd {
        "\u{f407}"
    } else {
        "⑂"
    };
    if let Some(session) = view.model.session_in(pane)
        && let Some(pr) = session
            .prs
            .iter()
            .find(|pr| pr.state.as_deref() == Some("OPEN"))
    {
        let colour = if pr.checks_failed > 0 {
            p.red
        } else if pr.checks_pending > 0 {
            p.yellow
        } else if pr.checks_passed > 0 {
            p.green
        } else {
            p.overlay1
        };
        return Some((format!("{glyph} #{}", pr.number), colour));
    }
    if let Some(pr) = view
        .facts
        .get(&pane)
        .and_then(|f| f.pr())
        .filter(|pr| pr.state == "OPEN")
    {
        let failed = pr
            .checks
            .iter()
            .any(|c| c.state == termada_proto::PrCheckState::Failed);
        let pending = pr
            .checks
            .iter()
            .any(|c| c.state == termada_proto::PrCheckState::Pending);
        let passed = pr
            .checks
            .iter()
            .any(|c| c.state == termada_proto::PrCheckState::Passed);
        let colour = if failed {
            p.red
        } else if pending {
            p.yellow
        } else if passed {
            p.green
        } else {
            p.overlay1
        };
        return Some((format!("{glyph} #{}", pr.number), colour));
    }
    None
}
