//! Desktop hover popover drawn beside the chat card when a pull-request row
//! (or its checks summary) is hovered or highlighted: individual CI checks for
//! the branch's live pull request, and repo + state + check summary for
//! session-tracked pull requests.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::{Clear, Widget};
use termada_proto::{PaneId, PrCheck, PrCheckState, PullRequest, TrackedPr};

use super::{Icon, Layout, PrDetail, Row, Tone, count_usize, facts};
use crate::draw::{fill, popup, put, truncate};
use crate::layout::{self, WidthClass};
use crate::view::ClientView;

/// Minimum width (borders included) to draw the hover popover beside the card.
const MIN_WIDTH: u16 = 28;
/// Preferred maximum width (borders included) of the hover popover.
const MAX_WIDTH: u16 = 40;
/// Maximum individual CI checks listed before a "+ N more" line.
const MAX_CHECKS_SHOWN: usize = 8;
/// Horizontal padding inside the popover (border included).
const PAD: u16 = 2;

/// Draws the CI/PR detail popover to the left of `card` when a PR row is
/// hovered (or highlighted by keyboard) and the screen has room for it.
pub(super) fn draw_popover(
    buf: &mut Buffer,
    screen: Rect,
    view: &ClientView,
    pane: PaneId,
    card: &Layout,
    cursor: usize,
    hover: Option<usize>,
) {
    if view.width_class == WidthClass::Phone {
        return;
    }
    let available_left = card.outer.x.saturating_sub(screen.x + 1);
    if available_left < MIN_WIDTH {
        return;
    }
    let target = hover
        .and_then(|idx| {
            card.lines
                .iter()
                .find(|l| l.row_index == idx)
                .and_then(|l| l.row.detail.as_ref().map(|d| (l.rect.y, d)))
        })
        .or_else(|| {
            card.lines
                .iter()
                .find(|l| l.act_index == Some(cursor))
                .and_then(|l| l.row.detail.as_ref().map(|d| (l.rect.y, d)))
        });
    let Some((anchor_y, detail)) = target else {
        return;
    };
    let rows = match detail {
        PrDetail::Branch => {
            let f = facts(view, pane);
            let Some(pr) = f.pr() else { return };
            branch_rows(view, pr)
        }
        PrDetail::Tracked(url) => {
            let Some(pr) = view
                .model
                .session_in(pane)
                .and_then(|s| s.prs.iter().find(|p| p.url == *url))
            else {
                return;
            };
            tracked_rows(view, pr)
        }
    };
    if rows.is_empty() {
        return;
    }
    let width = MAX_WIDTH.min(available_left);
    let height = (layout::cells(rows.len()) + 2).min(screen.height);
    let y = anchor_y
        .saturating_sub(1)
        .min(screen.bottom().saturating_sub(height))
        .max(screen.y);
    let outer = Rect {
        x: card.outer.x.saturating_sub(width + 1),
        y,
        width,
        height,
    };
    let p = view.palette;
    Clear.render(outer, buf);
    if popup::card(buf, outer, &p).is_none() {
        return;
    }
    let inner = Rect {
        x: outer.x + PAD,
        y: outer.y + 1,
        width: outer.width.saturating_sub(2 * PAD),
        height: outer.height.saturating_sub(2),
    };
    for (line_y, row) in (inner.y..inner.bottom()).zip(rows) {
        let line = Rect {
            y: line_y,
            height: 1,
            ..inner
        };
        if row.divider {
            fill(
                buf,
                line,
                "─",
                ratatui::style::Style::new().fg(p.surface1).bg(p.panel_bg),
            );
            continue;
        }
        let right_width = row.right.as_ref().map_or(0, |(t, _)| layout::cols(t) + 1);
        let room = line.width.saturating_sub(right_width);
        let mut x = 0;
        for (text, tone) in &row.spans {
            let left = usize::from(room.saturating_sub(x));
            x = put(buf, line, x, &truncate(text, left), tone.style(&p));
        }
        if let Some((text, tone)) = &row.right {
            let at = line.width.saturating_sub(layout::cols(text));
            put(buf, line, at, text, tone.style(&p));
        }
    }
}

fn state_badge(state: &str, draft: bool) -> (&'static str, Tone) {
    match state {
        "MERGED" => ("Merged", Tone::Merged),
        "CLOSED" => ("Closed", Tone::Dim),
        _ if draft => ("Draft", Tone::Dim),
        "OPEN" => ("Open", Tone::Good),
        _ => ("", Tone::Dim),
    }
}

fn branch_rows(view: &ClientView, pr: &PullRequest) -> Vec<Row> {
    let repo = TrackedPr::from_url(&pr.url, 0)
        .map(|t| t.repo)
        .filter(|r| !r.is_empty());
    let (badge, badge_tone) = state_badge(&pr.state, pr.draft);
    let mut header = vec![(format!("#{}", pr.number), Tone::Bold)];
    if let Some(repo) = repo {
        header.push((format!("  {repo}"), Tone::Dim));
    }
    let mut rows = vec![Row {
        spans: header,
        right: (!badge.is_empty()).then(|| (badge.to_owned(), badge_tone)),
        ..Row::default()
    }];
    if !pr.head.is_empty() {
        rows.push(Row::text(vec![
            (format!("{} ", Icon::Branch.get(view)), Tone::Dim),
            (pr.head.clone(), Tone::Dim),
        ]));
    }
    rows.push(Row {
        divider: true,
        ..Row::default()
    });
    if pr.checks.is_empty() {
        rows.push(Row::text(vec![("No CI checks".into(), Tone::Dim)]));
    } else {
        append_checks(&mut rows, &pr.checks);
    }
    let mut meta = Vec::new();
    match pr.review.as_deref() {
        Some("APPROVED") => meta.push(("Approved".into(), Tone::Good)),
        Some("CHANGES_REQUESTED") => meta.push(("Changes requested".into(), Tone::Warn)),
        _ => {}
    }
    if !pr.comments.is_empty() {
        meta.push((count_usize(pr.comments.len(), "comment"), Tone::Dim));
    }
    if !meta.is_empty() {
        let mut spans = Vec::new();
        for (i, piece) in meta.into_iter().enumerate() {
            if i > 0 {
                spans.push((" · ".into(), Tone::Dim));
            }
            spans.push(piece);
        }
        rows.push(Row {
            divider: true,
            ..Row::default()
        });
        rows.push(Row::text(spans));
    }
    rows
}

fn append_checks(rows: &mut Vec<Row>, checks: &[PrCheck]) {
    // Order failures and running checks ahead of passing and skipped checks.
    let mut ordered: Vec<_> = checks.iter().collect();
    ordered.sort_by_key(|c| match c.state {
        PrCheckState::Failed => 0,
        PrCheckState::Pending => 1,
        PrCheckState::Passed => 2,
        PrCheckState::Skipped => 3,
    });
    for check in ordered.iter().take(MAX_CHECKS_SHOWN) {
        let (glyph, tone) = match check.state {
            PrCheckState::Failed => ("✗ ", Tone::Bad),
            PrCheckState::Pending => ("● ", Tone::Warn),
            PrCheckState::Passed => ("✓ ", Tone::Good),
            PrCheckState::Skipped => ("· ", Tone::Dim),
        };
        rows.push(Row::text(vec![
            (glyph.into(), tone),
            (check.name.clone(), Tone::Text),
        ]));
    }
    let extra = ordered.len().saturating_sub(MAX_CHECKS_SHOWN);
    if extra > 0 {
        rows.push(Row::text(vec![(format!("+ {extra} more"), Tone::Dim)]));
    }
}

fn tracked_rows(view: &ClientView, pr: &TrackedPr) -> Vec<Row> {
    let (badge, badge_tone) = state_badge(pr.state.as_deref().unwrap_or(""), pr.draft);
    let mut header = vec![(format!("#{}", pr.number), Tone::Bold)];
    if !pr.repo.is_empty() {
        header.push((format!("  {}", pr.repo), Tone::Dim));
    }
    let mut rows = vec![Row {
        spans: header,
        right: (!badge.is_empty()).then(|| (badge.to_owned(), badge_tone)),
        ..Row::default()
    }];
    if let Some(head) = pr.head.as_deref().filter(|h| !h.is_empty()) {
        rows.push(Row::text(vec![
            (format!("{} ", Icon::Branch.get(view)), Tone::Dim),
            (head.to_owned(), Tone::Dim),
        ]));
    }
    rows.push(Row {
        divider: true,
        ..Row::default()
    });
    if !pr.checks.is_empty() {
        append_checks(&mut rows, &pr.checks);
        match pr.review.as_deref() {
            Some("APPROVED") => {
                rows.push(Row {
                    divider: true,
                    ..Row::default()
                });
                rows.push(Row::text(vec![("Approved".into(), Tone::Good)]));
            }
            Some("CHANGES_REQUESTED") => {
                rows.push(Row {
                    divider: true,
                    ..Row::default()
                });
                rows.push(Row::text(vec![("Changes requested".into(), Tone::Warn)]));
            }
            _ => {}
        }
        return rows;
    }
    let total = usize::from(pr.checks_passed)
        + usize::from(pr.checks_failed)
        + usize::from(pr.checks_pending);
    let ci = if pr.checks_failed > 0 {
        (
            format!("✗ {} of {total} checks failing", pr.checks_failed),
            Tone::Bad,
        )
    } else if pr.checks_pending > 0 {
        (
            format!(
                "● {} running",
                count_usize(usize::from(pr.checks_pending), "check")
            ),
            Tone::Warn,
        )
    } else if pr.checks_passed > 0 {
        (
            format!(
                "✓ {} passed",
                count_usize(usize::from(pr.checks_passed), "check")
            ),
            Tone::Good,
        )
    } else {
        ("No CI checks".into(), Tone::Dim)
    };
    let mut spans = vec![ci];
    match pr.review.as_deref() {
        Some("APPROVED") => {
            spans.push((" · ".into(), Tone::Dim));
            spans.push(("approved".into(), Tone::Good));
        }
        Some("CHANGES_REQUESTED") => {
            spans.push((" · ".into(), Tone::Dim));
            spans.push(("changes requested".into(), Tone::Warn));
        }
        _ => {}
    }
    rows.push(Row::text(spans));
    rows
}
