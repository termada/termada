//! Local screen reflow for clients narrower than the pane's PTY.
//!
//! When a wider window sets the PTY width, narrower windows (a phone, tablet,
//! or smaller desktop split) wrap shell output and chats to fit their own
//! viewport instead of shrinking the PTY or cropping lines horizontally.

use ratatui::layout::Rect;
use termada_proto::{Cell, Color, Style};

use crate::view::PaneView;

/// One glyph on a reflowed row, either borrowed from the canonical screen or
/// synthesized padding (such as right-alignment or a shaded bar fill).
#[derive(Debug, Clone, Copy)]
pub(crate) enum Glyph<'a> {
    Orig { cell: &'a Cell, pos: (u16, u16) },
    Fill(Style),
    Lit(&'static str, Style),
}

impl<'a> Glyph<'a> {
    pub(crate) fn width(self) -> u16 {
        match self {
            Self::Orig { cell, .. } => u16::from(cell.width.max(1)),
            Self::Fill(_) | Self::Lit(_, _) => 1,
        }
    }

    pub(crate) fn orig(self) -> Option<(u16, u16)> {
        match self {
            Self::Orig { pos, .. } => Some(pos),
            Self::Fill(_) | Self::Lit(_, _) => None,
        }
    }
}

/// Visible reflowed rows and mapped cursor for a viewport of `(width, height)`.
pub(crate) struct Reflowed<'a> {
    pub(crate) rows: Vec<Vec<Glyph<'a>>>,
    pub(crate) cursor: Option<(u16, u16)>,
}

impl Reflowed<'_> {
    /// Canonical `(col, row)` cell shown at viewport offset `(vis_x, vis_y)`.
    pub(crate) fn source_cell(&self, vis_x: u16, vis_y: u16) -> Option<(u16, u16)> {
        let row = self.rows.get(usize::from(vis_y))?;
        let mut col = 0u16;
        for &g in row {
            let w = g.width();
            if vis_x < col + w {
                return g.orig();
            }
            col = col.saturating_add(w);
        }
        None
    }
}

/// True when `screen` should reflow locally into `rect` instead of cropping.
pub(crate) fn should_reflow(screen: &PaneView, rect: Rect) -> bool {
    (!screen.alt_screen || screen.reflow_alt)
        && rect.width > 0
        && rect.height > 0
        && screen.size.cols > rect.width
}

/// Reflows `screen` to fit `rect.width` columns and selects the visible
/// `rect.height` rows anchored around the cursor and bottom content.
pub(crate) fn layout<'a>(screen: &'a PaneView, rect: Rect) -> Reflowed<'a> {
    let width = rect.width;
    let height = usize::from(rect.height);
    let cursor = screen
        .cursor
        .filter(|_| screen.scroll_offset == 0 && screen.exited.is_none())
        .map(|c| (c.x, c.y));

    let lines = join_paragraphs(logical_lines(screen, cursor), screen.size.cols);
    let mut out_rows: Vec<Vec<Glyph<'a>>> = Vec::with_capacity(lines.len());
    let mut mapped_cursor: Option<(u16, usize)> = None;

    let mut i = 0;
    while i < lines.len() {
        if let Some(consumed) = super::reflow_table::try_table(&lines, i, width, &mut out_rows) {
            i += consumed;
            continue;
        }
        emit_line(
            &lines[i],
            screen.size.cols,
            width,
            &mut out_rows,
            &mut mapped_cursor,
        );
        i += 1;
    }

    let content_end = out_rows
        .iter()
        .rposition(|row| !row_is_blank(row))
        .map_or(0, |i| i + 1);
    let cursor_row = mapped_cursor.map(|(_, r)| r);
    let bottom = content_end.max(cursor_row.map_or(0, |r| r + 1));

    let mut start = bottom.saturating_sub(height);
    if let Some(cr) = cursor_row {
        if cr < start {
            start = cr;
        } else if cr >= start + height {
            start = cr + 1 - height;
        }
    }

    let end = (start + height).min(out_rows.len());
    let visible = if start < end {
        out_rows.drain(start..end).collect()
    } else {
        Vec::new()
    };
    let cursor = mapped_cursor.and_then(|(cx, cr)| {
        let vy = cr.checked_sub(start)?;
        (vy < height).then(|| (cx, u16::try_from(vy).unwrap_or(u16::MAX)))
    });

    Reflowed {
        rows: visible,
        cursor,
    }
}

pub(super) struct LogicalLine<'a> {
    pub(super) glyphs: Vec<Glyph<'a>>,
    pub(super) cursor_idx: Option<usize>,
    pub(super) fill_bg: Option<Style>,
}

/// Joins soft-wrapped physical rows into logical lines and trims trailing
/// blank padding while preserving any trailing shaded background and cursor.
fn logical_lines<'a>(screen: &'a PaneView, cursor: Option<(u16, u16)>) -> Vec<LogicalLine<'a>> {
    let mut lines = Vec::new();
    let mut y = 0usize;
    let total = screen.rows.len();

    while y < total {
        let mut glyphs: Vec<Glyph<'a>> = Vec::new();
        let mut cursor_idx: Option<usize> = None;

        loop {
            let row = &screen.rows[y];
            let py = u16::try_from(y).unwrap_or(u16::MAX);
            let mut x = 0u16;
            for cell in row {
                if cell.width == 0 {
                    continue;
                }
                let w = u16::from(cell.width.max(1));
                if let Some((cx, cy)) = cursor
                    && cy == py
                    && cx >= x
                    && cx < x.saturating_add(w)
                {
                    cursor_idx = Some(glyphs.len());
                }
                glyphs.push(Glyph::Orig { cell, pos: (x, py) });
                x = x.saturating_add(w);
            }
            if let Some((cx, cy)) = cursor
                && cy == py
                && cursor_idx.is_none()
            {
                let pad = cx.saturating_sub(x).min(screen.size.cols);
                for _ in 0..pad {
                    glyphs.push(Glyph::Fill(Style::default()));
                }
                cursor_idx = Some(glyphs.len());
                glyphs.push(Glyph::Fill(Style::default()));
            }
            let wraps = screen.wrapped.get(y).copied().unwrap_or(false);
            y += 1;
            if !wraps || y >= total {
                break;
            }
        }

        let last_nb = glyphs.iter().rposition(|g| !glyph_is_blank(*g));
        let fill_bg = last_nb
            .and_then(|idx| glyphs.get(idx + 1))
            .or_else(|| glyphs.last())
            .and_then(|g| {
                if glyph_is_blank(*g) {
                    let bg = glyph_style(*g).bg;
                    (bg != Color::Default).then_some(Style {
                        bg,
                        ..Style::default()
                    })
                } else {
                    None
                }
            });

        let mut keep = last_nb.map_or(0, |i| i + 1);
        if let Some(ci) = cursor_idx {
            keep = keep.max(ci + 1).min(glyphs.len());
        }
        glyphs.truncate(keep);

        lines.push(LogicalLine {
            glyphs,
            cursor_idx,
            fill_bg,
        });
    }

    lines
}

/// Columns an agent may leave unused at the right of the text it wraps.
const WRAP_MARGIN: u16 = 4;

/// Joins text the program itself broke at the screen's width, so it wraps
/// once instead of leaving a short piece after every line.
fn join_paragraphs(lines: Vec<LogicalLine<'_>>, cols: u16) -> Vec<LogicalLine<'_>> {
    let mut out: Vec<LogicalLine<'_>> = Vec::with_capacity(lines.len());
    let mut last_cols = 0u16;
    for line in lines {
        let own_cols = slice_cols(&line.glyphs);
        match out.last_mut() {
            Some(before) if continues(before, last_cols, &line, cols) => {
                let text = text_start(&line.glyphs);
                before.glyphs.push(Glyph::Fill(Style::default()));
                before.glyphs.extend_from_slice(&line.glyphs[text..]);
            }
            _ => out.push(line),
        }
        last_cols = own_cols;
    }
    out
}

/// True when `next` is the rest of the paragraph `before` ends in: its first
/// word did not fit on the row above, `before_cols` wide, and it starts under
/// that paragraph's text. A line the terminal had to wrap, such as a long log
/// line, was not broken by its program and ends where it ends.
fn continues(
    before: &LogicalLine<'_>,
    before_cols: u16,
    next: &LogicalLine<'_>,
    cols: u16,
) -> bool {
    let indent = leading_blanks(&next.glyphs);
    let first_word = next.glyphs[indent..]
        .iter()
        .take_while(|g| !glyph_is_blank(**g))
        .count();
    let word_cols = slice_cols(&next.glyphs[indent..indent + first_word]);
    before.cursor_idx.is_none()
        && next.cursor_idx.is_none()
        && first_word > 0
        && indent == text_start(&next.glyphs)
        && indent == text_start(&before.glyphs)
        && before_cols <= cols
        && before_cols.saturating_add(1 + word_cols) > cols.saturating_sub(WRAP_MARGIN)
        && is_prose(before)
        && is_prose(next)
}

/// Plain words: no shading, no drawn lines, no columns set apart by gaps.
fn is_prose(line: &LogicalLine<'_>) -> bool {
    let text = &line.glyphs[text_start(&line.glyphs)..];
    line.fill_bg.is_none()
        && text.iter().all(|g| {
            glyph_style(*g).bg == Color::Default
                && !glyph_char(*g).is_some_and(|c| ('\u{2500}'..='\u{259f}').contains(&c))
        })
        && !text
            .windows(3)
            .any(|gap| gap.iter().all(|g| glyph_is_blank(*g)))
}

fn leading_blanks(glyphs: &[Glyph<'_>]) -> usize {
    glyphs.iter().take_while(|g| glyph_is_blank(**g)).count()
}

/// Where a line's text starts: after its indent and any list marker.
fn text_start(glyphs: &[Glyph<'_>]) -> usize {
    let indent = leading_blanks(glyphs);
    let marker = glyphs[indent..]
        .iter()
        .take(4)
        .take_while(|g| !glyph_is_blank(**g))
        .filter_map(|g| glyph_char(*g))
        .collect::<String>();
    let numbered = marker
        .strip_suffix(['.', ')'])
        .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
    let listed = numbered || matches!(marker.as_str(), "●" | "⏺" | "•" | "◦" | "-" | "*" | "+");
    let after = indent + marker.chars().count();
    if !listed || after >= glyphs.len() {
        return indent;
    }
    after + leading_blanks(&glyphs[after..])
}

fn emit_line<'a>(
    line: &LogicalLine<'a>,
    src_cols: u16,
    width: u16,
    out: &mut Vec<Vec<Glyph<'a>>>,
    mapped_cursor: &mut Option<(u16, usize)>,
) {
    let glyphs = &line.glyphs;
    let cursor_idx = line.cursor_idx;
    let fill_bg = line.fill_bg;

    if glyphs.is_empty() {
        let mut row = Vec::new();
        pad_fill(&mut row, 0, width, fill_bg);
        out.push(row);
        return;
    }

    if cursor_idx.is_none()
        && let Some(row) = try_rule(glyphs, src_cols, width, fill_bg)
    {
        out.push(row);
        return;
    }

    if let Some((row, cur_col)) = try_right_align(glyphs, cursor_idx, width, fill_bg) {
        if let Some(col) = cur_col {
            *mapped_cursor = Some((col, out.len()));
        }
        out.push(row);
        return;
    }

    if cursor_idx.is_none()
        && let Some(row) = try_split_bar(glyphs, width, fill_bg)
    {
        out.push(row);
        return;
    }

    let hang = if cursor_idx.is_none() {
        slice_cols(&glyphs[..text_start(glyphs)]).min(width / 4)
    } else {
        0
    };
    wrap_line(glyphs, cursor_idx, width, hang, fill_bg, out, mapped_cursor);
}

/// Collapses full-width horizontal rules (`─────`) and box borders (`╭───╮`)
/// into one row at `width` instead of wrapping them across multiple rows.
fn try_rule<'a>(
    glyphs: &[Glyph<'a>],
    src_cols: u16,
    width: u16,
    fill_bg: Option<Style>,
) -> Option<Vec<Glyph<'a>>> {
    let first = glyphs.iter().position(|g| !glyph_is_blank(*g))?;
    let last = glyphs.iter().rposition(|g| !glyph_is_blank(*g))?;
    if last <= first {
        return None;
    }
    let span_cols = slice_cols(&glyphs[first..=last]);
    let total_cols = slice_cols(glyphs);
    if total_cols <= width && span_cols < src_cols / 2 {
        return None;
    }

    let indent = slice_cols(&glyphs[..first]);
    let first_ch = glyph_char(glyphs[first])?;
    let last_ch = glyph_char(glyphs[last])?;

    // Box border like `╭──────────╮` or `├──────────┤`.
    if matching_right_corner(first_ch) == Some(last_ch) && last >= first + 4 {
        let mid = &glyphs[first + 1..last];
        let rule_ch = glyph_char(mid[0])?;
        if is_rule_char(rule_ch) && mid.iter().all(|g| glyph_char(*g) == Some(rule_ch)) {
            let cap_indent = indent.min(width.saturating_sub(3) / 4);
            let inner = width.saturating_sub(cap_indent + 2);
            let mut row = Vec::with_capacity(usize::from(width));
            row.extend(std::iter::repeat_n(
                Glyph::Fill(fill_bg.unwrap_or_default()),
                usize::from(cap_indent),
            ));
            row.push(glyphs[first]);
            row.extend(std::iter::repeat_n(mid[0], usize::from(inner)));
            row.push(glyphs[last]);
            return Some(row);
        }
    }

    // Pure horizontal rule like `────────────`.
    if is_rule_char(first_ch)
        && glyphs[first..=last]
            .iter()
            .all(|g| glyph_char(*g) == Some(first_ch))
        && span_cols >= width.min(src_cols / 2).max(4)
    {
        let cap_indent = indent.min(width / 4);
        let count = width.saturating_sub(cap_indent);
        let mut row = Vec::with_capacity(usize::from(width));
        row.extend(std::iter::repeat_n(
            Glyph::Fill(fill_bg.unwrap_or_default()),
            usize::from(cap_indent),
        ));
        row.extend(std::iter::repeat_n(glyphs[first], usize::from(count)));
        return Some(row);
    }

    if total_cols > width {
        return try_labeled_rule(glyphs, first, last, indent, width, fill_bg);
    }

    None
}

/// Collapses wide labeled horizontal rules (`──── Title ─`, `── Title ────`,
/// `──── Title ────`) and labeled box borders (`╭── Title ──╮`) onto one row
/// at `width` by shrinking their long rule runs.
fn try_labeled_rule<'a>(
    glyphs: &[Glyph<'a>],
    first: usize,
    last: usize,
    indent: u16,
    width: u16,
    fill_bg: Option<Style>,
) -> Option<Vec<Glyph<'a>>> {
    let first_ch = glyph_char(glyphs[first])?;
    let last_ch = glyph_char(glyphs[last])?;
    let is_box = matching_right_corner(first_ch) == Some(last_ch) && last >= first + 4;
    let is_rule_framed = is_rule_char(first_ch) && last_ch == first_ch;
    if !is_box && !is_rule_framed {
        return None;
    }

    let (inner_start, inner_end, rule_ch) = if is_box {
        let ch = glyphs[first + 1..last]
            .iter()
            .filter_map(|g| glyph_char(*g))
            .find(|c| is_rule_char(*c))?;
        (first + 1, last, ch)
    } else {
        (first, last + 1, first_ch)
    };

    let mut runs: Vec<(usize, usize, u16)> = Vec::new();
    let mut i = inner_start;
    while i < inner_end {
        if glyph_char(glyphs[i]) == Some(rule_ch) {
            let start = i;
            let mut cols = 0u16;
            while i < inner_end && glyph_char(glyphs[i]) == Some(rule_ch) {
                cols = cols.saturating_add(glyphs[i].width());
                i += 1;
            }
            if cols >= 4 {
                runs.push((start, i, cols));
            }
        } else {
            i += 1;
        }
    }

    let longest_run = runs.iter().map(|(_, _, c)| *c).max().unwrap_or(0);
    let total_rule_cols: u16 = runs
        .iter()
        .fold(0u16, |acc, (_, _, c)| acc.saturating_add(*c));
    let span_cols = slice_cols(&glyphs[first..=last]);
    if longest_run < 8 || u32::from(total_rule_cols) * 2 < u32::from(span_cols) {
        return None;
    }

    let cap_indent = indent.min(width / 4);
    let avail = width.saturating_sub(cap_indent);
    let non_run_cols = span_cols.saturating_sub(total_rule_cols);
    let min_runs = u16::try_from(runs.len()).ok()?;

    let mut row = Vec::with_capacity(usize::from(width));
    row.extend(std::iter::repeat_n(
        Glyph::Fill(fill_bg.unwrap_or_default()),
        usize::from(cap_indent),
    ));

    if non_run_cols.saturating_add(min_runs) <= avail {
        let extra = avail - non_run_cols - min_runs;
        let mut allocs: Vec<u16> = runs
            .iter()
            .map(|(_, _, c)| {
                let share = (u32::from(extra) * u32::from(*c)) / u32::from(total_rule_cols);
                1 + u16::try_from(share).unwrap_or(0)
            })
            .collect();
        let used: u16 = allocs.iter().copied().sum();
        let rem = (avail - non_run_cols).saturating_sub(used);
        if rem > 0
            && let Some((best, _)) = runs.iter().enumerate().max_by_key(|(_, (_, _, c))| *c)
        {
            allocs[best] = allocs[best].saturating_add(rem);
        }

        let mut pos = first;
        for ((r_start, r_end, _), count) in runs.iter().zip(allocs) {
            row.extend_from_slice(&glyphs[pos..*r_start]);
            row.extend(std::iter::repeat_n(glyphs[*r_start], usize::from(count)));
            pos = *r_end;
        }
        row.extend_from_slice(&glyphs[pos..=last]);
        return Some(row);
    }

    // Label itself exceeds `avail`: keep framing endpoints and clip middle cleanly.
    let end_cols = glyphs[first].width().saturating_add(glyphs[last].width());
    if avail < end_cols {
        return None;
    }
    let mut mid_budget = avail - end_cols;
    row.push(glyphs[first]);
    let mut pos = first + 1;
    for &(r_start, r_end, _) in &runs {
        if r_start > pos {
            for &g in &glyphs[pos..r_start.min(last)] {
                let w = g.width();
                if w > mid_budget {
                    mid_budget = 0;
                    break;
                }
                row.push(g);
                mid_budget -= w;
            }
        }
        if mid_budget == 0 {
            break;
        }
        if r_start > first && r_end <= last {
            let rw = glyphs[r_start].width();
            if rw <= mid_budget {
                row.push(glyphs[r_start]);
                mid_budget -= rw;
            }
        }
        pos = r_end.max(pos);
    }
    if mid_budget > 0 && pos < last {
        for &g in &glyphs[pos..last] {
            let w = g.width();
            if w > mid_budget {
                break;
            }
            row.push(g);
            mid_budget -= w;
        }
    }
    row.push(glyphs[last]);
    Some(row)
}

/// Re-right-aligns right-aligned footer/status lines that fit within `width`.
fn try_right_align<'a>(
    glyphs: &[Glyph<'a>],
    cursor_idx: Option<usize>,
    width: u16,
    fill_bg: Option<Style>,
) -> Option<(Vec<Glyph<'a>>, Option<u16>)> {
    let first = glyphs.iter().position(|g| !glyph_is_blank(*g))?;
    let last = glyphs.iter().rposition(|g| !glyph_is_blank(*g))?;
    if !glyphs[..first]
        .iter()
        .all(|g| glyph_style(*g).bg == Color::Default)
    {
        return None;
    }
    let indent = slice_cols(&glyphs[..first]);
    let content_cols = slice_cols(&glyphs[first..=last]);
    if indent < 4 || indent.saturating_add(content_cols) <= width || content_cols > width {
        return None;
    }
    if let Some(ci) = cursor_idx
        && ci < first
    {
        return None;
    }

    let pad = width - content_cols;
    let mut row = Vec::with_capacity(usize::from(width));
    row.extend(std::iter::repeat_n(
        Glyph::Fill(fill_bg.unwrap_or_default()),
        usize::from(pad),
    ));
    let mut col = pad;
    let mut cur_col = None;
    for (offset, &g) in glyphs[first..=last].iter().enumerate() {
        if cursor_idx == Some(first + offset) {
            cur_col = Some(col);
        }
        col = col.saturating_add(g.width());
        row.push(g);
    }
    if let Some(ci) = cursor_idx
        && ci > last
    {
        cur_col = Some(col.min(width.saturating_sub(1)));
    }
    Some((row, cur_col))
}

/// Compresses wide single-gap left/right status bars so both sides stay on one
/// row when they fit together in `width`.
fn try_split_bar<'a>(
    glyphs: &[Glyph<'a>],
    width: u16,
    fill_bg: Option<Style>,
) -> Option<Vec<Glyph<'a>>> {
    let total_cols = slice_cols(glyphs);
    if total_cols <= width {
        return None;
    }
    let first = glyphs.iter().position(|g| !glyph_is_blank(*g))?;
    let last = glyphs.iter().rposition(|g| !glyph_is_blank(*g))?;

    let mut best_gap: Option<(usize, usize, u16)> = None;
    let mut i = first;
    while i <= last {
        if glyph_is_blank(glyphs[i]) && glyph_style(glyphs[i]).bg == Color::Default {
            let start = i;
            let mut gap_cols = 0u16;
            while i <= last
                && glyph_is_blank(glyphs[i])
                && glyph_style(glyphs[i]).bg == Color::Default
            {
                gap_cols = gap_cols.saturating_add(glyphs[i].width());
                i += 1;
            }
            if gap_cols >= 8 && best_gap.is_none_or(|(_, _, best)| gap_cols > best) {
                best_gap = Some((start, i, gap_cols));
            }
        } else {
            i += 1;
        }
    }

    let (gap_start, gap_end, _) = best_gap?;
    let left = &glyphs[..gap_start];
    let right = &glyphs[gap_end..=last];
    let left_cols = slice_cols(left);
    let right_cols = slice_cols(right);
    if left_cols.saturating_add(right_cols).saturating_add(2) > width {
        return None;
    }

    let new_gap = width - left_cols - right_cols;
    let mut row = Vec::with_capacity(usize::from(width));
    row.extend_from_slice(left);
    row.extend(std::iter::repeat_n(
        Glyph::Fill(fill_bg.unwrap_or_default()),
        usize::from(new_gap),
    ));
    row.extend_from_slice(right);
    Some(row)
}

/// Word-aware soft-wrap for normal text, prompts, code, and diffs. Rows
/// after the first start `hang` columns in.
pub(super) fn wrap_line<'a>(
    glyphs: &[Glyph<'a>],
    cursor_idx: Option<usize>,
    full_width: u16,
    hang: u16,
    fill_bg: Option<Style>,
    out: &mut Vec<Vec<Glyph<'a>>>,
    mapped_cursor: &mut Option<(u16, usize)>,
) {
    let min_break_col = (full_width / 3).max(1);
    let mut start = 0usize;

    while start < glyphs.len() {
        // A link that fits only without the indent stays in one piece.
        let hang = if start == 0 || !next_token_fits(glyphs, start, full_width - hang) {
            0
        } else {
            hang
        };
        let width = full_width - hang;
        let mut col = 0u16;
        let mut i = start;
        let mut seen_non_blank = false;
        let mut last_space: Option<usize> = None;
        let mut early_space: Option<usize> = None;

        while i < glyphs.len() {
            let g = glyphs[i];
            let w = g.width();
            if col > 0 && col.saturating_add(w) > width {
                break;
            }
            if !glyph_is_blank(g) {
                seen_non_blank = true;
            } else if seen_non_blank {
                if col >= min_break_col {
                    last_space = Some(i);
                } else {
                    early_space = Some(i);
                }
            }
            col = col.saturating_add(w);
            i += 1;
        }

        // Guarantee progress even if width == 1 and a wide character appears.
        if i == start {
            i += 1;
        }

        let break_at = if i < glyphs.len() {
            last_space.filter(|&sp| cursor_idx != Some(sp)).or_else(|| {
                early_space
                    .filter(|&sp| cursor_idx != Some(sp) && next_token_fits(glyphs, sp + 1, width))
            })
        } else {
            None
        };
        let (end, next_start) = match break_at {
            Some(sp) => (sp, sp + 1),
            None => (i, i),
        };

        let row_idx = out.len();
        let mut row = Vec::with_capacity(usize::from(hang) + end - start);
        row.extend(std::iter::repeat_n(
            Glyph::Fill(fill_bg.unwrap_or_default()),
            usize::from(hang),
        ));
        let mut vis_col = hang;
        for (offset, &g) in glyphs[start..end].iter().enumerate() {
            if cursor_idx == Some(start + offset) {
                *mapped_cursor = Some((vis_col.min(full_width.saturating_sub(1)), row_idx));
            }
            vis_col = vis_col.saturating_add(g.width());
            row.push(g);
        }
        pad_fill(&mut row, vis_col, full_width, fill_bg);
        out.push(row);

        start = next_start;
    }
}

/// True when the non-blank token beginning at `start` fits within `width` cols.
fn next_token_fits(glyphs: &[Glyph<'_>], start: usize, width: u16) -> bool {
    let mut cols = 0u16;
    for &g in &glyphs[start..] {
        if glyph_is_blank(g) {
            break;
        }
        cols = cols.saturating_add(g.width());
        if cols > width {
            return false;
        }
    }
    cols > 0
}

fn pad_fill(row: &mut Vec<Glyph<'_>>, used_cols: u16, width: u16, fill_bg: Option<Style>) {
    if let Some(style) = fill_bg
        && used_cols < width
    {
        row.extend(std::iter::repeat_n(
            Glyph::Fill(style),
            usize::from(width - used_cols),
        ));
    }
}

pub(super) fn slice_cols(glyphs: &[Glyph<'_>]) -> u16 {
    glyphs
        .iter()
        .fold(0u16, |acc, g| acc.saturating_add(g.width()))
}

pub(super) fn glyph_is_blank(g: Glyph<'_>) -> bool {
    match g {
        Glyph::Orig { cell, .. } => cell.text.is_empty() || cell.text == " ",
        Glyph::Fill(_) => true,
        Glyph::Lit(text, _) => text.is_empty() || text == " ",
    }
}

pub(super) fn glyph_style(g: Glyph<'_>) -> Style {
    match g {
        Glyph::Orig { cell, .. } => cell.style,
        Glyph::Fill(style) | Glyph::Lit(_, style) => style,
    }
}

pub(super) fn glyph_char(g: Glyph<'_>) -> Option<char> {
    match g {
        Glyph::Orig { cell, .. } => {
            let mut chars = cell.text.chars();
            let ch = chars.next()?;
            chars.next().is_none().then_some(ch)
        }
        Glyph::Fill(_) => None,
        Glyph::Lit(text, _) => {
            let mut chars = text.chars();
            let ch = chars.next()?;
            chars.next().is_none().then_some(ch)
        }
    }
}

fn row_is_blank(row: &[Glyph<'_>]) -> bool {
    row.iter()
        .all(|g| glyph_is_blank(*g) && glyph_style(*g).bg == Color::Default)
}

pub(super) fn is_rule_char(ch: char) -> bool {
    matches!(
        ch,
        '─' | '━' | '═' | '╌' | '╍' | '┄' | '┅' | '┈' | '┉' | '⎯' | '▔' | '▁'
    )
}

fn matching_right_corner(left: char) -> Option<char> {
    match left {
        '╭' => Some('╮'),
        '╰' => Some('╯'),
        '┌' => Some('┐'),
        '└' => Some('┘'),
        '├' => Some('┤'),
        '╔' => Some('╗'),
        '╚' => Some('╝'),
        '╠' => Some('╣'),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use termada_proto::{CursorState, Size};

    use super::*;

    fn row_of(text: &str) -> Vec<Cell> {
        text.chars()
            .map(|c| Cell {
                text: c.to_string(),
                width: 1,
                style: Style::default(),
            })
            .collect()
    }

    fn text_of(row: &[Glyph<'_>]) -> String {
        let mut s = String::new();
        for &g in row {
            match g {
                Glyph::Orig { cell, .. } => {
                    if cell.text.is_empty() {
                        s.push(' ');
                    } else {
                        s.push_str(&cell.text);
                    }
                }
                Glyph::Fill(_) => s.push(' '),
                Glyph::Lit(text, _) => s.push_str(text),
            }
        }
        s.trim_end().to_owned()
    }

    fn screen_of(lines: &[&str], wrapped: &[bool], cols: u16, cursor: (u16, u16)) -> PaneView {
        let rows: Vec<Vec<Cell>> = lines.iter().map(|l| row_of(l)).collect();
        PaneView {
            size: Size {
                cols,
                rows: u16::try_from(rows.len()).unwrap(),
            },
            rows,
            wrapped: wrapped.to_vec(),
            cursor: Some(CursorState {
                x: cursor.0,
                y: cursor.1,
                visible: true,
                ..CursorState::default()
            }),
            ..PaneView::default()
        }
    }

    #[test]
    fn joins_soft_wrapped_lines_and_word_wraps_to_narrow_viewport() {
        let s = screen_of(
            &[
                "The quick brown fox jumps over the lazy ",
                "dog near the riverbank",
            ],
            &[true, false],
            40,
            (0, 0),
        );
        let r = layout(&s, Rect::new(0, 0, 20, 10));
        let rendered: Vec<String> = r.rows.iter().map(|row| text_of(row)).collect();
        assert_eq!(
            rendered,
            vec![
                "The quick brown fox",
                "jumps over the lazy",
                "dog near the",
                "riverbank",
            ]
        );
    }

    #[test]
    fn a_paragraph_the_agent_broke_at_its_own_width_wraps_as_one() {
        let s = screen_of(
            &[
                "● The checkout page retries a failed",
                "  payment three times.",
                "  Then it stops.",
                "",
                "- one",
                "- two",
                "",
            ],
            &[false; 7],
            40,
            (0, 6),
        );
        let r = layout(&s, Rect::new(0, 0, 30, 10));
        let rendered: Vec<String> = r.rows.iter().map(|row| text_of(row)).collect();
        assert_eq!(
            rendered[..7],
            [
                "● The checkout page retries a",
                "  failed payment three times.",
                "  Then it stops.",
                "",
                "- one",
                "- two",
                "",
            ]
        );
    }

    #[test]
    fn long_output_lines_the_terminal_wrapped_stay_apart() {
        let s = screen_of(
            &[
                "12:00:01 payment 1 sent to the bank for ",
                "approval",
                "12:00:02 payment 2 sent",
                "",
            ],
            &[true, false, false, false],
            40,
            (0, 3),
        );
        let r = layout(&s, Rect::new(0, 0, 30, 10));
        let rendered: Vec<String> = r.rows.iter().map(|row| text_of(row)).collect();
        assert!(
            rendered.contains(&"12:00:02 payment 2 sent".to_owned()),
            "{rendered:?}"
        );
    }

    #[test]
    fn collapses_rules_right_aligns_footer_and_anchors_cursor_above_keyboard() {
        let mut lines = Vec::new();
        for i in 0..20 {
            lines.push(format!("line {i} from desktop session"));
        }
        lines.push("─".repeat(120));
        lines.push("> testing".to_owned());
        lines.push("─".repeat(120));
        lines.push(format!("{:>120}", "auto · default · ready"));
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let s = screen_of(&refs, &vec![false; refs.len()], 120, (9, 21));

        let r = layout(&s, Rect::new(0, 0, 40, 6));
        let rendered: Vec<String> = r.rows.iter().map(|row| text_of(row)).collect();
        assert_eq!(rendered.len(), 6);
        assert_eq!(rendered[2], "─".repeat(40));
        assert_eq!(rendered[3], "> testing");
        assert_eq!(rendered[4], "─".repeat(40));
        assert!(rendered[5].ends_with("auto · default · ready"));
        assert_eq!(rendered[5].chars().count(), 40);
        assert_eq!(r.cursor, Some((9, 3)));
    }

    #[test]
    fn collapses_labeled_rules_and_box_borders_to_one_row() {
        let right = format!("{} Session topic ─", "─".repeat(100));
        let left = format!("── Section {}", "─".repeat(100));
        let centered = format!("{} Title {}", "─".repeat(50), "─".repeat(50));
        let box_top = format!("╭── Box {}╮", "─".repeat(100));
        let overwide = format!(
            "{} A very long label that exceeds the narrow phone viewport ─",
            "─".repeat(60)
        );
        let lines = [
            right.as_str(),
            left.as_str(),
            centered.as_str(),
            box_top.as_str(),
            overwide.as_str(),
        ];
        let s = screen_of(&lines, &[false; 5], 120, (0, 0));
        // Put cursor off-screen by testing layout at 46 cols with 5 rows.
        let mut s = s;
        s.cursor = None;

        let r = layout(&s, Rect::new(0, 0, 46, 10));
        let rendered: Vec<String> = r.rows.iter().map(|row| text_of(row)).collect();
        assert_eq!(
            rendered.len(),
            5,
            "each labeled rule should stay one row: {rendered:?}"
        );
        assert_eq!(rendered[0].chars().count(), 46);
        assert!(rendered[0].starts_with("──"));
        assert!(rendered[0].ends_with(" Session topic ─"));

        assert_eq!(rendered[1].chars().count(), 46);
        assert!(rendered[1].starts_with("── Section "));
        assert!(rendered[1].ends_with("──"));

        assert_eq!(rendered[2].chars().count(), 46);
        assert!(rendered[2].starts_with("──"));
        assert!(rendered[2].contains(" Title "));
        assert!(rendered[2].ends_with("──"));

        assert_eq!(rendered[3].chars().count(), 46);
        assert!(rendered[3].starts_with("╭── Box "));
        assert!(rendered[3].ends_with("──╮"));

        assert!(rendered[4].chars().count() <= 46);
        assert!(rendered[4].starts_with('─'));
        assert!(rendered[4].ends_with('─'));
    }

    #[test]
    fn breaks_before_short_prefix_token_that_fits_on_one_row() {
        let line = "● Here it is: ⧉ https://example.com/artifact/NBkseiyhxW1YBCTDpKbgbA";
        let s = screen_of(&[line], &[false], 120, (0, 0));
        let mut s = s;
        s.cursor = None;

        // URL is 51 cols and fits cleanly on a 54-col viewport even though the
        // space before it falls before width / 3 (col 18).
        let r = layout(&s, Rect::new(0, 0, 54, 6));
        let rendered: Vec<String> = r.rows.iter().map(|row| text_of(row)).collect();
        assert_eq!(
            rendered,
            vec![
                "● Here it is: ⧉",
                "  https://example.com/artifact/NBkseiyhxW1YBCTDpKbgbA",
            ]
        );
    }

    #[test]
    fn reflows_wide_box_table_into_aligned_columns_when_columns_fit() {
        let lines = [
            "  ┌──────────────────────┬──────────────────────────────────────────┬────────────────────────────────────────┐",
            "  │         Mode         │               What we sent               │                 Result                 │",
            "  ├──────────────────────┼──────────────────────────────────────────┼────────────────────────────────────────┤",
            "  │ Fields left          │ No amounts, no breakdown,                │ Rejected: \"SqlException (Foreign       │",
            "  │ out                  │ no group on the line                     │ key constraint violation)\"             │",
            "  ├──────────────────────┼──────────────────────────────────────────┼────────────────────────────────────────┤",
            "  │ Value set to 0       │ Zero with the server's own               │ Rejected: \"Sum does not match total\"   │",
            "  │ (legacy way)         │ breakdown beside it                      │                                        │",
            "  └──────────────────────┴──────────────────────────────────────────┴────────────────────────────────────────┘",
        ];
        let mut s = screen_of(&lines, &[false; 9], 120, (0, 0));
        s.cursor = None;

        let r = layout(&s, Rect::new(0, 0, 74, 30));
        let rendered: Vec<String> = r.rows.iter().map(|row| text_of(row)).collect();

        // Top and bottom borders stay single lines fitting within 74 cols.
        assert!(rendered.first().unwrap().starts_with('┌'), "{rendered:?}");
        assert!(rendered.first().unwrap().ends_with('┐'), "{rendered:?}");
        assert!(rendered.last().unwrap().starts_with('└'), "{rendered:?}");
        assert!(rendered.last().unwrap().ends_with('┘'), "{rendered:?}");

        let expected_w = rendered[0].chars().count();
        assert!(
            expected_w <= 74,
            "width {expected_w} > 74:\n{}",
            rendered.join("\n")
        );

        // Every row has the exact same width and aligned vertical pipe columns.
        let pipe_cols: Vec<usize> = rendered[0]
            .chars()
            .enumerate()
            .filter_map(|(idx, ch)| matches!(ch, '┌' | '┬' | '┐').then_some(idx))
            .collect();
        assert_eq!(pipe_cols.len(), 4);
        for row in &rendered {
            assert_eq!(row.chars().count(), expected_w, "misaligned row: {row:?}");
            for &col in &pipe_cols {
                let ch = row.chars().nth(col).unwrap();
                assert!(
                    matches!(
                        ch,
                        '┌' | '┬' | '┐' | '├' | '┼' | '┤' | '└' | '┴' | '┘' | '│'
                    ),
                    "expected border char at col {col} in {row:?}"
                );
            }
        }

        // All cell content is preserved without scrambling across columns.
        let joined = rendered.join("\n");
        assert!(joined.contains("SqlException"), "{joined}");
        assert!(joined.contains("constraint"), "{joined}");
        assert!(joined.contains("breakdown"), "{joined}");
        assert!(joined.contains("legacy way"), "{joined}");
    }

    #[test]
    fn stacks_wide_multi_column_table_into_cards_on_narrow_phone_viewport() {
        let lines = [
            "┌──────────────────────┬────────────────────┬───────────────────────────┬───────────────────────────────┐",
            "│         Line         │        When        │      What changed         │              Why              │",
            "├──────────────────────┼────────────────────┼───────────────────────────┼───────────────────────────────┤",
            "│ Series A             │ May 2020           │ $4.9T -> $16.3T in        │ Definitions moved savings     │",
            "│                      │                    │ one month                 │ deposits into Series A        │",
            "├──────────────────────┼────────────────────┼───────────────────────────┼───────────────────────────────┤",
            "│ Series B             │ Jan 2015           │ -7% in one week           │ Categories were regrouped     │",
            "└──────────────────────┴────────────────────┴───────────────────────────┴───────────────────────────────┘",
        ];
        let mut s = screen_of(&lines, &[false; 8], 110, (0, 0));
        s.cursor = None;

        // 4 columns at 46 cols cannot fit >= 10 chars/col -> stacked cards.
        let r = layout(&s, Rect::new(0, 0, 46, 30));
        let rendered: Vec<String> = r.rows.iter().map(|row| text_of(row)).collect();
        for row in &rendered {
            assert!(row.chars().count() <= 46, "row exceeds 46 cols: {row:?}");
        }
        let joined = rendered.join("\n");
        assert!(joined.contains("Line: Series A"), "{joined}");
        assert!(joined.contains("When: May 2020"), "{joined}");
        assert!(joined.contains("What changed: $4.9T -> $16.3T"), "{joined}");
        assert!(
            joined.contains("Why: Definitions moved savings"),
            "{joined}"
        );
        assert!(joined.contains("Line: Series B"), "{joined}");
        assert!(
            joined.contains("Why: Categories were regrouped"),
            "{joined}"
        );
        assert!(rendered[0].chars().all(|c| c == '─'), "{rendered:?}");
    }
}
