//! PR Preview header: Octicon/Unicode icons, tinted state pills, split primary
//! merge button (`Squash and merge │ ▾`), overflow actions trigger (`⋯`),
//! right-aligned diff stats, and a segmented sub-tab bar with a live CI pill.

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use termada_proto::{PrCheckState, PrLifecycleAction, PrMergeMethod, PullRequest};
use unicode_width::UnicodeWidthStr;

use super::pr::{PrHit, pr_switcher_position};
use super::{dim, fill, put, truncate};
use crate::layout;
use crate::navigator::age;
use crate::panel::{
    Panel, PrConfirm, PrPrimaryControl, PrSubTab, PrTab, allowed_methods, primary_control,
    selected_merge_method,
};
use crate::theme::{DiffTints, Palette};
use crate::view::ClientView;

/// Icons for the PR Preview header, selecting GitHub Octicons in Nerd Font
/// mode and 1-cell Unicode symbols in plain mode.
#[derive(Debug, Clone, Copy)]
pub(super) struct PrIcons {
    pub pr_open: &'static str,
    pub pr_draft: &'static str,
    pub pr_merged: &'static str,
    pub pr_closed: &'static str,
    pub branch: &'static str,
    pub diff: &'static str,
    pub conflict: &'static str,
    pub passed: &'static str,
    pub failed: &'static str,
    pub pending: &'static str,
    pub more: &'static str,
    pub refresh: &'static str,
}

impl PrIcons {
    pub(super) fn for_view(view: &ClientView) -> Self {
        if view.effective_icons() == termada_config::Icons::Nerd {
            Self {
                pr_open: "\u{f407}",
                pr_draft: "\u{ebdb}",
                pr_merged: "\u{f419}",
                pr_closed: "\u{ebda}",
                branch: "\u{f418}",
                diff: "\u{f457}",
                conflict: "\u{f071}",
                passed: "\u{f058}",
                failed: "\u{f057}",
                pending: "\u{f1ce}",
                more: "\u{f141}",
                refresh: "\u{f021}",
            }
        } else {
            Self {
                pr_open: "⑂",
                pr_draft: "◌",
                pr_merged: "⑂",
                pr_closed: "⊘",
                branch: "⎇",
                diff: "◫",
                conflict: "⚠",
                passed: "✓",
                failed: "✗",
                pending: "●",
                more: "⋯",
                refresh: "↻",
            }
        }
    }
}

/// Laid-out header rows and interactive hitboxes shared by drawing and clicks.
#[derive(Debug, Default)]
pub(super) struct HeaderLayout {
    pub narrow: bool,
    pub rows: [Rect; 5],
    pub sep_meta: Rect,
    pub sep_tabs: Rect,
    pub open_browser: Option<Rect>,
    pub prev_pr: Option<Rect>,
    pub next_pr: Option<Rect>,
    pub merge: Option<Rect>,
    pub merge_menu: Option<Rect>,
    pub more_menu: Option<Rect>,
    pub refresh: Option<Rect>,
    pub confirm_box: Option<Rect>,
    pub confirm_yes: Option<Rect>,
    pub confirm_cancel: Option<Rect>,
    pub confirm_auto: Option<Rect>,
    pub confirm_method: Option<Rect>,
    pub sub_tabs: Vec<(PrSubTab, Rect)>,
    pub ci_pill: Option<Rect>,
    pub ci_compact: bool,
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

/// Computes the header rows and hitboxes, advancing `rest` to the content body.
pub(super) fn layout(
    view: &ClientView,
    rest: &mut Rect,
    panel: &Panel,
    pr_tab: &PrTab,
    pr: Option<&PullRequest>,
    narrow: bool,
) -> HeaderLayout {
    let r0 = take_top(rest, 1);
    let r1 = take_top(rest, 1);
    let r2 = take_top(rest, 1);
    let r3 = take_top(rest, 1);
    let sep_meta = take_top(rest, 1);
    let confirm_box = pr_tab
        .confirm
        .as_ref()
        .filter(|_| rest.height >= 6 && rest.width >= 20)
        .map(|confirm| {
            let need = confirm_height(confirm);
            let avail = rest.height.saturating_sub(3);
            let h = need.min(avail).max(3);
            take_top(rest, h)
        });
    let r4 = take_top(rest, 1);
    let sep_tabs = take_top(rest, 1);

    let mut h = HeaderLayout {
        narrow,
        rows: [r0, r1, r2, r3, r4],
        sep_meta,
        sep_tabs,
        confirm_box,
        ..HeaderLayout::default()
    };
    if let (Some(confirm), Some(box_rect)) = (pr_tab.confirm.as_ref(), confirm_box) {
        layout_confirm(&mut h, confirm, box_rect, narrow);
    }

    let icons = PrIcons::for_view(view);
    let mut right_x = r0.right();

    // Rightmost: `[ ↻ ]` refresh + `[ ⋯ ]` overflow actions.
    let refresh_w = 3u16;
    if r0.width >= 16 {
        right_x = right_x.saturating_sub(refresh_w);
        h.refresh = Some(Rect {
            x: right_x,
            y: r0.y,
            width: refresh_w,
            height: 1,
        });
    }
    let more_w = 3u16;
    if pr.is_some() && right_x.saturating_sub(r0.x) >= more_w + 12 {
        right_x = right_x.saturating_sub(more_w + 1);
        h.more_menu = Some(Rect {
            x: right_x,
            y: r0.y,
            width: more_w,
            height: 1,
        });
    }

    // Primary action button (split with `│ ▾` when multiple merge methods or
    // auto-merge toggle are available).
    if let Some(pr) = pr
        && !pr_tab.merging
    {
        let ctrl = primary_control(pr);
        let method = selected_merge_method(pr, view.last_pr_merge_method);
        let compact = narrow || r0.width < 76;
        if let Some(main_label) = primary_button_label(ctrl, method, icons, compact) {
            let has_split =
                is_merge_button(ctrl) && (allowed_methods(pr).len() > 1 || pr.auto_merge_allowed);
            let split_w = if has_split { 3u16 } else { 0 };
            let main_w = layout::cells(main_label.width());
            let total_w = main_w + split_w;
            if right_x.saturating_sub(r0.x) > total_w + 10 {
                if has_split {
                    right_x = right_x.saturating_sub(split_w + 1);
                    h.merge_menu = Some(Rect {
                        x: right_x,
                        y: r0.y,
                        width: split_w,
                        height: 1,
                    });
                    right_x = right_x.saturating_sub(main_w);
                    h.merge = Some(Rect {
                        x: right_x,
                        y: r0.y,
                        width: main_w,
                        height: 1,
                    });
                } else {
                    right_x = right_x.saturating_sub(main_w + 1);
                    h.merge = Some(Rect {
                        x: right_x,
                        y: r0.y,
                        width: main_w,
                        height: 1,
                    });
                }
            }
        }
    }

    // Left: `<icon> owner/repo #N ↗` + optional `◀ 1/3 ▶`.
    let repo_label = repo_crumb(pr_tab, pr, icons);
    let switcher = pr_switcher_position(view, panel.pane, pr_tab);
    let sw_text = switcher.map(|(i, n)| format!("{i}/{n}"));
    let sw_w = sw_text.as_ref().map_or(0, |t| layout::cells(t.width()) + 4);
    let avail_left = right_x.saturating_sub(r0.x);
    let repo_w = layout::cells(repo_label.width()).min(avail_left.saturating_sub(if sw_w > 0 {
        sw_w + 2
    } else {
        1
    }));
    if repo_w > 0 {
        h.open_browser = Some(Rect {
            x: r0.x,
            y: r0.y,
            width: repo_w,
            height: 1,
        });
    }
    if sw_w > 0 && r0.x + repo_w + 1 + sw_w <= right_x {
        let sx = r0.x + repo_w + 1;
        h.prev_pr = Some(Rect {
            x: sx,
            y: r0.y,
            width: 2,
            height: 1,
        });
        h.next_pr = Some(Rect {
            x: sx + sw_w.saturating_sub(2),
            y: r0.y,
            width: 2,
            height: 1,
        });
    }

    // Row 4: Segmented sub-tabs on left + right-aligned CI checks pill.
    let mut sx = r4.x + 1;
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
        if sx + w <= r4.right() {
            h.sub_tabs.push((
                tab,
                Rect {
                    x: sx,
                    y: r4.y,
                    width: w,
                    height: 1,
                },
            ));
        }
        sx = sx.saturating_add(w + 1);
    }
    if let Some(pr) = pr
        && let Some((ci_text, _)) = ci_summary(pr, icons, false, &view.palette)
    {
        let cw = layout::cells(ci_text.width()) + 2;
        if sx + 2 + cw <= r4.right() {
            h.ci_pill = Some(Rect {
                x: r4.right().saturating_sub(cw + 1),
                y: r4.y,
                width: cw,
                height: 1,
            });
            h.ci_compact = false;
        } else if let Some((short, _)) = ci_summary(pr, icons, true, &view.palette) {
            let sw = layout::cells(short.width()) + 2;
            if sx + 1 + sw <= r4.right() {
                h.ci_pill = Some(Rect {
                    x: r4.right().saturating_sub(sw),
                    y: r4.y,
                    width: sw,
                    height: 1,
                });
                h.ci_compact = true;
            }
        }
    }

    h
}

/// Hit-tests `at` against the header controls.
pub(super) fn hit(h: &HeaderLayout, at: Position) -> Option<PrHit> {
    if h.open_browser.is_some_and(|r| r.contains(at)) {
        return Some(PrHit::OpenBrowser);
    }
    if h.prev_pr.is_some_and(|r| r.contains(at)) {
        return Some(PrHit::PrevPr);
    }
    if h.next_pr.is_some_and(|r| r.contains(at)) {
        return Some(PrHit::NextPr);
    }
    if h.merge.is_some_and(|r| r.contains(at)) {
        return Some(PrHit::Merge);
    }
    if let Some(rect) = h.merge_menu.filter(|r| r.contains(at)) {
        return Some(PrHit::MergeMenu(rect));
    }
    if let Some(rect) = h.more_menu.filter(|r| r.contains(at)) {
        return Some(PrHit::MoreMenu(rect));
    }
    if h.refresh.is_some_and(|r| r.contains(at)) {
        return Some(PrHit::Refresh);
    }
    if h.confirm_yes.is_some_and(|r| r.contains(at)) {
        return Some(PrHit::ConfirmYes);
    }
    if h.confirm_cancel.is_some_and(|r| r.contains(at)) {
        return Some(PrHit::ConfirmCancel);
    }
    if h.confirm_auto.is_some_and(|r| r.contains(at)) {
        return Some(PrHit::ConfirmToggleAuto);
    }
    if let Some(rect) = h.confirm_method.filter(|r| r.contains(at)) {
        return Some(PrHit::ConfirmMethodMenu(rect));
    }
    if h.ci_pill.is_some_and(|r| r.contains(at)) {
        return Some(PrHit::SubTab(PrSubTab::Timeline));
    }
    for (tab, rect) in &h.sub_tabs {
        if rect.contains(at) {
            return Some(PrHit::SubTab(*tab));
        }
    }
    None
}

/// Draws the 5-row PR header and its separators.
pub(super) fn draw(
    buf: &mut Buffer,
    h: &HeaderLayout,
    view: &ClientView,
    panel: &Panel,
    pr_tab: &PrTab,
    pr: Option<&PullRequest>,
) {
    let p = &view.palette;
    let icons = PrIcons::for_view(view);
    let tints = crate::theme::diff_tints(view.host_colors, view.light_terminal)
        .quantized(view.term_caps.color_depth);
    let [r0, r1, r2, r3, _r4] = h.rows;

    // Row 0: `<icon> owner/repo #N ↗` + switcher + split primary button + `⋯` + `↻`.
    if let Some(rect) = h.open_browser {
        let icon_colour = pr.map_or(p.blue, |pr| pr_state_colour(pr, p));
        let pr_icon = pr.map_or(icons.pr_open, |pr| pr_state_icon(pr, icons));
        let mut x = put(buf, rect, 1, pr_icon, Style::new().fg(icon_colour));
        x = put(buf, rect, x, " ", Style::default());
        let tail = if !pr_tab.repo.is_empty() {
            format!("{} #{} ↗", pr_tab.repo, pr_tab.number)
        } else if pr_tab.number > 0 {
            format!("PR #{} ↗", pr_tab.number)
        } else {
            "Pull request ↗".to_owned()
        };
        let room = usize::from(rect.width.saturating_sub(x));
        put(
            buf,
            rect,
            x,
            &truncate(&tail, room),
            Style::new().fg(p.blue).add_modifier(Modifier::BOLD),
        );
    }
    if let Some((idx, total)) = pr_switcher_position(view, panel.pane, pr_tab)
        && let Some(prev) = h.prev_pr
    {
        let text = format!("◀ {idx}/{total} ▶");
        put(buf, r0, prev.x.saturating_sub(r0.x), &text, dim());
    }

    if let Some(merge_rect) = h.merge
        && let Some(pr) = pr
    {
        let ctrl = primary_control(pr);
        let method = selected_merge_method(pr, view.last_pr_merge_method);
        let compact = h.narrow || r0.width < 76;
        if let Some(label) = primary_button_label(ctrl, method, icons, compact) {
            let (fg, bg) = primary_button_colors(ctrl, tints, p);
            let style = Style::new().fg(fg).bg(bg).add_modifier(Modifier::BOLD);
            fill(buf, merge_rect, " ", style);
            put(buf, merge_rect, 0, &label, style);
            if let Some(menu_rect) = h.merge_menu {
                let split_style = Style::new().fg(fg).bg(bg);
                fill(buf, menu_rect, " ", split_style);
                put(buf, menu_rect, 0, "│", Style::new().fg(p.overlay0).bg(bg));
                put(buf, menu_rect, 1, "▾ ", split_style);
            }
        }
    } else if pr_tab.merging {
        let label = " Working… ";
        let anchor = h
            .more_menu
            .or(h.refresh)
            .map_or(r0.right(), |r| r.x)
            .saturating_sub(layout::cells(label.width()) + 1);
        if anchor > r0.x + 8 {
            put(
                buf,
                r0,
                anchor - r0.x,
                label,
                Style::new().fg(p.yellow).add_modifier(Modifier::BOLD),
            );
        }
    }

    if let Some(more_rect) = h.more_menu {
        let style = Style::new().fg(p.subtext0).bg(p.surface0);
        fill(buf, more_rect, " ", style);
        put(buf, more_rect, 1, icons.more, style);
    }
    if let Some(ref_rect) = h.refresh {
        let style = if super::pr::is_loading(view, panel) {
            Style::new().fg(p.blue)
        } else {
            dim()
        };
        put(buf, ref_rect, 1, icons.refresh, style);
    }

    if let Some(pr) = pr {
        // Row 1: Bold PR title.
        put(
            buf,
            r1,
            1,
            &truncate(&pr.title, usize::from(r1.width.saturating_sub(2))),
            Style::new().fg(p.text).add_modifier(Modifier::BOLD),
        );

        // Row 2: GitHub state pill + `@author · updated` + review decision pill.
        let mut x = 1u16;
        let max_x = r2.width.saturating_sub(1);
        let (state_icon, state_word, state_fg, state_bg) = state_pill(pr, icons, tints, p);
        let pill = format!(" {state_icon} {state_word} ");
        let pill_w = layout::cells(pill.width());
        if x + pill_w <= max_x {
            let pill_rect = Rect {
                x: r2.x + x,
                y: r2.y,
                width: pill_w,
                height: 1,
            };
            let style = Style::new()
                .fg(state_fg)
                .bg(state_bg)
                .add_modifier(Modifier::BOLD);
            fill(buf, pill_rect, " ", style);
            put(buf, pill_rect, 0, &pill, style);
            x += pill_w + 1;
        }
        let meta = match (&pr.author, pr.updated_ms) {
            (Some(a), Some(ms)) => format!("@{a} · {}", age(view.now_ms, ms)),
            (Some(a), None) => format!("@{a}"),
            (None, Some(ms)) => age(view.now_ms, ms),
            (None, None) => String::new(),
        };
        if !meta.is_empty() && x + 4 < max_x {
            let room = usize::from(max_x.saturating_sub(x));
            x = put(buf, r2, x, &truncate(&meta, room), dim());
        }
        let review_pill = match pr.review.as_deref() {
            Some("APPROVED") => Some((format!("{} Approved", icons.passed), p.green)),
            Some("CHANGES_REQUESTED") => Some((
                format!(
                    "{} {}",
                    icons.failed,
                    if h.narrow {
                        "Changes"
                    } else {
                        "Changes requested"
                    }
                ),
                p.red,
            )),
            _ => None,
        };
        if let Some((rev_text, rev_colour)) = review_pill {
            let rw = layout::cells(rev_text.width());
            if x + 3 + rw <= max_x {
                x = put(buf, r2, x, " · ", dim());
                put(buf, r2, x, &rev_text, Style::new().fg(rev_colour));
            }
        }

        // Row 3: `⎇ base ← head` on left · right-aligned `◫ N files  +A  -D`.
        let stats_parts = diff_stat_parts(pr, icons, h.narrow, p);
        let stats_w: u16 = stats_parts
            .iter()
            .map(|(s, _)| layout::cells(s.width()))
            .sum();
        let right_reserve = if stats_w > 0 && r3.width > stats_w + 14 {
            stats_w + 3
        } else {
            1
        };
        let mut bx = put(buf, r3, 1, icons.branch, Style::new().fg(p.overlay0));
        bx = put(buf, r3, bx, " ", Style::default());
        let branch_text = format!("{} ← {}", pr.base, pr.head);
        let branch_room = usize::from(r3.width.saturating_sub(bx + right_reserve));
        put(
            buf,
            r3,
            bx,
            &truncate(&branch_text, branch_room),
            Style::new().fg(p.subtext0),
        );
        if stats_w > 0 && r3.width > stats_w + 14 {
            let mut sx = r3.width.saturating_sub(stats_w + 1);
            for (text, colour) in &stats_parts {
                let style = colour.map_or_else(dim, |c| Style::new().fg(c));
                sx = put(buf, r3, sx, text, style);
            }
        }
    }

    fill(buf, h.sep_meta, "─", dim());

    if let (Some(confirm), Some(box_rect)) = (pr_tab.confirm.as_ref(), h.confirm_box) {
        draw_confirm(buf, h, confirm, box_rect, icons, tints, p);
    }

    // Row 4: Segmented sub-tabs on left + right-aligned CI checks pill.
    let timeline_count = pr_tab.items.iter().filter(|i| !i.is_settled()).count();
    let code_count = pr_tab
        .code
        .reply
        .as_ref()
        .map(|r| r.view.files.len())
        .or_else(|| pr.map(|p| usize::try_from(p.changed_files).unwrap_or(0)))
        .unwrap_or(0);
    for (tab, rect) in &h.sub_tabs {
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
    if let Some(ci_rect) = h.ci_pill
        && let Some(pr) = pr
        && let Some((ci_text, ci_colour)) = ci_summary(pr, icons, h.ci_compact, p)
    {
        put(
            buf,
            ci_rect,
            1,
            &ci_text,
            Style::new().fg(ci_colour).add_modifier(Modifier::BOLD),
        );
    }

    fill(buf, h.sep_tabs, "─", dim());
}

fn repo_crumb(pr_tab: &PrTab, pr: Option<&PullRequest>, icons: PrIcons) -> String {
    let icon = pr.map_or(icons.pr_open, |pr| pr_state_icon(pr, icons));
    if !pr_tab.repo.is_empty() {
        format!(" {icon} {} #{} ↗", pr_tab.repo, pr_tab.number)
    } else if pr_tab.number > 0 {
        format!(" {icon} PR #{} ↗", pr_tab.number)
    } else {
        format!(" {icon} Pull request ↗")
    }
}

fn is_merge_button(ctrl: PrPrimaryControl) -> bool {
    matches!(
        ctrl,
        PrPrimaryControl::Merge
            | PrPrimaryControl::EnableAutoMerge
            | PrPrimaryControl::BlockedMerge
    )
}

fn primary_button_label(
    ctrl: PrPrimaryControl,
    method: PrMergeMethod,
    icons: PrIcons,
    compact: bool,
) -> Option<String> {
    match ctrl {
        PrPrimaryControl::Merge => Some(if compact {
            format!(" {} {} ", icons.pr_merged, short_method_title(method))
        } else {
            format!(" {} {} ", icons.pr_merged, method.label())
        }),
        PrPrimaryControl::BlockedMerge => Some(if compact {
            format!(" {} {} ! ", icons.pr_merged, short_method_title(method))
        } else {
            format!(" {} {} ! ", icons.pr_merged, method.label())
        }),
        PrPrimaryControl::EnableAutoMerge => Some(if compact {
            format!(" {} Auto-merge ", icons.pr_merged)
        } else {
            format!(" {} Auto-merge ({}) ", icons.pr_merged, method.short())
        }),
        PrPrimaryControl::AutoMergeArmed(_) => Some(format!(" {} Auto-merge ✓ ", icons.pr_merged)),
        PrPrimaryControl::Ready => Some(if compact {
            format!(" {} Ready ", icons.pr_open)
        } else {
            format!(" {} Ready for review ", icons.pr_open)
        }),
        PrPrimaryControl::Conflicts => Some(if compact {
            format!(" {} Conflicts ", icons.conflict)
        } else {
            format!(" {} Resolve conflicts ", icons.conflict)
        }),
        PrPrimaryControl::Merged | PrPrimaryControl::Closed => None,
    }
}

fn short_method_title(method: PrMergeMethod) -> &'static str {
    match method {
        PrMergeMethod::Squash => "Squash",
        PrMergeMethod::Merge => "Merge",
        PrMergeMethod::Rebase => "Rebase",
    }
}

fn primary_button_colors(ctrl: PrPrimaryControl, tints: DiffTints, p: &Palette) -> (Color, Color) {
    match ctrl {
        PrPrimaryControl::Merge => (p.green, tints.added),
        PrPrimaryControl::Conflicts => (p.red, tints.removed),
        PrPrimaryControl::Ready => (p.accent, p.surface0),
        PrPrimaryControl::EnableAutoMerge | PrPrimaryControl::AutoMergeArmed(_) => {
            (p.blue, p.surface0)
        }
        PrPrimaryControl::BlockedMerge => (p.yellow, p.surface0),
        PrPrimaryControl::Merged | PrPrimaryControl::Closed => (p.text, p.surface0),
    }
}

fn pr_state_icon(pr: &PullRequest, icons: PrIcons) -> &'static str {
    if pr.state == "MERGED" {
        icons.pr_merged
    } else if pr.state != "OPEN" {
        icons.pr_closed
    } else if pr.draft {
        icons.pr_draft
    } else {
        icons.pr_open
    }
}

fn pr_state_colour(pr: &PullRequest, p: &Palette) -> Color {
    if pr.state == "MERGED" {
        p.mauve
    } else if pr.state != "OPEN" {
        p.red
    } else if pr.draft {
        p.subtext0
    } else {
        p.green
    }
}

fn state_pill(
    pr: &PullRequest,
    icons: PrIcons,
    tints: DiffTints,
    p: &Palette,
) -> (&'static str, &'static str, Color, Color) {
    if pr.state == "MERGED" {
        (icons.pr_merged, "Merged", p.mauve, p.surface0)
    } else if pr.state != "OPEN" {
        (icons.pr_closed, "Closed", p.red, tints.removed)
    } else if pr.draft {
        (icons.pr_draft, "Draft", p.subtext0, p.surface0)
    } else {
        (icons.pr_open, "Open", p.green, tints.added)
    }
}

fn diff_stat_parts(
    pr: &PullRequest,
    icons: PrIcons,
    narrow: bool,
    p: &Palette,
) -> Vec<(String, Option<Color>)> {
    if pr.changed_files == 0 && pr.additions == 0 && pr.deletions == 0 {
        return Vec::new();
    }
    let mut parts = Vec::new();
    if !narrow && pr.changed_files > 0 {
        let word = if pr.changed_files == 1 {
            "file"
        } else {
            "files"
        };
        parts.push((
            format!("{} {} {word}  ", icons.diff, pr.changed_files),
            None,
        ));
    }
    parts.push((format!("+{}", pr.additions), Some(p.green)));
    parts.push((" ".to_owned(), None));
    parts.push((format!("-{}", pr.deletions), Some(p.red)));
    parts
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

fn ci_summary(
    pr: &PullRequest,
    icons: PrIcons,
    compact: bool,
    p: &Palette,
) -> Option<(String, Color)> {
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
        let label = if compact {
            format!("{} {failed}/{total}", icons.failed)
        } else {
            format!("{} {failed}/{total} failing", icons.failed)
        };
        Some((label, p.red))
    } else if pending > 0 {
        let label = if compact {
            format!("{} {pending}", icons.pending)
        } else {
            format!("{} {pending} running", icons.pending)
        };
        Some((label, p.yellow))
    } else if passed > 0 {
        let label = if compact {
            format!("{} {passed}/{total}", icons.passed)
        } else {
            format!("{} {passed}/{total} checks", icons.passed)
        };
        Some((label, p.green))
    } else {
        None
    }
}

fn confirm_height(confirm: &PrConfirm) -> u16 {
    match confirm {
        PrConfirm::Merge {
            warning,
            auto_allowed,
            ..
        } => {
            // Top border + commit preview + optional warning + optional auto-merge + buttons + bottom border
            4 + u16::from(warning.is_some()) + u16::from(*auto_allowed)
        }
        PrConfirm::Action { .. } | PrConfirm::ResolveConflicts { .. } => {
            // Top border + detail + buttons + bottom border
            4
        }
    }
}

fn confirm_yes_label(confirm: &PrConfirm, compact: bool) -> String {
    match confirm {
        PrConfirm::Merge { method, auto, .. } => {
            if *auto {
                if compact {
                    " Auto-merge ".to_owned()
                } else {
                    format!(" Confirm auto-merge ({}) ", method.short())
                }
            } else if compact {
                format!(" Confirm {} ", short_method_title(*method).to_lowercase())
            } else {
                format!(" Confirm {} ", method.label().to_lowercase())
            }
        }
        PrConfirm::Action { action, .. } => {
            let verb = match action {
                PrLifecycleAction::Ready => "Confirm ready",
                PrLifecycleAction::ConvertToDraft => "Convert to draft",
                PrLifecycleAction::UpdateBranch => "Update branch",
                PrLifecycleAction::DisableAutoMerge => "Disable auto-merge",
                PrLifecycleAction::Close => "Confirm close PR",
                PrLifecycleAction::Reopen => "Reopen PR",
            };
            format!(" {verb} ")
        }
        PrConfirm::ResolveConflicts { .. } => " Ask agent ".to_owned(),
    }
}

fn layout_confirm(h: &mut HeaderLayout, confirm: &PrConfirm, area: Rect, narrow: bool) {
    if area.height < 3 || area.width < 18 {
        return;
    }
    let inner = Rect {
        x: area.x + 2,
        y: area.y + 1,
        width: area.width.saturating_sub(4),
        height: area.height.saturating_sub(2),
    };
    let btn_y = area.bottom().saturating_sub(2);
    let compact = narrow || inner.width < 52;
    let yes_label = confirm_yes_label(confirm, compact);
    let yes_w = layout::cells(yes_label.width()).min(inner.width);
    let cancel_label = " Cancel ";
    let cancel_w = layout::cells(cancel_label.width());
    let mut x = inner.x;
    if yes_w > 0 {
        h.confirm_yes = Some(Rect {
            x,
            y: btn_y,
            width: yes_w,
            height: 1,
        });
        x = x.saturating_add(yes_w + 1);
    }
    if x + cancel_w <= inner.right() {
        h.confirm_cancel = Some(Rect {
            x,
            y: btn_y,
            width: cancel_w,
            height: 1,
        });
        x = x.saturating_add(cancel_w + 1);
    }
    if let PrConfirm::Merge {
        methods,
        auto_allowed,
        warning,
        ..
    } = confirm
    {
        if *auto_allowed {
            let auto_y = inner.y + 1 + u16::from(warning.is_some());
            if auto_y < btn_y {
                h.confirm_auto = Some(Rect {
                    x: inner.x,
                    y: auto_y,
                    width: inner.width,
                    height: 1,
                });
            }
        }
        if methods.len() > 1 {
            let method_label = " method ▾ ";
            let mw = layout::cells(method_label.width());
            if x + mw <= inner.right() {
                h.confirm_method = Some(Rect {
                    x: inner.right().saturating_sub(mw),
                    y: btn_y,
                    width: mw,
                    height: 1,
                });
            }
        }
    }
}

fn draw_confirm(
    buf: &mut Buffer,
    h: &HeaderLayout,
    confirm: &PrConfirm,
    area: Rect,
    icons: PrIcons,
    tints: DiffTints,
    p: &Palette,
) {
    if area.height < 3 || area.width < 18 {
        return;
    }
    let frame_rect = Rect {
        x: area.x + 1,
        y: area.y,
        width: area.width.saturating_sub(2),
        height: area.height,
    };
    let border_style = match confirm {
        PrConfirm::Merge {
            warning: Some(_),
            auto: false,
            ..
        } => Style::new().fg(p.yellow),
        PrConfirm::Merge { auto: true, .. } => Style::new().fg(p.blue),
        PrConfirm::Merge { .. } => Style::new().fg(p.green),
        PrConfirm::Action {
            action: PrLifecycleAction::Close,
            ..
        }
        | PrConfirm::ResolveConflicts { .. } => Style::new().fg(p.red),
        PrConfirm::Action { .. } => Style::new().fg(p.accent),
    };
    let heading = match confirm {
        PrConfirm::Merge {
            method, base, auto, ..
        } => {
            if *auto {
                format!(" Auto-merge ({}) into {base} ", method.short())
            } else {
                format!(" {} into {base} ", method.label())
            }
        }
        PrConfirm::Action { action, number, .. } => format!(" {} #{number} ", action.label()),
        PrConfirm::ResolveConflicts { number, .. } => {
            format!(" Resolve conflicts on #{number} ")
        }
    };

    // Draw rounded box inside the PR side panel.
    let top_y = frame_rect.y;
    let bot_y = frame_rect.bottom().saturating_sub(1);
    let left_x = frame_rect.x;
    let right_x = frame_rect.right().saturating_sub(1);
    let inner_w = usize::from(frame_rect.width.saturating_sub(2));
    for y in frame_rect.y..frame_rect.bottom() {
        fill(
            buf,
            Rect {
                x: frame_rect.x,
                y,
                width: frame_rect.width,
                height: 1,
            },
            " ",
            Style::reset(),
        );
    }
    put(
        buf,
        Rect {
            x: left_x,
            y: top_y,
            width: 1,
            height: 1,
        },
        0,
        "╭",
        border_style,
    );
    let top_fill = "─".repeat(inner_w);
    put(
        buf,
        Rect {
            x: left_x + 1,
            y: top_y,
            width: frame_rect.width.saturating_sub(2),
            height: 1,
        },
        0,
        &top_fill,
        border_style,
    );
    let title_room = inner_w.saturating_sub(2);
    if title_room > 2 {
        put(
            buf,
            Rect {
                x: left_x + 2,
                y: top_y,
                width: layout::cells(title_room),
                height: 1,
            },
            0,
            &truncate(&heading, title_room),
            border_style.add_modifier(Modifier::BOLD),
        );
    }
    put(
        buf,
        Rect {
            x: right_x,
            y: top_y,
            width: 1,
            height: 1,
        },
        0,
        "╮",
        border_style,
    );
    for y in (top_y + 1)..bot_y {
        put(
            buf,
            Rect {
                x: left_x,
                y,
                width: 1,
                height: 1,
            },
            0,
            "│",
            border_style,
        );
        put(
            buf,
            Rect {
                x: right_x,
                y,
                width: 1,
                height: 1,
            },
            0,
            "│",
            border_style,
        );
    }
    put(
        buf,
        Rect {
            x: left_x,
            y: bot_y,
            width: 1,
            height: 1,
        },
        0,
        "╰",
        border_style,
    );
    put(
        buf,
        Rect {
            x: left_x + 1,
            y: bot_y,
            width: frame_rect.width.saturating_sub(2),
            height: 1,
        },
        0,
        &top_fill,
        border_style,
    );
    put(
        buf,
        Rect {
            x: right_x,
            y: bot_y,
            width: 1,
            height: 1,
        },
        0,
        "╯",
        border_style,
    );

    let inner = Rect {
        x: area.x + 2,
        y: area.y + 1,
        width: area.width.saturating_sub(4),
        height: area.height.saturating_sub(2),
    };
    let room = usize::from(inner.width);
    let mut y = inner.y;
    let btn_y = area.bottom().saturating_sub(2);
    match confirm {
        PrConfirm::Merge {
            number,
            title,
            head,
            base,
            method,
            auto,
            auto_allowed,
            warning,
            ..
        } => {
            if y < btn_y {
                let summary = match method {
                    PrMergeMethod::Rebase => format!("Rebase {head} onto {base}"),
                    PrMergeMethod::Squash | PrMergeMethod::Merge => {
                        format!("Commit: {title} (#{number})")
                    }
                };
                put(
                    buf,
                    Rect {
                        y,
                        height: 1,
                        ..inner
                    },
                    0,
                    &truncate(&summary, room),
                    Style::new().fg(p.text),
                );
                y += 1;
            }
            if let Some(warn) = warning
                && y < btn_y
            {
                let text = format!("{} {warn}", icons.conflict);
                put(
                    buf,
                    Rect {
                        y,
                        height: 1,
                        ..inner
                    },
                    0,
                    &truncate(&text, room),
                    Style::new().fg(p.yellow),
                );
            }
            if *auto_allowed && let Some(auto_rect) = h.confirm_auto {
                let mark = if *auto { "[✓]" } else { "[ ]" };
                let label = format!("{mark} Auto-merge when checks pass (a)");
                let style = if *auto {
                    Style::new().fg(p.blue).add_modifier(Modifier::BOLD)
                } else {
                    Style::new().fg(p.subtext0)
                };
                put(buf, auto_rect, 0, &truncate(&label, room), style);
            }
        }
        PrConfirm::Action { detail, .. } => {
            if y < btn_y {
                put(
                    buf,
                    Rect {
                        y,
                        height: 1,
                        ..inner
                    },
                    0,
                    &truncate(detail, room),
                    Style::new().fg(p.text),
                );
            }
        }
        PrConfirm::ResolveConflicts { head, base, .. } => {
            if y < btn_y {
                let text = format!("Ask agent to merge {base} into {head} and resolve conflicts?");
                put(
                    buf,
                    Rect {
                        y,
                        height: 1,
                        ..inner
                    },
                    0,
                    &truncate(&text, room),
                    Style::new().fg(p.text),
                );
            }
        }
    }

    let compact = h.narrow || inner.width < 52;
    if let Some(yes_rect) = h.confirm_yes {
        let (fg, bg) = match confirm {
            PrConfirm::Merge {
                warning: Some(_),
                auto: false,
                ..
            } => (p.yellow, p.surface0),
            PrConfirm::Merge { auto: true, .. } => (p.blue, p.surface0),
            PrConfirm::Merge { .. } => (p.green, tints.added),
            PrConfirm::Action {
                action: PrLifecycleAction::Close,
                ..
            }
            | PrConfirm::ResolveConflicts { .. } => (p.red, tints.removed),
            PrConfirm::Action { .. } => (p.accent, p.surface0),
        };
        let style = Style::new().fg(fg).bg(bg).add_modifier(Modifier::BOLD);
        fill(buf, yes_rect, " ", style);
        put(
            buf,
            yes_rect,
            0,
            &truncate(
                &confirm_yes_label(confirm, compact),
                usize::from(yes_rect.width),
            ),
            style,
        );
    }
    if let Some(cancel_rect) = h.confirm_cancel {
        let style = Style::new().fg(p.subtext0).bg(p.surface0);
        fill(buf, cancel_rect, " ", style);
        put(buf, cancel_rect, 0, " Cancel ", style);
    }
    if let Some(method_rect) = h.confirm_method {
        let style = Style::new().fg(p.subtext0).bg(p.surface0);
        fill(buf, method_rect, " ", style);
        put(buf, method_rect, 0, " method ▾ ", style);
    }
}
