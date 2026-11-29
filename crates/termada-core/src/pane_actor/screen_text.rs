//! Reads the terminal grid as text and styled rows.

use super::*;

/// The bottom screenful of the live screen plus up to `scrollback` lines of
/// history above it, as text, whatever the viewport shows, without trailing
/// blank space.
pub(super) fn screen_text(term: &Terminal, scrollback: usize) -> String {
    screen_span(term, scrollback)
        .and_then(|(start, end)| term.read_text_screen(start, end, false).ok())
        .map(|t| t.trim_end().to_owned())
        .unwrap_or_default()
}

/// The first and last cells of the screen plus up to `scrollback` lines
/// above it; `None` when the terminal cannot say its size.
pub(super) fn screen_span(term: &Terminal, scrollback: usize) -> Option<((u16, u32), (u16, u32))> {
    let (rows, cols, total) = (
        term.rows().ok()?,
        term.cols().ok()?,
        term.total_rows().ok()?,
    );
    let end = total.saturating_sub(1);
    let start = total.saturating_sub(usize::from(rows).saturating_add(scrollback));
    Some((
        (0, u32::try_from(start).ok()?),
        (cols.saturating_sub(1), u32::try_from(end).ok()?),
    ))
}

pub(super) fn blank_rows(height: usize) -> Vec<Arc<Row>> {
    std::iter::repeat_with(|| Arc::new(Row::new()))
        .take(height)
        .collect()
}

pub(super) fn read_row(
    iter: &mut ghostty_vt::RowIter<'_>,
    cells: &mut RowCells,
    cols: u16,
) -> Result<Row, ghostty_vt::Error> {
    let mut out = Row::with_capacity(usize::from(cols));
    let mut it = iter.populate_cells(cells)?;
    while it.next() {
        if it.is_default_blank()? {
            out.push(Cell::blank(Style::default()));
            continue;
        }
        let data = it.basic_data()?;
        let style = convert_style(&data.style);
        let cell = match data.wide {
            CellWide::SpacerTail => Cell {
                text: String::new(),
                width: 0,
                style,
            },
            CellWide::SpacerHead => Cell::blank(style),
            wide => {
                let text = it.grapheme_text()?;
                Cell {
                    text: if text.is_empty() { " ".into() } else { text },
                    width: if wide == CellWide::Wide { 2 } else { 1 },
                    style,
                }
            }
        };
        out.push(cell);
    }
    Ok(out)
}

pub(super) fn convert_color(color: Option<CellColor>) -> Color {
    match color {
        None => Color::Default,
        Some(CellColor::Palette(i)) => Color::Indexed(i),
        Some(CellColor::Rgb(c)) => Color::Rgb(c.r, c.g, c.b),
    }
}

pub(super) fn convert_style(s: &CellStyle) -> Style {
    let flags = [
        (s.bold, attr::BOLD),
        (s.italic, attr::ITALIC),
        (s.faint, attr::FAINT),
        (s.blink, attr::BLINK),
        (s.inverse, attr::INVERSE),
        (s.invisible, attr::INVISIBLE),
        (s.strikethrough, attr::STRIKETHROUGH),
        (s.overline, attr::OVERLINE),
        (s.underline == 1, attr::UNDERLINE),
        (s.underline == 2, attr::DOUBLE_UNDERLINE),
        (s.underline == 3, attr::CURLY_UNDERLINE),
        (s.underline > 3, attr::UNDERLINE),
    ];
    Style {
        fg: convert_color(s.fg_color),
        bg: convert_color(s.bg_color),
        attrs: flags
            .into_iter()
            .filter(|(on, _)| *on)
            .fold(0, |acc, (_, bit)| acc | bit),
    }
}
