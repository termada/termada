//! Where each section and row of the sidebar lands.

use super::*;

/// The spaces list's and the agents list's heights in `height` lines, split
/// evenly.
pub(super) fn section_heights(height: u16) -> (u16, u16) {
    if height < 6 {
        let spaces = height.div_ceil(2);
        return (spaces, height - spaces);
    }
    let spaces = height.div_ceil(2).clamp(3, height - 3);
    (spaces, height - spaces)
}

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

/// Where a list starts: `scrolled` rows down when scrolled by hand,
/// unless that hides the cursor; else where `anchor` shows.
pub(super) struct Start {
    pub(super) anchor: Option<usize>,
    pub(super) scrolled: Option<usize>,
    pub(super) cursor: Option<usize>,
}

/// The rows of `range` from the top of a `height`-line list at `top`,
/// starting as `start` says; each row takes its line count in `heights`.
pub(super) fn region(
    heights: &[u16],
    range: &Range<usize>,
    start: &Start,
    (top, height): (u16, u16),
) -> (Vec<(u16, Line)>, Body) {
    let lines_of = |r: Range<usize>| -> u16 { heights[r].iter().sum() };
    let last = last_first(heights, range, height);
    let shows = |first: usize, row: usize| row >= first && lines_of(first..row + 1) <= height;
    let first = start
        .scrolled
        .map(|s| range.start.saturating_add(s).min(last))
        .filter(|f| {
            start
                .cursor
                .filter(|c| range.contains(c))
                .is_none_or(|c| shows(*f, c))
        })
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
        out.extend((0..h).map(|part| (top + y + part, Line::Row { row, part })));
        y += h;
    }
    (out, body)
}

/// [`region`], with the heading of the first row shown kept on the top
/// line when the list is scrolled past it, so the group in view can
/// always be read and folded.
pub(super) fn region_under_heading(
    rows: &[NavRow],
    heights: &[u16],
    range: &Range<usize>,
    start: &Start,
    (top, height): (u16, u16),
) -> (Vec<(u16, Line)>, Body) {
    let plain = region(heights, range, start, (top, height));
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
        cursor: start.cursor,
    };
    let (mut lines, body) = region(heights, range, &below, (top + 1, height - 1));
    let Some(heading) = heading_above(range.start + body.first) else {
        return plain;
    };
    // A heading drawn on two lines leaves its blank first line out.
    let part = heights[heading].saturating_sub(1);
    lines.insert(0, (top, Line::Row { row: heading, part }));
    (lines, body)
}

/// The navigator laid out in `area`.
pub fn lines(view: &ClientView, area: Rect) -> NavLayout {
    let rows = navigator::rows(view, view.now_ms);
    let heights: Vec<u16> = rows.iter().map(|r| row_height(view, r)).collect();
    let split = rows
        .iter()
        .position(|r| !r.is_space())
        .unwrap_or(rows.len());
    let (spaces, agents) = (0..split, split..rows.len());
    let navigating = view.overlay == Some(Overlay::Navigator);
    let cursor = highlight(view, &rows).filter(|_| navigating);
    // The focused agent's row first: on a shelf it sits far below its
    // project's.
    let anchor = |range: &Range<usize>| {
        let current = |session: bool| {
            range.clone().find(|i| {
                matches!(rows[*i], NavRow::Session { .. }) == session && current(view, &rows[*i])
            })
        };
        // Its subagents' rows show with it.
        let with_subagents = |at: usize| {
            (at + 1..range.end)
                .take_while(|i| matches!(rows[*i], NavRow::Subagent { .. }))
                .last()
                .unwrap_or(at)
        };
        cursor
            .filter(|c| range.contains(c))
            .or_else(|| current(true).map(with_subagents))
            .or_else(|| current(false))
    };
    // With the mouse, the last line holds the quick actions.
    let footer = view.mouse_capture && area.height >= FOOTER_FROM;
    let height = area.height - u16::from(footer);
    // The agents heading and the search line stay at the top in every
    // order. Under them the spaces list takes the lines it needs, up to
    // half; the agents list gets the rest.
    let top = 3;
    let (half, _) = section_heights(height.saturating_sub(top));
    let needed: u16 = heights[spaces.clone()].iter().sum::<u16>() + 2;
    let spaces_height = needed.clamp(4.min(half), half);
    let agents_height = height.saturating_sub(top + spaces_height);
    let start = |range: &Range<usize>, which: usize| Start {
        anchor: anchor(range),
        scrolled: view.nav.list_top[which],
        cursor,
    };
    if spaces.is_empty() {
        // No workspaces to list: one list under the agents heading.
        let mut out = vec![(0, Line::Rule), (1, Line::Tools)];
        let (empty, spaces_body) = region(&heights, &spaces, &start(&spaces, 0), (2, 0));
        let (list, agents_body) = region_under_heading(
            &rows,
            &heights,
            &agents,
            &start(&agents, 1),
            (3, height.saturating_sub(3)),
        );
        out.extend(empty);
        out.extend(list);
        if footer {
            out.push((height, Line::Footer));
        }
        out.retain(|(y, _)| *y < area.height);
        return NavLayout {
            rows,
            lines: out,
            bodies: [spaces_body, agents_body],
        };
    }
    let mut out = vec![(0, Line::Rule), (1, Line::Tools), (top, Line::SpacesHead)];
    let (list, spaces_body) = region_under_heading(
        &rows,
        &heights,
        &spaces,
        &start(&spaces, 0),
        (top + 1, spaces_height.saturating_sub(2)),
    );
    out.extend(list);
    let (list, agents_body) = region_under_heading(
        &rows,
        &heights,
        &agents,
        &start(&agents, 1),
        (top + spaces_height, agents_height),
    );
    out.extend(list);
    if footer {
        out.push((height, Line::Footer));
    }
    out.retain(|(y, _)| *y < area.height);
    NavLayout {
        rows,
        lines: out,
        bodies: [spaces_body, agents_body],
    }
}

/// The row under screen line `y` of the navigator at `area`, if any.
pub fn row_at(view: &ClientView, area: Rect, y: u16) -> Option<usize> {
    let line = y.checked_sub(area.y)?;
    lines(view, area)
        .lines
        .into_iter()
        .find_map(|(at, l)| match l {
            Line::Row { row, .. } if at == line => Some(row),
            _ => None,
        })
}

/// The list under screen line `y` of the navigator at `area` (0 for the
/// spaces, 1 for the agents), and the row it starts at once scrolled
/// `by` rows, down when positive.
pub fn scroll_by(view: &ClientView, area: Rect, y: u16, by: i32) -> Option<(usize, usize)> {
    let line = y.checked_sub(area.y)?;
    let layout = lines(view, area);
    let (which, body) = layout
        .bodies
        .iter()
        .enumerate()
        .find(|(_, b)| (b.top..b.top + b.height).contains(&line))?;
    let by = isize::try_from(by).unwrap_or(0);
    Some((
        which,
        body.first.saturating_add_signed(by).min(body.last_first),
    ))
}

/// The screen line row `row` starts on in the navigator at `area`, when
/// shown.
pub fn row_line(view: &ClientView, area: Rect, row: usize) -> Option<u16> {
    lines(view, area)
        .lines
        .into_iter()
        .find_map(|(at, l)| (l == Line::Row { row, part: 0 }).then_some(area.y + at))
}
