//! The regions `layout.toml` gives to plugin views.

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use termada_config::{Arrangement, Node, Side};
use termada_proto::plugin_view::{PluginView, Tone, ViewSpan};

use super::{fill, put};
use crate::layout::{self, WidthClass};
use crate::theme::Palette;
use crate::view::ClientView;

/// What docks must leave for the panes.
const MIN_MAIN: (u16, u16) = (40, 10);

/// What a region shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shown {
    View(String),
    /// Views sharing the region, with a row to choose among them.
    Stack(Vec<String>),
    /// A view's first row, on a one-row bar.
    Bar(String),
}

/// A plugin region on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    pub shown: Shown,
    pub side: Side,
    pub rect: Rect,
}

/// What a click in a plugin region does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hit {
    /// Runs this `plugin.action`.
    Action(String),
    /// Shows view `index` of the stack `key`.
    Stack { key: String, index: usize },
}

fn arrangement(view: &ClientView) -> &Arrangement {
    view.window_layout
        .arrangement(view.layout_choice.layout.as_deref(), view.cols)
}

/// How much of `total` each of `items` gets.
fn shares(items: &[Node], total: u16) -> Vec<u16> {
    let fixed = items
        .iter()
        .filter_map(Node::size)
        .fold(0, u16::saturating_add);
    let free =
        u16::try_from(items.iter().filter(|n| n.size().is_none()).count()).unwrap_or(u16::MAX);
    let rest = total.saturating_sub(fixed);
    let each = rest.checked_div(free).unwrap_or(0);
    let mut spare = rest.checked_rem(free).unwrap_or(0);
    items
        .iter()
        .map(|item| {
            item.size().unwrap_or_else(|| {
                let extra = u16::from(spare > 0);
                spare = spare.saturating_sub(1);
                each + extra
            })
        })
        .collect()
}

/// Every leaf of `node` in `rect`; `None` is the main region.
fn place(node: &Node, rect: Rect) -> Vec<(Option<Shown>, Rect)> {
    match node {
        Node::Main => vec![(None, rect)],
        Node::View { view, .. } => vec![(Some(Shown::View(view.clone())), rect)],
        Node::Stack { views, .. } => vec![(Some(Shown::Stack(views.clone())), rect)],
        Node::Rows { items, .. } => {
            let mut y = rect.y;
            items
                .iter()
                .zip(shares(items, rect.height))
                .flat_map(|(item, size)| {
                    let height = size.min(rect.bottom().saturating_sub(y));
                    let part = Rect { y, height, ..rect };
                    y += height;
                    place(item, part)
                })
                .collect()
        }
        Node::Columns { items, .. } => {
            let mut x = rect.x;
            items
                .iter()
                .zip(shares(items, rect.width))
                .flat_map(|(item, size)| {
                    let width = size.min(rect.right().saturating_sub(x));
                    let part = Rect { x, width, ..rect };
                    x += width;
                    place(item, part)
                })
                .collect()
        }
    }
}

/// The side of `main` that `rect` lies on.
fn side_of(rect: Rect, main: Rect) -> Side {
    if rect.right() <= main.x {
        Side::Left
    } else if rect.x >= main.right() {
        Side::Right
    } else if rect.bottom() <= main.y {
        Side::Top
    } else {
        Side::Bottom
    }
}

/// `node` laid out in `area`, unless it leaves the panes too little.
fn arranged(node: &Node, area: Rect) -> Option<(Vec<Placed>, Rect)> {
    let leaves = place(node, area);
    let main = leaves
        .iter()
        .find_map(|(shown, rect)| shown.is_none().then_some(*rect))?;
    if main.width < MIN_MAIN.0 || main.height < MIN_MAIN.1 {
        return None;
    }
    let placed = leaves
        .into_iter()
        .filter(|(_, rect)| rect.width > 0 && rect.height > 0)
        .filter_map(|(shown, rect)| {
            Some(Placed {
                shown: shown?,
                side: side_of(rect, main),
                rect,
            })
        })
        .collect();
    Some((placed, main))
}

/// Takes `size` off the `side` edge of `rest` and returns it.
fn carve(rest: &mut Rect, side: Side, size: u16) -> Rect {
    match side {
        Side::Left => {
            let rect = Rect {
                width: size,
                ..*rest
            };
            rest.x += size;
            rest.width -= size;
            rect
        }
        Side::Right => {
            rest.width -= size;
            Rect {
                x: rest.right(),
                width: size,
                ..*rest
            }
        }
        Side::Top => {
            let rect = Rect {
                height: size,
                ..*rest
            };
            rest.y += size;
            rest.height -= size;
            rect
        }
        Side::Bottom => {
            rest.height -= size;
            Rect {
                y: rest.bottom(),
                height: size,
                ..*rest
            }
        }
    }
}

/// The plugin regions that fit in `area`, and what is left for the rest of
/// the window.
pub fn docks(view: &ClientView, area: Rect) -> (Vec<Placed>, Rect) {
    if view.width_class == WidthClass::Phone {
        return (Vec::new(), area);
    }
    let chosen = arrangement(view);
    let (mut placed, mut rest) = chosen
        .arrange
        .as_ref()
        .and_then(|node| arranged(node, area))
        .unwrap_or((Vec::new(), area));
    for dock in &chosen.docks {
        if area.width < dock.min_width {
            continue;
        }
        let (across, least) = match dock.side {
            Side::Left | Side::Right => (rest.width, MIN_MAIN.0),
            Side::Top | Side::Bottom => (rest.height, MIN_MAIN.1),
        };
        if across < least.saturating_add(dock.size) {
            continue;
        }
        let rect = carve(&mut rest, dock.side, dock.size);
        placed.push(Placed {
            shown: Shown::View(dock.view.clone()),
            side: dock.side,
            rect,
        });
    }
    let tabs_side = match view.config.config.ui.tab_bar_position {
        termada_config::TabBarPosition::Top => Side::Top,
        termada_config::TabBarPosition::Bottom => Side::Bottom,
    };
    for (name, side) in [(&chosen.tabs, tabs_side), (&chosen.status, Side::Bottom)] {
        if let Some(name) = name
            && rest.height > MIN_MAIN.1
        {
            let rect = carve(&mut rest, side, 1);
            placed.push(Placed {
                shown: Shown::Bar(name.clone()),
                side,
                rect,
            });
        }
    }
    (placed, rest)
}

/// The view drawn in the sidebar's place.
pub fn sidebar_view(view: &ClientView) -> Option<&str> {
    arrangement(view).sidebar.as_deref()
}

/// True when a view takes the tab bar's place.
pub fn replaces_tabs(view: &ClientView) -> bool {
    view.width_class != WidthClass::Phone && arrangement(view).tabs.is_some()
}

/// Where a region's rows go, inside the line it keeps toward the panes.
fn inner(rect: Rect, side: Side) -> Rect {
    match side {
        Side::Left => Rect {
            width: rect.width.saturating_sub(1),
            ..rect
        },
        Side::Right => Rect {
            x: rect.x + u16::from(rect.width > 0),
            width: rect.width.saturating_sub(1),
            ..rect
        },
        Side::Top | Side::Bottom => rect,
    }
}

fn tone(p: &Palette, tone: Tone) -> Color {
    match tone {
        Tone::Plain => p.text,
        Tone::Muted => p.overlay0,
        Tone::Accent => p.accent,
        Tone::Good => p.green,
        Tone::Warn => p.yellow,
        Tone::Bad => p.red,
    }
}

fn put_spans(buf: &mut Buffer, row: Rect, spans: &[ViewSpan], base: Style, p: &Palette) {
    let mut x = 0;
    for span in spans {
        let mut style = base.fg(tone(p, span.tone));
        if span.bold {
            style = style.add_modifier(Modifier::BOLD);
        }
        put(buf, row, x, &span.text, style);
        x = x.saturating_add(layout::cols(&span.text)).saturating_add(1);
    }
}

fn no_output(buf: &mut Buffer, area: Rect, view: &ClientView, name: &str) {
    let row = Rect {
        height: area.height.min(1),
        ..area
    };
    let style = Style::new()
        .fg(view.palette.overlay0)
        .bg(view.palette.sidebar_bg);
    put(buf, row, 0, &format!("{name}: no output yet"), style);
}

/// Fills `rect`, draws its line toward the panes, and returns what is
/// inside.
fn frame(buf: &mut Buffer, rect: Rect, view: &ClientView, side: Side) -> Rect {
    let p = view.palette;
    fill(buf, rect, " ", Style::new().bg(p.sidebar_bg));
    let edge = match side {
        Side::Left => Some(rect.right().saturating_sub(1)),
        Side::Right => Some(rect.x),
        Side::Top | Side::Bottom => None,
    };
    if let Some(x) = edge {
        let line = Style::new().fg(p.surface_dim).bg(p.sidebar_bg);
        fill(
            buf,
            Rect {
                x,
                width: 1,
                ..rect
            },
            "│",
            line,
        );
    }
    inner(rect, side)
}

fn draw_body(buf: &mut Buffer, area: Rect, view: &ClientView, name: &str) {
    let p = view.palette;
    let base = Style::new().bg(p.sidebar_bg);
    let Some(shown) = view.plugin_views.get(name) else {
        no_output(buf, area, view, name);
        return;
    };
    let mut y = area.y;
    if let Some(title) = &shown.title
        && area.height > 0
    {
        let row = Rect {
            y,
            height: 1,
            ..area
        };
        put(
            buf,
            row,
            0,
            title,
            base.fg(p.accent).add_modifier(Modifier::BOLD),
        );
        y += 1;
    }
    for spans in &shown.rows {
        if y >= area.bottom() {
            break;
        }
        let row = Rect {
            y,
            height: 1,
            ..area
        };
        put_spans(buf, row, spans, base, &p);
        y += 1;
    }
}

/// The key a stack's choice is remembered under.
fn stack_key(views: &[String]) -> String {
    views.join(",")
}

/// The stack's view on show.
fn stack_index(view: &ClientView, views: &[String]) -> usize {
    view.layout_choice
        .stacks
        .get(&stack_key(views))
        .copied()
        .unwrap_or(0)
        .min(views.len().saturating_sub(1))
}

/// Each view's label in a stack's row, with the columns it covers.
fn stack_labels(views: &[String]) -> Vec<(String, u16, u16)> {
    let mut x = 0u16;
    views
        .iter()
        .map(|name| {
            let label = format!(" {} ", name.rsplit('.').next().unwrap_or(name));
            let end = x.saturating_add(layout::cols(&label));
            let placed = (label, x, end);
            x = end;
            placed
        })
        .collect()
}

fn draw_stack(buf: &mut Buffer, area: Rect, view: &ClientView, views: &[String]) {
    let p = view.palette;
    let at = stack_index(view, views);
    let row = Rect {
        height: area.height.min(1),
        ..area
    };
    for (i, (label, x, _)) in stack_labels(views).iter().enumerate() {
        let style = if i == at {
            Style::new()
                .fg(p.sidebar_bg)
                .bg(p.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(p.overlay0).bg(p.sidebar_bg)
        };
        put(buf, row, *x, label, style);
    }
    let body = Rect {
        y: area.y.saturating_add(1),
        height: area.height.saturating_sub(1),
        ..area
    };
    if let Some(name) = views.get(at) {
        draw_body(buf, body, view, name);
    }
}

fn draw_bar(buf: &mut Buffer, rect: Rect, view: &ClientView, name: &str) {
    let p = view.palette;
    let base = Style::new().bg(p.sidebar_bg);
    fill(buf, rect, " ", base);
    match view.plugin_views.get(name) {
        Some(shown) => {
            if let Some(spans) = shown.rows.first() {
                put_spans(buf, rect, spans, base, &p);
            }
        }
        None => no_output(buf, rect, view, name),
    }
}

/// Draws a plugin region.
pub fn draw_placed(buf: &mut Buffer, placed: &Placed, view: &ClientView) {
    match &placed.shown {
        Shown::View(name) => draw_dock(buf, placed.rect, view, name, placed.side),
        Shown::Stack(views) => {
            let area = frame(buf, placed.rect, view, placed.side);
            draw_stack(buf, area, view, views);
        }
        Shown::Bar(name) => draw_bar(buf, placed.rect, view, name),
    }
}

/// Draws plugin view `name` in `rect`.
pub fn draw_dock(buf: &mut Buffer, rect: Rect, view: &ClientView, name: &str, side: Side) {
    let area = frame(buf, rect, view, side);
    draw_body(buf, area, view, name);
}

/// The plugin regions on screen.
fn shown_regions(view: &ClientView, area: Rect) -> Vec<Placed> {
    let mut regions = docks(view, area).0;
    if let (Some(name), Some(rect)) = (sidebar_view(view), super::regions(view, area).sidebar) {
        regions.push(Placed {
            shown: Shown::View(name.to_owned()),
            side: Side::Left,
            rect,
        });
    }
    regions
}

/// Whether `at` is in a plugin region. A sidebar's last column stays its
/// resize handle.
pub fn covers(view: &ClientView, area: Rect, at: Position) -> bool {
    let sidebar = super::regions(view, area).sidebar;
    shown_regions(view, area).iter().any(|placed| {
        let is_sidebar = sidebar == Some(placed.rect)
            && matches!(&placed.shown, Shown::View(name) if sidebar_view(view) == Some(name));
        placed.rect.contains(at) && !(is_sidebar && at.x + 1 == placed.rect.right())
    })
}

/// The action of the span at column `x` of `spans`.
fn action_in(spans: &[ViewSpan], x: u16) -> Option<&str> {
    let mut start = 0u16;
    for span in spans {
        let end = start.saturating_add(layout::cols(&span.text));
        if (start..end).contains(&x) {
            return span.action.as_deref();
        }
        start = end.saturating_add(1);
    }
    None
}

fn named_action(name: &str, action: &str) -> Option<Hit> {
    let (plugin, _) = name.rsplit_once('.')?;
    Some(Hit::Action(format!("{plugin}.{action}")))
}

/// What a click on row `row` of view `name`'s body does.
fn body_hit(view: &ClientView, name: &str, row: u16, x: u16) -> Option<Hit> {
    let shown: &PluginView = view.plugin_views.get(name)?;
    let row = usize::from(row).checked_sub(usize::from(shown.title.is_some()))?;
    named_action(name, action_in(shown.rows.get(row)?, x)?)
}

/// What a click at `at` does.
pub fn hit(view: &ClientView, area: Rect, at: Position) -> Option<Hit> {
    let regions = shown_regions(view, area);
    let placed = regions.iter().find(|p| p.rect.contains(at))?;
    let inside = match placed.shown {
        Shown::Bar(_) => placed.rect,
        _ => inner(placed.rect, placed.side),
    };
    if !inside.contains(at) {
        return None;
    }
    let (row, x) = (at.y - inside.y, at.x - inside.x);
    match &placed.shown {
        Shown::View(name) => body_hit(view, name, row, x),
        Shown::Bar(name) => {
            let spans = view.plugin_views.get(name)?.rows.first()?;
            named_action(name, action_in(spans, x)?)
        }
        Shown::Stack(views) if row == 0 => {
            let index = stack_labels(views)
                .iter()
                .position(|(_, start, end)| (*start..*end).contains(&x))?;
            Some(Hit::Stack {
                key: stack_key(views),
                index,
            })
        }
        Shown::Stack(views) => {
            let name = views.get(stack_index(view, views))?;
            body_hit(view, name, row - 1, x)
        }
    }
}

/// The stack `view` would show next, for the key that cycles it.
pub fn next_stack(view: &ClientView, area: Rect) -> Option<(String, usize)> {
    docks(view, area)
        .0
        .into_iter()
        .find_map(|placed| match placed.shown {
            Shown::Stack(views) => Some((
                stack_key(&views),
                (stack_index(view, &views) + 1) % views.len().max(1),
            )),
            _ => None,
        })
}
