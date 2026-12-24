//! Where each section and row of the sidebar lands.

use super::*;

/// The first row of `range` shown in `height` lines, so `anchor` (when in
/// the range) stays in view.
pub(super) fn scroll(
    heights: &[u16],
    range: &Range<usize>,
    anchor: Option<usize>,
    height: u16,
) -> usize {
    let Some(anchor) = anchor.filter(|a| range.contains(a)) else {
        return range.start;
    };
    let lines = |from: usize| -> u16 { heights[from..=anchor].iter().sum() };
    (range.start..anchor)
        .find(|from| lines(*from) <= height)
        .unwrap_or(anchor)
}

/// The furthest down a `height`-line list of `range` scrolls: the first
/// row from which the rest just fit.
pub(super) fn last_first(heights: &[u16], range: &Range<usize>, height: u16) -> usize {
    let mut lines = 0;
    let mut first = range.end;
    for i in range.clone().rev() {
        lines += heights[i];
        if lines > height {
            break;
        }
        first = i;
    }
    first.max(range.start)
}

/// Where a list starts: `scrolled` rows down when scrolled by hand or
/// opened onto a heading; else where `anchor` shows.
pub(super) struct Start {
    pub(super) anchor: Option<usize>,
    pub(super) scrolled: Option<usize>,
}

/// The rows of `range` from the top of a `height`-line list at `top`,
/// starting as `start` says; each row takes its line count in `heights`,
/// its first `gaps` of them blank.
pub(super) fn region(
    (heights, gaps): (&[u16], &[u16]),
    range: &Range<usize>,
    start: &Start,
    (top, height): (u16, u16),
) -> (Vec<(u16, Line)>, Body) {
    let lines_of = |r: Range<usize>| -> u16 { heights[r].iter().sum() };
    let last = last_first(heights, range, height);
    let first = start
        .scrolled
        .map(|s| range.start.saturating_add(s).min(last))
        .unwrap_or_else(|| scroll(heights, range, start.anchor, height));
    let body = Body {
        top,
        height,
        offset: lines_of(range.start..first),
        total: lines_of(range.clone()),
        first: first - range.start,
        last_first: last - range.start,
    };
    let mut out = Vec::new();
    let mut y = 0;
    for (row, &h) in heights.iter().enumerate().take(range.end).skip(first) {
        if y + h > height {
            break;
        }
        out.extend((0..h).map(|at| {
            let line = match at.checked_sub(gaps[row]) {
                Some(part) => Line::Row { row, part },
                None => Line::Gap(row),
            };
            (top + y + at, line)
        }));
        y += h;
    }
    (out, body)
}

/// [`region`], with the heading of the first row shown kept on the top
/// line when the list is scrolled past it, so the group in view can
/// always be read and folded.
pub(super) fn region_under_heading(
    rows: &[NavRow],
    sizes: (&[u16], &[u16]),
    range: &Range<usize>,
    start: &Start,
    (top, height): (u16, u16),
) -> (Vec<(u16, Line)>, Body) {
    let plain = region(sizes, range, start, (top, height));
    // The heading above `first`, when `first` is a row of the list and
    // not a heading itself.
    let heading_above = |first: usize| {
        (range.start..first.min(range.end))
            .rev()
            .find(|i| rows[*i].is_heading())
            .filter(|_| first < range.end && !rows[first].is_heading())
    };
    if height < 3 || heading_above(range.start + plain.1.first).is_none() {
        return plain;
    }
    // Scrolled as asked rather than as far as the list without the kept
    // heading goes, so its last line still scrolls into view.
    let below = Start {
        anchor: start.anchor,
        scrolled: start.scrolled.or(Some(plain.1.first)),
    };
    let (mut lines, body) = region(sizes, range, &below, (top + 1, height - 1));
    let Some(heading) = heading_above(range.start + body.first) else {
        return plain;
    };
    lines.insert(
        0,
        (
            top,
            Line::Row {
                row: heading,
                part: 0,
            },
        ),
    );
    (lines, body)
}

/// The line of the search, a blank one under the tabs.
const TOOLS: u16 = 2;

/// The first line of the list, a blank one under the search.
const TOP: u16 = TOOLS + 2;

/// The navigator laid out in `area`.
pub fn lines(view: &ClientView, area: Rect) -> NavLayout {
    let rows = navigator::rows(view, view.now_ms);
    let gaps: Vec<u16> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            // A section stands further from another's chats than they do from
            // each other; headings with nothing between stay together.
            let after_chats = i > 0 && !matches!(rows[i - 1], NavRow::Section { .. });
            let apart = after_chats
                && matches!(r, NavRow::Section { .. })
                && view.width_class != WidthClass::Phone;
            row_gap(view, r) + u16::from(apart)
        })
        .collect();
    let heights: Vec<u16> = rows
        .iter()
        .zip(&gaps)
        .map(|(r, gap)| row_height(view, r) + gap)
        .collect();
    let navigating = view.overlay == Some(Overlay::Navigator);
    let anchor = if navigating {
        highlight(view, &rows)
    } else {
        // The current agent's subagents show with it.
        current_row(view, &rows).map(|at| {
            (at + 1..rows.len())
                .take_while(|i| matches!(rows[*i], NavRow::Subagent { .. }))
                .last()
                .unwrap_or(at)
        })
    };
    // With the mouse, the last line holds the quick actions.
    let footer = view.mouse_capture && area.height >= FOOTER_FROM;
    let mut foot = if area.height >= FOOTER_FROM {
        super::update::lines(view, area)
    } else {
        Vec::new()
    };
    foot.extend(footer.then_some(Line::Footer));
    let height = area.height - layout::cells(foot.len());
    let start = Start {
        anchor,
        scrolled: view.nav.list_top,
    };
    let (list, body) = region_under_heading(
        &rows,
        (&heights, &gaps),
        &(0..rows.len()),
        &start,
        (TOP, height.saturating_sub(TOP)),
    );
    let mut lines = vec![(0, Line::Tabs), (TOOLS, Line::Tools)];
    lines.extend(list);
    lines.extend((height..).zip(foot));
    lines.retain(|(y, _)| *y < area.height);
    NavLayout { rows, lines, body }
}

/// The row under screen line `y` of the navigator at `area`, if any.
pub fn row_at(view: &ClientView, area: Rect, y: u16) -> Option<usize> {
    let line = y.checked_sub(area.y)?;
    lines(view, area)
        .lines
        .into_iter()
        .find_map(|(at, l)| match l {
            Line::Row { row, .. } | Line::Gap(row) if at == line => Some(row),
            _ => None,
        })
}

/// The row the list starts at once scrolled `by` rows, down when positive,
/// with the pointer on screen line `y` of the navigator at `area`; `None`
/// off the list.
pub fn scroll_by(view: &ClientView, area: Rect, y: u16, by: i32) -> Option<usize> {
    let line = y.checked_sub(area.y)?;
    let body = lines(view, area).body;
    let top = body.top.saturating_sub(u16::from(body.offset > 0));
    if !(top..body.top + body.height).contains(&line) {
        return None;
    }
    let by = isize::try_from(by).unwrap_or(0);
    Some(body.first.saturating_add_signed(by).min(body.last_first))
}

/// The screen line row `row` starts on in the navigator at `area`, when
/// shown.
pub fn row_line(view: &ClientView, area: Rect, row: usize) -> Option<u16> {
    lines(view, area)
        .lines
        .into_iter()
        .find_map(|(at, l)| (l == Line::Row { row, part: 0 }).then_some(area.y + at))
}
