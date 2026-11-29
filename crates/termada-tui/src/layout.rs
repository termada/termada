//! Screen geometry. Pure: a layout and an area in, rectangles out.

use ratatui::layout::{Position, Rect};
use termada_proto::{Direction, Layout, PaneId, SplitDirection};
use unicode_width::UnicodeWidthStr;

/// A count of screen cells as a coordinate, capped at `u16::MAX` (a
/// screen is never that large, so the cap only stops a wrap).
pub fn cells(count: usize) -> u16 {
    u16::try_from(count).unwrap_or(u16::MAX)
}

/// Columns `text` takes on screen, capped as [`cells`] is.
pub fn cols(text: &str) -> u16 {
    cells(text.width())
}

/// Width classes: a phone layout at or under
/// `ui.mobile_width_threshold` columns, else the sidebar beside the panes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum WidthClass {
    /// A two-line header over the panes; its button opens the switcher.
    Phone,
    /// The sidebar on the left of the panes.
    Docked,
}

/// The sidebar's narrowest and widest on a screen `cols` wide, its
/// separator included: `min`, and `max` or else half the screen or 36,
/// whichever is wider.
pub fn sidebar_bounds(min: u16, max: Option<u16>, cols: u16) -> (u16, u16) {
    (min, max.unwrap_or((cols / 2).max(36)).max(min))
}

/// The width class for `cols` columns when `phone_max` is the widest
/// phone layout.
pub fn width_class(cols: u16, phone_max: u16) -> WidthClass {
    if cols <= phone_max {
        WidthClass::Phone
    } else {
        WidthClass::Docked
    }
}

/// Each pane's rectangle. With `gap`, splits leave a blank cell between
/// panes; without, the panes touch (their boxes divide them).
pub fn rects(layout: &Layout, area: Rect, gap: bool) -> Vec<(PaneId, Rect)> {
    let mut out = Vec::new();
    place(layout, area, gap, &mut out);
    out
}

fn place(layout: &Layout, area: Rect, gap: bool, out: &mut Vec<(PaneId, Rect)>) {
    match layout {
        Layout::Pane(id) => out.push((*id, area)),
        Layout::Split {
            direction,
            ratio_permille,
            a,
            b,
        } => {
            let (first, second) = split(area, *direction, *ratio_permille, gap);
            place(a, first, gap, out);
            place(b, second, gap, out);
        }
    }
}

/// Splits `area` into two parts, with a one-cell gap between them when
/// `gap`.
pub fn split(
    area: Rect,
    direction: SplitDirection,
    ratio_permille: u16,
    gap: bool,
) -> (Rect, Rect) {
    let total = match direction {
        SplitDirection::SideBySide => area.width,
        SplitDirection::Stacked => area.height,
    };
    if total < 3 {
        return (
            area,
            Rect {
                width: 0,
                height: 0,
                ..area
            },
        );
    }
    let gap = u16::from(gap);
    let usable = total - gap;
    let first =
        u16::try_from(u32::from(usable) * u32::from(ratio_permille) / 1000).unwrap_or(usable);
    let first = first.clamp(1, usable - 1);
    let second = usable - first;
    match direction {
        SplitDirection::SideBySide => (
            Rect {
                width: first,
                ..area
            },
            Rect {
                x: area.x + first + gap,
                width: second,
                ..area
            },
        ),
        SplitDirection::Stacked => (
            Rect {
                height: first,
                ..area
            },
            Rect {
                y: area.y + first + gap,
                height: second,
                ..area
            },
        ),
    }
}

/// Whether `pane` is on the first side (left or top) of the nearest split
/// that divides it along `axis`, the one a resize moves. `None` when no
/// split divides it that way.
pub fn first_side(layout: &Layout, pane: PaneId, axis: SplitDirection) -> Option<bool> {
    let Layout::Split {
        direction, a, b, ..
    } = layout
    else {
        return None;
    };
    let (inside, first) = if a.contains(pane) {
        (a, true)
    } else if b.contains(pane) {
        (b, false)
    } else {
        return None;
    };
    first_side(inside, pane, axis).or((*direction == axis).then_some(first))
}

/// Where a split divides its area on screen, for the mouse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Divider {
    /// The first pane on each side, which name the split to the daemon.
    pub panes: (PaneId, PaneId),
    /// Which way the split divides.
    pub direction: SplitDirection,
    /// The cells that take hold of it: the gap between the sides; for
    /// boxes, both edges side by side, or the upper box's bottom edge, as
    /// the lower box's top edge holds its name.
    pub grab: Rect,
    /// The first side's size, in cells.
    pub first: u16,
    /// The cells the split shares out: its size less any gap.
    pub usable: u16,
}

impl Divider {
    /// The ratio that moves the divider `by` cells, right or down when
    /// positive; each side keeps a cell.
    pub fn ratio_moved(&self, by: i32) -> u16 {
        let usable = u32::from(self.usable).max(2);
        let first = (i32::from(self.first) + by).clamp(1, i32::try_from(usable).unwrap_or(2) - 1);
        let first = u32::try_from(first).unwrap_or(1);
        // Rounded up, so `split` gives back exactly `first` cells.
        u16::try_from((first * 1000).div_ceil(usable)).unwrap_or(1000)
    }
}

/// Every split's divider in `layout` drawn in `area`; `gap` as in [`rects`].
pub fn dividers(layout: &Layout, area: Rect, gap: bool) -> Vec<Divider> {
    let mut out = Vec::new();
    divide(layout, area, gap, &mut out);
    out
}

fn divide(layout: &Layout, area: Rect, gap: bool, out: &mut Vec<Divider>) {
    let Layout::Split {
        direction,
        ratio_permille,
        a,
        b,
    } = layout
    else {
        return;
    };
    let (first, second) = split(area, *direction, *ratio_permille, gap);
    // Boxed panes touch, so the grab starts on the first box's edge.
    let edge = u16::from(!gap);
    let (Some(&pa), Some(&pb)) = (a.panes().first(), b.panes().first()) else {
        return;
    };
    let (grab, size, usable) = match direction {
        SplitDirection::SideBySide => {
            let x = first.right().saturating_sub(edge);
            let grab = Rect {
                x,
                width: (second.x + edge).saturating_sub(x),
                ..area
            };
            (grab, first.width, area.width.saturating_sub(u16::from(gap)))
        }
        SplitDirection::Stacked => {
            let y = first.bottom().saturating_sub(edge);
            let grab = Rect {
                y,
                height: second.y.saturating_sub(y),
                ..area
            };
            (
                grab,
                first.height,
                area.height.saturating_sub(u16::from(gap)),
            )
        }
    };
    if second.width > 0 && second.height > 0 {
        out.push(Divider {
            panes: (pa, pb),
            direction: *direction,
            grab,
            first: size,
            usable,
        });
    }
    divide(a, first, gap, out);
    divide(b, second, gap, out);
}

/// The pane next to `from` in `direction`, by the largest shared edge.
pub fn neighbour(rects: &[(PaneId, Rect)], from: PaneId, direction: Direction) -> Option<PaneId> {
    let (_, a) = rects.iter().find(|(id, _)| *id == from)?;
    let overlap =
        |lo1: u16, hi1: u16, lo2: u16, hi2: u16| hi1.min(hi2).saturating_sub(lo1.max(lo2));
    rects
        .iter()
        .filter(|(id, _)| *id != from)
        .filter_map(|(id, b)| {
            let (adjacent, shared) = match direction {
                Direction::Left => (
                    b.right() < a.x + 1 && b.right() + 2 >= a.x,
                    overlap(a.y, a.bottom(), b.y, b.bottom()),
                ),
                Direction::Right => (
                    b.x >= a.right() && b.x <= a.right() + 2,
                    overlap(a.y, a.bottom(), b.y, b.bottom()),
                ),
                Direction::Up => (
                    b.bottom() < a.y + 1 && b.bottom() + 2 >= a.y,
                    overlap(a.x, a.right(), b.x, b.right()),
                ),
                Direction::Down => (
                    b.y >= a.bottom() && b.y <= a.bottom() + 2,
                    overlap(a.x, a.right(), b.x, b.right()),
                ),
            };
            (adjacent && shared > 0).then_some((shared, *id))
        })
        .max_by_key(|(shared, _)| *shared)
        .map(|(_, id)| id)
}

/// Where a pane dropped at `at` on `slot` goes: the edge whose fifth of
/// the slot `at` is in, the nearer edge in a corner, or `None` for the
/// middle.
pub fn drop_zone(slot: Rect, at: Position) -> Option<Direction> {
    // How far `at` is from each edge, in thousandths of the slot.
    let share = |by: u16, of: u16| u32::from(by) * 1000 / u32::from(of.max(1));
    let (x, y) = (at.x.saturating_sub(slot.x), at.y.saturating_sub(slot.y));
    let edges = [
        (share(x, slot.width), Direction::Left),
        (
            share(slot.width.saturating_sub(x + 1), slot.width),
            Direction::Right,
        ),
        (share(y, slot.height), Direction::Up),
        (
            share(slot.height.saturating_sub(y + 1), slot.height),
            Direction::Down,
        ),
    ];
    let (near, side) = edges.into_iter().min_by_key(|(by, _)| *by)?;
    (near < 200).then_some(side)
}

/// The part of `slot` a pane dropped on its `side` takes: that half, or
/// all of it for the middle.
pub fn landing(slot: Rect, side: Option<Direction>) -> Rect {
    let (w, h) = (slot.width / 2, slot.height / 2);
    match side {
        None => slot,
        Some(Direction::Left) => Rect { width: w, ..slot },
        Some(Direction::Right) => Rect {
            x: slot.right() - w,
            width: w,
            ..slot
        },
        Some(Direction::Up) => Rect { height: h, ..slot },
        Some(Direction::Down) => Rect {
            y: slot.bottom() - h,
            height: h,
            ..slot
        },
    }
}

/// Where each part of the client goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Regions {
    /// The sidebar, when shown in the Docked class.
    pub sidebar: Option<Rect>,
    /// The two-line header, in the Phone class.
    pub header: Option<Rect>,
    /// The tab line.
    pub tabs: Rect,
    /// The chat card's button, in the window's top-right corner.
    pub card_button: Option<Rect>,
    /// Where panes go.
    pub panes: Rect,
    /// The review panel, while it is open: beside the panes, or over them
    /// when they would get too narrow.
    pub panel: Option<Rect>,
    /// The bar over the panes' last row, shown only while it has something
    /// to say (the mode bar).
    pub status: Rect,
}

/// Where the tab line goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabLine {
    /// Above the panes.
    Top,
    /// Below the panes, on the last row.
    Bottom,
    /// Not shown.
    Hidden,
}

/// What decides the split besides the screen size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    /// The width class.
    pub class: WidthClass,
    /// True to show the sidebar; false leaves the numbered strip.
    pub sidebar: bool,
    /// Sidebar width, within the configured bounds.
    pub sidebar_width: u16,
    /// Where the tab line goes.
    pub tabs: TabLine,
}

/// Splits the screen for a shape.
pub fn regions(area: Rect, shape: Shape) -> Regions {
    let Shape {
        class,
        sidebar,
        sidebar_width,
        tabs: tab_line,
    } = shape;
    let line = |y: u16, x: u16, width: u16| Rect {
        x,
        y,
        width,
        height: u16::from(area.height > y - area.y),
    };
    let column = |width: u16| Rect {
        width: width.min(area.width),
        ..area
    };
    // The side column holds its own separator on the right.
    let left = (class == WidthClass::Docked && sidebar)
        .then(|| sidebar_width.min(area.width.saturating_sub(1)));
    let (main_x, main_w) = match left {
        Some(width) => (area.x + width, area.width - width),
        None => (area.x, area.width),
    };
    let sidebar = left.map(column);
    // The phone header: two lines, and no tab line under it.
    let (header, top) = if class == WidthClass::Phone {
        let height = area.height.min(2);
        (
            Some(Rect {
                height,
                ..line(area.y, area.x, area.width)
            }),
            area.y + height,
        )
    } else {
        (None, area.y)
    };
    let tab_line = if class == WidthClass::Phone {
        TabLine::Hidden
    } else {
        tab_line
    };
    let (tabs, panes_top, panes_bottom) = match tab_line {
        TabLine::Top => (line(top, main_x, main_w), top + 1, area.bottom()),
        TabLine::Bottom => {
            let y = area.bottom().saturating_sub(1).max(top);
            (line(y, main_x, main_w), top, y)
        }
        TabLine::Hidden => (
            Rect {
                height: 0,
                ..line(top, main_x, main_w)
            },
            top,
            area.bottom(),
        ),
    };
    let panes = Rect {
        x: main_x,
        y: panes_top,
        width: main_w,
        height: panes_bottom.saturating_sub(panes_top),
    };
    // The mode bar: drawn over the panes' last row while it shows.
    let status = Rect {
        y: panes.bottom().saturating_sub(1),
        height: panes.height.min(1),
        ..panes
    };
    Regions {
        sidebar,
        header,
        tabs,
        card_button: None,
        panes,
        panel: None,
        status,
    }
}

/// The narrowest review panel beside the panes.
pub const PANEL_MIN: u16 = 60;

/// Columns the panes keep beside an open review panel.
pub const PANES_KEEP: u16 = 40;

/// The review panel's share of the pane area, in thousandths, unless
/// dragged.
pub const PANEL_SHARE: u16 = 450;

/// The columns a review panel beside panes `width` wide takes for `share`
/// thousandths (the default when `None`): at least `PANEL_MIN`, and at most
/// what leaves the divider and `PANES_KEEP`, when that is more.
pub fn panel_width(width: u16, share: Option<u16>) -> u16 {
    let share = u32::from(share.unwrap_or(PANEL_SHARE).min(1000));
    let columns = u16::try_from(u32::from(width) * share / 1000).unwrap_or(u16::MAX);
    let widest = width.saturating_sub(1 + PANES_KEEP).max(PANEL_MIN);
    columns.clamp(PANEL_MIN, widest)
}

/// The share, in thousandths, of panes `width` wide that a panel
/// `columns` wide takes, rounded up so [`panel_width`] gives the same
/// columns back.
pub fn panel_share(width: u16, columns: u16) -> u16 {
    let width = u32::from(width.max(1));
    let share = (u32::from(columns) * 1000).div_ceil(width);
    u16::try_from(share.min(1000)).unwrap_or(1000)
}

/// `regions` with the review panel open. In the Docked class it takes the
/// right [`panel_width`] columns of the pane area and its tab line, for the
/// share it was dragged to, behind a one-column divider, when the panes
/// keep `PANES_KEEP` and it is not `full`; otherwise it covers the pane
/// area, and only while `focused`, so a pane with the keys is always seen.
pub fn with_panel(
    r: Regions,
    class: WidthClass,
    focused: bool,
    share: Option<u16>,
    full: bool,
) -> Regions {
    let area = r.panes;
    let width = panel_width(area.width, share);
    let beside =
        !full && class == WidthClass::Docked && area.width >= width.saturating_add(1 + PANES_KEEP);
    if !beside {
        return Regions {
            panel: focused.then_some(area),
            ..r
        };
    }
    let (top, bottom) = if r.tabs.height > 0 {
        (area.y.min(r.tabs.y), area.bottom().max(r.tabs.bottom()))
    } else {
        (area.y, area.bottom())
    };
    let narrow = |rect: Rect| Rect {
        width: rect.width.saturating_sub(width + 1),
        ..rect
    };
    Regions {
        panes: narrow(area),
        tabs: narrow(r.tabs),
        panel: Some(Rect {
            x: area.right() - width,
            y: top,
            width,
            height: bottom - top,
        }),
        ..r
    }
}
