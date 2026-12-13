//! Renders the `Code` sub-tab inside PR Preview: an optional file list beside
//! a unified diff body coloured with Termada's diff tints and zero reverse video.

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use termada_proto::{DiffFile, DiffLine, DiffReply, FileStatus, LineKind, ToneSpan};
use unicode_width::UnicodeWidthStr;

use super::{centred, centred_lines, dim, fill, put, truncate};
use crate::layout;
use crate::panel::{PrCodeRow, PrCodeState};
use crate::theme::{DiffTints, Palette};
use crate::view::ClientView;

/// File list column width (divider included) when the panel is wide enough.
const TREE_W: u16 = 26;
/// Minimum width for showing the file list beside the diff body.
const TREE_MIN: u16 = 80;

/// What a click inside the PR `Code` sub-tab hits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeHit {
    /// Jump to file `usize` from the file list.
    TreeFile(usize),
    /// Select (or fold/unfold if heading) body row `usize`.
    BodyRow(usize),
    /// Inside the Code area, off any interactive row.
    Inside,
}

fn split_code(area: Rect, has_files: bool) -> (Option<Rect>, Rect) {
    if has_files && area.width >= TREE_MIN {
        let tree = Rect {
            width: TREE_W - 1,
            ..area
        };
        let body = Rect {
            x: area.x + TREE_W,
            width: area.width.saturating_sub(TREE_W),
            ..area
        };
        (Some(tree), body)
    } else {
        (None, area)
    }
}

/// Hit-tests a click at `at` inside the `Code` content `area`.
pub fn hit(area: Rect, code: &PrCodeState, at: Position) -> CodeHit {
    let Some(reply) = code
        .reply
        .as_ref()
        .filter(|r| r.problem.is_none() && !r.view.files.is_empty())
    else {
        return CodeHit::Inside;
    };
    let (tree, body) = split_code(area, true);
    if let Some(tree_rect) = tree
        && tree_rect.contains(at)
    {
        let cap = usize::from(tree_rect.height);
        let skip = if cap == 0 || reply.view.files.len() <= cap {
            0
        } else {
            code.file
                .saturating_sub(cap / 2)
                .min(reply.view.files.len().saturating_sub(cap))
        };
        let idx = skip + usize::from(at.y - tree_rect.y);
        if idx < reply.view.files.len() {
            return CodeHit::TreeFile(idx);
        }
        return CodeHit::Inside;
    }
    if body.contains(at) {
        let idx = code.scroll + usize::from(at.y - body.y);
        if idx < code.rows.len() {
            return CodeHit::BodyRow(idx);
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

    let (tree_rect, body_rect) = split_code(area, true);
    if let Some(tree) = tree_rect {
        draw_file_list(buf, tree, reply, code, p, cursor_style);
        let sep = Rect {
            x: tree.right(),
            width: 1,
            ..tree
        };
        fill(buf, sep, "│", dim());
    }
    let tints = crate::theme::diff_tints(view.host_colors, view.light_terminal)
        .quantized(view.term_caps.color_depth);
    draw_diff_body(buf, body_rect, reply, code, tints, p, cursor_style);
}

fn draw_file_list(
    buf: &mut Buffer,
    area: Rect,
    reply: &DiffReply,
    code: &PrCodeState,
    p: &Palette,
    cursor_style: Style,
) {
    let cap = usize::from(area.height);
    let skip = if cap == 0 || reply.view.files.len() <= cap {
        0
    } else {
        code.file
            .saturating_sub(cap / 2)
            .min(reply.view.files.len().saturating_sub(cap))
    };
    for (slot, (idx, file)) in reply
        .view
        .files
        .iter()
        .enumerate()
        .skip(skip)
        .take(cap)
        .enumerate()
    {
        let rect = Rect {
            y: area.y + u16::try_from(slot).unwrap_or(0),
            height: 1,
            ..area
        };
        let active = idx == code.file;
        let bg = if active {
            fill(buf, rect, " ", cursor_style);
            cursor_style
        } else {
            Style::default()
        };
        let (badge, colour) = file_badge(file, p);
        let mut x = put(
            buf,
            rect,
            1,
            badge,
            bg.fg(colour).add_modifier(Modifier::BOLD),
        );
        x += 1;
        let name = file
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| file.path.to_string_lossy().into_owned());
        let room = usize::from(rect.width.saturating_sub(x + 1));
        put(
            buf,
            rect,
            x,
            &truncate(&name, room),
            bg.fg(if active { p.text } else { p.subtext0 }),
        );
    }
}

fn draw_diff_body(
    buf: &mut Buffer,
    area: Rect,
    reply: &DiffReply,
    code: &PrCodeState,
    tints: DiffTints,
    p: &Palette,
    cursor_style: Style,
) {
    let num_w = super::number_width(reply).max(2);
    let cap = usize::from(area.height);
    let skip = code.scroll.min(code.rows.len());
    for (slot, (idx, row)) in code
        .rows
        .iter()
        .enumerate()
        .skip(skip)
        .take(cap)
        .enumerate()
    {
        let rect = Rect {
            y: area.y + u16::try_from(slot).unwrap_or(0),
            height: 1,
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
                fill(buf, rect, " ", bg);
                let marker = if code.folded.contains(&file.path) {
                    "▸"
                } else {
                    "▾"
                };
                let (badge, colour) = file_badge(file, p);
                let mut x = put(buf, rect, 1, marker, bg.fg(p.overlay0));
                x = put(
                    buf,
                    rect,
                    x + 1,
                    badge,
                    bg.fg(colour).add_modifier(Modifier::BOLD),
                );
                let stats = format!(" +{} -{}", file.added, file.removed);
                let stats_w = layout::cells(stats.width());
                let path_room = usize::from(rect.width.saturating_sub(x + 2 + stats_w + 1));
                let path_str = file.path.to_string_lossy();
                x = put(
                    buf,
                    rect,
                    x + 1,
                    &truncate(&path_str, path_room),
                    bg.fg(p.text).add_modifier(Modifier::BOLD),
                );
                if x + stats_w < rect.width {
                    let sx = rect.width.saturating_sub(stats_w + 1);
                    let sx = put(buf, rect, sx, &format!("+{}", file.added), bg.fg(p.green));
                    put(
                        buf,
                        rect,
                        sx + 1,
                        &format!("-{}", file.removed),
                        bg.fg(p.red),
                    );
                }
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
                let h = &reply.view.files[file].hunks[hunk];
                if selected {
                    fill(buf, rect, " ", cursor_style);
                }
                let text = if h.header.is_empty() {
                    "@@".to_owned()
                } else {
                    format!("@@ {} @@", h.header)
                };
                put(
                    buf,
                    rect,
                    1,
                    &truncate(&text, usize::from(rect.width.saturating_sub(2))),
                    Style::new().fg(p.overlay0),
                );
            }
            PrCodeRow::Line { file, hunk, line } => {
                let dl = &reply.view.files[file].hunks[hunk].lines[line];
                let tones = code.line_tones(file, hunk, line);
                draw_diff_line(buf, rect, dl, tones, num_w, tints, p, selected);
            }
        }
    }
}

fn draw_diff_line(
    buf: &mut Buffer,
    rect: Rect,
    line: &DiffLine,
    tones: &[ToneSpan],
    num_w: u16,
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
    let mut x = 1u16;
    if rect.width > num_w * 2 + 8 {
        x = put(buf, rect, x, &old_s, base.fg(p.overlay0));
        x = put(buf, rect, x + 1, &new_s, base.fg(p.overlay0));
        x += 1;
    }
    x = put(buf, rect, x, sign, base.fg(fg));
    let max_x = rect.right().saturating_sub(1);
    let text_base = if tones.is_empty() {
        base.fg(fg)
    } else {
        base.fg(p.text)
    };
    let changed = word_bg.map_or(Style::new(), |bg| Style::new().bg(bg));
    let mut col = rect.x.saturating_add(x);
    for g in super::diff::glyphs(&line.text, &line.words, changed, text_base, tones) {
        if col.saturating_add(g.width) > max_x {
            if col < max_x {
                put(
                    buf,
                    rect,
                    col.saturating_sub(rect.x),
                    "›",
                    base.fg(p.overlay0),
                );
            }
            break;
        }
        super::diff::set(buf, col, rect.y, &g);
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
