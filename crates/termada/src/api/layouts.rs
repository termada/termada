//! Where a tab's panes sit, and the methods that read or rearrange them:
//! `pane.layout`, `pane.neighbor`, `pane.edges`, `pane.focus_direction`,
//! `pane.resize`, `pane.swap`, `pane.zoom`, `pane.move`, `layout.export`,
//! `layout.apply` and `layout.set_split_ratio`.
//!
//! Positions are worked out for the area a window last reported for its
//! panes, or a standard terminal's when no window has reported one.
//! Panes are placed as boxed panes are, touching, with no gap.

use ratatui::layout::Rect;
use termada_api::schema::{
    LayoutApplyParams, LayoutDescription, LayoutExportParams, LayoutNode, LayoutPane,
    LayoutSetSplitRatioParams, PaneDirection, PaneEdgesResult, PaneFocusDirectionReason,
    PaneFocusDirectionResult, PaneLayoutPane, PaneLayoutRect, PaneLayoutSnapshot, PaneLayoutSplit,
    PaneMoveDestination, PaneMoveParams, PaneMoveReason, PaneMoveResult, PaneNeighborResult,
    PaneResizeReason, PaneResizeResult, PaneSwapParams, PaneSwapReason, PaneSwapResult,
    PaneZoomMode, PaneZoomReason, PaneZoomResult, ResponseResult, SplitDirection as ApiSplit,
};
use termada_proto::{
    Command, Direction, Layout, Model, MoveTarget, PaneId, ReplyBody, Shown, Size, SplitDirection,
    Steer, TabId, WorkspaceId,
};
use termada_tui::layout::{neighbour, rects};

use super::methods::{
    client_model, command, find_pane, find_tab, find_workspace, look, target_pane, unexpected,
};
use super::{Fail, info};
use crate::client::Client;

type Answer = Result<ResponseResult, Fail>;

/// The area used when no window has reported its own: a standard terminal.
const UNSHOWN: Size = Size { cols: 80, rows: 24 };

/// The area the panes share.
fn area(shown: &Shown) -> Rect {
    let size = shown.area.unwrap_or(UNSHOWN);
    Rect::new(0, 0, size.cols, size.rows)
}

fn rect(r: Rect) -> PaneLayoutRect {
    PaneLayoutRect {
        x: r.x,
        y: r.y,
        width: r.width,
        height: r.height,
    }
}

fn direction(d: PaneDirection) -> Direction {
    match d {
        PaneDirection::Left => Direction::Left,
        PaneDirection::Right => Direction::Right,
        PaneDirection::Up => Direction::Up,
        PaneDirection::Down => Direction::Down,
    }
}

fn split_direction(d: SplitDirection) -> ApiSplit {
    match d {
        SplitDirection::SideBySide => ApiSplit::Right,
        SplitDirection::Stacked => ApiSplit::Down,
    }
}

/// A split's share as a fraction of one.
fn ratio(permille: u16) -> f32 {
    f32::from(permille) / 1000.0
}

/// The pane named, else the one a window shows.
pub(super) fn pane_of(model: &Model, shown: &Shown, pane: Option<&str>) -> Result<PaneId, Fail> {
    target_pane(model, shown, pane, None)
}

fn layout_of(model: &Model, tab: TabId) -> Result<&Layout, Fail> {
    model
        .tabs
        .get(&tab)
        .map(|t| &t.layout)
        .ok_or_else(|| Fail::new("pane_layout_unavailable", "pane layout unavailable"))
}

fn tab_of(model: &Model, pane: PaneId) -> Result<TabId, Fail> {
    model
        .panes
        .get(&pane)
        .map(|p| p.tab)
        .ok_or_else(|| Fail::new("pane_not_found", format!("pane {pane} not found")))
}

/// The pane focused in `tab`: the window's, when it shows that tab, else
/// the tab's first.
fn focused_in(model: &Model, shown: &Shown, tab: TabId) -> Option<PaneId> {
    shown
        .pane
        .filter(|p| model.panes.get(p).is_some_and(|p| p.tab == tab))
        .or_else(|| model.tabs.get(&tab)?.layout.panes().first().copied())
}

/// Whether a window shows `pane` zoomed.
fn zoomed(shown: &Shown, pane: PaneId) -> bool {
    shown.zoomed && shown.pane == Some(pane)
}

/// Every split under `layout` in `area`, parents before children and first
/// sides before second, with its path from the top (`true` for a second
/// side).
fn splits(
    layout: &Layout,
    area: Rect,
    path: &mut Vec<bool>,
    out: &mut Vec<(Vec<bool>, Rect, SplitDirection, u16)>,
) {
    let Layout::Split {
        direction,
        ratio_permille,
        a,
        b,
    } = layout
    else {
        return;
    };
    out.push((path.clone(), area, *direction, *ratio_permille));
    let (first, second) = termada_tui::layout::split(area, *direction, *ratio_permille, false);
    path.push(false);
    splits(a, first, path, out);
    path.pop();
    path.push(true);
    splits(b, second, path, out);
    path.pop();
}

/// A split's id: its place in the list and its path.
fn split_id(index: usize, path: &[bool]) -> String {
    if path.is_empty() {
        return format!("split_{index}_root");
    }
    let path: String = path
        .iter()
        .map(|second| if *second { '1' } else { '0' })
        .collect();
    format!("split_{index}_{path}")
}

/// Where `tab`'s panes and splits sit.
pub(super) fn snapshot(
    model: &Model,
    shown: &Shown,
    tab: TabId,
) -> Result<PaneLayoutSnapshot, Fail> {
    let t = model
        .tabs
        .get(&tab)
        .ok_or_else(|| Fail::new("pane_layout_unavailable", "pane layout unavailable"))?;
    let area = area(shown);
    let focused = focused_in(model, shown, tab)
        .ok_or_else(|| Fail::new("pane_layout_unavailable", "pane layout unavailable"))?;
    let mut found = Vec::new();
    splits(&t.layout, area, &mut Vec::new(), &mut found);
    Ok(PaneLayoutSnapshot {
        workspace_id: t.workspace.to_string(),
        tab_id: tab.to_string(),
        zoomed: zoomed(shown, focused),
        area: rect(area),
        focused_pane_id: focused.to_string(),
        panes: rects(&t.layout, area, false)
            .into_iter()
            .map(|(pane, r)| PaneLayoutPane {
                pane_id: pane.to_string(),
                focused: pane == focused,
                rect: rect(r),
            })
            .collect(),
        splits: found
            .into_iter()
            .enumerate()
            .map(|(index, (path, r, d, permille))| PaneLayoutSplit {
                id: split_id(index, &path),
                direction: split_direction(d),
                ratio: ratio(permille),
                rect: rect(r),
            })
            .collect(),
    })
}

/// `pane.layout`.
pub(super) fn layout(client: &mut Client, pane: Option<&str>) -> Answer {
    let (model, shown) = look(client)?;
    let pane = pane_of(&model, &shown, pane)?;
    Ok(ResponseResult::PaneLayout {
        layout: snapshot(&model, &shown, tab_of(&model, pane)?)?,
    })
}

/// The pane beside `pane` toward `d`.
fn beside(
    model: &Model,
    shown: &Shown,
    pane: PaneId,
    d: Direction,
) -> Result<Option<PaneId>, Fail> {
    let layout = layout_of(model, tab_of(model, pane)?)?;
    Ok(neighbour(&rects(layout, area(shown), false), pane, d))
}

/// `pane.neighbor`.
pub(super) fn neighbor(client: &mut Client, pane: Option<&str>, d: PaneDirection) -> Answer {
    let (model, shown) = look(client)?;
    let pane = pane_of(&model, &shown, pane)?;
    Ok(ResponseResult::PaneNeighbor {
        neighbor: PaneNeighborResult {
            pane_id: pane.to_string(),
            direction: d,
            neighbor_pane_id: beside(&model, &shown, pane, direction(d))?.map(|p| p.to_string()),
            layout: snapshot(&model, &shown, tab_of(&model, pane)?)?,
        },
    })
}

/// `pane.edges`: which sides of the panes' area `pane` touches.
pub(super) fn edges(client: &mut Client, pane: Option<&str>) -> Answer {
    let (model, shown) = look(client)?;
    let pane = pane_of(&model, &shown, pane)?;
    let tab = tab_of(&model, pane)?;
    let area = area(&shown);
    let (_, r) = rects(layout_of(&model, tab)?, area, false)
        .into_iter()
        .find(|(p, _)| *p == pane)
        .ok_or_else(|| Fail::new("pane_not_found", format!("pane {pane} not found")))?;
    Ok(ResponseResult::PaneEdges {
        edges: PaneEdgesResult {
            pane_id: pane.to_string(),
            left: r.x <= area.x,
            right: r.right() >= area.right(),
            up: r.y <= area.y,
            down: r.bottom() >= area.bottom(),
            layout: snapshot(&model, &shown, tab)?,
        },
    })
}

/// `pane.focus_direction`: shows the pane beside, when there is one.
pub(super) fn focus_direction(client: &mut Client, pane: Option<&str>, d: PaneDirection) -> Answer {
    let (model, shown) = look(client)?;
    let source = pane_of(&model, &shown, pane)?;
    let tab = tab_of(&model, source)?;
    let target = beside(&model, &shown, source, direction(d))?;
    if let Some(target) = target {
        client
            .steer(Steer::FocusPane(target))
            .map_err(|e| Fail::new("ui_unavailable", e))?;
    }
    // The window reports its focus once it has moved; answer with it moved.
    let shown = Shown {
        pane: target.or(shown.pane),
        zoomed: shown.zoomed && target.is_none(),
        ..shown
    };
    Ok(ResponseResult::PaneFocusDirection {
        focus: PaneFocusDirectionResult {
            changed: target.is_some(),
            reason: target
                .is_none()
                .then_some(PaneFocusDirectionReason::NoNeighbor),
            source_pane_id: source.to_string(),
            focused_pane_id: focused_in(&model, &shown, tab).map(|p| p.to_string()),
            layout: snapshot(&model, &shown, tab)?,
        },
    })
}

/// The most a resize moves a divider, as a share of its split.
const RESIZE_MOST: f32 = 0.5;

/// How far a resize moves when no amount is given.
const RESIZE_STEP: f32 = 0.05;

/// `pane.resize`: moves the divider nearest the pane toward `d`.
pub(super) fn resize(
    client: &mut Client,
    pane: Option<&str>,
    d: PaneDirection,
    amount: Option<f32>,
) -> Answer {
    let (model, shown) = look(client)?;
    let pane = pane_of(&model, &shown, pane)?;
    let tab = tab_of(&model, pane)?;
    let amount = amount
        .filter(|a| a.is_finite())
        .unwrap_or(RESIZE_STEP)
        .abs()
        .min(RESIZE_MOST);
    // At most 500, so the cast keeps every value.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let step_permille = (amount * 1000.0).round() as u16;
    command(
        client,
        "pane_resize_failed",
        Command::PaneResize {
            pane,
            toward: direction(d),
            step_permille,
        },
    )?;
    let after = client_model(client)?;
    let changed = layout_of(&after, tab)? != layout_of(&model, tab)?;
    let layout = snapshot(&after, &shown, tab)?;
    Ok(ResponseResult::PaneResize {
        resize: PaneResizeResult {
            changed,
            reason: (!changed).then_some(PaneResizeReason::Unchanged),
            pane_id: pane.to_string(),
            focused_pane_id: layout.focused_pane_id.clone(),
            layout,
        },
    })
}

/// `pane.swap`: with a direction, the pane and the one beside it; else
/// the two named.
pub(super) fn swap(client: &mut Client, p: PaneSwapParams) -> Answer {
    let explicit = p.source_pane_id.is_some() || p.target_pane_id.is_some();
    if p.direction.is_some() == explicit {
        return Err(Fail::new(
            "invalid_pane_swap",
            "provide either direction with optional pane_id, or source_pane_id and target_pane_id",
        ));
    }
    let (model, shown) = look(client)?;
    let (source, target, reason) = match (p.direction, p.source_pane_id, p.target_pane_id) {
        (Some(d), _, _) => {
            let source = pane_of(&model, &shown, p.pane_id.as_deref())?;
            let target = beside(&model, &shown, source, direction(d))?;
            (
                source,
                target,
                target.is_none().then_some(PaneSwapReason::NoNeighbor),
            )
        }
        (None, Some(source), Some(target)) => {
            let source = find_pane(&model, &source)?;
            match find_pane(&model, &target) {
                Ok(target) if target == source => {
                    (source, Some(target), Some(PaneSwapReason::SamePane))
                }
                Ok(target) if tab_of(&model, target)? != tab_of(&model, source)? => {
                    (source, Some(target), Some(PaneSwapReason::CrossTab))
                }
                Ok(target) => (source, Some(target), None),
                Err(_) => (source, None, Some(PaneSwapReason::NotFound)),
            }
        }
        (None, None, _) => return Err(Fail::new("invalid_pane_swap", "missing source_pane_id")),
        (None, Some(_), None) => {
            return Err(Fail::new("invalid_pane_swap", "missing target_pane_id"));
        }
    };
    let tab = tab_of(&model, source)?;
    let changed = match (target, &reason) {
        (Some(b), None) => {
            command(
                client,
                "pane_swap_failed",
                Command::PaneSwap { a: source, b },
            )?;
            true
        }
        _ => false,
    };
    let after = if changed {
        client_model(client)?
    } else {
        model
    };
    let layout = snapshot(&after, &shown, tab)?;
    Ok(ResponseResult::PaneSwap {
        swap: PaneSwapResult {
            changed,
            reason,
            source_pane_id: source.to_string(),
            target_pane_id: target.map(|p| p.to_string()),
            focused_pane_id: layout.focused_pane_id.clone(),
            layout,
        },
    })
}

/// `pane.zoom`: shows the pane filling its tab, or back in its layout.
pub(super) fn zoom(client: &mut Client, pane: Option<&str>, mode: PaneZoomMode) -> Answer {
    let (model, shown) = look(client)?;
    let pane = pane_of(&model, &shown, pane)?;
    let tab = tab_of(&model, pane)?;
    let was = zoomed(&shown, pane);
    let want = match mode {
        PaneZoomMode::Toggle => !was,
        PaneZoomMode::On => true,
        PaneZoomMode::Off => false,
    };
    let single = layout_of(&model, tab)?.panes().len() < 2;
    let reason = if single && want {
        Some(PaneZoomReason::SinglePane)
    } else if want == was {
        Some(if was {
            PaneZoomReason::AlreadyZoomed
        } else {
            PaneZoomReason::AlreadyUnzoomed
        })
    } else {
        None
    };
    let zoom_changed = reason.is_none();
    let focus_changed = shown.pane != Some(pane);
    let steer = if zoom_changed && want {
        Some(Steer::ZoomPane(pane))
    } else if zoom_changed || focus_changed {
        Some(Steer::UnzoomPane(pane))
    } else {
        None
    };
    if let Some(steer) = steer {
        client
            .steer(steer)
            .map_err(|e| Fail::new("ui_unavailable", e))?;
    }
    let zoomed = if zoom_changed { want } else { was };
    let shown = Shown {
        pane: Some(pane),
        tab: Some(tab),
        zoomed,
        ..shown
    };
    Ok(ResponseResult::PaneZoom {
        zoom: PaneZoomResult {
            changed: zoom_changed || focus_changed,
            zoom_changed,
            focus_changed,
            reason,
            pane_id: pane.to_string(),
            focused_pane_id: pane.to_string(),
            zoomed,
            layout: snapshot(&model, &shown, tab)?,
        },
    })
}

/// The tab a layout method acts on: the one named, the named pane's, or
/// the one a window shows.
fn layout_tab(
    model: &Model,
    shown: &Shown,
    tab: Option<&str>,
    pane: Option<&str>,
) -> Result<TabId, Fail> {
    let not_found = || Fail::new("layout_not_found", "layout target not found");
    match (tab, pane) {
        (Some(_), Some(_)) => Err(not_found()),
        (Some(tab), None) => find_tab(model, tab).map_err(|_| not_found()),
        (None, Some(pane)) => tab_of(model, find_pane(model, pane).map_err(|_| not_found())?),
        (None, None) => shown.tab.ok_or_else(not_found),
    }
}

fn node(model: &Model, layout: &Layout) -> LayoutNode {
    match layout {
        Layout::Pane(id) => {
            let pane = model.panes.get(id);
            LayoutNode::Pane {
                pane: LayoutPane {
                    pane_id: Some(id.to_string()),
                    label: pane.and_then(|p| p.label.clone()),
                    cwd: pane.map(|p| p.cwd.display().to_string()),
                    command: pane.map(|p| p.argv.clone()).filter(|a| !a.is_empty()),
                    env: std::collections::HashMap::new(),
                },
            }
        }
        Layout::Split {
            direction,
            ratio_permille,
            a,
            b,
        } => LayoutNode::Split {
            direction: split_direction(*direction),
            ratio: ratio(*ratio_permille),
            first: Box::new(node(model, a)),
            second: Box::new(node(model, b)),
        },
    }
}

/// `tab`'s layout as a tree, in the shape `layout.apply` takes.
pub(super) fn description(
    model: &Model,
    shown: &Shown,
    tab: TabId,
) -> Result<LayoutDescription, Fail> {
    let t = model
        .tabs
        .get(&tab)
        .ok_or_else(|| Fail::new("layout_not_found", "layout unavailable"))?;
    let focused = focused_in(model, shown, tab)
        .ok_or_else(|| Fail::new("layout_not_found", "layout unavailable"))?;
    Ok(LayoutDescription {
        workspace_id: t.workspace.to_string(),
        tab_id: tab.to_string(),
        zoomed: zoomed(shown, focused),
        focused_pane_id: focused.to_string(),
        root: node(model, &t.layout),
    })
}

/// `layout.export`.
pub(super) fn export(client: &mut Client, p: &LayoutExportParams) -> Answer {
    let (model, shown) = look(client)?;
    let tab = layout_tab(&model, &shown, p.tab_id.as_deref(), p.pane_id.as_deref())?;
    Ok(ResponseResult::LayoutExport {
        layout: description(&model, &shown, tab)?,
    })
}

/// The split at `path` from the top of `layout`.
fn split_at<'a>(layout: &'a Layout, path: &[bool]) -> Option<&'a Layout> {
    let Layout::Split { a, b, .. } = layout else {
        return None;
    };
    match path.split_first() {
        None => Some(layout),
        Some((second, rest)) => split_at(if *second { b } else { a }, rest),
    }
}

/// `layout.set_split_ratio`: sets the share of the first side of the
/// split at `path`.
pub(super) fn set_split_ratio(client: &mut Client, p: &LayoutSetSplitRatioParams) -> Answer {
    if !p.ratio.is_finite() {
        return Err(Fail::new("invalid_ratio", "ratio must be finite"));
    }
    let (model, shown) = look(client)?;
    let tab = layout_tab(&model, &shown, p.tab_id.as_deref(), p.pane_id.as_deref())?;
    let not_found = || Fail::new("split_not_found", "split path not found");
    let Some(Layout::Split { a, b, .. }) = split_at(layout_of(&model, tab)?, &p.path) else {
        return Err(not_found());
    };
    let (Some(&a), Some(&b)) = (a.panes().first(), b.panes().first()) else {
        return Err(not_found());
    };
    let ratio_permille = permille(p.ratio);
    command(
        client,
        "split_not_found",
        Command::PaneDivider {
            a,
            b,
            ratio_permille,
        },
    )?;
    let after = client_model(client)?;
    Ok(ResponseResult::LayoutSplitRatioSet {
        layout: description(&after, &shown, tab)?,
    })
}

/// A share given as a fraction of one, in thousandths.
pub(super) fn permille(share: f32) -> u16 {
    // Within 0 to 1, so the cast keeps every value; the daemon keeps it
    // within its own bounds.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let permille = (share.clamp(0.0, 1.0) * 1000.0).round() as u16;
    permille
}

/// `pane.move`: moves a pane, its program still running, beside a pane of
/// another tab, or into a new tab or workspace.
pub(super) fn move_pane(client: &mut Client, p: PaneMoveParams) -> Answer {
    let (model, shown) = look(client)?;
    let pane = find_pane(&model, &p.pane_id)
        .map_err(|_| Fail::new("pane_not_found", "source pane not found"))?;
    let from_tab = tab_of(&model, pane)?;
    let from_workspace = model.tabs[&from_tab].workspace;
    let shown_zoomed = |tab: TabId| shown.zoomed && shown.tab == Some(tab);
    let unchanged = |reason: PaneMoveReason, target: TabId| -> Answer {
        Ok(ResponseResult::PaneMove {
            move_result: PaneMoveResult {
                changed: false,
                reason: Some(reason),
                previous_pane_id: pane.to_string(),
                previous_workspace_id: from_workspace.to_string(),
                previous_tab_id: from_tab.to_string(),
                pane: Box::new(super::methods::gone(
                    info::pane(&model, &shown, pane),
                    "pane",
                )?),
                source_layout: Some(Box::new(snapshot(&model, &shown, from_tab)?)),
                target_layout: Box::new(snapshot(&model, &shown, target)?),
                created_workspace: None,
                created_tab: None,
                closed_workspace_id: None,
                closed_tab_id: None,
                focused_pane_id: focused_in(&model, &shown, from_tab)
                    .unwrap_or(pane)
                    .to_string(),
            },
        })
    };
    if shown_zoomed(from_tab) {
        return unchanged(PaneMoveReason::ZoomedTab, from_tab);
    }
    let (to, ratio, labels) = match p.destination {
        PaneMoveDestination::Tab {
            tab_id,
            target_pane_id,
            split,
            ratio,
        } => {
            let tab = find_tab(&model, &tab_id)
                .map_err(|_| Fail::new("tab_not_found", format!("tab {tab_id} not found")))?;
            if tab == from_tab {
                return unchanged(PaneMoveReason::SameTab, tab);
            }
            if shown_zoomed(tab) {
                return unchanged(PaneMoveReason::ZoomedTab, tab);
            }
            let beside = match target_pane_id {
                Some(raw) => find_pane(&model, &raw)
                    .ok()
                    .filter(|t| tab_of(&model, *t).is_ok_and(|t| t == tab))
                    .ok_or_else(|| {
                        Fail::new(
                            "target_pane_not_found",
                            format!("target pane {raw} is not in tab {tab_id}"),
                        )
                    })?,
                None => focused_in(&model, &shown, tab).ok_or_else(|| {
                    Fail::new("tab_not_found", format!("tab {tab_id} has no pane"))
                })?,
            };
            let side = match split {
                ApiSplit::Right => Direction::Right,
                ApiSplit::Down => Direction::Down,
            };
            (
                MoveTarget::Beside { pane: beside, side },
                ratio
                    .filter(|r| r.is_finite())
                    .map(|r| (beside, permille(r))),
                (None, None),
            )
        }
        PaneMoveDestination::NewTab {
            workspace_id,
            label,
        } => {
            let workspace = match workspace_id {
                Some(w) => find_workspace(&model, &w)?,
                None => from_workspace,
            };
            let to = if workspace == from_workspace {
                MoveTarget::NewTab
            } else {
                MoveTarget::Workspace(workspace)
            };
            (to, None, (None, label))
        }
        PaneMoveDestination::NewWorkspace { label, tab_label } => {
            (MoveTarget::NewWorkspace, None, (label, tab_label))
        }
    };
    command(client, "pane_move_failed", Command::PaneMove { pane, to })?;
    if let Some((beside, ratio_permille)) = ratio {
        command(
            client,
            "pane_move_failed",
            Command::PaneDivider {
                a: beside,
                b: pane,
                ratio_permille,
            },
        )?;
    }
    let moved = client_model(client)?;
    let to_tab = tab_of(&moved, pane)?;
    let to_workspace = moved.tabs[&to_tab].workspace;
    let created_tab = !model.tabs.contains_key(&to_tab);
    let created_workspace = !model.workspaces.contains_key(&to_workspace);
    let (workspace_label, tab_label) = labels;
    if let Some(label) = workspace_label.filter(|_| created_workspace) {
        command(
            client,
            "pane_move_failed",
            Command::WorkspaceRename {
                id: to_workspace,
                label,
            },
        )?;
    }
    if let Some(label) = tab_label.filter(|_| created_tab) {
        command(
            client,
            "pane_move_failed",
            Command::TabRename {
                id: to_tab,
                label: Some(label),
            },
        )?;
    }
    if p.focus {
        client
            .steer(Steer::FocusPane(pane))
            .map_err(|e| Fail::new("ui_unavailable", e))?;
    }
    let after = client_model(client)?;
    let shown = if p.focus {
        Shown {
            workspace: Some(to_workspace),
            tab: Some(to_tab),
            pane: Some(pane),
            zoomed: false,
            ..shown
        }
    } else {
        shown
    };
    let source_left = after.tabs.contains_key(&from_tab);
    Ok(ResponseResult::PaneMove {
        move_result: PaneMoveResult {
            changed: true,
            reason: None,
            previous_pane_id: pane.to_string(),
            previous_workspace_id: from_workspace.to_string(),
            previous_tab_id: from_tab.to_string(),
            pane: Box::new(super::methods::gone(
                info::pane(&after, &shown, pane),
                "pane",
            )?),
            source_layout: source_left
                .then(|| snapshot(&after, &shown, from_tab).map(Box::new))
                .transpose()?,
            target_layout: Box::new(snapshot(&after, &shown, to_tab)?),
            created_workspace: created_workspace
                .then(|| info::workspace(&after, &shown, to_workspace))
                .flatten(),
            created_tab: created_tab
                .then(|| info::tab(&after, &shown, to_tab))
                .flatten(),
            closed_workspace_id: (!after.workspaces.contains_key(&from_workspace))
                .then(|| from_workspace.to_string()),
            closed_tab_id: (!source_left).then(|| from_tab.to_string()),
            focused_pane_id: focused_in(&after, &shown, to_tab)
                .unwrap_or(pane)
                .to_string(),
        },
    })
}

/// The most panes a layout given to `layout.apply` may have.
const APPLY_MOST_PANES: usize = 24;

/// The deepest a layout given to `layout.apply` may nest.
const APPLY_MOST_DEPTH: usize = 16;

/// Why `root` cannot be built, if it cannot: too many panes, too deep, an
/// empty command, a ratio that is not a number, or an environment, which
/// Termada sets itself.
fn invalid_layout(root: &LayoutNode) -> Option<String> {
    fn walk(node: &LayoutNode, depth: usize, panes: &mut usize) -> Option<String> {
        if depth > APPLY_MOST_DEPTH {
            return Some(format!(
                "layout depth is {depth}; maximum is {APPLY_MOST_DEPTH}"
            ));
        }
        match node {
            LayoutNode::Pane { pane } => {
                *panes += 1;
                if *panes > APPLY_MOST_PANES {
                    return Some(format!("layout has more than {APPLY_MOST_PANES} panes"));
                }
                if pane.command.as_ref().is_some_and(Vec::is_empty) {
                    return Some("pane command must not be empty".into());
                }
                (!pane.env.is_empty()).then(|| {
                    "env is not supported yet: Termada sets each pane's environment itself".into()
                })
            }
            LayoutNode::Split {
                ratio,
                first,
                second,
                ..
            } => {
                if !ratio.is_finite() {
                    return Some("split ratio must be finite".into());
                }
                walk(first, depth + 1, panes).or_else(|| walk(second, depth + 1, panes))
            }
        }
    }
    walk(root, 1, &mut 0)
}

/// The first pane of `node`, the one its area starts from.
fn first_leaf(node: &LayoutNode) -> &LayoutPane {
    match node {
        LayoutNode::Pane { pane } => pane,
        LayoutNode::Split { first, .. } => first_leaf(first),
    }
}

/// Builds `node` out of `pane`, which already runs `node`'s first pane:
/// splits it for each second side, then sets the split's share.
fn grow(client: &mut Client, pane: PaneId, node: &LayoutNode) -> Result<(), Fail> {
    let LayoutNode::Split {
        direction,
        ratio,
        first,
        second,
    } = node
    else {
        let label = first_leaf(node).label.clone().filter(|l| !l.is_empty());
        if label.is_some() {
            crate::script::rename(client, pane, label)
                .map_err(|e| Fail::new("layout_apply_failed", e))?;
        }
        return Ok(());
    };
    let leaf = first_leaf(second);
    let reply = command(
        client,
        "layout_apply_failed",
        Command::PaneSplit {
            pane,
            direction: match direction {
                ApiSplit::Right => SplitDirection::SideBySide,
                ApiSplit::Down => SplitDirection::Stacked,
            },
            cwd: leaf.cwd.as_ref().map(std::path::PathBuf::from),
            argv: leaf.command.clone().unwrap_or_default(),
            temporary: false,
        },
    )?;
    let ReplyBody::Pane { pane: other } = reply else {
        return Err(unexpected("layout.apply", &reply));
    };
    grow(client, pane, first)?;
    grow(client, other, second)?;
    command(
        client,
        "layout_apply_failed",
        Command::PaneDivider {
            a: pane,
            b: other,
            ratio_permille: permille(*ratio),
        },
    )?;
    Ok(())
}

/// `layout.apply`: opens a tab laid out as `root`, in place of the tab
/// named or as a new tab of the workspace named or shown.
pub(super) fn apply(client: &mut Client, p: LayoutApplyParams) -> Answer {
    let (model, shown) = look(client)?;
    let replaced = p
        .tab_id
        .as_deref()
        .map(|t| {
            find_tab(&model, t)
                .map_err(|_| Fail::new("tab_not_found", format!("tab {t} not found")))
        })
        .transpose()?;
    if replaced.is_some() && p.workspace_id.is_some() {
        return Err(Fail::new(
            "invalid_target",
            "use either tab_id or workspace_id, not both",
        ));
    }
    let workspace: WorkspaceId = match (replaced, p.workspace_id.as_deref()) {
        (Some(tab), _) => model.tabs[&tab].workspace,
        (None, Some(w)) => find_workspace(&model, w)?,
        (None, None) => shown
            .workspace
            .ok_or_else(|| Fail::new("workspace_not_found", "no active workspace"))?,
    };
    if let Some(message) = invalid_layout(&p.root) {
        return Err(Fail::new("invalid_layout", message));
    }
    let root = first_leaf(&p.root);
    // A new tab starts in the replaced tab's focused pane's folder.
    let cwd = root.cwd.as_ref().map(std::path::PathBuf::from).or_else(|| {
        let pane = focused_in(&model, &shown, replaced?)?;
        model.panes.get(&pane).map(|p| p.cwd.clone())
    });
    let label = p
        .tab_label
        .clone()
        .or_else(|| model.tabs.get(&replaced?)?.label.clone());
    let reply = command(
        client,
        "layout_apply_failed",
        Command::TabNew {
            workspace,
            cwd,
            argv: root.command.clone().unwrap_or_default(),
            label,
        },
    )?;
    let ReplyBody::Tab { tab, pane } = reply else {
        return Err(unexpected("layout.apply", &reply));
    };
    if let Err(e) = grow(client, pane, &p.root) {
        if let Err(close) = command(client, "layout_apply_failed", Command::TabClose { id: tab }) {
            tracing::warn!(error = ?close, "a half-built layout's tab was left open");
        }
        return Err(e);
    }
    if let Some(old) = replaced {
        command(client, "layout_apply_failed", Command::TabClose { id: old })?;
    }
    if p.focus || (replaced.is_some() && shown.tab == replaced) {
        client
            .steer(Steer::FocusTab(tab))
            .map_err(|e| Fail::new("ui_unavailable", e))?;
    }
    let after = client_model(client)?;
    let shown = Shown {
        pane: shown.pane.filter(|p| after.panes.contains_key(p)),
        zoomed: false,
        ..shown
    };
    Ok(ResponseResult::LayoutApply {
        layout: description(&after, &shown, tab)?,
    })
}
