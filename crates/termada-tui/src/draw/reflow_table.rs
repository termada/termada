//! Reflows wide Unicode box-drawing tables (`┌─┬─┐` / `│ … │` / `├─┼─┤` / `└─┴─┘`)
//! to fit a narrower viewport.
//!
//! When columns fit comfortably side by side (`>= MIN_COL_WIDTH` per column),
//! each cell is re-wrapped independently inside recomputed column widths and
//! borders are redrawn aligned. When the viewport is too narrow for side-by-side
//! columns (for example, a 4-column table on a 46-column phone screen), each
//! record is rendered as a stacked `Header: value` card separated by thin rules.

use termada_proto::Style;

use super::reflow::{
    Glyph, LogicalLine, glyph_char, glyph_is_blank, glyph_style, is_rule_char, slice_cols,
    wrap_line,
};

/// Minimum inner width per column to keep a side-by-side grid layout.
const MIN_COL_WIDTH: u16 = 10;

/// Attempts to consume and reflow a box-drawing table starting at `lines[start]`.
/// Returns the number of logical lines consumed when a wide table was matched.
pub(super) fn try_table<'a>(
    lines: &[LogicalLine<'a>],
    start: usize,
    width: u16,
    out: &mut Vec<Vec<Glyph<'a>>>,
) -> Option<usize> {
    if width < 8 || start >= lines.len() {
        return None;
    }
    let parsed = parse_table(lines, start, width)?;
    if parsed.col_count < 2 || parsed.rows.is_empty() {
        return None;
    }
    render_table(&parsed, width, out);
    Some(parsed.consumed)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BorderKind {
    Top,
    Mid,
    Bottom,
}

#[derive(Clone, Copy)]
struct BorderGlyphs<'a> {
    left: Glyph<'a>,
    horiz: Glyph<'a>,
    mid: Glyph<'a>,
    right: Glyph<'a>,
}

struct ParsedTable<'a> {
    consumed: usize,
    col_count: usize,
    top: Option<BorderGlyphs<'a>>,
    mid: Option<BorderGlyphs<'a>>,
    bottom: Option<BorderGlyphs<'a>>,
    vert: Glyph<'a>,
    /// Logical rows; each row has `col_count` cell glyph buffers.
    rows: Vec<Vec<Vec<Glyph<'a>>>>,
    /// `divider_after[r]` is true when a horizontal divider followed logical row `r`.
    divider_after: Vec<bool>,
}

fn parse_table<'a>(lines: &[LogicalLine<'a>], start: usize, width: u16) -> Option<ParsedTable<'a>> {
    // A table starts on a top/mid border or on a `│…│` data row followed by a
    // matching border (for tables scrolled partially off the top of the screen).
    let (col_offsets, first_border) =
        if let Some((BorderKind::Top, cols, bg)) = parse_border(&lines[start]) {
            (cols, Some((BorderKind::Top, bg)))
        } else if let Some((BorderKind::Mid, cols, bg)) = parse_border(&lines[start]) {
            (cols, Some((BorderKind::Mid, bg)))
        } else if let Some((cols, _)) = sniff_data_row_columns(&lines[start]) {
            (cols, None)
        } else {
            return None;
        };

    let col_count = col_offsets.len().checked_sub(1)?;
    if col_count < 2 {
        return None;
    }
    let total_cols = col_offsets.last().copied()?.saturating_add(1);
    if total_cols <= width {
        return None;
    }

    enum Piece<'a> {
        Border(BorderKind, BorderGlyphs<'a>),
        Data(Glyph<'a>, Vec<Vec<Glyph<'a>>>),
    }

    let mut pieces: Vec<Piece<'a>> = Vec::new();
    let mut i = start;
    if let Some((kind, bg)) = first_border {
        pieces.push(Piece::Border(kind, bg));
        i += 1;
    }

    while i < lines.len() {
        let line = &lines[i];
        if line.cursor_idx.is_some() {
            break;
        }
        if let Some((kind, cols, bg)) = parse_border(line)
            && cols == col_offsets
        {
            pieces.push(Piece::Border(kind, bg));
            i += 1;
            if kind == BorderKind::Bottom {
                break;
            }
            continue;
        }
        if let Some((vert, cells)) = parse_data_row(line, &col_offsets) {
            pieces.push(Piece::Data(vert, cells));
            i += 1;
            continue;
        }
        break;
    }

    let consumed = i - start;
    let border_count = pieces
        .iter()
        .filter(|p| matches!(p, Piece::Border(..)))
        .count();
    let data_count = pieces
        .iter()
        .filter(|p| matches!(p, Piece::Data(..)))
        .count();
    if border_count == 0 || data_count == 0 {
        return None;
    }

    let mid_dividers = pieces
        .iter()
        .filter(|p| matches!(p, Piece::Border(BorderKind::Mid, _)))
        .count();

    let mut top = None;
    let mut mid = None;
    let mut bottom = None;
    let mut vert = None;
    let mut rows: Vec<Vec<Vec<Glyph<'a>>>> = Vec::new();
    let mut divider_after: Vec<bool> = Vec::new();
    let mut open_row = false;
    let mut seen_header_divider = false;

    for piece in pieces {
        match piece {
            Piece::Border(BorderKind::Top, bg) => {
                top.get_or_insert(bg);
                open_row = false;
            }
            Piece::Border(BorderKind::Mid, bg) => {
                mid.get_or_insert(bg);
                if let Some(last) = divider_after.last_mut() {
                    *last = true;
                }
                open_row = false;
                seen_header_divider = true;
            }
            Piece::Border(BorderKind::Bottom, bg) => {
                bottom.get_or_insert(bg);
                open_row = false;
            }
            Piece::Data(v, cells) => {
                vert.get_or_insert(v);
                // When the table separates body rows with `├─┼─┤` dividers
                // (`mid_dividers >= 2`), every consecutive physical data line
                // between dividers is a continuation of the same logical row.
                // When only a header divider exists (`mid_dividers <= 1`), keep
                // body lines as separate rows unless column 0 is blank
                // (indented continuation).
                let join_into_prev = open_row
                    && (!seen_header_divider
                        || mid_dividers >= 2
                        || cells.first().is_some_and(Vec::is_empty));
                if join_into_prev && let Some(prev) = rows.last_mut() {
                    for (dst, src) in prev.iter_mut().zip(cells) {
                        append_cell(dst, src);
                    }
                } else {
                    rows.push(cells);
                    divider_after.push(false);
                    open_row = true;
                }
            }
        }
    }

    Some(ParsedTable {
        consumed,
        col_count,
        top,
        mid,
        bottom,
        vert: vert?,
        rows,
        divider_after,
    })
}

fn append_cell<'a>(dst: &mut Vec<Glyph<'a>>, src: Vec<Glyph<'a>>) {
    if src.is_empty() {
        return;
    }
    if !dst.is_empty() {
        let style = dst.last().map(|g| glyph_style(*g)).unwrap_or_default();
        dst.push(Glyph::Fill(Style {
            bg: style.bg,
            ..Style::default()
        }));
    }
    dst.extend(src);
}

fn parse_border<'a>(line: &LogicalLine<'a>) -> Option<(BorderKind, Vec<u16>, BorderGlyphs<'a>)> {
    if line.cursor_idx.is_some() {
        return None;
    }
    let glyphs = &line.glyphs;
    let first = glyphs.iter().position(|g| !glyph_is_blank(*g))?;
    let last = glyphs.iter().rposition(|g| !glyph_is_blank(*g))?;
    if last <= first + 2 {
        return None;
    }
    let left_ch = glyph_char(glyphs[first])?;
    let right_ch = glyph_char(glyphs[last])?;
    let (kind, expected_right, expected_mid) = border_spec(left_ch)?;
    if right_ch != expected_right {
        return None;
    }

    let mut col = slice_cols(&glyphs[..first]);
    let mut offsets = vec![col];
    let mut horiz: Option<Glyph<'a>> = None;
    let mut mid_glyph: Option<Glyph<'a>> = None;

    col = col.saturating_add(glyphs[first].width());
    for &g in &glyphs[first + 1..last] {
        let ch = glyph_char(g)?;
        if ch == expected_mid {
            offsets.push(col);
            mid_glyph.get_or_insert(g);
        } else if is_rule_char(ch) {
            horiz.get_or_insert(g);
        } else {
            return None;
        }
        col = col.saturating_add(g.width());
    }
    offsets.push(col);

    Some((
        kind,
        offsets,
        BorderGlyphs {
            left: glyphs[first],
            horiz: horiz?,
            mid: mid_glyph?,
            right: glyphs[last],
        },
    ))
}

fn border_spec(left: char) -> Option<(BorderKind, char, char)> {
    match left {
        '┌' => Some((BorderKind::Top, '┐', '┬')),
        '╭' => Some((BorderKind::Top, '╮', '┬')),
        '╔' => Some((BorderKind::Top, '╗', '╦')),
        '┏' => Some((BorderKind::Top, '┓', '┳')),
        '├' => Some((BorderKind::Mid, '┤', '┼')),
        '╠' => Some((BorderKind::Mid, '╣', '╬')),
        '┣' => Some((BorderKind::Mid, '┫', '╋')),
        '└' => Some((BorderKind::Bottom, '┘', '┴')),
        '╰' => Some((BorderKind::Bottom, '╯', '┴')),
        '╚' => Some((BorderKind::Bottom, '╝', '╩')),
        '┗' => Some((BorderKind::Bottom, '┛', '┻')),
        _ => None,
    }
}

fn is_vert_bar(ch: char) -> bool {
    matches!(ch, '│' | '║' | '┃')
}

fn sniff_data_row_columns<'a>(line: &LogicalLine<'a>) -> Option<(Vec<u16>, Glyph<'a>)> {
    if line.cursor_idx.is_some() {
        return None;
    }
    let glyphs = &line.glyphs;
    let first = glyphs.iter().position(|g| !glyph_is_blank(*g))?;
    let last = glyphs.iter().rposition(|g| !glyph_is_blank(*g))?;
    let bar_ch = glyph_char(glyphs[first]).filter(|&c| is_vert_bar(c))?;
    if glyph_char(glyphs[last]) != Some(bar_ch) {
        return None;
    }
    let mut col = slice_cols(&glyphs[..first]);
    let mut offsets = Vec::new();
    for &g in &glyphs[first..=last] {
        if glyph_char(g) == Some(bar_ch) {
            offsets.push(col);
        }
        col = col.saturating_add(g.width());
    }
    (offsets.len() >= 3).then_some((offsets, glyphs[first]))
}

fn parse_data_row<'a>(
    line: &LogicalLine<'a>,
    col_offsets: &[u16],
) -> Option<(Glyph<'a>, Vec<Vec<Glyph<'a>>>)> {
    let col_count = col_offsets.len() - 1;
    let mut cells: Vec<Vec<Glyph<'a>>> = vec![Vec::new(); col_count];
    let mut matched_bars = 0usize;
    let mut bar_glyph: Option<Glyph<'a>> = None;
    let mut col = 0u16;

    for &g in &line.glyphs {
        let w = g.width();
        if matched_bars < col_offsets.len() && col == col_offsets[matched_bars] {
            if !glyph_char(g).is_some_and(is_vert_bar) {
                return None;
            }
            bar_glyph.get_or_insert(g);
            matched_bars += 1;
        } else if matched_bars == 0 {
            if !glyph_is_blank(g) {
                return None;
            }
        } else if matched_bars <= col_count {
            cells[matched_bars - 1].push(g);
        } else if !glyph_is_blank(g) {
            return None;
        }
        col = col.saturating_add(w);
    }

    if matched_bars != col_offsets.len() {
        return None;
    }
    for cell in &mut cells {
        trim_blanks(cell);
    }
    Some((bar_glyph?, cells))
}

fn trim_blanks(glyphs: &mut Vec<Glyph<'_>>) {
    let Some(first) = glyphs.iter().position(|g| !glyph_is_blank(*g)) else {
        glyphs.clear();
        return;
    };
    let last = glyphs
        .iter()
        .rposition(|g| !glyph_is_blank(*g))
        .unwrap_or(first);
    glyphs.truncate(last + 1);
    if first > 0 {
        glyphs.drain(..first);
    }
}

fn render_table<'a>(table: &ParsedTable<'a>, width: u16, out: &mut Vec<Vec<Glyph<'a>>>) {
    let k = u16::try_from(table.col_count).unwrap_or(u16::MAX);
    // `│` + per-column `" " + content + " │"` = 1 + 3*k framing columns.
    let overhead = 1u16.saturating_add(k.saturating_mul(3));
    let min_grid_width = overhead.saturating_add(k.saturating_mul(MIN_COL_WIDTH));
    if width >= min_grid_width {
        render_grid(table, width - overhead, out);
    } else {
        render_cards(table, width, out);
    }
}

fn render_grid<'a>(table: &ParsedTable<'a>, avail: u16, out: &mut Vec<Vec<Glyph<'a>>>) {
    let widths = allocate_columns(table, avail);
    if let Some(top) = table.top {
        out.push(make_border(top, &widths));
    }
    for (r_idx, row) in table.rows.iter().enumerate() {
        let wrapped: Vec<Vec<Vec<Glyph<'a>>>> = row
            .iter()
            .zip(&widths)
            .map(|(cell, &col_w)| wrap_cell(cell, col_w))
            .collect();
        let line_count = wrapped.iter().map(Vec::len).max().unwrap_or(1).max(1);
        for l in 0..line_count {
            let mut vis: Vec<Glyph<'a>> = Vec::new();
            vis.push(table.vert);
            for (c_idx, col_lines) in wrapped.iter().enumerate() {
                vis.push(Glyph::Fill(Style::default()));
                let mut used = 0u16;
                if let Some(line_glyphs) = col_lines.get(l) {
                    used = slice_cols(line_glyphs);
                    vis.extend_from_slice(line_glyphs);
                }
                let pad = widths[c_idx].saturating_sub(used);
                vis.extend(std::iter::repeat_n(
                    Glyph::Fill(Style::default()),
                    usize::from(pad) + 1,
                ));
                vis.push(table.vert);
            }
            out.push(vis);
        }
        if table.divider_after.get(r_idx).copied().unwrap_or(false)
            && r_idx + 1 < table.rows.len()
            && let Some(mid) = table.mid
        {
            out.push(make_border(mid, &widths));
        }
    }
    if let Some(bottom) = table.bottom {
        out.push(make_border(bottom, &widths));
    }
}

fn allocate_columns(table: &ParsedTable<'_>, avail: u16) -> Vec<u16> {
    let mut natural = vec![1u16; table.col_count];
    for row in &table.rows {
        for (c, cell) in row.iter().enumerate() {
            natural[c] = natural[c].max(slice_cols(cell).max(1));
        }
    }
    let total_natural: u32 = natural.iter().map(|&w| u32::from(w)).sum();
    if total_natural <= u32::from(avail) {
        return natural;
    }

    let mut alloc: Vec<u16> = natural.iter().map(|&n| n.min(MIN_COL_WIDTH)).collect();
    let used: u16 = alloc.iter().copied().sum();
    let mut rem = avail.saturating_sub(used);

    while rem > 0 {
        let needs: Vec<u16> = natural
            .iter()
            .zip(&alloc)
            .map(|(&n, &a)| n.saturating_sub(a))
            .collect();
        let total_need: u32 = needs.iter().map(|&n| u32::from(n)).sum();
        if total_need == 0 {
            break;
        }
        let mut added = 0u16;
        for (c, &need) in needs.iter().enumerate() {
            if need == 0 {
                continue;
            }
            let share = (u32::from(rem) * u32::from(need)) / total_need;
            let give = u16::try_from(share).unwrap_or(u16::MAX).min(need);
            alloc[c] = alloc[c].saturating_add(give);
            added = added.saturating_add(give);
        }
        rem = rem.saturating_sub(added);
        if added == 0 {
            // Give 1 col at a time to the columns with the largest unmet need.
            let mut order: Vec<usize> = (0..table.col_count)
                .filter(|&c| natural[c] > alloc[c])
                .collect();
            order.sort_by_key(|&c| std::cmp::Reverse(natural[c] - alloc[c]));
            if order.is_empty() {
                break;
            }
            for c in order {
                if rem == 0 {
                    break;
                }
                alloc[c] = alloc[c].saturating_add(1);
                rem -= 1;
            }
        }
    }
    alloc
}

fn make_border<'a>(bg: BorderGlyphs<'a>, widths: &[u16]) -> Vec<Glyph<'a>> {
    let mut row = Vec::new();
    row.push(bg.left);
    for (idx, &w) in widths.iter().enumerate() {
        if idx > 0 {
            row.push(bg.mid);
        }
        row.extend(std::iter::repeat_n(bg.horiz, usize::from(w) + 2));
    }
    row.push(bg.right);
    row
}

fn wrap_cell<'a>(cell: &[Glyph<'a>], col_w: u16) -> Vec<Vec<Glyph<'a>>> {
    if cell.is_empty() {
        return vec![Vec::new()];
    }
    let mut rows = Vec::new();
    let mut cursor = None;
    wrap_line(cell, None, col_w.max(1), 0, None, &mut rows, &mut cursor);
    rows
}

/// Renders a table that cannot fit side-by-side columns cleanly as stacked
/// `Header: value` cards separated by thin horizontal rules.
fn render_cards<'a>(table: &ParsedTable<'a>, width: u16, out: &mut Vec<Vec<Glyph<'a>>>) {
    let rule_glyph = table.mid.or(table.top).or(table.bottom).map(|b| b.horiz);
    let push_rule = |out: &mut Vec<Vec<Glyph<'a>>>| {
        if let Some(g) = rule_glyph {
            out.push(vec![g; usize::from(width)]);
        }
    };

    let has_header = table.divider_after.first().copied().unwrap_or(false) && table.rows.len() >= 2;
    let (headers, body) = if has_header {
        (Some(&table.rows[0]), &table.rows[1..])
    } else {
        (None, &table.rows[..])
    };

    for record in body {
        push_rule(out);
        for (c, cell) in record.iter().enumerate() {
            let header = headers.and_then(|h| h.get(c)).filter(|h| !h.is_empty());
            if header.is_none() && cell.is_empty() {
                continue;
            }
            let mut combined: Vec<Glyph<'a>> = Vec::new();
            if let Some(h) = header {
                let h_style = h.first().map(|g| glyph_style(*g)).unwrap_or_default();
                combined.extend_from_slice(h);
                combined.push(Glyph::Lit(":", h_style));
                if !cell.is_empty() {
                    combined.push(Glyph::Fill(Style::default()));
                }
            }
            combined.extend_from_slice(cell);
            let mut cursor = None;
            wrap_line(&combined, None, width, 0, None, out, &mut cursor);
        }
    }
    push_rule(out);
}
