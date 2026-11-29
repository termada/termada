//! The briefing overlay: sections by what needs doing, each session's age
//! at the right, the highlighted item reversed.

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::Modifier;
use termada_proto::{BriefSection, Briefing};

use super::bars::{PopupHit, boxed, popup_content, popup_rect};
use super::{popup, put};
use crate::briefing::{LineKind, lines};
use crate::layout;
use crate::theme::Status;
use crate::view::ClientView;

const WIDTH: u16 = 112;
const FOOTER: &str = "Enter open · Esc dismiss";

/// Where the briefing's body shows: the box, the body's lines, where
/// they show, and how many are scrolled off the top.
struct Layout {
    title: String,
    body: Vec<crate::briefing::BriefLine>,
    outer: Rect,
    rows: Rect,
    skip: usize,
}

fn layout(view: &ClientView, screen: Rect, briefing: &Briefing, cursor: usize) -> Option<Layout> {
    let mut all = lines(briefing, &view.zone);
    if all.is_empty() {
        return None;
    }
    let title = all.remove(0).text;
    // The box already leaves a row under its title.
    if all.first().is_some_and(|l| l.kind == LineKind::Blank) {
        all.remove(0);
    }
    // Title, a gap, the body, a gap, the footer.
    let height = layout::cells(all.len()).saturating_add(5);
    let outer = popup_rect(screen, (WIDTH, height));
    let inner = popup_content(outer);
    let rows = Rect {
        height: inner.height.saturating_sub(2),
        ..inner
    };
    let at = all
        .iter()
        .position(|l| l.kind == LineKind::Item(cursor))
        .unwrap_or(0);
    let skip = (at + 1).saturating_sub(usize::from(rows.height));
    Some(Layout {
        title,
        body: all,
        outer,
        rows,
        skip,
    })
}

/// Where `at` lands on the briefing: `Row(i)` on item `i`.
pub fn hit(
    view: &ClientView,
    screen: Rect,
    briefing: &Briefing,
    cursor: usize,
    at: Position,
) -> PopupHit {
    let Some(l) = layout(view, screen, briefing, cursor) else {
        return PopupHit::Outside;
    };
    if !l.outer.contains(at) {
        return PopupHit::Outside;
    }
    if !l.rows.contains(at) {
        return PopupHit::Inside;
    }
    match l.body.get(l.skip + usize::from(at.y - l.rows.y)) {
        Some(line) => match line.kind {
            LineKind::Item(i) => PopupHit::Row(i),
            _ => PopupHit::Inside,
        },
        None => PopupHit::Inside,
    }
}

/// The briefing over the panes, scrolled so the item at `cursor` shows.
pub fn draw(buf: &mut Buffer, screen: Rect, view: &ClientView, briefing: &Briefing, cursor: usize) {
    let Some(l) = layout(view, screen, briefing, cursor) else {
        return;
    };
    let p = view.palette;
    let height = l.outer.height.saturating_sub(1);
    let inner = boxed(buf, screen, (WIDTH, height), &l.title, &p);
    let rows = usize::from(l.rows.height);
    let (body, skip) = (&l.body, l.skip);
    let s = popup::styles(&p);
    let base = s.base;
    for (y, line) in (0u16..).zip(body.iter().skip(skip).take(rows)) {
        let row = Rect {
            y: inner.y + y,
            height: 1,
            ..inner
        };
        let style = match line.kind {
            LineKind::Heading(section) => base
                .fg(match section {
                    Some(BriefSection::NeedsYou) => p.status(Status::NeedsYou),
                    Some(BriefSection::Failed) => p.peach,
                    Some(BriefSection::Stopped) => p.mauve,
                    Some(BriefSection::Finished) => p.status(Status::Done),
                    None => p.overlay1,
                })
                .add_modifier(Modifier::BOLD),
            LineKind::Item(i) if i == cursor => s.selected,
            LineKind::Note => s.dim,
            _ => base,
        };
        let indent = match line.kind {
            LineKind::Item(_) | LineKind::Project | LineKind::Note => 2,
            _ => 0,
        };
        let right = u16::try_from(line.right.chars().count()).unwrap_or(0);
        if let LineKind::Item(_) = line.kind {
            super::fill(buf, row, " ", style);
        }
        let text_area = Rect {
            width: row.width.saturating_sub(right + 2),
            ..row
        };
        put(buf, text_area, indent, &line.text, style);
        if right > 0 {
            put(
                buf,
                row,
                row.width.saturating_sub(right),
                &line.right,
                if line.kind == LineKind::Item(cursor) {
                    style
                } else {
                    s.dim
                },
            );
        }
    }
    let footer = Rect {
        y: inner.y + inner.height.saturating_sub(1),
        height: 1,
        ..inner
    };
    put(buf, footer, 0, FOOTER, s.dim);
}
