//! PR Preview tab inside the review panel: header, Summary (metadata +
//! Markdown description), and Timeline (CI checks + review feedback triage).

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use termada_proto::{PaneId, PrCheckState, PullRequest, PullRequestReply};
use unicode_width::UnicodeWidthStr;

use super::pr_code;
pub use super::pr_code::CodeHit;
use super::pr_format::{
    LineAction, RenderedLine, StyledLine, detail_heading, detail_lines, details_count, format_loc,
    markdown_lines, single_line,
};
use super::pr_header::{self, HeaderLayout, PrIcons};
use super::{centred, centred_lines, dim, fill, put, truncate};
use crate::layout::{self, WidthClass};
use crate::panel::{FeedbackItem, FeedbackKind, Panel, PrSubTab, PrTab};
use crate::theme::Palette;
use crate::view::ClientView;

/// What a mouse click inside the PR Preview body hits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrHit {
    /// Look into a GitHub Actions check.
    Check(termada_proto::checks::Target),
    /// Open the PR itself on GitHub (from the header crumb).
    OpenBrowser,
    /// Open the selected Timeline item (or PR fallback) on GitHub.
    OpenItem,
    /// Open a specific URL (CI check run, inline link, or check URL line).
    OpenUrl(String),
    /// Toggle a specific `<details>` block (`item: None` = Summary,
    /// `Some(idx)` = Timeline item `idx`).
    ToggleDetails { item: Option<usize>, block: usize },
    /// Switch to the previous PR tracked on this session.
    PrevPr,
    /// Switch to the next PR tracked on this session.
    NextPr,
    /// Run the primary header action (merge, mark ready, resolve conflicts, or
    /// manage auto-merge).
    Merge,
    /// Open the merge-method dropdown anchored at this hitbox.
    MergeMenu(Rect),
    /// Open the overflow PR actions (`⋯`) menu anchored at this hitbox.
    MoreMenu(Rect),
    /// Confirm the open inline PR action / merge drawer.
    ConfirmYes,
    /// Cancel the open inline PR action / merge drawer.
    ConfirmCancel,
    /// Toggle auto-merge inside the open inline merge drawer.
    ConfirmToggleAuto,
    /// Open the merge-method picker anchored inside the inline merge drawer.
    ConfirmMethodMenu(Rect),
    /// Refresh PR metadata from GitHub.
    Refresh,
    /// Switch to a PR Preview sub-tab.
    SubTab(PrSubTab),
    /// Toggle checkbox on visible Timeline row `usize`.
    Checkbox(usize),
    /// Select (or toggle when already selected) visible Timeline row `usize`.
    Row(usize),
    /// Send selected Timeline items to the agent.
    Send,
    /// Queue selected Timeline items into the Diff tab.
    Queue,
    /// Show/hide resolved, outdated, and automated comments.
    ToggleAll,
    /// Click inside the Code diff sub-tab (file list or diff row).
    Code(CodeHit),
    /// Inside the panel, off any interactive target.
    Inside,
}

/// Which scrollable region of the PR Preview a wheel event targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrScrollTarget {
    Summary,
    List,
    Detail,
    Code,
    CodeTree,
}

/// One laid-out visible row in the Timeline triage list.
#[derive(Debug, Clone, Copy)]
struct ListRow {
    visible_index: usize,
    item_index: usize,
    rect: Rect,
    checkbox: Rect,
}

/// One laid-out CI check chip (or `+N more` overflow chip) in the Timeline strip.
#[derive(Debug, Clone)]
struct CheckChip {
    rect: Rect,
    text: String,
    state: Option<PrCheckState>,
    url: Option<String>,
}

/// Interactive rectangles computed once and shared by drawing and hit-testing.
#[derive(Debug, Default)]
struct PrLayout {
    narrow: bool,
    header: HeaderLayout,
    content: Rect,
    // Timeline-only sub-regions:
    checks: Rect,
    check_chips: Vec<CheckChip>,
    sep_checks: Rect,
    list: Rect,
    sep_detail: Rect,
    detail: Rect,
    sep_actions: Rect,
    actions: Rect,
    rows: Vec<ListRow>,
    btn_send: Option<Rect>,
    btn_queue: Option<Rect>,
    btn_toggle_all: Option<Rect>,
    btn_open: Option<Rect>,
}

/// Resolves the loaded [`PullRequestReply`] for the panel's currently inspected PR.
pub fn current_reply<'a>(view: &'a ClientView, panel: &Panel) -> Option<&'a PullRequestReply> {
    let pr_tab = panel.pr.as_ref()?;
    let facts = view.facts.get(&panel.pane)?;
    if pr_tab.url.is_empty() {
        return facts.pull_request.reply.as_ref();
    }
    facts
        .tracked_prs
        .get(&pr_tab.url)
        .and_then(|f| f.reply.as_ref())
        .or_else(|| {
            facts
                .tracked_prs
                .iter()
                .find(|(u, _)| same_pr_url(u, &pr_tab.url))
                .and_then(|(_, f)| f.reply.as_ref())
        })
        .or_else(|| {
            facts.pull_request.reply.as_ref().filter(|reply| {
                reply
                    .pr
                    .as_ref()
                    .is_some_and(|pr| same_pr_url(&pr.url, &pr_tab.url))
            })
        })
}

/// True when a refresh query for the panel's currently inspected PR is in flight.
pub fn is_loading(view: &ClientView, panel: &Panel) -> bool {
    let Some(pr_tab) = panel.pr.as_ref() else {
        return false;
    };
    let Some(facts) = view.facts.get(&panel.pane) else {
        return false;
    };
    if pr_tab.url.is_empty() {
        return facts.pull_request.loading;
    }
    facts
        .tracked_prs
        .get(&pr_tab.url)
        .or_else(|| {
            facts
                .tracked_prs
                .iter()
                .find(|(u, _)| same_pr_url(u, &pr_tab.url))
                .map(|(_, f)| f)
        })
        .map_or(facts.pull_request.loading, |f| f.loading)
}

/// True when two PR URLs normalize to the same canonical URL.
pub fn same_pr_url(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (
        termada_proto::TrackedPr::from_url(a, 0),
        termada_proto::TrackedPr::from_url(b, 0),
    ) {
        (Some(ta), Some(tb)) => ta.url == tb.url,
        _ => false,
    }
}

/// True when `pane` hosts an agent session that can receive PR feedback comments.
pub fn pane_has_agent(view: &ClientView, pane: PaneId) -> bool {
    view.model
        .session_in(pane)
        .is_some_and(|s| s.agent.is_some())
}

/// Returns `(current_index_1based, total_count)` when a session has multiple PRs.
pub(super) fn pr_switcher_position(
    view: &ClientView,
    pane: PaneId,
    pr_tab: &PrTab,
) -> Option<(usize, usize)> {
    let list = crate::control::pr_list(view, pane);
    if list.len() <= 1 {
        return None;
    }
    let idx = list
        .iter()
        .position(|(url, num, _)| {
            (!pr_tab.url.is_empty() && same_pr_url(url, &pr_tab.url))
                || (pr_tab.number > 0 && *num == pr_tab.number)
        })
        .unwrap_or(0);
    Some((idx + 1, list.len()))
}

fn take_top(rest: &mut Rect, h: u16) -> Rect {
    let take = h.min(rest.height);
    let out = Rect {
        height: take,
        ..*rest
    };
    rest.y += take;
    rest.height -= take;
    out
}

fn take_bottom(rest: &mut Rect, h: u16) -> Rect {
    let take = h.min(rest.height);
    rest.height -= take;
    Rect {
        y: rest.bottom(),
        height: take,
        ..*rest
    }
}

fn compute_layout(
    view: &ClientView,
    area: Rect,
    panel: &Panel,
    pr_tab: &PrTab,
    pr: Option<&PullRequest>,
) -> PrLayout {
    let narrow = view.width_class == WidthClass::Phone || area.width < 68;
    let mut rest = area;
    let header = pr_header::layout(view, &mut rest, panel, pr_tab, pr, narrow);
    let content = rest;

    let mut l = PrLayout {
        narrow,
        header,
        content,
        ..PrLayout::default()
    };

    // Timeline layout.
    if pr_tab.sub_tab == PrSubTab::Timeline {
        let mut body = content;
        let icons = PrIcons::for_view(view);
        let check_rows = pr.map_or(0, |p| checks_height(p, body.width, icons));
        if check_rows > 0 && body.height > check_rows + 4 {
            l.checks = take_top(&mut body, check_rows);
            if let Some(pr) = pr {
                l.check_chips = layout_checks(pr, l.checks, icons);
            }
            l.sep_checks = take_top(&mut body, 1);
        }
        if body.height >= 4 {
            l.actions = take_bottom(&mut body, 1);
            l.sep_actions = take_bottom(&mut body, 1);
        }

        let wide_split = !narrow && body.width >= 82 && body.height >= 6;
        if wide_split {
            let list_w = (body.width * 42 / 100).clamp(28, 46);
            l.list = Rect {
                width: list_w,
                ..body
            };
            l.sep_detail = Rect {
                x: body.x + list_w,
                width: 1,
                ..body
            };
            l.detail = Rect {
                x: body.x + list_w + 1,
                width: body.width.saturating_sub(list_w + 1),
                ..body
            };
        } else if body.height >= 4 {
            let visible_count = pr_tab.visible_indices().len();
            let desired = u16::try_from(visible_count.max(1)).unwrap_or(u16::MAX);
            let max_list = (body.height * 2 / 5)
                .max(2)
                .min(body.height.saturating_sub(2));
            let list_h = desired.min(max_list);
            l.list = take_top(&mut body, list_h);
            l.sep_detail = take_top(&mut body, 1);
            l.detail = body;
        } else {
            l.list = body;
        }

        // Visible list rows.
        let visible = pr_tab.visible_indices();
        let cap = usize::from(l.list.height);
        let skip = if cap == 0 || visible.len() <= cap {
            0
        } else {
            let max_skip = visible.len().saturating_sub(cap);
            pr_tab.cursor.saturating_sub(cap / 2).min(max_skip)
        };
        for (slot, &item_index) in visible.iter().enumerate().skip(skip).take(cap) {
            let y = l.list.y + u16::try_from(slot - skip).unwrap_or(0);
            let row_rect = Rect {
                x: l.list.x,
                y,
                width: l.list.width,
                height: 1,
            };
            let checkbox = Rect {
                x: row_rect.x + 1,
                y,
                width: 3.min(row_rect.width.saturating_sub(1)),
                height: 1,
            };
            l.rows.push(ListRow {
                visible_index: slot,
                item_index,
                rect: row_rect,
                checkbox,
            });
        }

        // Action buttons row.
        if l.actions.height > 0 {
            let has_agent = pane_has_agent(view, panel.pane);
            let checked = pr_tab.checked_visible_count();
            let mut x = l.actions.x + 1;
            let place = |x: &mut u16, label: &str, right: u16| -> Option<Rect> {
                let w = layout::cells(label.width());
                if *x + w > right {
                    return None;
                }
                let rect = Rect {
                    x: *x,
                    y: l.actions.y,
                    width: w,
                    height: 1,
                };
                *x = (*x).saturating_add(w + 1);
                Some(rect)
            };
            if has_agent {
                let send = if narrow {
                    format!(" Send ({checked}) ")
                } else {
                    format!(" Send to agent ({checked}) ")
                };
                l.btn_send = place(&mut x, &send, l.actions.right());
                l.btn_queue = place(&mut x, " Queue ", l.actions.right());
            }
            if pr_tab.settled_count() > 0 {
                let toggle = toggle_all_label(pr_tab, narrow);
                l.btn_toggle_all = place(&mut x, &toggle, l.actions.right());
            }
            l.btn_open = place(&mut x, " GitHub ↗ ", l.actions.right());
        }
    }

    l
}

/// True when the inline confirmation drawer is actually visible in `area`
/// (guarding destructive keys against hidden drawers in tiny panes).
pub fn confirm_visible(view: &ClientView, area: Rect, panel: &Panel, pr_tab: &PrTab) -> bool {
    let pr = current_reply(view, panel).and_then(|r| r.pr.as_ref());
    compute_layout(view, area, panel, pr_tab, pr)
        .header
        .confirm_box
        .is_some()
}

/// Returns the height in rows of the Code diff body inside `area`.
pub fn code_page_height(view: &ClientView, area: Rect, panel: &Panel, pr_tab: &PrTab) -> usize {
    let pr = current_reply(view, panel).and_then(|r| r.pr.as_ref());
    let l = compute_layout(view, area, panel, pr_tab, pr);
    pr_code::body_height(l.content, &pr_tab.code)
}

/// Computes the wrap-aware scroll offset that keeps `target` visible in the PR
/// Code body inside `area`.
pub fn code_scroll_to_fit(
    view: &ClientView,
    area: Rect,
    panel: &Panel,
    pr_tab: &PrTab,
    target: usize,
) -> usize {
    let pr = current_reply(view, panel).and_then(|r| r.pr.as_ref());
    let l = compute_layout(view, area, panel, pr_tab, pr);
    pr_code::scroll_to_fit(l.content, &pr_tab.code, view.review_wrap, target)
}

/// The Code body's scroll offset and cursor after the wheel moves it by `by`
/// rows inside `area`.
pub fn code_wheel(
    view: &ClientView,
    area: Rect,
    panel: &Panel,
    pr_tab: &PrTab,
    by: isize,
) -> (usize, usize) {
    let pr = current_reply(view, panel).and_then(|r| r.pr.as_ref());
    let l = compute_layout(view, area, panel, pr_tab, pr);
    pr_code::wheel(l.content, &pr_tab.code, view.review_wrap, by)
}

/// Returns the maximum vertical scroll offset of the PR Code file tree inside `area`.
pub fn code_tree_max_scroll(view: &ClientView, area: Rect, panel: &Panel, pr_tab: &PrTab) -> usize {
    let pr = current_reply(view, panel).and_then(|r| r.pr.as_ref());
    let l = compute_layout(view, area, panel, pr_tab, pr);
    pr_code::tree_max_scroll(l.content, &pr_tab.code)
}

fn toggle_all_label(pr_tab: &PrTab, narrow: bool) -> String {
    let settled = pr_tab.settled_count();
    if pr_tab.show_all {
        if narrow {
            " Open only ".to_owned()
        } else {
            " Hide resolved ".to_owned()
        }
    } else if narrow {
        format!(" All (+{settled}) ")
    } else {
        format!(" Show resolved (+{settled}) ")
    }
}

fn check_icon(state: PrCheckState, icons: PrIcons) -> &'static str {
    match state {
        PrCheckState::Passed => icons.passed,
        PrCheckState::Failed => icons.failed,
        PrCheckState::Pending => icons.pending,
        PrCheckState::Skipped => "○",
    }
}

fn checks_height(pr: &PullRequest, width: u16, icons: PrIcons) -> u16 {
    if pr.checks.is_empty() || width < 16 {
        return 0;
    }
    let probe = Rect {
        x: 0,
        y: 0,
        width,
        height: 3,
    };
    let chips = layout_checks(pr, probe, icons);
    chips.iter().map(|c| c.rect.y + 1).max().unwrap_or(0).min(3)
}

/// Computes wrapped CI check chips inside `area` (up to `area.height` rows,
/// appending `+N more` on the final row when truncated). Shared by height
/// calculation, drawing, and click hit-testing.
fn layout_checks(pr: &PullRequest, area: Rect, icons: PrIcons) -> Vec<CheckChip> {
    if pr.checks.is_empty() || area.width < 16 || area.height == 0 {
        return Vec::new();
    }
    let max_w = usize::from(area.width.saturating_sub(2));
    let mut chips = Vec::new();
    let mut row = 0u16;
    let mut x = 1u16;
    let total = pr.checks.len();
    for (idx, check) in pr.checks.iter().enumerate() {
        let icon = check_icon(check.state, icons);
        let piece = format!("{icon} {}", check.name);
        let pw = layout::cells(piece.width());
        let sep = if x > 1 { 2 } else { 0 };
        let on_last_row = row + 1 >= area.height;
        let remaining_after = total.saturating_sub(idx + 1);
        let more_reserve = if on_last_row && remaining_after > 0 {
            layout::cells(format!("  +{remaining_after} more").width())
        } else {
            0
        };
        if usize::from(x + sep + pw + more_reserve) > max_w + 1 && x > 1 {
            if on_last_row {
                let remaining = total.saturating_sub(idx);
                let more = format!("+{remaining} more");
                let room = usize::from(area.width.saturating_sub(x + sep + 1));
                let text = truncate(&more, room);
                let w = layout::cells(text.width());
                if w > 0 {
                    chips.push(CheckChip {
                        rect: Rect {
                            x: area.x + x + sep,
                            y: area.y + row,
                            width: w,
                            height: 1,
                        },
                        text,
                        state: None,
                        url: None,
                    });
                }
                break;
            }
            row += 1;
            x = 1;
        } else {
            x += sep;
        }
        let room = usize::from(area.width.saturating_sub(x + 1 + more_reserve));
        let text = truncate(&piece, room);
        let w = layout::cells(text.width());
        if w > 0 {
            chips.push(CheckChip {
                rect: Rect {
                    x: area.x + x,
                    y: area.y + row,
                    width: w,
                    height: 1,
                },
                text,
                state: Some(check.state),
                url: check.url.clone(),
            });
            x += w;
        }
    }
    chips
}

/// Returns `(scope, count)` of `<details>` blocks in the active PR view
/// (`None` for Summary, `Some(item_idx)` for Timeline's highlighted item).
pub fn current_details_count(
    view: &ClientView,
    panel: &Panel,
    pr_tab: &PrTab,
) -> (Option<usize>, usize) {
    match pr_tab.sub_tab {
        PrSubTab::Summary => {
            let count = current_reply(view, panel)
                .and_then(|r| r.pr.as_ref())
                .map_or(0, |pr| details_count(&pr.body));
            (None, count)
        }
        PrSubTab::Timeline => {
            let Some(item_idx) = pr_tab.current_item_index() else {
                return (None, 0);
            };
            let count = pr_tab
                .items
                .get(item_idx)
                .map_or(0, |item| details_count(&item.body));
            (Some(item_idx), count)
        }
        PrSubTab::Code => (None, 0),
    }
}

/// Summary scroll bounds `(max_scroll, page_height)` for `area`.
pub fn summary_scroll_bounds(
    view: &ClientView,
    area: Rect,
    panel: &Panel,
    pr_tab: &PrTab,
) -> (usize, usize) {
    let pr = current_reply(view, panel).and_then(|r| r.pr.as_ref());
    let l = compute_layout(view, area, panel, pr_tab, pr);
    let Some(pr) = pr else {
        return (0, usize::from(l.content.height.max(1)));
    };
    let width = usize::from(l.content.width.saturating_sub(2)).max(8);
    let lines = summary_lines(pr, width, pr_tab, &view.palette);
    let page = usize::from(l.content.height.max(1));
    (lines.len().saturating_sub(page), page)
}

/// Timeline detail scroll bounds `(max_scroll, page_height)` for `area`.
pub fn detail_scroll_bounds(
    view: &ClientView,
    area: Rect,
    panel: &Panel,
    pr_tab: &PrTab,
) -> (usize, usize) {
    let pr = current_reply(view, panel).and_then(|r| r.pr.as_ref());
    let l = compute_layout(view, area, panel, pr_tab, pr);
    let page = usize::from(l.detail.height.saturating_sub(1).max(1));
    let Some(item_idx) = pr_tab.current_item_index() else {
        return (0, page);
    };
    let Some(item) = pr_tab.items.get(item_idx) else {
        return (0, page);
    };
    let width = usize::from(l.detail.width.saturating_sub(2)).max(8);
    let lines = detail_lines(
        item,
        view.now_ms,
        width,
        &|b| pr_tab.is_detail_expanded(Some(item_idx), b),
        &view.palette,
    );
    (lines.len().saturating_sub(page), page)
}

/// Hit-tests a click at `at` inside the PR Preview body `area`.
pub fn hit(view: &ClientView, area: Rect, panel: &Panel, pr_tab: &PrTab, at: Position) -> PrHit {
    let pr = current_reply(view, panel).and_then(|r| r.pr.as_ref());
    let l = compute_layout(view, area, panel, pr_tab, pr);
    if let Some(hit) = pr_header::hit(&l.header, at) {
        return hit;
    }
    if pr_tab.sub_tab == PrSubTab::Summary
        && l.content.contains(at)
        && let Some(pr) = pr
    {
        let width = usize::from(l.content.width.saturating_sub(2)).max(8);
        let lines = summary_lines(pr, width, pr_tab, &view.palette);
        let page = usize::from(l.content.height);
        let skip = pr_tab.summary_scroll.min(lines.len().saturating_sub(page));
        let idx = skip + usize::from(at.y - l.content.y);
        if let Some(action) = lines.get(idx).and_then(|line| line.action.as_ref()) {
            return match action {
                LineAction::Details(block) => PrHit::ToggleDetails {
                    item: None,
                    block: *block,
                },
                LineAction::OpenUrl(url) => PrHit::OpenUrl(url.clone()),
            };
        }
    }
    if pr_tab.sub_tab == PrSubTab::Timeline {
        for chip in &l.check_chips {
            if chip.rect.contains(at)
                && let Some(url) = &chip.url
            {
                return pr
                    .and_then(|pr| termada_proto::checks::Target::from_link(&pr.url, url))
                    .map_or_else(|| PrHit::OpenUrl(url.clone()), PrHit::Check);
            }
        }
        if l.btn_send.is_some_and(|r| r.contains(at)) {
            return PrHit::Send;
        }
        if l.btn_queue.is_some_and(|r| r.contains(at)) {
            return PrHit::Queue;
        }
        if l.btn_toggle_all.is_some_and(|r| r.contains(at)) {
            return PrHit::ToggleAll;
        }
        if l.btn_open.is_some_and(|r| r.contains(at)) {
            return PrHit::OpenItem;
        }
        for row in &l.rows {
            if row.checkbox.contains(at) {
                return PrHit::Checkbox(row.visible_index);
            }
            if row.rect.contains(at) {
                return PrHit::Row(row.visible_index);
            }
        }
        if l.detail.contains(at)
            && let Some(item_idx) = pr_tab.current_item_index()
            && let Some(item) = pr_tab.items.get(item_idx)
        {
            if at.y == l.detail.y {
                if item.url.is_some() {
                    return PrHit::OpenItem;
                }
            } else {
                let body_h = l.detail.height.saturating_sub(1);
                let width = usize::from(l.detail.width.saturating_sub(2)).max(8);
                let lines = detail_lines(
                    item,
                    view.now_ms,
                    width,
                    &|b| pr_tab.is_detail_expanded(Some(item_idx), b),
                    &view.palette,
                );
                let page = usize::from(body_h);
                let skip = pr_tab.detail_scroll.min(lines.len().saturating_sub(page));
                let idx = skip + usize::from(at.y - (l.detail.y + 1));
                if let Some(action) = lines.get(idx).and_then(|line| line.action.as_ref()) {
                    return match action {
                        LineAction::Details(block) => PrHit::ToggleDetails {
                            item: Some(item_idx),
                            block: *block,
                        },
                        LineAction::OpenUrl(url) => PrHit::OpenUrl(url.clone()),
                    };
                }
            }
        }
    }
    if pr_tab.sub_tab == PrSubTab::Code && l.content.contains(at) {
        return PrHit::Code(pr_code::hit(l.content, &pr_tab.code, view.review_wrap, at));
    }
    PrHit::Inside
}

/// Which region of the PR Preview a scroll wheel event at `at` targets.
pub fn scroll_target(
    view: &ClientView,
    area: Rect,
    panel: &Panel,
    pr_tab: &PrTab,
    at: Position,
) -> PrScrollTarget {
    if pr_tab.sub_tab == PrSubTab::Summary {
        return PrScrollTarget::Summary;
    }
    if pr_tab.sub_tab == PrSubTab::Code {
        let pr = current_reply(view, panel).and_then(|r| r.pr.as_ref());
        let l = compute_layout(view, area, panel, pr_tab, pr);
        return if pr_code::is_tree_at(l.content, &pr_tab.code, at) {
            PrScrollTarget::CodeTree
        } else {
            PrScrollTarget::Code
        };
    }
    let pr = current_reply(view, panel).and_then(|r| r.pr.as_ref());
    let l = compute_layout(view, area, panel, pr_tab, pr);
    if l.detail.contains(at) {
        PrScrollTarget::Detail
    } else {
        PrScrollTarget::List
    }
}

/// Draws the PR Preview tab inside `area`.
pub fn draw(buf: &mut Buffer, area: Rect, view: &ClientView, panel: &Panel, cursor_style: Style) {
    let Some(pr_tab) = panel.pr.as_ref() else {
        return centred(buf, area, "No pull request selected.", dim());
    };
    if let Some(checks) = &pr_tab.checks {
        return super::checks::draw(buf, area, view, checks);
    }
    let reply = current_reply(view, panel);
    let pr = reply.and_then(|r| r.pr.as_ref());
    let p = &view.palette;
    let l = compute_layout(view, area, panel, pr_tab, pr);

    pr_header::draw(buf, &l.header, view, panel, pr_tab, pr);

    let Some(pr) = pr else {
        if let Some(problem) = reply.and_then(|r| r.problem.as_deref()) {
            return centred_lines(
                buf,
                l.content,
                &[
                    (problem, Style::new().fg(p.yellow)),
                    ("", dim()),
                    ("Press r to try again.", dim()),
                ],
            );
        }
        return centred(buf, l.content, "Loading pull request…", dim());
    };

    match pr_tab.sub_tab {
        PrSubTab::Summary => draw_summary(buf, l.content, pr, pr_tab, p),
        PrSubTab::Timeline => draw_timeline(buf, &l, view, panel, pr_tab, cursor_style),
        PrSubTab::Code => pr_code::draw(buf, l.content, view, &pr_tab.code, cursor_style),
    }
}

fn summary_lines(pr: &PullRequest, width: usize, pr_tab: &PrTab, p: &Palette) -> Vec<RenderedLine> {
    let mut out: Vec<RenderedLine> = Vec::new();
    let dim_s = Style::new().fg(p.overlay0);
    let label_s = Style::new().fg(p.subtext0).add_modifier(Modifier::BOLD);

    if !pr.reviewers.is_empty() {
        let mut line = vec![("Reviewers  ".to_owned(), label_s)];
        let names = pr
            .reviewers
            .iter()
            .map(|r| format!("@{r}"))
            .collect::<Vec<_>>()
            .join(", ");
        line.push((names, Style::new().fg(p.text)));
        if let Some(decision) = pr.review.as_deref() {
            match decision {
                "APPROVED" => line.push(("  ✓ approved".to_owned(), Style::new().fg(p.green))),
                "CHANGES_REQUESTED" => {
                    line.push((
                        "  ● changes requested".to_owned(),
                        Style::new().fg(p.yellow),
                    ));
                }
                _ => {}
            }
        }
        out.push(RenderedLine::plain(line));
    }
    if !pr.labels.is_empty() {
        let mut line = vec![("Labels     ".to_owned(), label_s)];
        for (i, lbl) in pr.labels.iter().enumerate() {
            if i > 0 {
                line.push((" ".to_owned(), dim_s));
            }
            line.push((format!(" {lbl} "), Style::new().fg(p.blue).bg(p.surface0)));
        }
        out.push(RenderedLine::plain(line));
    }
    if !out.is_empty() {
        out.push(RenderedLine::blank());
    }
    if pr.body.trim().is_empty() {
        out.push(RenderedLine::plain(vec![(
            "No description provided.".to_owned(),
            dim_s,
        )]));
    } else {
        out.extend(markdown_lines(
            &pr.body,
            width,
            &|b| pr_tab.is_detail_expanded(None, b),
            p,
        ));
    }
    out
}

fn draw_summary(buf: &mut Buffer, area: Rect, pr: &PullRequest, pr_tab: &PrTab, p: &Palette) {
    if area.height == 0 || area.width < 4 {
        return;
    }
    let width = usize::from(area.width.saturating_sub(2)).max(8);
    let lines = summary_lines(pr, width, pr_tab, p);
    let page = usize::from(area.height);
    let max_scroll = lines.len().saturating_sub(page);
    let skip = pr_tab.summary_scroll.min(max_scroll);
    for (row_offset, line) in lines.iter().skip(skip).take(page).enumerate() {
        let rect = Rect {
            x: area.x + 1,
            y: area.y + u16::try_from(row_offset).unwrap_or(0),
            width: area.width.saturating_sub(2),
            height: 1,
        };
        draw_styled_line(buf, rect, &line.spans);
    }
}

fn draw_timeline(
    buf: &mut Buffer,
    l: &PrLayout,
    view: &ClientView,
    panel: &Panel,
    pr_tab: &PrTab,
    cursor_style: Style,
) {
    let p = &view.palette;
    // Checks strip at top of Timeline.
    if l.checks.height > 0 {
        draw_checks(buf, &l.check_chips, p);
        fill(buf, l.sep_checks, "─", dim());
    }

    let visible = pr_tab.visible_indices();
    if visible.is_empty() {
        let msg = if pr_tab.items.is_empty() {
            "No failing checks or review comments."
        } else {
            "No open comments (press a to show resolved and automated)."
        };
        centred(buf, l.list.union(l.detail), msg, dim());
    } else {
        // List of triage items.
        for row in &l.rows {
            let item = &pr_tab.items[row.item_index];
            let selected = row.visible_index == pr_tab.cursor;
            if selected {
                fill(buf, row.rect, " ", cursor_style);
            }
            let bg_mod = if selected {
                cursor_style
            } else {
                Style::default()
            };
            let check_str = if item.checked { "[x]" } else { "[ ]" };
            let check_style = if item.checked {
                bg_mod.fg(p.green).add_modifier(Modifier::BOLD)
            } else {
                bg_mod.fg(p.overlay0)
            };
            let mut x = put(buf, row.rect, 1, check_str, check_style);
            x += 1;
            let (tag, tag_colour) = item_tag(item, l.narrow, p);
            let max_tag = usize::from(row.rect.width).saturating_sub(usize::from(x) + 4);
            x = put(
                buf,
                row.rect,
                x,
                &truncate(&tag, max_tag),
                bg_mod.fg(tag_colour).add_modifier(Modifier::BOLD),
            );
            let rem = usize::from(row.rect.width.saturating_sub(x + 2));
            if rem > 4 {
                let preview = single_line(&item.body);
                put(
                    buf,
                    row.rect,
                    x + 1,
                    &truncate(&preview, rem),
                    bg_mod.fg(if item.is_settled() {
                        p.overlay0
                    } else {
                        p.subtext0
                    }),
                );
            }
        }

        // Divider between list and detail.
        if l.sep_detail.width == 1 && l.sep_detail.height > 1 {
            fill(buf, l.sep_detail, "│", dim());
        } else if l.sep_detail.height == 1 {
            fill(buf, l.sep_detail, "─", dim());
        }

        // Detail pane for selected item.
        if l.detail.height > 0
            && l.detail.width > 4
            && let Some(item_idx) = pr_tab.current_item_index()
            && let Some(item) = pr_tab.items.get(item_idx)
        {
            let head_rect = Rect {
                x: l.detail.x + 1,
                y: l.detail.y,
                width: l.detail.width.saturating_sub(2),
                height: 1,
            };
            let has_link = item.url.is_some();
            let heading = detail_heading(item, l.narrow);
            let link_reserve = if has_link && head_rect.width > 6 {
                2
            } else {
                0
            };
            put(
                buf,
                head_rect,
                0,
                &truncate(
                    &heading,
                    usize::from(head_rect.width.saturating_sub(link_reserve)),
                ),
                Style::new().fg(p.text).add_modifier(Modifier::BOLD),
            );
            if link_reserve > 0 {
                put(
                    buf,
                    head_rect,
                    head_rect.width.saturating_sub(1),
                    "↗",
                    Style::new().fg(p.blue),
                );
            }
            let body_area = Rect {
                x: l.detail.x + 1,
                y: l.detail.y + 1,
                width: l.detail.width.saturating_sub(2),
                height: l.detail.height.saturating_sub(1),
            };
            if body_area.height > 0 {
                let lines = detail_lines(
                    item,
                    view.now_ms,
                    usize::from(body_area.width).max(8),
                    &|b| pr_tab.is_detail_expanded(Some(item_idx), b),
                    p,
                );
                let page = usize::from(body_area.height);
                let skip = pr_tab.detail_scroll.min(lines.len().saturating_sub(page));
                for (offset, line) in lines.iter().skip(skip).take(page).enumerate() {
                    let line_rect = Rect {
                        y: body_area.y + u16::try_from(offset).unwrap_or(0),
                        height: 1,
                        ..body_area
                    };
                    draw_styled_line(buf, line_rect, &line.spans);
                }
            }
        }
    }

    // Bottom actions bar.
    if l.actions.height > 0 {
        fill(buf, l.sep_actions, "─", dim());
        let checked = pr_tab.checked_visible_count();
        let has_agent = pane_has_agent(view, panel.pane);
        if has_agent && let Some(rect) = l.btn_send {
            let label = if l.narrow {
                format!(" Send ({checked}) ")
            } else {
                format!(" Send to agent ({checked}) ")
            };
            let style = if checked > 0 {
                Style::new()
                    .fg(p.accent)
                    .bg(p.surface0)
                    .add_modifier(Modifier::BOLD)
            } else {
                dim()
            };
            fill(buf, rect, " ", style);
            put(buf, rect, 0, &label, style);
        }
        if has_agent && let Some(rect) = l.btn_queue {
            let style = if checked > 0 {
                Style::new().fg(p.text).bg(p.surface0)
            } else {
                dim()
            };
            fill(buf, rect, " ", style);
            put(buf, rect, 0, " Queue ", style);
        }
        if let Some(rect) = l.btn_toggle_all {
            let label = toggle_all_label(pr_tab, l.narrow);
            let style = Style::new().fg(p.subtext0).bg(p.surface0);
            fill(buf, rect, " ", style);
            put(buf, rect, 0, &label, style);
        }
        if let Some(rect) = l.btn_open {
            let style = Style::new().fg(p.blue);
            put(buf, rect, 0, " GitHub ↗ ", style);
        }
        if !has_agent {
            let note = "no agent in this pane";
            let nw = layout::cells(note.width());
            let start = l.actions.width.saturating_sub(nw + 1);
            let taken = l
                .btn_open
                .or(l.btn_toggle_all)
                .map_or(1, |r| r.right().saturating_sub(l.actions.x) + 2);
            if start >= taken {
                put(buf, l.actions, start, note, dim());
            }
        }
    }
}

fn draw_checks(buf: &mut Buffer, chips: &[CheckChip], p: &Palette) {
    for chip in chips {
        let style = match chip.state {
            Some(PrCheckState::Passed) => Style::new().fg(p.green),
            Some(PrCheckState::Failed) => Style::new().fg(p.red),
            Some(PrCheckState::Pending) => Style::new().fg(p.yellow),
            Some(PrCheckState::Skipped) => Style::new().fg(p.overlay0),
            None => dim(),
        };
        put(buf, chip.rect, 0, &chip.text, style);
    }
}

fn item_tag(item: &FeedbackItem, narrow: bool, p: &Palette) -> (String, ratatui::style::Color) {
    match &item.kind {
        FeedbackKind::Check { name } => (format!("✗ {name}"), p.red),
        FeedbackKind::Inline {
            path,
            line,
            resolved,
            outdated,
            ..
        } => {
            let loc = format_loc(path, *line, narrow);
            let suffix = match (*resolved, *outdated) {
                (true, _) => " [resolved]",
                (false, true) => " [outdated]",
                (false, false) => "",
            };
            let colour = if *resolved || *outdated {
                p.overlay0
            } else {
                p.blue
            };
            (format!("{loc}{suffix}"), colour)
        }
        FeedbackKind::Conversation { author, automated } => {
            let colour = if *automated { p.overlay0 } else { p.subtext0 };
            let suffix = if *automated { " [bot]" } else { "" };
            (format!("@{author}{suffix}"), colour)
        }
    }
}

fn draw_styled_line(buf: &mut Buffer, rect: Rect, spans: &StyledLine) {
    let mut x = 0u16;
    for (text, style) in spans {
        if x >= rect.width {
            break;
        }
        let left = usize::from(rect.width - x);
        x = put(buf, rect, x, &truncate(text, left), *style);
    }
}
