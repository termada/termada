//! Where the Kitty graphics images of the shown panes land on the screen:
//! each placement moved to its pane's place and pan and cut to the part of
//! the pane its program draws in. Popups, prompts and copy mode hide them
//! while open; a floating pane, a toast or the bell button hides those
//! under it.

use ratatui::layout::Rect;
use termada_proto::PaneId;

use crate::view::{ClientView, Overlay};

/// One image placement as the window shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Shown {
    /// The pane it is in.
    pub pane: PaneId,
    /// The image's number in the pane.
    pub image: u32,
    /// Which version of its pixels.
    pub fingerprint: u64,
    /// Above the text from 0 up, below it under 0.
    pub z: i32,
    /// The cells it covers.
    pub at: Rect,
    /// The part of the image in those cells, in its pixels: left, top,
    /// width and height.
    pub source: [u32; 4],
}

/// The images shown on a screen `area` large, when `[terminal]
/// kitty_graphics` is on.
pub fn shown(view: &ClientView, area: Rect) -> Vec<Shown> {
    let covered = view
        .overlay
        .as_ref()
        .is_some_and(|o| *o != Overlay::Navigator)
        || view.prompt.is_some()
        || view.copy.is_some();
    if !view.config.config.terminal.kitty_graphics || covered {
        return Vec::new();
    }
    let r = super::regions(view, area);
    let float = super::floating(view).and_then(|f| {
        super::pane_slots(view, r.panes)
            .into_iter()
            .find(|(p, _)| *p == f.pane)
    });
    // What hides the images under it, besides a floating pane.
    let over: Vec<Rect> = [
        super::popup::toast_rect(r.panes, view),
        super::bell::button(view, area),
    ]
    .into_iter()
    .flatten()
    .collect();
    let mut out = Vec::new();
    for (pane, rect) in super::pane_rects(view, r.panes) {
        let Some(screen) = view.screens.get(&pane) else {
            continue;
        };
        let (ox, oy) = super::pan(screen, rect);
        for p in &screen.images {
            let x = i64::from(rect.x) + i64::from(p.col) - i64::from(ox);
            let y = i64::from(rect.y) + i64::from(p.row) - i64::from(oy);
            let (Some(cut), [sx, sy, sw, sh]) =
                (cut(rect, (x, y), (p.cols, p.rows)), p.source.map(u64::from))
            else {
                continue;
            };
            let hidden = float.is_some_and(|(f, slot)| f != pane && slot.intersects(cut))
                || over.iter().any(|o| o.intersects(cut));
            if hidden {
                continue;
            }
            // The part of the source in the cells kept, to the nearest
            // pixel.
            let (cols, rows) = (u64::from(p.cols.max(1)), u64::from(p.rows.max(1)));
            let skip = (
                u64::try_from(i64::from(cut.x) - x).unwrap_or(0),
                u64::try_from(i64::from(cut.y) - y).unwrap_or(0),
            );
            let part = |from: u64, size: u64, skipped: u64, kept: u16, of: u64| {
                let at = |cells: u64| (cells * size + of / 2) / of;
                let start = at(skipped);
                let len = at(skipped + u64::from(kept)).saturating_sub(start).max(1);
                (
                    u32::try_from(from + start).unwrap_or(u32::MAX),
                    u32::try_from(len).unwrap_or(u32::MAX),
                )
            };
            let (left, width) = part(sx, sw, skip.0, cut.width, cols);
            let (top, height) = part(sy, sh, skip.1, cut.height, rows);
            out.push(Shown {
                pane,
                image: p.image,
                fingerprint: p.fingerprint,
                z: p.z,
                at: cut,
                source: [left, top, width, height],
            });
        }
    }
    out
}

/// The cells of `rect` that a placement `size` cells large at `(x, y)`
/// covers; none when it is outside.
fn cut(rect: Rect, (x, y): (i64, i64), (cols, rows): (u32, u32)) -> Option<Rect> {
    let left = x.max(i64::from(rect.left()));
    let top = y.max(i64::from(rect.top()));
    let right = (x + i64::from(cols)).min(i64::from(rect.right()));
    let bottom = (y + i64::from(rows)).min(i64::from(rect.bottom()));
    if left >= right || top >= bottom {
        return None;
    }
    let cell = |v: i64| u16::try_from(v).ok();
    Some(Rect {
        x: cell(left)?,
        y: cell(top)?,
        width: cell(right - left)?,
        height: cell(bottom - top)?,
    })
}
