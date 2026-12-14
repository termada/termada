//! The panel's keys.

use super::*;

/// A key while the panel has focus; then the lines of a file just opened
/// and tones for files now on screen.
pub(in crate::control) fn key(view: &mut ClientView, area: Rect, key: &KeyInput) -> Vec<Effect> {
    let mut effects = panel_key(view, area, key);
    effects.extend(ask_lines(view));
    effects.extend(ask_tones(view));
    effects
}

pub(in crate::control) fn panel_key(
    view: &mut ClientView,
    area: Rect,
    key: &KeyInput,
) -> Vec<Effect> {
    if key.kind == KeyKind::Release || key.mods.contains(Mods::ALT) {
        return Vec::new();
    }
    let ctrl = key.mods.contains(Mods::CTRL);
    if ctrl {
        let allowed_ctrl = view
            .panel()
            .is_some_and(|p| matches!(p.tab, PanelTab::Diff | PanelTab::PullRequest))
            && matches!(key.code, KeyCode::Char('d' | 'u'));
        if !allowed_ctrl {
            return Vec::new();
        }
    }
    let body = where_drawn(view, area).map(|(_, p)| p.body);
    let page = body.map_or(1, |b| usize::from(b.height.max(1)));
    let narrow = view.width_class == WidthClass::Phone;
    let Some(panel) = view.tab_id().and_then(|t| view.panels.get_mut(&t)) else {
        return Vec::new();
    };
    // Typing a Files search or Diff/PR Code path filter takes every character.
    let typing = (panel.tab == PanelTab::Files && panel.files.searching)
        || (panel.tab == PanelTab::Diff && panel.filtering)
        || (panel.tab == PanelTab::PullRequest
            && panel
                .pr
                .as_ref()
                .is_some_and(|pr| pr.sub_tab == crate::panel::PrSubTab::Code && pr.code.filtering));
    match key.code {
        _ if typing => {}
        KeyCode::Char('q') => {
            view.set_panel(None);
            return Vec::new();
        }
        KeyCode::Char('?') => {
            view.overlay = Some(Overlay::PanelKeys);
            return Vec::new();
        }
        KeyCode::Char(c @ '1'..='9') => {
            let at = usize::from(u8::try_from(c).unwrap_or(b'1') - b'1');
            let tabs = panel.tabs();
            return tabs
                .get(at)
                .map_or_else(Vec::new, |tab| set_tab(view, *tab));
        }
        KeyCode::Tab | KeyCode::BackTab => {
            let tabs = panel.tabs();
            let tab = panel
                .tab
                .step_in(&tabs, if key.code == KeyCode::Tab { 1 } else { -1 });
            return set_tab(view, tab);
        }
        _ => {}
    }
    match panel.tab {
        PanelTab::Diff => {}
        PanelTab::Files => {
            // The tab's heading takes the body's first row.
            let page = page.saturating_sub(1).max(1);
            return super::super::files::key(view, key, page).unwrap_or_else(|| {
                leave(view, narrow);
                Vec::new()
            });
        }
        PanelTab::Processes => {
            return super::super::processes::key(view, key).unwrap_or_else(|| {
                leave(view, narrow);
                Vec::new()
            });
        }
        PanelTab::PullRequest => {
            return super::super::pr::key(view, body.unwrap_or(area), key).unwrap_or_else(|| {
                leave(view, narrow);
                Vec::new()
            });
        }
    }
    if panel.filtering {
        match key.code {
            KeyCode::Esc => {
                panel.filtering = false;
                panel.set_filter(String::new());
            }
            KeyCode::Enter => {
                panel.filtering = false;
                if let Some(first) = panel.rows.iter().find_map(|r| match r {
                    PanelRow::File(f) => Some(*f),
                    _ => None,
                }) {
                    panel.unfold(first);
                    jump_to_file(panel, first);
                }
            }
            KeyCode::Backspace => {
                let mut next = panel.filter.clone();
                next.pop();
                panel.set_filter(next);
            }
            KeyCode::Char('u') if ctrl => panel.set_filter(String::new()),
            KeyCode::Char(c) if !ctrl => {
                let mut next = panel.filter.clone();
                next.push(c);
                panel.set_filter(next);
            }
            _ => {}
        }
        return Vec::new();
    }
    let last = panel.rows.len().saturating_sub(1);
    let half = (page / 2).max(1);
    match key.code {
        KeyCode::Esc if panel.anchor.is_some() => panel.anchor = None,
        KeyCode::Esc if !panel.filter.is_empty() => panel.set_filter(String::new()),
        KeyCode::Esc => leave(view, narrow),
        KeyCode::Char('/') if !ctrl => panel.filtering = true,
        KeyCode::Char('d') if ctrl => move_to(panel, panel.cursor + half, page),
        KeyCode::Char('u') if ctrl => move_to(panel, panel.cursor.saturating_sub(half), page),
        KeyCode::Char('V') => {
            panel.anchor = match panel.anchor {
                Some(_) => None,
                None => Some(panel.cursor),
            };
        }
        KeyCode::Char('c') => {
            if let Some(target) = comment_target(view) {
                let text = match &target {
                    CommentTarget::Edit(id) => view
                        .model
                        .comments
                        .get(id)
                        .map(|c| c.text.clone())
                        .unwrap_or_default(),
                    CommentTarget::New { .. } => String::new(),
                };
                view.overlay = Some(Overlay::Comment { target, text });
            }
        }
        KeyCode::Char('x') => {
            if let Some(PanelRow::Comment { comment, .. }) = panel.rows.get(panel.cursor) {
                return vec![Effect::Command(
                    Command::CommentDelete { comment: *comment },
                    After::Nothing,
                )];
            }
        }
        KeyCode::Char('S') => {
            return view
                .model
                .session_in(panel.pane)
                .map(|s| Effect::Command(Command::CommentSend { session: s.id }, After::Nothing))
                .into_iter()
                .collect();
        }
        KeyCode::Char('R') => match panel.scope {
            DiffScope::Turn(turn) => {
                return vec![Effect::Query(
                    Query::RestorePlan {
                        turn,
                        place: shown_top(panel),
                    },
                    QueryFor::RestorePlan { turn },
                )];
            }
            _ => view.message = Some("restore works on a turn: press t".into()),
        },
        KeyCode::Char('E') => match panel.scope {
            DiffScope::Turn(turn)
                if view
                    .model
                    .turns
                    .get(&turn)
                    .is_some_and(|t| t.prompt.is_some()) =>
            {
                return vec![Effect::Query(
                    Query::RestorePlan {
                        turn,
                        place: shown_top(panel),
                    },
                    QueryFor::RetryPlan { turn },
                )];
            }
            DiffScope::Turn(_) => {
                view.message = Some("this agent did not report that turn's prompt".into());
            }
            _ => view.message = Some("retry works on a turn: press t".into()),
        },
        KeyCode::Char('C') => ask_commit(view),
        KeyCode::Char(c @ ('P' | 'O')) => {
            let pane = panel.pane;
            let action = if c == 'P' {
                GitAction::Push
            } else {
                GitAction::CreatePr
            };
            super::super::card::ask_git(view, pane, action);
        }
        KeyCode::Char(' ') => return stage_key(view, false),
        KeyCode::Char('A') => return stage_key(view, true),
        KeyCode::Char('U') => ask_undo(view),
        KeyCode::Char('s') => super::super::scope::open_menu(view),
        KeyCode::Char('w') => super::super::scope::open_worktrees(view),
        KeyCode::Char(c @ ('<' | '>')) => {
            let by = if c == '>' { 1 } else { -1 };
            let next = view
                .panel()
                .and_then(|p| super::super::worktrees::step(view, p, by));
            match next {
                Some(top) => return set_place(view, Some(top)),
                None => view.message = Some("there is no other worktree to show".into()),
            }
        }
        KeyCode::Char('t') => return super::super::scope::show_latest(view),
        KeyCode::Char('[') => return turn_step(view, 1),
        KeyCode::Char(']') => return turn_step(view, -1),
        KeyCode::Char('u') => return set_scope(view, DiffScope::Uncommitted),
        KeyCode::Char('b') if panel.scope == DiffScope::Branch => {
            return super::super::scope::open_bases(view);
        }
        KeyCode::Char('b') => return set_scope(view, DiffScope::Branch),
        KeyCode::Char('r') => return ask(view),
        KeyCode::Char('e') => return edit(panel).into_iter().collect(),
        KeyCode::Char('j') | KeyCode::Down => move_to(panel, panel.cursor + 1, page),
        KeyCode::Char('k') | KeyCode::Up => move_to(panel, panel.cursor.saturating_sub(1), page),
        KeyCode::PageDown => move_to(panel, panel.cursor + page, page),
        KeyCode::PageUp => move_to(panel, panel.cursor.saturating_sub(page), page),
        KeyCode::Char('g') | KeyCode::Home => move_to(panel, 0, page),
        KeyCode::Char('G') | KeyCode::End => move_to(panel, last, page),
        KeyCode::Char('n') => {
            let next = (panel.cursor + 1..panel.rows.len()).find(|i| heading(panel, *i));
            move_to(panel, next.unwrap_or(panel.cursor), page);
        }
        KeyCode::Char('N') => {
            let back = (0..panel.cursor).rev().find(|i| heading(panel, *i));
            move_to(panel, back.unwrap_or(panel.cursor), page);
        }
        KeyCode::Left => panel.hscroll = panel.hscroll.saturating_sub(SIDEWAYS),
        KeyCode::Right => panel.hscroll = panel.hscroll.saturating_add(SIDEWAYS),
        KeyCode::Char('d') => toggle_split(view),
        KeyCode::Char('f') => view.review_full = !view.review_full,
        KeyCode::Char('l') => view.review_files_hidden = !view.review_files_hidden,
        KeyCode::Char('W') => {
            view.review_wrap = !view.review_wrap;
            let wrap = view.review_wrap;
            for panel in view.panels.values_mut() {
                panel.wrap = wrap;
            }
            if view.review_split {
                view.message = Some("lines wrap in the unified view: press d".into());
            }
        }
        KeyCode::Char('i') => {
            view.review_hide_whitespace = !view.review_hide_whitespace;
            for panel in view.panels.values_mut() {
                panel.forget_lines();
                panel.stale = true;
            }
            return ask(view);
        }
        KeyCode::Enter | KeyCode::Char('o') => {
            match gap_under_cursor(panel).filter(|_| key.code == KeyCode::Enter) {
                Some((heading, file, hunk)) => {
                    let missing = toggle_gap(panel, heading, file, hunk);
                    // As many of the lines shown as fit, under the heading.
                    let shown = panel.rows[heading + 1..]
                        .iter()
                        .take_while(|r| matches!(r, PanelRow::Context { .. }))
                        .count();
                    move_to(panel, heading + shown.min(page.saturating_sub(1)), page);
                    panel.cursor = heading;
                    if missing {
                        view.message = Some(NO_GAP_TEXT.to_owned());
                    }
                }
                None => {
                    let file = panel
                        .rows
                        .get(panel.cursor)
                        .map_or(panel.file, |r| r.file());
                    panel.toggle_fold(file);
                }
            }
            keep_in_sight(panel, page);
        }
        KeyCode::Char('z') => toggle_all_open(view, page),
        KeyCode::Char('v') => {
            let file = panel
                .rows
                .get(panel.cursor)
                .map_or(panel.file, |r| r.file());
            if panel.toggle_viewed(file) {
                // On to the next file's heading, if there is one.
                let next = (panel.cursor + 1..panel.rows.len()).find(|i| heading(panel, *i));
                move_to(panel, next.unwrap_or(panel.cursor), page);
            }
            keep_in_sight(panel, page);
        }
        _ => {}
    }
    Vec::new()
}

/// Shows `tab`; the Diff tab asks for its diff again, as it does not
/// refresh while hidden.
pub(in crate::control) fn set_tab(view: &mut ClientView, tab: PanelTab) -> Vec<Effect> {
    let Some(panel) = view.panel_mut() else {
        return Vec::new();
    };
    if panel.tab == tab {
        return Vec::new();
    }
    panel.tab = tab;
    panel.last_error = None;
    match tab {
        PanelTab::Diff => ask(view),
        PanelTab::Files => super::super::files::shown(view),
        PanelTab::Processes | PanelTab::PullRequest => Vec::new(),
    }
}

/// Shows the panel on `pane` at `tab`, focused: the open panel switches
/// to it, or one opens following the agent's latest turn.
pub(in crate::control) fn open_tab(
    view: &mut ClientView,
    pane: PaneId,
    tab: PanelTab,
) -> Vec<Effect> {
    let mut effects = match view.panel() {
        Some(p) if p.pane == pane => Vec::new(),
        _ => open_following(view, pane),
    };
    if let Some(panel) = view.panel_mut() {
        panel.focused = true;
    }
    effects.extend(set_tab(view, tab));
    effects
}

/// Opens the review panel on `pane`'s Diff tab at `scope`, focused.
pub(in crate::control) fn open_scope(
    view: &mut ClientView,
    pane: PaneId,
    scope: DiffScope,
) -> Vec<Effect> {
    open(view, pane, scope)
}

/// `Esc` with nothing else to undo: a narrow panel closes, a wide one
/// hands the keys back to the pane.
pub(in crate::control) fn leave(view: &mut ClientView, narrow: bool) {
    if narrow {
        view.set_panel(None);
    } else if let Some(panel) = view.panel_mut() {
        panel.focused = false;
    }
}

pub(in crate::control) fn heading(panel: &Panel, i: usize) -> bool {
    matches!(panel.rows.get(i), Some(PanelRow::File(_)))
}

/// Moves the cursor to `row`, scrolling just enough to keep it among
/// `page` rows, and picks its file in the tree.
pub(in crate::control) fn move_to(panel: &mut Panel, row: usize, page: usize) {
    let row = row.min(panel.rows.len().saturating_sub(1));
    panel.cursor = row;
    if row < panel.scroll {
        panel.scroll = row;
    } else if row >= panel.scroll + page {
        panel.scroll = row + 1 - page;
    }
    if let Some(r) = panel.rows.get(row) {
        panel.file = r.file();
    }
}

/// Scrolls just enough to keep the cursor among `page` rows.
pub(in crate::control) fn keep_in_sight(panel: &mut Panel, page: usize) {
    move_to(panel, panel.cursor, page);
}

/// Puts `file`'s heading at the top with the cursor on it.
pub(in crate::control) fn jump_to_file(panel: &mut Panel, file: usize) {
    if let Some(row) = panel.rows.iter().position(|r| *r == PanelRow::File(file)) {
        panel.cursor = row;
        panel.scroll = row;
        panel.file = file;
    }
}

/// `[` (`step` 1) shows an older turn, `]` (-1) a newer one; off a turn,
/// either shows the newest.
pub(in crate::control) fn turn_step(view: &mut ClientView, step: isize) -> Vec<Effect> {
    let Some(panel) = view.panel() else {
        return Vec::new();
    };
    let turns = turns(view, panel.pane);
    let at = match panel.scope {
        DiffScope::Turn(id) => turns.iter().position(|t| *t == id),
        _ => None,
    };
    let target = match at {
        Some(i) if step != 0 => i.checked_add_signed(step).filter(|i| *i < turns.len()),
        _ => Some(0).filter(|_| !turns.is_empty()),
    };
    match target.map(|i| turns[i]) {
        Some(turn) if at.map(|i| turns[i]) != Some(turn) => set_scope(view, DiffScope::Turn(turn)),
        _ => Vec::new(),
    }
}

/// `space`: stage the file under the cursor, or unstage it when all of
/// it is staged; `A` (`every`): stage every file. Only the uncommitted
/// scope has an index to change.
pub(in crate::control) fn stage_key(view: &mut ClientView, every: bool) -> Vec<Effect> {
    let Some(panel) = view.panel() else {
        return Vec::new();
    };
    if panel.scope != DiffScope::Uncommitted {
        view.message = Some("staging works on uncommitted changes: press u".into());
        return Vec::new();
    }
    let Some(reply) = panel.reply.as_ref() else {
        return Vec::new();
    };
    let files = &reply.view.files;
    let (paths, stage) = if every {
        (files.iter().map(|f| f.path.clone()).collect(), true)
    } else {
        let row = panel
            .rows
            .get(panel.cursor)
            .map_or(panel.file, |r| r.file());
        let Some(file) = files.get(row) else {
            return Vec::new();
        };
        let all = reply
            .staged
            .iter()
            .any(|(p, s)| *p == file.path && *s == Staged::All);
        (vec![file.path.clone()], !all)
    };
    if paths.is_empty() {
        return Vec::new();
    }
    // The worktree the answer came from, which following the agent may
    // since have moved off.
    vec![Effect::Command(
        Command::GitStage {
            pane: panel.pane,
            paths,
            stage,
            place: shown_top(panel),
        },
        After::RefreshPanel,
    )]
}

/// `C`: asks for a commit message; the commit takes what is staged, or
/// every change when nothing is. A scope with a problem (outside a
/// repository) shows the problem.
pub(in crate::control) fn ask_commit(view: &mut ClientView) {
    let Some(panel) = view.panel() else {
        return;
    };
    if let Some(problem) = panel.reply.as_ref().and_then(|r| r.problem.clone()) {
        view.message = Some(problem);
        return;
    }
    let pane = panel.pane;
    super::super::card::ask_git(view, pane, GitAction::Commit);
}
