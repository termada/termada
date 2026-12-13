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
    StyledLine, detail_heading, detail_lines, format_loc, markdown_lines, single_line,
};
use super::{centred, centred_lines, dim, fill, put, truncate};
use crate::layout::{self, WidthClass};
use crate::navigator::age;
use crate::panel::{
    FeedbackItem, FeedbackKind, Panel, PrPrimaryControl, PrSubTab, PrTab, primary_control,
};
use crate::theme::Palette;
use crate::view::ClientView;

/// What a mouse click inside the PR Preview body hits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrHit {
    /// Open the PR on GitHub.
    OpenBrowser,
    /// Switch to the previous PR tracked on this session.
    PrevPr,
    /// Switch to the next PR tracked on this session.
    NextPr,
    /// Open the merge confirmation prompt.
    Merge,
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
}

/// One laid-out visible row in the Timeline triage list.
#[derive(Debug, Clone, Copy)]
struct ListRow {
    visible_index: usize,
    item_index: usize,
    rect: Rect,
    checkbox: Rect,
}

/// Interactive rectangles computed once and shared by drawing and hit-testing.
#[derive(Debug, Default)]
struct PrLayout {
    narrow: bool,
    open_browser: Option<Rect>,
    prev_pr: Option<Rect>,
    next_pr: Option<Rect>,
    merge: Option<Rect>,
    refresh: Option<Rect>,
    sub_tabs: Vec<(PrSubTab, Rect)>,
    header_rows: [Rect; 4],
    sep_header: Rect,
    content: Rect,
    // Timeline-only sub-regions:
    checks: Rect,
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
    if let Some(reply) = facts.pull_request.reply.as_ref()
        && let Some(pr) = &reply.pr
        && same_pr_url(&pr.url, &pr_tab.url)
    {
        return Some(reply);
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
fn pr_switcher_position(view: &ClientView, pane: PaneId, pr_tab: &PrTab) -> Option<(usize, usize)> {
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
    let r0 = take_top(&mut rest, 1);
    let r1 = take_top(&mut rest, 1);
    let r2 = take_top(&mut rest, 1);
    let r3 = take_top(&mut rest, 1);
    let sep_header = take_top(&mut rest, 1);
    let content = rest;

    let mut l = PrLayout {
        narrow,
        header_rows: [r0, r1, r2, r3],
        sep_header,
        content,
        ..PrLayout::default()
    };

    // Row 0 hitboxes: ` owner/repo #N ↗ ` + optional `◀ 1/3 ▶` + primary action/badge + `[ ↻ ]`
    let repo_label = if !pr_tab.repo.is_empty() {
        format!(" {} #{} ↗", pr_tab.repo, pr_tab.number)
    } else if pr_tab.number > 0 {
        format!(" PR #{} ↗", pr_tab.number)
    } else {
        " Pull request ↗".to_owned()
    };
    let refresh_w = 5u16; // " [↻] "
    let action_btn = pr
        .filter(|_| !pr_tab.merging)
        .and_then(|p| primary_action_label(primary_control(p)));
    let merge_w = action_btn.map_or(0, |lbl| layout::cells(lbl.width()));
    let mut right_x = r0.right();
    if r0.width >= refresh_w + 6 {
        right_x = right_x.saturating_sub(refresh_w);
        l.refresh = Some(Rect {
            x: right_x,
            y: r0.y,
            width: refresh_w,
            height: 1,
        });
    }
    if merge_w > 0 && right_x.saturating_sub(r0.x) > merge_w + 10 {
        right_x = right_x.saturating_sub(merge_w + 1);
        l.merge = Some(Rect {
            x: right_x,
            y: r0.y,
            width: merge_w,
            height: 1,
        });
    }
    let switcher = pr_switcher_position(view, panel.pane, pr_tab);
    let sw_text = switcher.map(|(i, n)| format!("{i}/{n}"));
    let sw_w = sw_text.as_ref().map_or(0, |t| layout::cells(t.width()) + 4); // "◀ 1/3 ▶"
    let avail_left = right_x.saturating_sub(r0.x);
    let repo_w = layout::cells(repo_label.width()).min(avail_left.saturating_sub(if sw_w > 0 {
        sw_w + 2
    } else {
        1
    }));
    if repo_w > 0 {
        l.open_browser = Some(Rect {
            x: r0.x,
            y: r0.y,
            width: repo_w,
            height: 1,
        });
    }
    if sw_w > 0 && r0.x + repo_w + 1 + sw_w <= right_x {
        let sx = r0.x + repo_w + 1;
        l.prev_pr = Some(Rect {
            x: sx,
            y: r0.y,
            width: 2,
            height: 1,
        });
        l.next_pr = Some(Rect {
            x: sx + sw_w.saturating_sub(2),
            y: r0.y,
            width: 2,
            height: 1,
        });
    }

    // Row 3 sub-tab hitboxes.
    let mut sx = r3.x + 1;
    let timeline_count = pr_tab.items.iter().filter(|i| !i.is_settled()).count();
    let code_count = pr_tab
        .code
        .reply
        .as_ref()
        .map(|r| r.view.files.len())
        .or_else(|| pr.map(|p| usize::try_from(p.changed_files).unwrap_or(0)))
        .unwrap_or(0);
    for tab in PrSubTab::ALL {
        let text = sub_tab_label(tab, timeline_count, code_count);
        let w = layout::cells(text.width());
        if sx + w <= r3.right() {
            l.sub_tabs.push((
                tab,
                Rect {
                    x: sx,
                    y: r3.y,
                    width: w,
                    height: 1,
                },
            ));
        }
        sx = sx.saturating_add(w + 2);
    }

    // Timeline layout.
    if pr_tab.sub_tab == PrSubTab::Timeline {
        let mut body = content;
        let check_rows = pr.map_or(0, |p| checks_height(p, body.width));
        if check_rows > 0 && body.height > check_rows + 4 {
            l.checks = take_top(&mut body, check_rows);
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

fn sub_tab_label(tab: PrSubTab, timeline_count: usize, code_count: usize) -> String {
    match tab {
        PrSubTab::Summary => " Summary ".to_owned(),
        PrSubTab::Timeline if timeline_count > 0 => format!(" Timeline ({timeline_count}) "),
        PrSubTab::Timeline => " Timeline ".to_owned(),
        PrSubTab::Code if code_count > 0 => format!(" Code ({code_count}) "),
        PrSubTab::Code => " Code ".to_owned(),
    }
}

/// Returns the height in rows of the Code content area inside `area`.
pub fn code_page_height(view: &ClientView, area: Rect, panel: &Panel, pr_tab: &PrTab) -> usize {
    let pr = current_reply(view, panel).and_then(|r| r.pr.as_ref());
    let l = compute_layout(view, area, panel, pr_tab, pr);
    usize::from(l.content.height.max(1))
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

fn checks_height(pr: &PullRequest, width: u16) -> u16 {
    if pr.checks.is_empty() || width < 16 {
        return 0;
    }
    let lines = wrap_checks_lines(pr, usize::from(width.saturating_sub(2)));
    u16::try_from(lines.len().min(3)).unwrap_or(3)
}

fn wrap_checks_lines(pr: &PullRequest, width: usize) -> Vec<StyledLine> {
    let mut lines: Vec<StyledLine> = Vec::new();
    let mut cur: StyledLine = Vec::new();
    let mut used = 0usize;
    for (idx, check) in pr.checks.iter().enumerate() {
        let icon = match check.state {
            PrCheckState::Passed => "✓",
            PrCheckState::Failed => "✗",
            PrCheckState::Pending => "●",
            PrCheckState::Skipped => "○",
        };
        let sep = if used == 0 { "" } else { "  " };
        let piece = format!("{sep}{icon} {}", check.name);
        let pw = piece.width();
        if used > 0 && used + pw > width {
            lines.push(std::mem::take(&mut cur));
            let piece = format!("{icon} {}", check.name);
            let pw = piece.width();
            cur.push((piece, Style::default()));
            used = pw;
        } else {
            cur.push((piece, Style::default()));
            used += pw;
        }
        let _ = idx;
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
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
    let lines = summary_lines(pr, width, pr_tab.expand_details, &view.palette);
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
    let Some(item) = pr_tab.current() else {
        return (0, page);
    };
    let width = usize::from(l.detail.width.saturating_sub(2)).max(8);
    let lines = detail_lines(
        item,
        view.now_ms,
        width,
        pr_tab.expand_details,
        &view.palette,
    );
    (lines.len().saturating_sub(page), page)
}

/// Hit-tests a click at `at` inside the PR Preview body `area`.
pub fn hit(view: &ClientView, area: Rect, panel: &Panel, pr_tab: &PrTab, at: Position) -> PrHit {
    let pr = current_reply(view, panel).and_then(|r| r.pr.as_ref());
    let l = compute_layout(view, area, panel, pr_tab, pr);
    if l.open_browser.is_some_and(|r| r.contains(at)) {
        return PrHit::OpenBrowser;
    }
    if l.prev_pr.is_some_and(|r| r.contains(at)) {
        return PrHit::PrevPr;
    }
    if l.next_pr.is_some_and(|r| r.contains(at)) {
        return PrHit::NextPr;
    }
    if l.merge.is_some_and(|r| r.contains(at)) {
        return PrHit::Merge;
    }
    if l.refresh.is_some_and(|r| r.contains(at)) {
        return PrHit::Refresh;
    }
    for (tab, rect) in &l.sub_tabs {
        if rect.contains(at) {
            return PrHit::SubTab(*tab);
        }
    }
    if pr_tab.sub_tab == PrSubTab::Timeline {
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
            return PrHit::OpenBrowser;
        }
        for row in &l.rows {
            if row.checkbox.contains(at) {
                return PrHit::Checkbox(row.visible_index);
            }
            if row.rect.contains(at) {
                return PrHit::Row(row.visible_index);
            }
        }
    }
    if pr_tab.sub_tab == PrSubTab::Code && l.content.contains(at) {
        return PrHit::Code(pr_code::hit(l.content, &pr_tab.code, at));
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
        return PrScrollTarget::Code;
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
    let reply = current_reply(view, panel);
    let pr = reply.and_then(|r| r.pr.as_ref());
    let p = &view.palette;
    let l = compute_layout(view, area, panel, pr_tab, pr);

    draw_header(buf, &l, view, panel, pr_tab, pr);
    fill(buf, l.sep_header, "─", dim());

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
        PrSubTab::Timeline => draw_timeline(buf, &l, view, panel, pr, pr_tab, cursor_style),
        PrSubTab::Code => pr_code::draw(buf, l.content, view, &pr_tab.code, cursor_style),
    }
}

fn draw_header(
    buf: &mut Buffer,
    l: &PrLayout,
    view: &ClientView,
    panel: &Panel,
    pr_tab: &PrTab,
    pr: Option<&PullRequest>,
) {
    let p = &view.palette;
    let [r0, r1, r2, _r3] = l.header_rows;

    // Row 0: `owner/repo #N ↗` + optional switcher + state/Merge + refresh
    if let Some(rect) = l.open_browser {
        let label = if !pr_tab.repo.is_empty() {
            format!(" {} #{} ↗", pr_tab.repo, pr_tab.number)
        } else if pr_tab.number > 0 {
            format!(" PR #{} ↗", pr_tab.number)
        } else {
            " Pull request ↗".to_owned()
        };
        put(
            buf,
            rect,
            0,
            &truncate(&label, usize::from(rect.width)),
            Style::new().fg(p.blue).add_modifier(Modifier::BOLD),
        );
    }
    if let Some((idx, total)) = pr_switcher_position(view, panel.pane, pr_tab)
        && let Some(prev) = l.prev_pr
    {
        let text = format!("◀ {idx}/{total} ▶");
        put(buf, r0, prev.x.saturating_sub(r0.x), &text, dim());
    }
    if let Some(merge_rect) = l.merge
        && let Some(pr) = pr
    {
        let ctrl = primary_control(pr);
        if let Some(label) = primary_action_label(ctrl) {
            let fg = match ctrl {
                PrPrimaryControl::Merge => p.green,
                PrPrimaryControl::Ready => p.accent,
                PrPrimaryControl::EnableAutoMerge | PrPrimaryControl::AutoMergeArmed(_) => p.blue,
                PrPrimaryControl::BlockedMerge => p.yellow,
                _ => p.text,
            };
            let style = Style::new()
                .fg(fg)
                .bg(p.surface0)
                .add_modifier(Modifier::BOLD);
            fill(buf, merge_rect, " ", style);
            put(buf, merge_rect, 0, label, style);
        }
    } else if pr_tab.merging {
        let label = " Working… ";
        let x = l
            .refresh
            .map_or(r0.right(), |r| r.x)
            .saturating_sub(layout::cells(label.width()) + 1);
        if x > r0.x + 8 {
            put(
                buf,
                r0,
                x - r0.x,
                label,
                Style::new().fg(p.yellow).add_modifier(Modifier::BOLD),
            );
        }
    } else if let Some(pr) = pr {
        let badge = match primary_control(pr) {
            PrPrimaryControl::Merged => Some((" Merged ", p.mauve)),
            PrPrimaryControl::Closed => Some((" Closed ", p.overlay0)),
            PrPrimaryControl::Conflicts => Some((" Conflicts ", p.red)),
            _ => None,
        };
        if let Some((label, colour)) = badge {
            let x = l
                .refresh
                .map_or(r0.right(), |r| r.x)
                .saturating_sub(layout::cells(label.width()) + 1);
            if x > r0.x + 8 {
                put(
                    buf,
                    r0,
                    x - r0.x,
                    label,
                    Style::new().fg(colour).add_modifier(Modifier::BOLD),
                );
            }
        }
    }
    if let Some(ref_rect) = l.refresh {
        put(buf, ref_rect, 0, " [↻] ", dim());
    }

    // Row 1: PR title + right-aligned `@author · 4m`
    if let Some(pr) = pr {
        let meta = match (&pr.author, pr.updated_ms) {
            (Some(a), Some(ms)) => format!("@{a} · {}", age(view.now_ms, ms)),
            (Some(a), None) => format!("@{a}"),
            (None, Some(ms)) => age(view.now_ms, ms),
            (None, None) => String::new(),
        };
        let meta_w = if !l.narrow && !meta.is_empty() && r1.width > 36 {
            layout::cells(meta.width()) + 2
        } else {
            0
        };
        let title_room = usize::from(r1.width.saturating_sub(meta_w + 2));
        put(
            buf,
            r1,
            1,
            &truncate(&pr.title, title_room),
            Style::new().fg(p.text).add_modifier(Modifier::BOLD),
        );
        if meta_w > 0 {
            let mx = r1.width.saturating_sub(meta_w);
            put(buf, r1, mx, &meta, dim());
        }

        // Row 2: `base ← head · N files +A -D` + CI status pill
        let mut x = 1u16;
        let max_x = r2.width.saturating_sub(1);
        let branch_text = format!("{} ← {}", pr.base, pr.head);
        let branch_room = usize::from(max_x.saturating_sub(x)).min(if l.narrow { 22 } else { 42 });
        x = put(
            buf,
            r2,
            x,
            &truncate(&branch_text, branch_room),
            Style::new().fg(p.subtext0),
        );
        if pr.changed_files > 0 || pr.additions > 0 || pr.deletions > 0 {
            if !l.narrow && pr.changed_files > 0 && x + 12 < max_x {
                let word = if pr.changed_files == 1 {
                    "file"
                } else {
                    "files"
                };
                x = put(
                    buf,
                    r2,
                    x,
                    &format!(" · {} {word}", pr.changed_files),
                    dim(),
                );
            } else if x + 6 < max_x {
                x = put(buf, r2, x, " ·", dim());
            }
            if x + 4 < max_x {
                x = put(
                    buf,
                    r2,
                    x,
                    &format!(" +{}", pr.additions),
                    Style::new().fg(p.green),
                );
            }
            if x + 4 < max_x {
                x = put(
                    buf,
                    r2,
                    x,
                    &format!(" -{}", pr.deletions),
                    Style::new().fg(p.red),
                );
            }
        }
        // Live CI status pill.
        if let Some((ci_text, ci_colour)) = ci_summary(pr, p) {
            let cw = layout::cells(ci_text.width());
            if x + 3 + cw <= max_x {
                x = put(buf, r2, x, " · ", dim());
                x = put(buf, r2, x, &ci_text, Style::new().fg(ci_colour));
            }
        }
        // Draft / review decision status pill when space permits.
        let status_pill = if pr.draft {
            Some(("Draft", p.yellow))
        } else {
            match pr.review.as_deref() {
                Some("APPROVED") => Some(("✓ Approved", p.green)),
                Some("CHANGES_REQUESTED") => Some(("✗ Changes req", p.red)),
                _ => None,
            }
        };
        if let Some((st_text, st_colour)) = status_pill {
            let sw = layout::cells(st_text.width());
            if x + 3 + sw <= max_x {
                x = put(buf, r2, x, " · ", dim());
                put(buf, r2, x, st_text, Style::new().fg(st_colour));
            }
        }
    }

    // Row 3: Sub-tabs (`Summary`, `Timeline`, `Code`)
    let timeline_count = pr_tab.items.iter().filter(|i| !i.is_settled()).count();
    let code_count = pr_tab
        .code
        .reply
        .as_ref()
        .map(|r| r.view.files.len())
        .or_else(|| pr.map(|p| usize::try_from(p.changed_files).unwrap_or(0)))
        .unwrap_or(0);
    for (tab, rect) in &l.sub_tabs {
        let active = *tab == pr_tab.sub_tab;
        let label = sub_tab_label(*tab, timeline_count, code_count);
        let style = if active {
            Style::new()
                .fg(p.accent)
                .bg(p.surface0)
                .add_modifier(Modifier::BOLD)
        } else {
            dim()
        };
        fill(buf, *rect, " ", style);
        put(buf, *rect, 0, &label, style);
    }
}

fn primary_action_label(ctrl: PrPrimaryControl) -> Option<&'static str> {
    match ctrl {
        PrPrimaryControl::Merge => Some(" Merge "),
        PrPrimaryControl::BlockedMerge => Some(" Merge ! "),
        PrPrimaryControl::Ready => Some(" Ready "),
        PrPrimaryControl::EnableAutoMerge => Some(" Auto-merge "),
        PrPrimaryControl::AutoMergeArmed(_) => Some(" Auto-merge ✓ "),
        PrPrimaryControl::Merged | PrPrimaryControl::Closed | PrPrimaryControl::Conflicts => None,
    }
}

fn ci_summary(pr: &PullRequest, p: &Palette) -> Option<(String, ratatui::style::Color)> {
    let total = pr.checks.len();
    if total == 0 {
        return None;
    }
    let failed = pr
        .checks
        .iter()
        .filter(|c| c.state == PrCheckState::Failed)
        .count();
    let pending = pr
        .checks
        .iter()
        .filter(|c| c.state == PrCheckState::Pending)
        .count();
    let passed = pr
        .checks
        .iter()
        .filter(|c| c.state == PrCheckState::Passed)
        .count();
    if failed > 0 {
        Some((format!("✗ {failed}/{total} failed"), p.red))
    } else if pending > 0 {
        Some((format!("● {pending} running"), p.yellow))
    } else if passed > 0 {
        Some((format!("✓ {passed}/{total} passed"), p.green))
    } else {
        None
    }
}

fn summary_lines(
    pr: &PullRequest,
    width: usize,
    expand_details: bool,
    p: &Palette,
) -> Vec<StyledLine> {
    let mut out: Vec<StyledLine> = Vec::new();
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
        out.push(line);
    }
    if !pr.labels.is_empty() {
        let mut line = vec![("Labels     ".to_owned(), label_s)];
        for (i, lbl) in pr.labels.iter().enumerate() {
            if i > 0 {
                line.push((" ".to_owned(), dim_s));
            }
            line.push((format!(" {lbl} "), Style::new().fg(p.blue).bg(p.surface0)));
        }
        out.push(line);
    }
    if !out.is_empty() {
        out.push(Vec::new());
    }
    if pr.body.trim().is_empty() {
        out.push(vec![("No description provided.".to_owned(), dim_s)]);
    } else {
        out.extend(markdown_lines(&pr.body, width, expand_details, p));
    }
    out
}

fn draw_summary(buf: &mut Buffer, area: Rect, pr: &PullRequest, pr_tab: &PrTab, p: &Palette) {
    if area.height == 0 || area.width < 4 {
        return;
    }
    let width = usize::from(area.width.saturating_sub(2)).max(8);
    let lines = summary_lines(pr, width, pr_tab.expand_details, p);
    let page = usize::from(area.height);
    let max_scroll = lines.len().saturating_sub(page);
    let skip = pr_tab.summary_scroll.min(max_scroll);
    for (row_offset, spans) in lines.iter().skip(skip).take(page).enumerate() {
        let rect = Rect {
            x: area.x + 1,
            y: area.y + u16::try_from(row_offset).unwrap_or(0),
            width: area.width.saturating_sub(2),
            height: 1,
        };
        draw_styled_line(buf, rect, spans);
    }
}

fn draw_timeline(
    buf: &mut Buffer,
    l: &PrLayout,
    view: &ClientView,
    panel: &Panel,
    pr: &PullRequest,
    pr_tab: &PrTab,
    cursor_style: Style,
) {
    let p = &view.palette;
    // Checks strip at top of Timeline.
    if l.checks.height > 0 {
        draw_checks(buf, l.checks, pr, p);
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
            && let Some(item) = pr_tab.current()
        {
            let head_rect = Rect {
                x: l.detail.x + 1,
                y: l.detail.y,
                width: l.detail.width.saturating_sub(2),
                height: 1,
            };
            let heading = detail_heading(item, l.narrow);
            put(
                buf,
                head_rect,
                0,
                &truncate(&heading, usize::from(head_rect.width)),
                Style::new().fg(p.text).add_modifier(Modifier::BOLD),
            );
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
                    pr_tab.expand_details,
                    p,
                );
                let page = usize::from(body_area.height);
                let skip = pr_tab.detail_scroll.min(lines.len().saturating_sub(page));
                for (offset, spans) in lines.iter().skip(skip).take(page).enumerate() {
                    let line_rect = Rect {
                        y: body_area.y + u16::try_from(offset).unwrap_or(0),
                        height: 1,
                        ..body_area
                    };
                    draw_styled_line(buf, line_rect, spans);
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

fn draw_checks(buf: &mut Buffer, area: Rect, pr: &PullRequest, p: &Palette) {
    let max_w = usize::from(area.width.saturating_sub(2));
    let mut row = 0u16;
    let mut x = 1u16;
    let total = pr.checks.len();
    for (idx, check) in pr.checks.iter().enumerate() {
        let (icon, colour) = match check.state {
            PrCheckState::Passed => ("✓", p.green),
            PrCheckState::Failed => ("✗", p.red),
            PrCheckState::Pending => ("●", p.yellow),
            PrCheckState::Skipped => ("○", p.overlay0),
        };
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
                let line_rect = Rect {
                    x: area.x,
                    y: area.y + row,
                    width: area.width,
                    height: 1,
                };
                let room = usize::from(area.width.saturating_sub(x + sep + 1));
                put(buf, line_rect, x + sep, &truncate(&more, room), dim());
                break;
            }
            row += 1;
            x = 1;
        } else {
            x += sep;
        }
        let line_rect = Rect {
            x: area.x,
            y: area.y + row,
            width: area.width,
            height: 1,
        };
        let room = usize::from(area.width.saturating_sub(x + 1 + more_reserve));
        x = put(
            buf,
            line_rect,
            x,
            &truncate(&piece, room),
            Style::new().fg(colour),
        );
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
