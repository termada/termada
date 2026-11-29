//! The review panel's Files tab: its keys, questions, and answers.

use std::path::{Path, PathBuf};

use ratatui::layout::{Position, Rect};
use termada_proto::{
    CommandError, FilesAt, KeyCode, KeyInput, MouseButton, MouseKind, PaneId, Query, QueryReply,
};

use super::panel::{REFRESH_MS, WHEEL, turns};
use super::{Effect, QueryFor};
use crate::file_tree::Row;
use crate::panel::{FilesTab, HistoryView, OpenFile, PanelTab};
use crate::view::ClientView;

/// Asks for the listing when the tab is shown with none.
pub(super) fn shown(view: &mut ClientView) -> Vec<Effect> {
    match view.panel() {
        Some(p) if p.files.reply.is_none() && !p.files.loading => ask(view),
        _ => Vec::new(),
    }
}

/// Asks for the listing at the tab's place.
fn ask(view: &mut ClientView) -> Vec<Effect> {
    let now = view.now_ms;
    let Some(panel) = view.panel_mut() else {
        return Vec::new();
    };
    panel.files.loading = true;
    panel.files.asked_ms = now;
    let (pane, at) = (panel.pane, panel.files.at.clone());
    vec![Effect::Query(
        Query::Files {
            pane,
            at: at.clone(),
        },
        QueryFor::Files { pane, at },
    )]
}

/// Browses at `at` from the top, closing any open file or history; the
/// search, the switch and the open folders stay.
fn set_at(view: &mut ClientView, at: FilesAt) -> Vec<Effect> {
    let Some(panel) = view.panel_mut() else {
        return Vec::new();
    };
    let FilesTab {
        search,
        changed_only,
        open_dirs,
        ..
    } = std::mem::take(&mut panel.files);
    panel.files = FilesTab {
        at,
        search,
        changed_only,
        open_dirs,
        ..FilesTab::default()
    };
    ask(view)
}

/// Asks again every [`REFRESH_MS`] while the tab lists the worktree.
pub(super) fn tick(view: &mut ClientView) -> Vec<Effect> {
    let now = view.now_ms;
    match view.panel() {
        Some(p)
            if p.tab == PanelTab::Files
                && p.files.at == FilesAt::Worktree
                && p.files.open.is_none()
                && p.files.history.is_none()
                && !p.files.loading
                && now - p.files.asked_ms >= REFRESH_MS =>
        {
            ask(view)
        }
        _ => Vec::new(),
    }
}

/// A key on the Files tab; `page` is the body's height. Returns `None`
/// for `Esc` with nothing left to close, so the panel lets go of the keys.
pub(super) fn key(view: &mut ClientView, key: &KeyInput, page: usize) -> Option<Vec<Effect>> {
    let panel = view.panel_mut()?;
    let files = &mut panel.files;
    if files.searching {
        return Some(search_key(view, key.code, page));
    }
    if let Some(open) = files.open.as_mut() {
        let lines = open.text.as_ref().map_or(0, |t| t.lines.len());
        let (cursor, scroll) = moved(key.code, open.cursor, open.scroll, lines, page);
        (open.cursor, open.scroll) = (cursor, scroll);
        return match key.code {
            KeyCode::Esc => {
                files.open = None;
                Some(Vec::new())
            }
            KeyCode::Char('n') => Some(step_file(view, 1, page)),
            KeyCode::Char('N') => Some(step_file(view, -1, page)),
            KeyCode::Char('e') => Some(edit(view, Some(cursor))),
            KeyCode::Char('r') => {
                let path = open.path.clone();
                Some(ask_text(view, path))
            }
            _ => Some(Vec::new()),
        };
    }
    if let Some(history) = files.history.as_mut() {
        let (cursor, scroll) = moved(
            key.code,
            history.cursor,
            history.scroll,
            history.len(),
            page,
        );
        (history.cursor, history.scroll) = (cursor, scroll);
        return match key.code {
            KeyCode::Esc => {
                files.history = None;
                Some(Vec::new())
            }
            KeyCode::Enter => Some(
                history
                    .target()
                    .map_or_else(Vec::new, |at| set_at(view, at)),
            ),
            _ => Some(Vec::new()),
        };
    }
    let (cursor, scroll) = moved(key.code, files.cursor, files.scroll, files.rows.len(), page);
    (files.cursor, files.scroll) = (cursor, scroll);
    let pane = panel.pane;
    let row = files.rows.get(cursor).cloned();
    Some(match (key.code, row) {
        (KeyCode::Esc, _) if !files.search.is_empty() => {
            files.search.clear();
            files.relist();
            Vec::new()
        }
        (KeyCode::Esc, _) => return None,
        (KeyCode::Char('/'), _) => {
            files.searching = true;
            Vec::new()
        }
        (KeyCode::Char('c'), _) => {
            files.changed_only = !files.changed_only;
            files.relist();
            Vec::new()
        }
        (KeyCode::Char('z'), _) => {
            files.toggle_all();
            Vec::new()
        }
        (KeyCode::Enter, Some(Row::Dir { path, open, .. })) => {
            set_open(files, path, !open);
            Vec::new()
        }
        (KeyCode::Right, Some(Row::Dir { path, open, .. })) => {
            if open {
                (files.cursor, files.scroll) =
                    moved(KeyCode::Down, cursor, scroll, files.rows.len(), page);
            } else {
                set_open(files, path, true);
            }
            Vec::new()
        }
        (
            KeyCode::Left,
            Some(Row::Dir {
                path, open: true, ..
            }),
        ) => {
            set_open(files, path, false);
            Vec::new()
        }
        (KeyCode::Left, Some(row)) => {
            if let Some(parent) = files.rows[..cursor]
                .iter()
                .rposition(|r| matches!(r, Row::Dir { .. }) && r.depth() < row.depth())
            {
                files.cursor = parent;
                files.scroll = in_sight(parent, files.scroll, page);
            }
            Vec::new()
        }
        (KeyCode::Enter | KeyCode::Right, Some(Row::File { path, .. })) => open_file(view, path),
        (KeyCode::Char('h'), _) => {
            files.history = Some(HistoryView::default());
            vec![Effect::Query(
                Query::History { pane },
                QueryFor::History { pane },
            )]
        }
        (KeyCode::Char('w'), _) if files.at != FilesAt::Worktree => set_at(view, FilesAt::Worktree),
        (KeyCode::Char('t'), _) => turn_step(view, 0),
        (KeyCode::Char('['), _) => turn_step(view, 1),
        (KeyCode::Char(']'), _) => turn_step(view, -1),
        (KeyCode::Char('e'), _) => edit(view, None),
        (KeyCode::Char('r'), _) => ask(view),
        _ => Vec::new(),
    })
}

/// A key while typing the search: the results update with each
/// character, arrows move through them, `Enter` opens the one under the
/// cursor and `Esc` stops typing.
fn search_key(view: &mut ClientView, code: KeyCode, page: usize) -> Vec<Effect> {
    let Some(files) = view.panel_mut().map(|p| &mut p.files) else {
        return Vec::new();
    };
    match code {
        KeyCode::Esc => files.searching = false,
        KeyCode::Enter => {
            files.searching = false;
            return match files.rows.get(files.cursor).cloned() {
                Some(Row::File { path, .. }) => open_file(view, path),
                Some(Row::Dir { path, open, .. }) => {
                    set_open(files, path, !open);
                    Vec::new()
                }
                None => Vec::new(),
            };
        }
        KeyCode::Backspace | KeyCode::Char(_) => {
            if let KeyCode::Char(c) = code {
                files.search.push(c);
            } else {
                files.search.pop();
            }
            files.relist();
            (files.cursor, files.scroll) = (0, 0);
        }
        KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown => {
            (files.cursor, files.scroll) =
                moved(code, files.cursor, files.scroll, files.rows.len(), page);
        }
        _ => {}
    }
    Vec::new()
}

/// Opens or closes the folder at `path`.
fn set_open(files: &mut FilesTab, path: PathBuf, open: bool) {
    if open {
        files.open_dirs.insert(path);
    } else {
        files.open_dirs.remove(&path);
    }
    files.relist();
}

/// Opens the file at `path` over the list and asks for its text.
fn open_file(view: &mut ClientView, path: PathBuf) -> Vec<Effect> {
    let Some(files) = view.panel_mut().map(|p| &mut p.files) else {
        return Vec::new();
    };
    let sequence = files.sequence();
    let number = sequence
        .iter()
        .position(|p| *p == path)
        .map(|i| (i + 1, sequence.len()));
    files.open = Some(OpenFile {
        path: path.clone(),
        text: None,
        cursor: 0,
        scroll: 0,
        number,
    });
    ask_text(view, path)
}

/// `n` (`step` 1) and `N` (-1): the next or previous file, with the
/// list's cursor following it.
fn step_file(view: &mut ClientView, step: isize, page: usize) -> Vec<Effect> {
    let Some(files) = view.panel_mut().map(|p| &mut p.files) else {
        return Vec::new();
    };
    let Some(open) = &files.open else {
        return Vec::new();
    };
    let sequence = files.sequence();
    let next = match sequence.iter().position(|p| *p == open.path) {
        Some(i) => i.checked_add_signed(step).filter(|i| *i < sequence.len()),
        None => (!sequence.is_empty()).then_some(0),
    };
    let Some(path) = next.map(|i| sequence[i].clone()) else {
        return Vec::new();
    };
    files.reveal(&path);
    files.scroll = in_sight(files.cursor, files.scroll, page);
    open_file(view, path)
}

/// The mouse on the tab's `body`, its heading row included: the wheel
/// scrolls the list, the open file or the history, taking the cursor
/// along; a tap on a listed row opens its file or opens or closes its
/// folder, and on the heading's "open all" or "close all" does that.
pub(super) fn mouse(
    view: &mut ClientView,
    body: Rect,
    at: Position,
    kind: MouseKind,
) -> Vec<Effect> {
    let Some(panel) = view.panel_mut() else {
        return Vec::new();
    };
    let page = usize::from(body.height.saturating_sub(1).max(1));
    let files = &mut panel.files;
    let wheel = match kind {
        MouseKind::ScrollUp => Some(false),
        MouseKind::ScrollDown => Some(true),
        _ => None,
    };
    if let Some(down) = wheel {
        let (cursor, scroll, count) = if let Some(open) = files.open.as_mut() {
            let lines = open.text.as_ref().map_or(0, |t| t.lines.len());
            (&mut open.cursor, &mut open.scroll, lines)
        } else if let Some(history) = files.history.as_mut() {
            let rows = history.len();
            (&mut history.cursor, &mut history.scroll, rows)
        } else {
            (&mut files.cursor, &mut files.scroll, files.rows.len())
        };
        *scroll = if down {
            (*scroll + WHEEL).min(count.saturating_sub(page))
        } else {
            scroll.saturating_sub(WHEEL)
        };
        *cursor = (*cursor)
            .clamp(*scroll, *scroll + page - 1)
            .min(count.saturating_sub(1));
        return Vec::new();
    }
    if kind != MouseKind::Down(MouseButton::Left) {
        return Vec::new();
    }
    panel.focused = true;
    if at.y == body.y && crate::draw::files::on_toggle(body, files, at.x) {
        files.toggle_all();
        return Vec::new();
    }
    let listing = files.open.is_none() && files.history.is_none();
    let row = (listing && body.contains(at) && at.y > body.y)
        .then(|| files.scroll + usize::from(at.y - body.y - 1));
    let Some((row, shown)) = row.and_then(|r| files.rows.get(r).cloned().map(|s| (r, s))) else {
        return Vec::new();
    };
    files.cursor = row;
    match shown {
        Row::File { path, .. } => open_file(view, path),
        Row::Dir { path, open, .. } => {
            set_open(files, path, !open);
            Vec::new()
        }
    }
}

/// The cursor and scroll after a movement key over `count` rows shown
/// `page` at a time; other keys leave them.
fn moved(code: KeyCode, cursor: usize, scroll: usize, count: usize, page: usize) -> (usize, usize) {
    let last = count.saturating_sub(1);
    let cursor = match code {
        KeyCode::Char('j') | KeyCode::Down => cursor + 1,
        KeyCode::Char('k') | KeyCode::Up => cursor.saturating_sub(1),
        KeyCode::PageDown => cursor + page,
        KeyCode::PageUp => cursor.saturating_sub(page),
        KeyCode::Char('g') | KeyCode::Home => 0,
        KeyCode::Char('G') | KeyCode::End => last,
        _ => cursor,
    }
    .min(last);
    (cursor, in_sight(cursor, scroll, page))
}

/// The first row shown, from `scroll`, that keeps `cursor` in `page`
/// rows.
fn in_sight(cursor: usize, scroll: usize, page: usize) -> usize {
    if cursor < scroll {
        cursor
    } else if cursor >= scroll + page.max(1) {
        cursor + 1 - page.max(1)
    } else {
        scroll
    }
}

/// `t` (`step` 0) browses the newest turn; `[` (1) an older one; `]`
/// (-1) a newer one.
fn turn_step(view: &mut ClientView, step: isize) -> Vec<Effect> {
    let Some(panel) = view.panel() else {
        return Vec::new();
    };
    let turns = turns(view, panel.pane);
    let at = match panel.files.at {
        FilesAt::Turn(id) => turns.iter().position(|t| *t == id),
        _ => None,
    };
    let target = match at {
        Some(i) if step != 0 => i.checked_add_signed(step).filter(|i| *i < turns.len()),
        _ => Some(0).filter(|_| !turns.is_empty()),
    };
    match target.map(|i| turns[i]) {
        Some(turn) if at.map(|i| turns[i]) != Some(turn) => set_at(view, FilesAt::Turn(turn)),
        _ => Vec::new(),
    }
}

/// Asks for a file's text at the tab's place.
fn ask_text(view: &ClientView, path: PathBuf) -> Vec<Effect> {
    let Some(panel) = view.panel() else {
        return Vec::new();
    };
    let (pane, at) = (panel.pane, panel.files.at.clone());
    vec![Effect::Query(
        Query::FileText {
            pane,
            at: at.clone(),
            path: path.clone(),
        },
        QueryFor::FileText { pane, at, path },
    )]
}

/// `e`: the open file at the cursor's line (`line`, from 0), or the file
/// under the list's cursor, in the editor; only the worktree is editable.
fn edit(view: &mut ClientView, line: Option<usize>) -> Vec<Effect> {
    let Some(panel) = view.panel() else {
        return Vec::new();
    };
    let files = &panel.files;
    if files.at != FilesAt::Worktree {
        view.message = Some("editing works on the worktree: press w".into());
        return Vec::new();
    }
    let path = match &files.open {
        Some(open) => Some(open.path.clone()),
        None => files
            .rows
            .get(files.cursor)
            .and_then(Row::file)
            .map(Path::to_path_buf),
    };
    let top = files.reply.as_ref().and_then(|r| r.top.clone());
    match (path, top) {
        (Some(path), Some(top)) => vec![Effect::OpenPath {
            pane: panel.pane,
            path: top.join(path),
            line: line.and_then(|l| u32::try_from(l + 1).ok()),
        }],
        _ => Vec::new(),
    }
}

/// The panel showing `pane`'s Files tab at `at`, if it still does.
fn tab_at<'a>(view: &'a mut ClientView, pane: PaneId, at: &FilesAt) -> Option<&'a mut FilesTab> {
    view.panel_on(pane)
        .filter(|p| p.files.at == *at)
        .map(|p| &mut p.files)
}

/// A listing arrived: kept when the tab still shows that pane and place.
pub(super) fn on_files(
    view: &mut ClientView,
    pane: PaneId,
    at: &FilesAt,
    result: Result<QueryReply, CommandError>,
) {
    let Some(files) = tab_at(view, pane, at) else {
        return;
    };
    files.loading = false;
    let error = match result {
        Ok(QueryReply::Files(reply)) => {
            files.reply = Some(reply);
            files.relist();
            None
        }
        Ok(other) => Some(format!("unexpected answer: {other:?}")),
        Err(e) => Some(e.to_string()),
    };
    super::panel::refreshed(view, pane, error);
}

/// A file's text arrived: kept when that file is still open there.
pub(super) fn on_file_text(
    view: &mut ClientView,
    pane: PaneId,
    at: &FilesAt,
    path: &PathBuf,
    result: Result<QueryReply, CommandError>,
) {
    let Some(open) = tab_at(view, pane, at)
        .and_then(|f| f.open.as_mut())
        .filter(|o| o.path == *path)
    else {
        return;
    };
    match result {
        Ok(QueryReply::FileText(text)) => {
            let last = text.lines.len().saturating_sub(1);
            open.cursor = open.cursor.min(last);
            open.scroll = open.scroll.min(open.cursor);
            open.text = Some(text);
        }
        Ok(other) => view.message = Some(format!("unexpected answer: {other:?}")),
        Err(e) => view.message = Some(e.to_string()),
    }
}

/// The history arrived: kept while it is still open for that pane.
pub(super) fn on_history(
    view: &mut ClientView,
    pane: PaneId,
    result: Result<QueryReply, CommandError>,
) {
    let Some(history) = view.panel_on(pane).and_then(|p| p.files.history.as_mut()) else {
        return;
    };
    match result {
        Ok(QueryReply::History(reply)) => history.reply = Some(reply),
        Ok(other) => view.message = Some(format!("unexpected answer: {other:?}")),
        Err(e) => view.message = Some(e.to_string()),
    }
}
