//! The review panel's Files tab: the tree or a search, an open file with
//! line numbers and colour, and the history. Only rows on screen are
//! drawn.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use termada_proto::{FILES_LIMIT, FileText};

use super::panel::{Glyph, centred, duration, glyphs, set};
use super::{dim, put};
use crate::file_tree::{Row, SEARCH_LIMIT};
use crate::layout;
use crate::navigator::shorten_middle;
use crate::panel::{FilesTab, HistoryView, OpenFile, Panel};

/// Draws the Files tab of `panel` in `area`, the space below the tab line,
/// at `now_ms`, its cursor row in `cursor`.
pub fn draw(buf: &mut Buffer, area: Rect, panel: &Panel, cursor: Style, now_ms: i64) {
    if area.height == 0 {
        return;
    }
    let files = &panel.files;
    let header = Rect { height: 1, ..area };
    let body = Rect {
        y: area.y + 1,
        height: area.height - 1,
        ..area
    };
    let toggle = toggle_label(files);
    let room = Rect {
        width: header
            .width
            .saturating_sub(toggle.map_or(0, label_cells) + 2),
        ..header
    };
    put(buf, room, 1, &heading(files), dim());
    if let Some(label) = toggle {
        put(
            buf,
            header,
            header.width.saturating_sub(label_cells(label) + 1),
            label,
            Style::new().fg(Color::Cyan),
        );
    }
    if let Some(open) = &files.open {
        return file(buf, body, open, cursor);
    }
    if let Some(history) = &files.history {
        return commits(buf, body, history, cursor, now_ms);
    }
    let Some(reply) = &files.reply else {
        return centred(buf, body, "loading…", dim());
    };
    if let Some(problem) = &reply.problem {
        return centred(buf, body, problem, Style::new().fg(Color::Yellow));
    }
    if files.rows.is_empty() {
        let empty = if files.search.is_empty() {
            "no files".to_owned()
        } else {
            format!("nothing matches {}", files.search)
        };
        return centred(buf, body, &empty, dim());
    }
    for (n, row) in files.rows.iter().enumerate().skip(files.scroll) {
        let Some(y) = row_y(body, n - files.scroll) else {
            break;
        };
        let line = Rect {
            y,
            height: 1,
            ..body
        };
        let style = if n == files.cursor {
            cursor
        } else {
            Style::new()
        };
        list_row(buf, line, row, style);
    }
}

/// One row of the tree or of a search: a changed file marked `M` in the
/// first column, each row indented two columns a folder.
fn list_row(buf: &mut Buffer, line: Rect, row: &Row, style: Style) {
    let room = |from: u16| usize::from(line.width.saturating_sub(from + 1));
    match row {
        Row::Dir {
            label,
            depth,
            open,
            files,
            changed,
            dependency,
            ..
        } => {
            let x = indent(*depth);
            let name_style = if *dependency {
                dim().patch(style)
            } else {
                style
            };
            put(buf, line, x, if *open { "▾" } else { "▸" }, dim());
            let name = shorten_middle(&format!("{label}/"), room(x + 2));
            let end = put(buf, line, x + 2, &name, name_style);
            let count = match files {
                1 => "1 file".to_owned(),
                n => format!("{} files", thousands(*n)),
            };
            let end = put(buf, line, end + 2, &count, dim());
            if *changed > 0 {
                let end = put(buf, line, end, " · ", dim());
                put(
                    buf,
                    line,
                    end,
                    &format!("{changed} changed"),
                    Style::new().fg(Color::Yellow),
                );
            }
        }
        Row::File {
            label,
            depth,
            changed,
            hits,
            ..
        } => {
            if *changed {
                put(buf, line, 1, "M", Style::new().fg(Color::Yellow));
            }
            let x = indent(*depth) + 2;
            if hits.is_empty() {
                put(buf, line, x, &shorten_middle(label, room(x)), style);
            } else {
                matched(buf, line, x, label, hits, style, room(x));
            }
        }
    }
}

/// The column a row `depth` folders deep starts at.
fn indent(depth: usize) -> u16 {
    3 + layout::cells(depth.saturating_mul(2))
}

/// Draws `label` from column `x` with the characters at `hits` picked
/// out, its start cut when longer than `room` so the file name shows.
fn matched(
    buf: &mut Buffer,
    line: Rect,
    x: u16,
    label: &str,
    hits: &[usize],
    style: Style,
    room: usize,
) {
    let chars: Vec<char> = label.chars().collect();
    let (from, mut col) = if chars.len() > room {
        (chars.len() + 1 - room, put(buf, line, x, "…", dim()))
    } else {
        (0, x)
    };
    let hit = style.patch(Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD));
    for (i, c) in chars.iter().enumerate().skip(from) {
        let look = if hits.binary_search(&i).is_ok() {
            hit
        } else {
            style
        };
        col = put(buf, line, col, &c.to_string(), look);
    }
}

/// The tab's heading: the open file and its place among the files, the
/// history, or the search and the listing's place and counts.
fn heading(files: &FilesTab) -> String {
    if let Some(open) = &files.open {
        let path = open.path.to_string_lossy();
        return match open.number {
            Some((n, of)) => format!("{path} · {} of {}", thousands(n), thousands(of)),
            None => path.into_owned(),
        };
    }
    if files.history.is_some() {
        return "history: branches and commits".into();
    }
    let Some(reply) = &files.reply else {
        return String::new();
    };
    // What the reader typed or switched comes first, so a narrow panel
    // cuts the counts rather than the search.
    let mut parts = Vec::new();
    if files.searching || !files.search.is_empty() {
        let caret = if files.searching { "_" } else { "" };
        let found = match files.rows.len() {
            n if n >= SEARCH_LIMIT => format!("first {n}"),
            n => n.to_string(),
        };
        parts.push(format!("/{}{caret} · {found} found", files.search));
    }
    if files.changed_only {
        parts.push("changed only".into());
    }
    parts.push(format!(
        "{} · {} files · {} changed",
        reply.label,
        thousands(reply.files.len()),
        reply.changed.len()
    ));
    if reply.truncated {
        parts.push(format!("first {} files", thousands(FILES_LIMIT)));
    }
    parts.join(" · ")
}

/// The heading's tap target for what `z` does next, when the tree shows.
fn toggle_label(files: &FilesTab) -> Option<&'static str> {
    files.opens_all().map(|opens| {
        if opens {
            "▸ open all"
        } else {
            "▾ close all"
        }
    })
}

fn label_cells(label: &str) -> u16 {
    layout::cells(label.chars().count())
}

/// Whether column `x` of the heading row of `area`, the tab's space
/// below the tab line, is on its "open all" or "close all".
pub(crate) fn on_toggle(area: Rect, files: &FilesTab, x: u16) -> bool {
    toggle_label(files).is_some_and(|label| {
        let from = area.x + area.width.saturating_sub(label_cells(label) + 1);
        x >= from && x < from + label_cells(label)
    })
}

/// `20000` as `20,000`.
fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The screen row of the `n`th row shown, if the body has room.
fn row_y(body: Rect, n: usize) -> Option<u16> {
    let n = u16::try_from(n).ok()?;
    (n < body.height).then(|| body.y + n)
}

/// An open file: its note, or its lines with numbers and colour.
fn file(buf: &mut Buffer, body: Rect, open: &OpenFile, cursor: Style) {
    let Some(text) = &open.text else {
        return centred(buf, body, "loading…", dim());
    };
    if let Some(note) = &text.note {
        return centred(buf, body, note, dim());
    }
    let numbers = text.lines.len().to_string().len();
    let gutter = layout::cells(numbers + 2);
    for (n, line) in text.lines.iter().enumerate().skip(open.scroll) {
        let Some(y) = row_y(body, n - open.scroll) else {
            break;
        };
        let row = Rect {
            y,
            height: 1,
            ..body
        };
        let style = if n == open.cursor { cursor } else { dim() };
        put(buf, row, 1, &format!("{:>numbers$} ", n + 1), style);
        let tones = tones_of(text, n);
        text_row(
            buf,
            row,
            gutter,
            glyphs(line, &[], Style::new(), Style::new(), tones),
        );
    }
}

fn tones_of(text: &FileText, line: usize) -> &[termada_proto::ToneSpan] {
    text.tones.get(line).map_or(&[], Vec::as_slice)
}

/// Draws `cells` on `row` from column `from`, cut at the row's end.
fn text_row(buf: &mut Buffer, row: Rect, from: u16, cells: impl Iterator<Item = Glyph>) {
    let mut x = row.x + from;
    for g in cells {
        if x + g.width > row.right() {
            break;
        }
        set(buf, x, row.y, &g);
        x += g.width;
    }
}

/// The history: branches, then commits with author and age.
fn commits(buf: &mut Buffer, body: Rect, history: &HistoryView, cursor: Style, now_ms: i64) {
    let Some(h) = &history.reply else {
        return centred(buf, body, "loading…", dim());
    };
    if history.is_empty() {
        return centred(buf, body, "no branches or commits yet", dim());
    }
    let rows = h
        .branches
        .iter()
        .map(|b| ("branch".to_owned(), b.clone(), String::new()))
        .chain(h.commits.iter().map(|c| {
            let short: String = c.id.chars().take(7).collect();
            let age = duration(now_ms - c.at_ms);
            (
                short,
                c.subject.clone(),
                format!("{} · {age} ago", c.author),
            )
        }));
    for (n, (tag, text, after)) in rows.enumerate().skip(history.scroll) {
        let Some(y) = row_y(body, n - history.scroll) else {
            break;
        };
        let row = Rect {
            y,
            height: 1,
            ..body
        };
        let style = if n == history.cursor {
            cursor
        } else {
            Style::new()
        };
        put(buf, row, 1, &tag, dim());
        let end = put(buf, row, 9, &text, style);
        put(buf, row, end + 2, &after, dim());
    }
}
