//! The diff body: rows, gutters, splits and comments.

use super::*;

pub(in crate::draw) fn status(file: &DiffFile) -> (&'static str, Color) {
    match file.status {
        FileStatus::Added => ("A", Color::Green),
        FileStatus::Deleted => ("D", Color::Red),
        FileStatus::Modified => ("M", Color::Yellow),
    }
}

/// The widest line number in `reply`, in columns.
pub(in crate::draw) fn number_width(reply: &DiffReply) -> u16 {
    let most = reply
        .view
        .files
        .iter()
        .flat_map(|f| &f.hunks)
        .flat_map(|h| &h.lines)
        .flat_map(|l| [l.old, l.new])
        .flatten()
        .max()
        .unwrap_or(0);
    u16::try_from(most.to_string().len()).unwrap_or(1)
}

/// True for files whose lines wrap instead of being cut: prose, and
/// every file when the panel wraps code.
pub(in crate::draw) fn wraps(panel: &Panel, file: &DiffFile) -> bool {
    panel.wrap
        || file
            .path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "md" | "markdown" | "txt"))
}

/// The file whose heading is drawn over the body's first row when
/// `first` is the first row drawn and is not a heading: a body of two
/// rows or more scrolled into a file keeps that file's name in sight.
pub(in crate::draw) fn sticky(panel: &Panel, area: Rect, first: usize) -> Option<usize> {
    match panel.rows.get(first)? {
        PanelRow::File(_) => None,
        row if area.height >= 2 => Some(row.file()),
        _ => None,
    }
}

/// The first body row drawn: the scroll position, moved down while wrapped
/// rows would push the cursor past the bottom, and up one when the sticky
/// heading would cover the cursor.
pub(in crate::draw) fn first_row(
    reply: &DiffReply,
    panel: &Panel,
    area: Rect,
    numbers: u16,
    opening: Option<Opening>,
) -> usize {
    let first = scrolled_row(reply, panel, area, numbers, opening);
    if first == panel.cursor && first > 0 && sticky(panel, area, first).is_some() {
        first - 1
    } else {
        first
    }
}

/// The scroll position, moved down while wrapped rows or a comment being
/// written would push the cursor past the bottom.
pub(in crate::draw) fn scrolled_row(
    reply: &DiffReply,
    panel: &Panel,
    area: Rect,
    numbers: u16,
    opening: Option<Opening>,
) -> usize {
    let first = panel.scroll.min(panel.rows.len());
    let last = opening.map_or(panel.cursor, |o| o.row.max(panel.cursor));
    if first >= last || last >= panel.rows.len() {
        return first;
    }
    let height = area.height.saturating_sub(opening.map_or(0, |o| o.height));
    first_fitting(first, last, height, |row| {
        row_height(reply, panel, panel.rows[row], area.width, numbers)
    })
}

/// The first row to draw, no earlier than `from`, so that `last` ends
/// inside `height`.
pub(super) fn first_fitting(
    from: usize,
    last: usize,
    height: u16,
    row_height: impl Fn(usize) -> u16,
) -> usize {
    let mut room = height;
    (from..=last)
        .rev()
        .take_while(|row| match room.checked_sub(row_height(*row)) {
            Some(left) => {
                room = left;
                true
            }
            None => false,
        })
        .last()
        .unwrap_or(last)
}

/// Where the wheel leaves a body of `rows` rows drawn from `first`: the
/// first row drawn after `by` rows, stopping once the last row is in
/// sight, and the last row that fits whole below it.
pub(super) fn wheeled(
    rows: usize,
    first: usize,
    by: isize,
    height: u16,
    row_height: impl Fn(usize) -> u16,
) -> (usize, usize) {
    let Some(last) = rows.checked_sub(1) else {
        return (0, 0);
    };
    let first = first
        .saturating_add_signed(by)
        .min(first_fitting(0, last, height, &row_height));
    let mut below = 0u16;
    let fits = (first..rows)
        .take_while(|row| {
            below = below.saturating_add(row_height(*row));
            below <= height
        })
        .last();
    (first, fits.unwrap_or(first))
}

/// The scroll position and cursor after the wheel moves the body by `by`
/// rows. The cursor stays among the rows in sight, since drawing would
/// otherwise move the body back to show it.
pub fn wheel(panel: &Panel, area: Rect, by: isize) -> Option<(usize, usize)> {
    let reply = panel.reply.as_ref()?;
    let numbers = number_width(reply);
    let shown = scrolled_row(reply, panel, area, numbers, None);
    let (first, last) = wheeled(panel.rows.len(), shown, by, area.height, |row| {
        row_height(reply, panel, panel.rows[row], area.width, numbers)
    });
    let below_heading = first + usize::from(sticky(panel, area, first).is_some());
    Some((first, panel.cursor.clamp(below_heading.min(last), last)))
}

/// What a click on the sticky file heading at the top of the diff body hits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StickyHit {
    /// Collapse the sticky file and land on its heading.
    Fold(usize),
    /// Jump to the previous changed file.
    PrevFile(usize),
    /// Jump to the next changed file.
    NextFile(usize),
}

/// Interactive hitboxes placed on the right end of the sticky file heading.
pub(super) fn sticky_controls(line: Rect) -> (Option<Rect>, Option<Rect>) {
    let mut right = line.right().saturating_sub(u16::from(line.width >= 64));
    if line.width >= 48 {
        right = right.saturating_sub(2);
        let n = Rect {
            x: right,
            y: line.y,
            width: 2,
            height: 1,
        };
        right = right.saturating_sub(2);
        let p = Rect {
            x: right,
            y: line.y,
            width: 2,
            height: 1,
        };
        (Some(p), Some(n))
    } else {
        (None, None)
    }
}

/// Hit-tests a click at `at` against the sticky file heading, if one is drawn
/// on row `area.y`.
pub fn sticky_hit(panel: &Panel, area: Rect, at: ratatui::layout::Position) -> Option<StickyHit> {
    if at.y != area.y || !area.contains(at) {
        return None;
    }
    let reply = panel.reply.as_ref()?;
    let numbers = number_width(reply);
    let first = first_row(reply, panel, area, numbers, None);
    let file = sticky(panel, area, first)?;
    let line = Rect { height: 1, ..area };
    let (prev, next) = sticky_controls(line);
    if prev.is_some_and(|r| r.contains(at)) {
        return Some(StickyHit::PrevFile(file));
    }
    if next.is_some_and(|r| r.contains(at)) {
        return Some(StickyHit::NextFile(file));
    }
    Some(StickyHit::Fold(file))
}

/// The body row drawn at screen row `y` of `area`, as `diff_body` lays
/// the rows out; the sticky heading counts as its file's heading.
pub fn body_row_at(panel: &Panel, area: Rect, y: u16) -> Option<usize> {
    let reply = panel.reply.as_ref()?;
    let numbers = number_width(reply);
    let first = first_row(reply, panel, area, numbers, None);
    if y == area.y
        && let Some(file) = sticky(panel, area, first)
    {
        return panel.rows.iter().position(|r| *r == PanelRow::File(file));
    }
    let mut top = area.y;
    for (index, row) in panel.rows.iter().enumerate().skip(first) {
        let bottom = top.saturating_add(row_height(reply, panel, *row, area.width, numbers));
        if (top..bottom).contains(&y) {
            return Some(index);
        }
        if bottom >= area.bottom() {
            return None;
        }
        top = bottom;
    }
    None
}

pub(in crate::draw) fn diff_body(
    buf: &mut Buffer,
    area: Rect,
    reply: &DiffReply,
    panel: &Panel,
    tints: DiffTints,
    draft: Option<Draft>,
    p: &Palette,
) {
    let numbers = number_width(reply);
    let mut y = area.y;
    let selected = panel
        .anchor
        .map(|a| a.min(panel.cursor)..=a.max(panel.cursor));
    let opening = draft.map(|d| Opening {
        row: draft_row(panel, d.target),
        height: card_height(&draft_rows(
            d,
            card_room(area.width, numbers),
            CardInk::PLAIN,
        )),
    });
    let first = first_row(reply, panel, area, numbers, opening);
    for (index, row) in panel.rows.iter().enumerate().skip(first) {
        if y >= area.bottom() {
            break;
        }
        let room = Rect {
            y,
            height: area.bottom() - y,
            ..area
        };
        let height = match row {
            _ if draft.is_some_and(|d| d.edits(*row)) => 0,
            PanelRow::Comment { comment, .. } => {
                match panel.comments.iter().find(|c| c.id == *comment) {
                    Some(c) => {
                        let rows = comment_rows(c, card_room(area.width, numbers), CardInk::of(p));
                        paint_card(buf, room, numbers, p, index == panel.cursor, &rows)
                    }
                    None => 1,
                }
            }
            _ => draw_row(buf, room, reply, panel, *row, numbers, tints),
        };
        let rect = Rect {
            height: height.min(room.height),
            ..room
        };
        if selected.as_ref().is_some_and(|s| s.contains(&index)) {
            fill(
                buf,
                Rect { width: 1, ..rect },
                "▎",
                Style::new().fg(Color::Yellow),
            );
        }
        if index == panel.cursor && draft.is_none() && !matches!(row, PanelRow::Comment { .. }) {
            underline(buf, rect);
        }
        y += height;
        if let Some(d) = draft.filter(|_| opening.is_some_and(|o| o.row == index))
            && y < area.bottom()
        {
            let below = Rect {
                y,
                height: area.bottom() - y,
                ..area
            };
            let rows = draft_rows(d, card_room(area.width, numbers), CardInk::of(p));
            y += paint_card(buf, below, numbers, p, false, &rows);
        }
    }
    if let Some(file) = sticky(panel, area, first) {
        let line = Rect { height: 1, ..area };
        let bg = Style::reset().bg(p.surface0);
        fill(buf, line, " ", bg);
        let diff_file = &reply.view.files[file];
        let (prev_rect, next_rect) = sticky_controls(line);
        let left_end = prev_rect.map_or(line.right(), |r| r.x.saturating_sub(1));
        let heading_rect = Rect {
            width: left_end.saturating_sub(line.x),
            ..line
        };
        file_heading(buf, heading_rect, panel, diff_file);
        if let Some(pr) = prev_rect {
            put(buf, pr, 0, "▲ ", bg.fg(p.subtext0));
        }
        if let Some(nr) = next_rect {
            put(buf, nr, 0, "▼ ", bg.fg(p.subtext0));
        }
    }
    draw_scrollbar(buf, area, panel.rows.len(), first, p);
}

fn wrapped_rows(line: &DiffLine, room: u16) -> u16 {
    if room == 0 {
        return 1;
    }
    let cells: Vec<Glyph> = line_glyphs(line, Style::new(), Style::new(), &[]).collect();
    layout::cells(wrap_lines(&cells, room).len().max(1))
}

/// The rows `row` takes at `width`: more than one for a wrapped line or a
/// comment.
pub(in crate::draw) fn row_height(
    reply: &DiffReply,
    panel: &Panel,
    row: PanelRow,
    width: u16,
    numbers: u16,
) -> u16 {
    if let PanelRow::Comment { comment, .. } = row {
        return panel
            .comments
            .iter()
            .find(|c| c.id == comment)
            .map_or(1, |c| {
                card_height(&comment_rows(c, card_room(width, numbers), CardInk::PLAIN))
            });
    }
    let half_room = |w: u16| w.saturating_sub(numbers + 3);
    match row {
        PanelRow::Line { file, hunk, line } => {
            let file = &reply.view.files[file];
            if !wraps(panel, file) {
                return 1;
            }
            let room = width.saturating_sub(gutter_width(numbers) + 2);
            wrapped_rows(&file.hunks[hunk].lines[line], room)
        }
        PanelRow::Context { file, old, new } => {
            let file = &reply.view.files[file];
            if !wraps(panel, file) {
                return 1;
            }
            let shown = context_line(panel, file, old, new);
            if panel.mode == DiffMode::Unified {
                let room = width.saturating_sub(gutter_width(numbers) + 2);
                wrapped_rows(&shown, room)
            } else {
                let half_w = width.saturating_sub(1) / 2;
                wrapped_rows(&shown, half_room(half_w))
            }
        }
        PanelRow::Pair {
            file,
            hunk,
            old,
            new,
        } => {
            let file = &reply.view.files[file];
            if !wraps(panel, file) {
                return 1;
            }
            let lines = &file.hunks[hunk].lines;
            let left_w = width.saturating_sub(1) / 2;
            let right_w = width.saturating_sub(left_w + 1);
            let lh = old.map_or(1, |i| wrapped_rows(&lines[i], half_room(left_w)));
            let rh = new.map_or(1, |i| wrapped_rows(&lines[i], half_room(right_w)));
            lh.max(rh).max(1)
        }
        _ => 1,
    }
}

/// Columns before a unified line's sign: both line numbers and a space
/// after each.
pub(in crate::draw) fn gutter_width(numbers: u16) -> u16 {
    numbers * 2 + 2
}

/// A line's text as glyphs, its changed words in `changed`, with the
/// missing-newline note.
pub(in crate::draw) fn line_glyphs<'a>(
    line: &'a DiffLine,
    base: Style,
    changed: Style,
    tones: &'a [ToneSpan],
) -> impl Iterator<Item = Glyph> + 'a {
    let note = if line.no_newline {
        " (no newline at end)"
    } else {
        ""
    };
    glyphs(&line.text, &line.words, changed, base, tones).chain(glyphs(
        note,
        &[],
        changed,
        dim(),
        &[],
    ))
}

/// A file's heading: fold mark, status, folder dimmed (cut from the left
/// when short of room) and name in bold, then, at the right edge, its
/// marks and counts. An open file's heading runs a rule to the counts.
pub(in crate::draw) fn file_heading(buf: &mut Buffer, line: Rect, panel: &Panel, file: &DiffFile) {
    let folded = panel.is_folded(file);
    put(buf, line, 0, if folded { "▸" } else { "▾" }, dim());
    let (letter, colour) = status(file);
    put(buf, line, 2, letter, Style::new().fg(colour));
    let mut marks: Vec<(String, Style)> = Vec::new();
    if file.also {
        marks.push(("also changed".into(), dim()));
    }
    if panel.is_viewed(file) {
        marks.push(("✓".into(), Style::new().fg(Color::Green)));
    }
    if file.binary {
        marks.push(("binary".into(), dim()));
    } else {
        marks.push((format!("+{}", file.added), Style::new().fg(Color::Green)));
        marks.push((format!("−{}", file.removed), Style::new().fg(Color::Red)));
    }
    let marks_width: usize = marks.iter().map(|(m, _)| m.width() + 1).sum();
    let right = line.width.saturating_sub(layout::cells(marks_width));
    let path = file.path.to_string_lossy();
    let (folder, name) = match path.rfind('/') {
        Some(at) => (&path[..=at], &path[at + 1..]),
        None => ("", &path[..]),
    };
    let room = usize::from(right.saturating_sub(4 + 1));
    let name = super::super::truncate(name, room);
    let folder = cut_left(folder, room.saturating_sub(name.width()));
    let mut end = put(buf, line, 4, &folder, dim());
    end = put(
        buf,
        line,
        end,
        &name,
        Style::new().add_modifier(Modifier::BOLD),
    );
    if !folded && right > end + 2 {
        let rule = "─".repeat(usize::from(right - end - 2));
        put(buf, line, end + 1, &rule, dim());
    }
    let mut at = right;
    for (mark, style) in &marks {
        at = put(buf, line, at, mark, *style) + 1;
    }
}

/// `text` cut from the left to `width` columns, an ellipsis marking the
/// cut.
pub(in crate::draw) fn cut_left(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    if width == 0 {
        return String::new();
    }
    let mut kept: Vec<char> = Vec::new();
    let mut used = 1;
    for c in text.chars().rev() {
        let w = c.width().unwrap_or(0);
        if used + w > width {
            break;
        }
        used += w;
        kept.push(c);
    }
    std::iter::once('…').chain(kept.into_iter().rev()).collect()
}

/// Draws one body row at the top of `area`, added and removed lines on
/// `tints`; returns the rows it took.
pub(in crate::draw) fn draw_row(
    buf: &mut Buffer,
    area: Rect,
    reply: &DiffReply,
    panel: &Panel,
    row: PanelRow,
    numbers: u16,
    tints: DiffTints,
) -> u16 {
    let line = Rect { height: 1, ..area };
    let files = &reply.view.files;
    let look = |file| Look {
        panel,
        file,
        numbers,
        tints,
    };
    match row {
        PanelRow::File(f) => {
            file_heading(buf, line, panel, &files[f]);
            1
        }
        PanelRow::Note(f) => {
            let file = &files[f];
            let note = match file.withheld {
                _ if file.binary => "binary file".to_owned(),
                Some(Withheld::TooLarge) => "too many lines to show · e opens the file".to_owned(),
                Some(Withheld::NotSent) => "loading…".to_owned(),
                None => String::new(),
            };
            put(buf, line, gutter_width(numbers), &note, dim());
            1
        }
        PanelRow::Comment { comment, .. } => {
            // `diff_body` draws comments as cards.
            let _ = comment;
            1
        }
        PanelRow::Hunk { file, hunk } => {
            let f = &files[file];
            let mark = if panel.gap_open(f, hunk) {
                "▴"
            } else {
                "⋯"
            };
            let hidden = match gap_above(f, hunk).map_or(0, |g| g.count) {
                0 => String::new(),
                1 => format!("{mark} 1 line"),
                n => format!("{mark} {n} lines"),
            };
            let mut end = put(buf, line, gutter_width(numbers), &hidden, dim());
            let header = files[file].hunks[hunk].header.trim();
            if !header.is_empty() {
                if end > gutter_width(numbers) {
                    end = put(buf, line, end, " · ", dim());
                }
                let room = usize::from(line.width.saturating_sub(end + 1));
                let header = super::super::truncate(header, room);
                end = put(buf, line, end, &header, Style::new().fg(Color::Cyan));
            }
            let rule = "╌".repeat(usize::from(line.width.saturating_sub(end + 1)));
            put(buf, line, end + 1, &rule, dim());
            1
        }
        PanelRow::Line {
            file,
            hunk,
            line: i,
        } => {
            let file = &files[file];
            let height = row_height(reply, panel, row, area.width, numbers).min(area.height);
            let wrap = wraps(panel, file);
            unified(
                buf,
                area,
                height,
                wrap,
                look(file),
                &file.hunks[hunk].lines[i],
            )
        }
        PanelRow::Context { file: f, old, new } => {
            let file = &files[f];
            let diff_line = context_line(panel, file, old, new);
            match panel.mode {
                DiffMode::Unified => {
                    let height =
                        row_height(reply, panel, row, area.width, numbers).min(area.height);
                    unified(
                        buf,
                        area,
                        height,
                        wraps(panel, file),
                        look(file),
                        &diff_line,
                    )
                }
                DiffMode::SideBySide => {
                    let height =
                        row_height(reply, panel, row, area.width, numbers).min(area.height);
                    let wrap = wraps(panel, file);
                    let (left, right) = halves(buf, area, height);
                    half(buf, left, Side::Old, wrap, look(file), &diff_line);
                    half(buf, right, Side::New, wrap, look(file), &diff_line);
                    height
                }
            }
        }
        PanelRow::Pair {
            file,
            hunk,
            old,
            new,
        } => {
            let file = &files[file];
            let lines = &file.hunks[hunk].lines;
            let height = row_height(reply, panel, row, area.width, numbers).min(area.height);
            let wrap = wraps(panel, file);
            let (left, right) = halves(buf, area, height);
            for (rect, at, which) in [(left, old, Side::Old), (right, new, Side::New)] {
                match at {
                    Some(at) => half(buf, rect, which, wrap, look(file), &lines[at]),
                    // A side with no line here is hatched, so it reads as
                    // absent rather than blank.
                    None => fill(buf, rect, "╱", dim()),
                }
            }
            height
        }
    }
}

/// An unchanged line between hunks as a diff line, its text from the
/// file's tones (empty until they arrive).
pub(in crate::draw) fn context_line(
    panel: &Panel,
    file: &DiffFile,
    old: u32,
    new: u32,
) -> DiffLine {
    let text = panel
        .tones
        .get(&file.path)
        .and_then(|t| t.new_text.get(usize::try_from(new).ok()?.checked_sub(1)?))
        .cloned()
        .unwrap_or_default();
    DiffLine {
        kind: LineKind::Context,
        old: Some(old),
        new: Some(new),
        text,
        words: Vec::new(),
        no_newline: false,
    }
}

/// What every line of one file is drawn with.
#[derive(Clone, Copy)]
pub(in crate::draw) struct Look<'a> {
    pub(in crate::draw) panel: &'a Panel,
    pub(in crate::draw) file: &'a DiffFile,
    /// Digits in a line number.
    pub(in crate::draw) numbers: u16,
    pub(in crate::draw) tints: DiffTints,
}

/// One unified line `height` rows tall: both numbers, then the text,
/// wrapped when `wrap`.
pub(in crate::draw) fn unified(
    buf: &mut Buffer,
    area: Rect,
    height: u16,
    wrap: bool,
    look: Look,
    diff_line: &DiffLine,
) -> u16 {
    let Look {
        panel,
        file,
        numbers,
        tints,
    } = look;
    let which = match diff_line.kind {
        LineKind::Removed => Side::Old,
        _ => Side::New,
    };
    let tones = line_tones(panel, file, diff_line, which);
    tint(buf, Rect { height, ..area }, diff_line, tints);
    let gutter = format!(
        "{} {} ",
        number(diff_line.old, numbers),
        number(diff_line.new, numbers)
    );
    let line = Rect { height: 1, ..area };
    let col = put(buf, line, 0, &gutter, gutter_style(diff_line, tones));
    let text_area = Rect {
        x: area.x + col,
        width: area.width.saturating_sub(col),
        ..area
    };
    side(
        buf,
        text_area,
        diff_line,
        panel.hscroll,
        wrap,
        tones,
        changed_words(diff_line, tints),
    )
}

/// The two halves of a side-by-side row of `height` lines, with the rule between them drawn.
pub(in crate::draw) fn halves(buf: &mut Buffer, area: Rect, height: u16) -> (Rect, Rect) {
    let half = area.width.saturating_sub(1) / 2;
    let band = Rect {
        height: height.min(area.height),
        ..area
    };
    fill(
        buf,
        Rect {
            x: area.x + half,
            width: 1,
            ..band
        },
        "│",
        dim(),
    );
    let left = Rect {
        width: half,
        ..band
    };
    let right = Rect {
        x: area.x + half + 1,
        width: area.width.saturating_sub(half + 1),
        ..band
    };
    (left, right)
}

/// `diff_line` as side `which` of a side-by-side row, in `rect`.
pub(in crate::draw) fn half(
    buf: &mut Buffer,
    rect: Rect,
    which: Side,
    wrap: bool,
    look: Look,
    diff_line: &DiffLine,
) {
    let Look {
        panel,
        file,
        numbers,
        tints,
    } = look;
    let n = match which {
        Side::Old => diff_line.old,
        Side::New => diff_line.new,
    };
    let tones = line_tones(panel, file, diff_line, which);
    tint(buf, rect, diff_line, tints);
    let style = gutter_style(diff_line, tones);
    let top = Rect { height: 1, ..rect };
    let col = put(buf, top, 0, &format!("{} ", number(n, numbers)), style);
    let text_area = Rect {
        x: rect.x + col,
        width: rect.width.saturating_sub(col),
        ..rect
    };
    side(
        buf,
        text_area,
        diff_line,
        panel.hscroll,
        wrap,
        tones,
        changed_words(diff_line, tints),
    );
}

#[derive(Clone, Copy)]
pub(in crate::draw) enum Side {
    Old,
    New,
}

/// The tones for `line` on side `which` of `file`, when the panel has
/// that side's tones (a side without any is stored empty).
pub(in crate::draw) fn line_tones<'a>(
    panel: &'a Panel,
    file: &DiffFile,
    line: &DiffLine,
    which: Side,
) -> Option<&'a [ToneSpan]> {
    let tones = panel.tones.get(&file.path)?;
    let (lines, n) = match which {
        Side::Old => (&tones.old, line.old),
        Side::New => (&tones.new, line.new),
    };
    if lines.is_empty() {
        return None;
    }
    let at = usize::try_from(n?.checked_sub(1)?).ok()?;
    Some(lines.get(at).map_or(&[], Vec::as_slice))
}

/// The add or remove colour, if `line` has one.
pub(in crate::draw) fn change_colour(line: &DiffLine) -> Option<Color> {
    match line.kind {
        LineKind::Added => Some(Color::Green),
        LineKind::Removed => Some(Color::Red),
        LineKind::Context => None,
    }
}

/// Line numbers are dim, or carry the change colour when the text has
/// tones instead.
pub(in crate::draw) fn gutter_style(line: &DiffLine, tones: Option<&[ToneSpan]>) -> Style {
    match (tones, change_colour(line)) {
        (Some(_), Some(c)) => Style::new().fg(c),
        _ => dim(),
    }
}

/// A tone in the 16 named colours, so any terminal theme reads it.
pub(in crate::draw) fn tone_style(tone: Tone) -> Style {
    let fg = |c| Style::new().fg(c);
    match tone {
        Tone::Keyword => fg(Color::Magenta),
        Tone::Function => fg(Color::Blue),
        Tone::Type | Tone::Attribute => fg(Color::Yellow),
        Tone::String => fg(Color::Green),
        Tone::Comment => fg(Color::DarkGray),
        Tone::Number | Tone::Constant => fg(Color::Cyan),
        Tone::Tag => fg(Color::Red),
        Tone::Heading => Style::new().add_modifier(Modifier::BOLD),
        Tone::Link => Style::new().add_modifier(Modifier::UNDERLINED),
        Tone::Operator | Tone::Punctuation | Tone::Property => Style::new(),
    }
}

pub(in crate::draw) fn number(n: Option<u32>, width: u16) -> String {
    let width = usize::from(width);
    n.map_or_else(|| " ".repeat(width), |n| format!("{n:>width$}"))
}

/// Draws a sign and a line's text in `area`: wrapped onto as many rows as
/// it needs when `wrap`, otherwise on one row, shifted by `hscroll` and
/// ending in `›` when cut. With `tones` the text takes their colours and
/// only the sign carries the change colour. Returns the rows used.
pub(in crate::draw) fn side(
    buf: &mut Buffer,
    area: Rect,
    line: &DiffLine,
    hscroll: u16,
    wrap: bool,
    tones: Option<&[ToneSpan]>,
    changed: Style,
) -> u16 {
    if area.width < 3 || area.height == 0 {
        return 1;
    }
    let sign = match line.kind {
        LineKind::Added => "+",
        LineKind::Removed => "-",
        LineKind::Context => " ",
    };
    let change = change_colour(line).map_or(Style::new(), |c| Style::new().fg(c));
    put(buf, Rect { height: 1, ..area }, 0, sign, change);
    let cells = match tones {
        Some(tones) => line_glyphs(line, Style::new(), changed, tones),
        None => line_glyphs(line, change, changed, &[]),
    };
    let room = area.width - 2;
    let x = area.x + 2;
    if wrap {
        let cells: Vec<Glyph> = cells.collect();
        let mut used = 0;
        for (y, range) in (area.y..area.bottom()).zip(wrap_lines(&cells, room)) {
            let mut col = 0u16;
            for g in &cells[range] {
                set(buf, x + col, y, g);
                col += g.width;
            }
            used += 1;
        }
        return used.max(1);
    }
    let mut col = 0u16;
    let mut skipped = 0u16;
    for g in cells {
        if skipped < hscroll {
            skipped += g.width;
            continue;
        }
        if col + g.width > room {
            buf[(x + room - 1, area.y)].set_symbol("›").set_style(dim());
            break;
        }
        set(buf, x + col, area.y, &g);
        col += g.width;
    }
    1
}

/// `text` wrapped at word boundaries to `room` columns, one string per
/// row; an empty line stays one empty row.
pub(in crate::draw) fn wrap_text(text: &str, room: u16) -> Vec<String> {
    text.lines()
        .flat_map(|line| {
            let cells: Vec<Glyph> = glyphs(line, &[], Style::new(), Style::new(), &[]).collect();
            let rows: Vec<String> = wrap_lines(&cells, room)
                .into_iter()
                .map(|r| cells[r].iter().map(|g| g.symbol.as_str()).collect())
                .collect();
            if rows.is_empty() {
                vec![String::new()]
            } else {
                rows
            }
        })
        .collect()
}

/// `cells` split into rows of at most `room` columns, breaking after the
/// last space that fits (or inside a word longer than a row); a row never
/// starts with the space it broke at.
pub(in crate::draw) fn wrap_lines(cells: &[Glyph], room: u16) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    while start < cells.len() {
        let mut col = 0u16;
        let mut end = start;
        let mut space = None;
        while end < cells.len() && col + cells[end].width <= room {
            if cells[end].symbol == " " {
                space = Some(end);
            }
            col += cells[end].width;
            end += 1;
        }
        let cut = match space {
            Some(at) if end < cells.len() && at > start => at,
            _ => end.max(start + 1),
        };
        out.push(start..cut);
        start = cut;
        while start < cells.len() && cells[start].symbol == " " {
            start += 1;
        }
    }
    out
}

/// One drawn character: its symbol, columns, and style.
pub(in crate::draw) struct Glyph {
    pub(in crate::draw) symbol: String,
    pub(in crate::draw) width: u16,
    pub(in crate::draw) style: Style,
}

pub(in crate::draw) fn set(buf: &mut Buffer, x: u16, y: u16, g: &Glyph) {
    if buf.area.contains((x, y).into()) {
        buf[(x, y)].set_symbol(&g.symbol).set_style(g.style);
    }
}

/// `text` as glyphs, made as they are taken, so a caller drawing one row
/// of a long line stops at the row's end: tabs expand, control characters
/// show as `�`, zero width marks join the character before them, bytes
/// inside a tone span take its style, and bytes inside `words` take
/// `changed` over it. `words` and `tones` are in line order.
pub(in crate::draw) fn glyphs<'a>(
    text: &'a str,
    words: &'a [(u32, u32)],
    changed: Style,
    base: Style,
    tones: &'a [ToneSpan],
) -> impl Iterator<Item = Glyph> + 'a {
    let text = text.strip_suffix('\r').unwrap_or(text);
    let mut chars = text.char_indices().peekable();
    let (mut tone, mut word) = (0, 0);
    let mut col = 0u16;
    let mut spaces = (0u16, Style::new());
    std::iter::from_fn(move || {
        if spaces.0 > 0 {
            spaces.0 -= 1;
            return Some(Glyph {
                symbol: " ".into(),
                width: 1,
                style: spaces.1,
            });
        }
        loop {
            let (at, c) = chars.next()?;
            let at = u32::try_from(at).unwrap_or(u32::MAX);
            while tones.get(tone).is_some_and(|t| t.end <= at) {
                tone += 1;
            }
            while words.get(word).is_some_and(|&(_, e)| e <= at) {
                word += 1;
            }
            let style = tones
                .get(tone)
                .filter(|t| t.start <= at)
                .map_or(base, |t| base.patch(tone_style(t.tone)));
            let style = if words.get(word).is_some_and(|&(s, _)| s <= at) {
                style.patch(changed)
            } else {
                style
            };
            if c == '\t' {
                let width = TAB - col % TAB;
                col += width;
                spaces = (width - 1, style);
                return Some(Glyph {
                    symbol: " ".into(),
                    width: 1,
                    style,
                });
            }
            let (c, width) = match c.width() {
                _ if c.is_control() => ('�', 1),
                Some(0) | None => continue,
                Some(w) => (c, u16::try_from(w).unwrap_or(1)),
            };
            let mut symbol = c.to_string();
            while let Some(&(_, mark)) = chars.peek()
                && !mark.is_control()
                && matches!(mark.width(), Some(0) | None)
            {
                symbol.push(mark);
                chars.next();
            }
            col += width;
            return Some(Glyph {
                symbol,
                width,
                style,
            });
        }
    })
}

pub(in crate::draw) fn underline(buf: &mut Buffer, area: Rect) {
    let area = area.intersection(buf.area);
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let cell = &mut buf[(x, y)];
            let style = cell.style().add_modifier(Modifier::UNDERLINED);
            cell.set_style(style);
        }
    }
}

/// Most rows of text a comment being written shows; its end stays in view.
const DRAFT_TEXT_ROWS: usize = 6;

const DRAFT_KEYS: &str = "⏎ save · alt+⏎ new line · esc cancel";

/// A comment being written, drawn in the diff under what it is on.
#[derive(Clone, Copy)]
pub(in crate::draw) struct Draft<'a> {
    pub target: &'a CommentTarget,
    pub text: &'a str,
}

impl Draft<'_> {
    fn edits(self, row: PanelRow) -> bool {
        matches!(
            (self.target, row),
            (CommentTarget::Edit(id), PanelRow::Comment { comment, .. }) if *id == comment
        )
    }
}

/// The room a comment being written holds open below a row.
#[derive(Clone, Copy)]
pub(in crate::draw) struct Opening {
    row: usize,
    height: u16,
}

/// The row a comment being written follows: the last chosen line and the
/// comments already on it, or the comment it edits.
fn draft_row(panel: &Panel, target: &CommentTarget) -> usize {
    if matches!(target, CommentTarget::Edit(_)) {
        return panel.cursor;
    }
    let last = panel.anchor.map_or(panel.cursor, |a| a.max(panel.cursor));
    let comments = panel.rows[last + 1..]
        .iter()
        .take_while(|r| matches!(r, PanelRow::Comment { .. }))
        .count();
    last + comments
}

/// Columns between a comment card and the right edge.
const CARD_MARGIN: u16 = 2;

/// Where a comment card sits across `width`: its first column, in line
/// with the code, and its width.
fn card_span(width: u16, numbers: u16) -> (u16, u16) {
    let left = gutter_width(numbers) + 2;
    (left, width.saturating_sub(left + CARD_MARGIN).max(3))
}

/// Columns of text in a comment card, which keeps a column clear on each
/// side.
fn card_room(width: u16, numbers: u16) -> u16 {
    card_span(width, numbers).1 - 2
}

fn draft_title(target: &CommentTarget) -> String {
    match target {
        CommentTarget::New {
            lines: Some(lines), ..
        } => format!("Comment on {}", lines.place()),
        CommentTarget::New { path, .. } => format!("Comment on {}", path.display()),
        CommentTarget::Edit(_) => "Edit comment".to_owned(),
    }
}

/// The colours a comment card's text takes. Heights are counted with
/// [`CardInk::PLAIN`], since colour never changes how text wraps.
#[derive(Clone, Copy)]
struct CardInk {
    text: Style,
    dim: Style,
    title: Style,
    error: Style,
    cancel: Style,
    button: Style,
}

impl CardInk {
    const PLAIN: Self = Self {
        text: Style::new(),
        dim: Style::new(),
        title: Style::new(),
        error: Style::new(),
        cancel: Style::new(),
        button: Style::new(),
    };

    fn of(p: &Palette) -> Self {
        Self {
            text: Style::new().fg(p.text),
            dim: Style::new().fg(p.overlay0),
            title: Style::new().fg(p.accent).add_modifier(Modifier::BOLD),
            error: Style::new().fg(p.red),
            cancel: Style::new().fg(p.text).bg(p.surface1),
            button: Style::new()
                .fg(p.on_accent())
                .bg(p.accent)
                .add_modifier(Modifier::BOLD),
        }
    }
}

/// A row of a comment card; a `field` row is inside the box the text is
/// typed in.
struct CardRow {
    glyphs: Vec<Glyph>,
    field: bool,
}

impl CardRow {
    fn plain(glyphs: Vec<Glyph>) -> Self {
        Self {
            glyphs,
            field: false,
        }
    }
}

/// The rows a card of `rows` takes: a blank row above it, a padding row at
/// its foot and a blank row below it.
fn card_height(rows: &[CardRow]) -> u16 {
    layout::cells(rows.len()).saturating_add(3)
}

fn line_of(text: &str, style: Style) -> Vec<Glyph> {
    glyphs(text, &[], style, style, &[]).collect()
}

/// A comment being written: what it is on, its text in a field with the
/// caret, then its keys as buttons.
fn draft_rows(draft: Draft, room: u16, ink: CardInk) -> Vec<CardRow> {
    let mut rows = vec![CardRow::plain(line_of(
        &draft_title(draft.target),
        ink.title,
    ))];
    let text = wrapped(
        &format!("{}▏", draft.text),
        room.saturating_sub(2).max(1),
        ink.text,
    );
    let skip = text.len().saturating_sub(DRAFT_TEXT_ROWS);
    let mut field: Vec<CardRow> = text
        .into_iter()
        .skip(skip)
        .map(|row| {
            let mut glyphs = line_of(" ", ink.text);
            glyphs.extend(row);
            CardRow {
                glyphs,
                field: true,
            }
        })
        .collect();
    while field.len() < 2 {
        field.push(CardRow {
            glyphs: Vec::new(),
            field: true,
        });
    }
    rows.extend(field);
    rows.push(CardRow::plain(Vec::new()));
    let keys = |new_line: bool, cancel: bool| {
        let mut left = Vec::new();
        if new_line {
            left = line_of("alt+⏎ new line", ink.dim);
        }
        let mut right = Vec::new();
        if cancel {
            right = line_of(" esc Cancel ", ink.cancel);
            right.extend(line_of(" ", Style::new()));
        }
        right.extend(line_of(" ⏎ Comment ", ink.button));
        (left, right)
    };
    let keys = [keys(true, true), keys(false, true), keys(false, false)]
        .into_iter()
        .find(|(l, r)| width_of(l) + width_of(r) < room)
        .map_or_else(Vec::new, |(l, r)| spread(l, r, room));
    rows.push(CardRow::plain(keys));
    rows
}

fn width_of(row: &[Glyph]) -> u16 {
    row.iter().map(|g| g.width).sum()
}

/// `left` and `right` on one row `room` columns wide, spaces between.
fn spread(mut left: Vec<Glyph>, right: Vec<Glyph>, room: u16) -> Vec<Glyph> {
    let gap = room.saturating_sub(width_of(&left) + width_of(&right));
    left.extend(line_of(&" ".repeat(usize::from(gap)), Style::new()));
    left.extend(right);
    left
}

/// A saved comment's text, and why its delivery failed when it did.
fn comment_text(c: &termada_proto::Comment) -> (&str, Option<&str>) {
    let reason = c
        .reason
        .as_deref()
        .filter(|_| c.status == CommentStatus::Queued);
    (c.text.trim_end(), reason)
}

/// A saved comment: who wrote it and on what, with where it is on its way
/// at the right, then its text and why delivery failed when it did.
fn comment_rows(c: &termada_proto::Comment, room: u16, ink: CardInk) -> Vec<CardRow> {
    let (text, reason) = comment_text(c);
    let place = c
        .lines
        .map_or_else(|| "the whole file".to_owned(), |l| l.place());
    let label = line_of(&format!("You · {place}"), ink.dim);
    let status = match c.status {
        CommentStatus::Sending => Some(line_of("waiting for the agent to be free", ink.dim)),
        CommentStatus::Sent => Some(line_of("sending…", ink.dim)),
        CommentStatus::Queued | CommentStatus::Delivered => None,
    };
    let mut rows = match status {
        Some(status) if width_of(&label) + width_of(&status) < room => {
            vec![spread(label, status, room)]
        }
        Some(status) => vec![label, status],
        None => vec![label],
    };
    rows.extend(wrapped(text, room, ink.text));
    if let Some(reason) = reason {
        rows.extend(wrapped(reason, room, ink.error));
    }
    rows.into_iter().map(CardRow::plain).collect()
}

/// `text` wrapped to `room` columns, its blank lines kept.
fn wrapped(text: &str, room: u16, style: Style) -> Vec<Vec<Glyph>> {
    let mut rows: Vec<Vec<Glyph>> = Vec::new();
    for line in text.split('\n') {
        let cells: Vec<Glyph> = glyphs(line, &[], style, style, &[]).collect();
        let ranges = wrap_lines(&cells, room);
        if ranges.is_empty() {
            rows.push(Vec::new());
        }
        let mut cells = cells.into_iter();
        let mut at = 0;
        for range in ranges {
            let skip = range.start - at;
            let row: Vec<Glyph> = cells.by_ref().skip(skip).take(range.len()).collect();
            at = range.end;
            rows.push(row);
        }
    }
    rows
}

/// `rows` on a soft card in line with the code, with the rows
/// [`card_height`] counts around it; brighter when `lit`. Returns how many
/// rows it takes.
fn paint_card(
    buf: &mut Buffer,
    area: Rect,
    numbers: u16,
    p: &Palette,
    lit: bool,
    rows: &[CardRow],
) -> u16 {
    let height = card_height(rows).min(area.height);
    let (left, width) = card_span(area.width, numbers);
    let card = Rect {
        x: area.x + left,
        y: area.y + 1,
        width: width.min(area.width.saturating_sub(left)),
        height: layout::cells(rows.len() + 1).min(height.saturating_sub(1)),
    };
    let bg = if lit { p.selection_bg } else { p.active_row_bg };
    fill(buf, card, " ", Style::new().bg(bg));
    let field = Rect {
        x: card.x + 1,
        width: card.width.saturating_sub(2),
        height: 1,
        ..card
    };
    for (y, row) in (card.y..card.bottom()).zip(rows) {
        if row.field {
            fill(
                buf,
                Rect { y, ..field },
                " ",
                Style::new().bg(p.selection_bg),
            );
        }
        let mut x = field.x;
        for g in &row.glyphs {
            set(buf, x, y, g);
            x += g.width;
        }
    }
    height
}

/// The box a comment is written in when no diff shows to hold it.
pub fn comment_box(
    buf: &mut Buffer,
    screen: Rect,
    view: &ClientView,
    target: &CommentTarget,
    text: &str,
) {
    let panel = super::super::regions(view, screen).panel;
    if panel.is_some()
        && view
            .panel()
            .is_some_and(|p| p.tab == PanelTab::Diff && !p.rows.is_empty())
    {
        return;
    }
    let over = panel.unwrap_or(screen);
    let inner = bars::boxed(
        buf,
        over,
        (over.width.saturating_sub(4).max(40), 9),
        &draft_title(target),
        &view.palette,
    );
    if inner.height < 2 {
        return;
    }
    let s = popup::styles(&view.palette);
    let style = s.base;
    let room = inner.width.max(1);
    let lines_room = inner.height - 1;
    let rows = wrapped(&format!("{text}▏"), room, style);
    // The end of the text, where the cursor is, stays in view.
    let skip = rows.len().saturating_sub(usize::from(lines_room));
    for (y, row) in (inner.y..).zip(rows.iter().skip(skip)) {
        let mut x = inner.x;
        for g in row {
            set(buf, x, y, g);
            x += g.width;
        }
    }
    let hint = Rect {
        y: inner.bottom() - 1,
        height: 1,
        ..inner
    };
    put(buf, hint, 0, DRAFT_KEYS, s.dim);
}
