//! Renders the `Code` sub-tab inside PR Preview: a compact toolbar (`Collapse all`
//! / file count / `/` filter), an independently scrollable folder-grouped
//! file tree, and a unified diff body with sticky file headers, syntax colours,
//! word diffs, and a right-edge scrollbar.

use std::path::PathBuf;

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use termada_proto::{DiffFile, DiffLine, DiffReply, FileStatus, LineKind, ToneSpan};
use unicode_width::UnicodeWidthStr;

use super::tree::{TreeRow, clamped_tree_skip, tree_list_rect, tree_rows_filtered};
use super::{
    TREE_MIN, TREE_WIDTH, centred, centred_lines, dim, draw_scrollbar, fill, put, truncate,
};
use crate::layout;
use crate::navigator::shorten_middle;
use crate::panel::{PrCodeRow, PrCodeState};
use crate::theme::{DiffTints, Palette};
use crate::view::ClientView;

/// What a click inside the PR `Code` sub-tab hits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodeHit {
    /// Toggle fold/unfold all files from the toolbar button.
    ToggleAllFolds,
    /// Focus the `/` path filter input.
    FocusFilter,
    /// Clear the active `/` path filter.
    ClearFilter,
    /// Jump to (and unfold) file `usize` from the file tree.
    TreeFile(usize),
    /// Fold or unfold a folder in the file tree.
    TreeFolder(PathBuf),
    /// Toggle fold on a file heading with stable scroll anchoring.
    FoldFile {
        file: usize,
        was_sticky: bool,
        screen_offset: usize,
    },
    /// Jump to the previous file from the sticky header.
    PrevFile(usize),
    /// Jump to the next file from the sticky header.
    NextFile(usize),
    /// Select a diff body row.
    BodyRow(usize),
    /// Inside the Code area, off any interactive target.
    Inside,
}

struct CodeLayout {
    toolbar: Option<Rect>,
    btn_fold_all: Option<Rect>,
    btn_filter_clear: Option<Rect>,
    tree: Option<Rect>,
    body: Rect,
}

fn compute_layout(area: Rect, code: &PrCodeState, has_files: bool) -> CodeLayout {
    let mut rest = area;
    let mut toolbar = None;
    let mut btn_fold_all = None;
    let mut btn_filter_clear = None;
    if has_files && rest.height >= 4 {
        let bar = Rect { height: 1, ..rest };
        rest.y += 1;
        rest.height -= 1;
        let label = fold_all_label(code, bar.width);
        let bw = layout::cells(label.width());
        if bar.width > bw + 8 {
            btn_fold_all = Some(Rect {
                x: bar.right().saturating_sub(bw + 1),
                y: bar.y,
                width: bw,
                height: 1,
            });
        }
        if !code.filter.is_empty() && !code.filtering && bar.width >= 20 {
            let right = btn_fold_all.map_or(bar.right(), |r| r.x).saturating_sub(1);
            if right > bar.x + 12 {
                btn_filter_clear = Some(Rect {
                    x: right.saturating_sub(3),
                    y: bar.y,
                    width: 3,
                    height: 1,
                });
            }
        }
        toolbar = Some(bar);
    }
    let (tree, body) = if has_files && rest.width >= TREE_MIN {
        let t = Rect {
            width: TREE_WIDTH - 1,
            ..rest
        };
        let b = Rect {
            x: rest.x + TREE_WIDTH,
            width: rest.width.saturating_sub(TREE_WIDTH),
            ..rest
        };
        (Some(t), b)
    } else {
        (None, rest)
    };
    CodeLayout {
        toolbar,
        btn_fold_all,
        btn_filter_clear,
        tree,
        body,
    }
}

fn fold_all_label(code: &PrCodeState, width: u16) -> &'static str {
    if code.all_folded() {
        if width >= 48 {
            " ▾ Expand all "
        } else {
            " ▾ All "
        }
    } else if width >= 48 {
        " ▸ Collapse all "
    } else {
        " ▸ All "
    }
}

/// Height in rows of the scrollable diff body inside `area`.
pub fn body_height(area: Rect, code: &PrCodeState) -> usize {
    let has_files = code
        .reply
        .as_ref()
        .is_some_and(|r| r.problem.is_none() && !r.view.files.is_empty());
    usize::from(compute_layout(area, code, has_files).body.height.max(1))
}

/// True when `at` falls over the PR `Code` file tree (for independent wheel scrolling).
pub fn is_tree_at(area: Rect, code: &PrCodeState, at: Position) -> bool {
    let has_files = code
        .reply
        .as_ref()
        .is_some_and(|r| r.problem.is_none() && !r.view.files.is_empty());
    compute_layout(area, code, has_files)
        .tree
        .is_some_and(|t| t.contains(at))
}

/// Maximum `tree_scroll` offset for `code` inside `area`.
pub fn tree_max_scroll(area: Rect, code: &PrCodeState) -> usize {
    let Some(reply) = code
        .reply
        .as_ref()
        .filter(|r| r.problem.is_none() && !r.view.files.is_empty())
    else {
        return 0;
    };
    let Some(tree) = compute_layout(area, code, true).tree else {
        return 0;
    };
    let show_filter = code.filtering || !code.filter.is_empty();
    let (_, list) = tree_list_rect(tree, show_filter);
    let rows = tree_rows_filtered(reply, &code.folded_dirs, &code.filter);
    rows.len().saturating_sub(usize::from(list.height))
}

fn sticky_file(code: &PrCodeState, body: Rect) -> Option<usize> {
    if body.height < 2 {
        return None;
    }
    match code.rows.get(code.scroll)? {
        PrCodeRow::File(_) => None,
        row => Some(row.file()),
    }
}

/// Right-hand interactive controls on a sticky PR Code file heading (`▲`/`▼`),
/// reusing the Diff panel's shared sticky control layout.
fn heading_controls(line: Rect, sticky: bool) -> (Option<Rect>, Option<Rect>) {
    if sticky {
        super::diff::sticky_controls(line)
    } else {
        (None, None)
    }
}

/// Computes the adjusted scroll offset so `target` stays visible inside `area`
/// even when wrapped diff lines occupy multiple physical rows.
pub fn scroll_to_fit(area: Rect, code: &PrCodeState, wrap: bool, target: usize) -> usize {
    if target < code.scroll {
        return target;
    }
    let Some(reply) = code
        .reply
        .as_ref()
        .filter(|r| r.problem.is_none() && !r.view.files.is_empty())
    else {
        return code.scroll;
    };
    let body = compute_layout(area, code, true).body;
    let height = row_heights(reply, code, body, wrap);
    super::diff::first_fitting(code.scroll, target, body.height, height)
}

/// The scroll offset and cursor after the wheel moves the body by `by` rows.
pub fn wheel(area: Rect, code: &PrCodeState, wrap: bool, by: isize) -> (usize, usize) {
    let Some(reply) = code.reply.as_ref().filter(|r| r.problem.is_none()) else {
        return (code.scroll, code.cursor);
    };
    let body = compute_layout(area, code, !reply.view.files.is_empty()).body;
    let height = row_heights(reply, code, body, wrap);
    let (first, last) = super::diff::wheeled(code.rows.len(), code.scroll, by, body.height, height);
    (first, code.cursor.clamp(first, last))
}

/// How many rows of `body` each of the diff's rows takes.
fn row_heights(
    reply: &DiffReply,
    code: &PrCodeState,
    body: Rect,
    wrap: bool,
) -> impl Fn(usize) -> u16 {
    let num_w = super::number_width(reply).max(2);
    move |row| code_row_height(reply, code.rows[row], body.width, num_w, wrap)
}

/// Text area columns available to a PR Code diff line at `body_width`.
fn code_text_start(body_width: u16, num_w: u16) -> u16 {
    let mut x = 1u16;
    if body_width > num_w * 2 + 8 {
        x += num_w + 1 + num_w + 1;
    }
    x + 1 // sign column (`+`, `-`, ` `)
}

fn code_row_height(
    reply: &DiffReply,
    row: PrCodeRow,
    body_width: u16,
    num_w: u16,
    wrap: bool,
) -> u16 {
    if !wrap {
        return 1;
    }
    let PrCodeRow::Line { file, hunk, line } = row else {
        return 1;
    };
    let dl = &reply.view.files[file].hunks[hunk].lines[line];
    let text_x = code_text_start(body_width, num_w);
    let scrollbar = u16::from(body_width >= 64);
    let room = body_width.saturating_sub(text_x + 1 + scrollbar);
    if room == 0 {
        return 1;
    }
    let cells: Vec<super::diff::Glyph> =
        super::diff::glyphs(&dl.text, &[], Style::new(), Style::new(), &[]).collect();
    layout::cells(super::diff::wrap_lines(&cells, room).len().max(1))
}

/// Hit-tests a click at `at` inside the `Code` content `area`.
pub fn hit(area: Rect, code: &PrCodeState, wrap: bool, at: Position) -> CodeHit {
    let Some(reply) = code
        .reply
        .as_ref()
        .filter(|r| r.problem.is_none() && !r.view.files.is_empty())
    else {
        return CodeHit::Inside;
    };
    let l = compute_layout(area, code, true);
    if l.btn_fold_all.is_some_and(|r| r.contains(at)) {
        return CodeHit::ToggleAllFolds;
    }
    if l.btn_filter_clear.is_some_and(|r| r.contains(at)) {
        return CodeHit::ClearFilter;
    }
    if let Some(tree_rect) = l.tree
        && tree_rect.contains(at)
    {
        let show_filter = code.filtering || !code.filter.is_empty();
        let (filter_bar, list) = tree_list_rect(tree_rect, show_filter);
        if let Some(bar) = filter_bar.filter(|b| b.contains(at)) {
            if !code.filtering && at.x >= bar.right().saturating_sub(3) {
                return CodeHit::ClearFilter;
            }
            return CodeHit::FocusFilter;
        }
        if list.contains(at) {
            let rows = tree_rows_filtered(reply, &code.folded_dirs, &code.filter);
            let skip = clamped_tree_skip(rows.len(), code.tree_scroll, list.height);
            return match rows.get(skip + usize::from(at.y - list.y)) {
                Some(TreeRow::File(idx)) => CodeHit::TreeFile(*idx),
                Some(TreeRow::Folder(dir, _)) => CodeHit::TreeFolder(dir.clone()),
                _ => CodeHit::Inside,
            };
        }
        return CodeHit::Inside;
    }
    if l.body.contains(at) {
        if at.y == l.body.y
            && let Some(file) = sticky_file(code, l.body)
        {
            let line = Rect {
                height: 1,
                ..l.body
            };
            let (prev, next) = heading_controls(line, true);
            if prev.is_some_and(|r| r.contains(at)) {
                return CodeHit::PrevFile(file);
            }
            if next.is_some_and(|r| r.contains(at)) {
                return CodeHit::NextFile(file);
            }
            return CodeHit::FoldFile {
                file,
                was_sticky: true,
                screen_offset: 0,
            };
        }
        let num_w = super::number_width(reply).max(2);
        let skip = code.scroll.min(code.rows.len());
        let mut y = l.body.y;
        for (idx, row) in code.rows.iter().enumerate().skip(skip) {
            if y >= l.body.bottom() {
                break;
            }
            let h =
                code_row_height(reply, *row, l.body.width, num_w, wrap).min(l.body.bottom() - y);
            if at.y >= y && at.y < y + h {
                if let PrCodeRow::File(file) = *row {
                    return CodeHit::FoldFile {
                        file,
                        was_sticky: false,
                        screen_offset: idx.saturating_sub(skip),
                    };
                }
                return CodeHit::BodyRow(idx);
            }
            y += h;
        }
    }
    CodeHit::Inside
}

/// Draws the `Code` sub-tab inside `area`.
pub fn draw(
    buf: &mut Buffer,
    area: Rect,
    view: &ClientView,
    code: &PrCodeState,
    cursor_style: Style,
) {
    let p = &view.palette;
    let Some(reply) = code.reply.as_ref() else {
        let msg = if code.loading {
            "Loading pull request diff…"
        } else {
            "Press r to load pull request diff."
        };
        return centred(buf, area, msg, dim());
    };
    if let Some(problem) = reply.problem.as_deref() {
        return centred_lines(
            buf,
            area,
            &[
                (problem, Style::new().fg(p.yellow)),
                ("", dim()),
                ("Press r to try again.", dim()),
            ],
        );
    }
    if reply.view.files.is_empty() {
        return centred(buf, area, "No changed files in this pull request.", dim());
    }

    let l = compute_layout(area, code, true);
    if let Some(bar) = l.toolbar {
        draw_toolbar(buf, bar, &l, code, p);
    }
    if let Some(tree) = l.tree {
        draw_file_list(buf, tree, reply, code, p, cursor_style);
        let sep = Rect {
            x: tree.right(),
            width: 1,
            ..tree
        };
        fill(buf, sep, "│", dim());
    }
    if code.rows.is_empty() && !code.filter.is_empty() {
        return centred(
            buf,
            l.body,
            &format!("No files match \"{}\". Press Esc to clear.", code.filter),
            dim(),
        );
    }
    let tints = crate::theme::diff_tints(view.host_colors, view.light_terminal)
        .quantized(view.term_caps.color_depth);
    draw_diff_body(
        buf,
        l.body,
        reply,
        code,
        view.review_wrap,
        tints,
        p,
        cursor_style,
    );
}

fn draw_toolbar(buf: &mut Buffer, bar: Rect, l: &CodeLayout, code: &PrCodeState, p: &Palette) {
    let (_, total) = code.viewed_count();
    let word = if total == 1 { "file" } else { "files" };
    let mut x = put(buf, bar, 1, &format!("{total} {word}"), dim());
    let right_limit = l
        .btn_fold_all
        .map_or(bar.width, |r| r.x.saturating_sub(bar.x));
    if code.reply.as_ref().is_some_and(|r| r.truncated) && x + 14 < right_limit {
        x = put(buf, bar, x, " · ", dim());
        x = put(buf, bar, x, "truncated", Style::new().fg(p.yellow));
    }
    if (code.filtering || !code.filter.is_empty()) && x + 6 < right_limit {
        x = put(buf, bar, x, " · ", dim());
        let text = if code.filtering {
            format!("/ {}▏", code.filter)
        } else {
            format!("/ {}", code.filter)
        };
        let room = usize::from(right_limit.saturating_sub(x + 4));
        let style = Style::new().fg(p.blue).add_modifier(Modifier::BOLD);
        put(buf, bar, x, &truncate(&text, room), style);
        if let Some(clr) = l.btn_filter_clear {
            put(buf, clr, 1, "×", dim());
        }
    }
    if let Some(btn) = l.btn_fold_all {
        let style = Style::new().fg(p.text).bg(p.surface0);
        fill(buf, btn, " ", style);
        put(buf, btn, 0, fold_all_label(code, bar.width), style);
    }
}

fn draw_file_list(
    buf: &mut Buffer,
    area: Rect,
    reply: &DiffReply,
    code: &PrCodeState,
    p: &Palette,
    cursor_style: Style,
) {
    let show_filter = code.filtering || !code.filter.is_empty();
    let (filter_bar, list) = tree_list_rect(area, show_filter);
    if let Some(bar) = filter_bar {
        let style = if code.filtering {
            cursor_style
        } else {
            Style::new().fg(p.blue)
        };
        fill(buf, bar, " ", style);
        let label = if code.filtering {
            format!("/ {}▏", code.filter)
        } else {
            format!("/ {}", code.filter)
        };
        let room = usize::from(bar.width.saturating_sub(2));
        put(buf, bar, 0, &truncate(&label, room), style);
        if !code.filtering && bar.width >= 4 {
            put(buf, bar, bar.width.saturating_sub(2), "×", dim());
        }
    }
    let rows = tree_rows_filtered(reply, &code.folded_dirs, &code.filter);
    let skip = clamped_tree_skip(rows.len(), code.tree_scroll, list.height);
    let room = usize::from(list.width.saturating_sub(2));
    for (slot, row) in rows
        .iter()
        .skip(skip)
        .take(usize::from(list.height))
        .enumerate()
    {
        let rect = Rect {
            y: list.y + u16::try_from(slot).unwrap_or(0),
            height: 1,
            ..list
        };
        let idx = match row {
            TreeRow::Also => {
                put(buf, rect, 1, "also changed", dim());
                continue;
            }
            TreeRow::Folder(folder, count) => {
                let folded = code.filter.is_empty() && code.folded_dirs.contains(folder);
                let label = if folded {
                    format!("▸ {}/ ({count})", folder.to_string_lossy())
                } else {
                    format!("▾ {}/", folder.to_string_lossy())
                };
                put(buf, rect, 1, &shorten_middle(&label, room), dim());
                continue;
            }
            TreeRow::File(i) => *i,
        };
        let file = &reply.view.files[idx];
        let active = idx == code.file;
        let bg = if active {
            fill(buf, rect, " ", cursor_style);
            cursor_style
        } else {
            Style::default()
        };
        let indent = if file
            .path
            .parent()
            .is_some_and(|p| !p.as_os_str().is_empty())
        {
            2u16
        } else {
            1u16
        };
        let (badge, colour) = if code.is_viewed(idx) {
            ("✓", p.green)
        } else {
            file_badge(file, p)
        };
        let x = put(
            buf,
            rect,
            indent,
            badge,
            bg.fg(colour).add_modifier(Modifier::BOLD),
        ) + 1;
        let counts = format!("+{} −{}", file.added, file.removed);
        let counts_w = layout::cells(counts.width());
        let show_counts = rect.width > x + counts_w + 8;
        let name_room = usize::from(
            rect.width
                .saturating_sub(x + 1 + if show_counts { counts_w + 1 } else { 0 }),
        );
        let name = file
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| file.path.to_string_lossy().into_owned());
        put(
            buf,
            rect,
            x,
            &shorten_middle(&name, name_room),
            bg.fg(if active {
                p.text
            } else if code.is_viewed(idx) {
                p.overlay0
            } else {
                p.subtext0
            }),
        );
        if show_counts {
            let cx = rect.width.saturating_sub(counts_w + 1);
            put(buf, rect, cx, &counts, bg.fg(p.overlay0));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_diff_body(
    buf: &mut Buffer,
    area: Rect,
    reply: &DiffReply,
    code: &PrCodeState,
    wrap: bool,
    tints: DiffTints,
    p: &Palette,
    cursor_style: Style,
) {
    let num_w = super::number_width(reply).max(2);
    let skip = code.scroll.min(code.rows.len());
    let mut y = area.y;
    for (idx, row) in code.rows.iter().enumerate().skip(skip) {
        if y >= area.bottom() {
            break;
        }
        let h = code_row_height(reply, *row, area.width, num_w, wrap).min(area.bottom() - y);
        let rect = Rect {
            y,
            height: h,
            ..area
        };
        let selected = idx == code.cursor;
        match *row {
            PrCodeRow::File(fi) => {
                let file = &reply.view.files[fi];
                let bg = if selected {
                    cursor_style
                } else {
                    Style::new().bg(p.surface0)
                };
                draw_file_heading(buf, rect, file, code, fi, bg, p, false);
            }
            PrCodeRow::Note(fi) => {
                let file = &reply.view.files[fi];
                let note = if file.binary {
                    "  binary file changed"
                } else {
                    "  no diff hunks"
                };
                if selected {
                    fill(buf, rect, " ", cursor_style);
                }
                put(buf, rect, 1, note, dim());
            }
            PrCodeRow::Hunk { file, hunk } => {
                let h_data = &reply.view.files[file].hunks[hunk];
                if selected {
                    fill(buf, rect, " ", cursor_style);
                }
                let text = if h_data.header.is_empty() {
                    "@@".to_owned()
                } else {
                    format!("@@ {} @@", h_data.header)
                };
                put(
                    buf,
                    rect,
                    1,
                    &truncate(&text, usize::from(rect.width.saturating_sub(3))),
                    Style::new().fg(p.overlay0),
                );
            }
            PrCodeRow::Line { file, hunk, line } => {
                let dl = &reply.view.files[file].hunks[hunk].lines[line];
                let tones = code.line_tones(file, hunk, line);
                draw_diff_line(buf, rect, dl, tones, num_w, wrap, tints, p, selected);
            }
        }
        y += h;
    }
    if let Some(fi) = sticky_file(code, area)
        && let Some(file) = reply.view.files.get(fi)
    {
        let line = Rect { height: 1, ..area };
        draw_file_heading(
            buf,
            line,
            file,
            code,
            fi,
            Style::reset().bg(p.surface0),
            p,
            true,
        );
    }
    draw_scrollbar(buf, area, code.rows.len(), skip, p);
}

#[allow(clippy::too_many_arguments)]
fn draw_file_heading(
    buf: &mut Buffer,
    rect: Rect,
    file: &DiffFile,
    code: &PrCodeState,
    fi: usize,
    bg: Style,
    p: &Palette,
    sticky: bool,
) {
    fill(buf, rect, " ", bg);
    let marker = if code.folded.contains(&file.path) {
        "▸"
    } else {
        "▾"
    };
    let (badge, colour) = file_badge(file, p);
    let viewed = code.is_viewed(fi);
    let (prev_rect, next_rect) = heading_controls(rect, sticky);
    let scrollbar = u16::from(rect.width >= 64);
    let controls_start = prev_rect.map_or(rect.right().saturating_sub(scrollbar), |r| {
        r.x.saturating_sub(1)
    });
    let usable_w = controls_start.saturating_sub(rect.x);

    let mut x = put(buf, rect, 1, marker, bg.fg(p.overlay0));
    x = put(
        buf,
        rect,
        x + 1,
        badge,
        bg.fg(colour).add_modifier(Modifier::BOLD),
    );
    let stats = if viewed {
        format!(" ✓ +{} -{}", file.added, file.removed)
    } else {
        format!(" +{} -{}", file.added, file.removed)
    };
    let stats_w = layout::cells(stats.width());
    let path_room = usize::from(usable_w.saturating_sub(x + 2 + stats_w + 1));
    let path_str = file.path.to_string_lossy();
    x = put(
        buf,
        rect,
        x + 1,
        &truncate(&path_str, path_room),
        bg.fg(if viewed { p.subtext0 } else { p.text })
            .add_modifier(Modifier::BOLD),
    );
    if x + stats_w < usable_w {
        let mut sx = usable_w.saturating_sub(stats_w);
        if viewed {
            sx = put(buf, rect, sx, " ✓ ", bg.fg(p.green));
        } else {
            sx += 1;
        }
        sx = put(buf, rect, sx, &format!("+{}", file.added), bg.fg(p.green));
        put(
            buf,
            rect,
            sx + 1,
            &format!("-{}", file.removed),
            bg.fg(p.red),
        );
    }
    if let Some(pr) = prev_rect {
        put(buf, pr, 0, "▲ ", bg.fg(p.subtext0));
    }
    if let Some(nr) = next_rect {
        put(buf, nr, 0, "▼ ", bg.fg(p.subtext0));
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_diff_line(
    buf: &mut Buffer,
    rect: Rect,
    line: &DiffLine,
    tones: &[ToneSpan],
    num_w: u16,
    wrap: bool,
    tints: DiffTints,
    p: &Palette,
    selected: bool,
) {
    let row_bg = match line.kind {
        LineKind::Added => Some(tints.added),
        LineKind::Removed => Some(tints.removed),
        LineKind::Context => None,
    };
    let word_bg = match line.kind {
        LineKind::Added => Some(tints.added_words),
        LineKind::Removed => Some(tints.removed_words),
        LineKind::Context => None,
    };
    let mut base = match row_bg {
        Some(bg) => {
            fill(buf, rect, " ", Style::new().bg(bg));
            Style::new().bg(bg)
        }
        None => Style::default(),
    };
    if selected {
        base = base.add_modifier(Modifier::UNDERLINED);
    }
    let old_s = line.old.map_or_else(
        || " ".repeat(usize::from(num_w)),
        |n| format!("{n:>w$}", w = usize::from(num_w)),
    );
    let new_s = line.new.map_or_else(
        || " ".repeat(usize::from(num_w)),
        |n| format!("{n:>w$}", w = usize::from(num_w)),
    );
    let (sign, fg) = match line.kind {
        LineKind::Added => ("+", p.green),
        LineKind::Removed => ("-", p.red),
        LineKind::Context => (" ", p.text),
    };
    let top = Rect { height: 1, ..rect };
    let mut x = 1u16;
    if rect.width > num_w * 2 + 8 {
        x = put(buf, top, x, &old_s, base.fg(p.overlay0));
        x = put(buf, top, x + 1, &new_s, base.fg(p.overlay0));
        x += 1;
    }
    x = put(buf, top, x, sign, base.fg(fg));
    let scrollbar = u16::from(rect.width >= 64);
    let max_x = rect.right().saturating_sub(1 + scrollbar);
    let text_x = rect.x.saturating_add(x);
    let room = max_x.saturating_sub(text_x);
    if room == 0 {
        return;
    }
    let text_base = if tones.is_empty() {
        base.fg(fg)
    } else {
        base.fg(p.text)
    };
    let changed = word_bg.map_or(Style::new(), |bg| Style::new().bg(bg));
    let cells: Vec<super::diff::Glyph> =
        super::diff::glyphs(&line.text, &line.words, changed, text_base, tones).collect();
    if wrap {
        for (y, range) in (rect.y..rect.bottom()).zip(super::diff::wrap_lines(&cells, room)) {
            let mut col = text_x;
            for g in &cells[range] {
                if col.saturating_add(g.width) > max_x {
                    break;
                }
                super::diff::set(buf, col, y, g);
                col = col.saturating_add(g.width);
            }
        }
        return;
    }
    let mut col = text_x;
    for g in &cells {
        if col.saturating_add(g.width) > max_x {
            if col < max_x {
                put(
                    buf,
                    top,
                    col.saturating_sub(rect.x),
                    "›",
                    base.fg(p.overlay0),
                );
            }
            break;
        }
        super::diff::set(buf, col, rect.y, g);
        col = col.saturating_add(g.width);
    }
}

fn file_badge(file: &DiffFile, p: &Palette) -> (&'static str, Color) {
    match file.status {
        FileStatus::Added => ("A", p.green),
        FileStatus::Deleted => ("D", p.red),
        FileStatus::Modified => ("M", p.yellow),
    }
}
