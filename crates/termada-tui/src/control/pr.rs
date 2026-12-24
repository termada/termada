//! Controller for the review panel's PR Preview tab: opening a PR from the
//! chat card or sidebar, switching between session PRs, scrolling Summary,
//! triaging Timeline feedback (send to agent / queue in Diff), and triggering
//! a confirmed `gh pr merge`.

use std::path::PathBuf;

use ratatui::layout::{Position, Rect};
use termada_proto::{
    Command, CommandError, DiffReply, DiffScope, DiffSide, KeyCode, KeyInput, LineRange, Mods,
    MouseButton, MouseKind, PaneId, PrCheckState, PrLifecycleAction, Query, QueryReply, SessionId,
    TrackedPr,
};

use super::panel::WHEEL;
use super::{After, Effect, QueryFor};
use crate::action::Action;
use crate::draw::panel::pr::{
    self as pr_draw, PrHit, PrScrollTarget, current_reply, pane_has_agent, same_pr_url,
};
use crate::menu::MenuTarget;
use crate::panel::{
    FeedbackItem, FeedbackKind, PanelTab, PrCodeRow, PrConfirm, PrPrimaryControl, PrSubTab, PrTab,
    allowed_methods, merge_warning, primary_control, selected_merge_method,
};
use crate::view::{ClientView, Overlay};

/// Returns all known PRs for `pane` as `(canonical_url, number, repo)`,
/// open PRs first, deduplicated by URL.
pub fn pr_list(view: &ClientView, pane: PaneId) -> Vec<(String, u64, String)> {
    let mut out: Vec<(String, u64, String, bool)> = Vec::new();
    let mut push = |url: String, number: u64, repo: String, open: bool| {
        if url.is_empty() {
            return;
        }
        if let Some(existing) = out.iter_mut().find(|(u, _, _, _)| same_pr_url(u, &url)) {
            if existing.1 == 0 {
                existing.1 = number;
            }
            if existing.2.is_empty() {
                existing.2 = repo;
            }
            existing.3 |= open;
        } else {
            out.push((url, number, repo, open));
        }
    };
    if let Some(pr) = view.facts.get(&pane).and_then(|f| f.pr()) {
        let tracked = TrackedPr::from_url(&pr.url, 0);
        let url = tracked
            .as_ref()
            .map_or_else(|| pr.url.clone(), |t| t.url.clone());
        let repo = tracked.map(|t| t.repo).unwrap_or_default();
        push(url, pr.number, repo, pr.state == "OPEN");
    }
    if let Some(session) = view.model.session_in(pane) {
        for pr in &session.prs {
            push(
                pr.url.clone(),
                pr.number,
                pr.repo.clone(),
                pr.state.as_deref() == Some("OPEN"),
            );
        }
    }
    out.sort_by_key(|(_, _, _, open)| !*open);
    out.into_iter().map(|(u, n, r, _)| (u, n, r)).collect()
}

/// Opens the review panel on the PR Preview tab for `pane`'s branch PR
/// (`url = None`) or a specific tracked PR (`url = Some(...)`), focused on
/// `sub_tab`, and requests fresh PR details from the daemon.
pub fn open(
    view: &mut ClientView,
    pane: PaneId,
    url: Option<String>,
    sub_tab: PrSubTab,
) -> Vec<Effect> {
    let mut effects = match view.panel() {
        Some(p) if p.pane == pane => Vec::new(),
        _ => super::panel::open_following(view, pane),
    };
    let (canonical_url, number, repo) = resolve_identity(view, pane, url.as_deref());
    let mut tab = PrTab::new(canonical_url.clone(), number, repo, sub_tab);

    // Sync immediately from any cached reply so opening feels instant.
    let cached = {
        let facts = view.facts.get(&pane);
        match (facts, canonical_url.is_empty()) {
            (Some(f), true) => f.pr().cloned(),
            (Some(f), false) => f
                .pr()
                .filter(|p| same_pr_url(&p.url, &canonical_url))
                .or_else(|| {
                    f.tracked_prs
                        .iter()
                        .find(|(u, _)| same_pr_url(u, &canonical_url))
                        .and_then(|(_, entry)| entry.reply.as_ref()?.pr.as_ref())
                })
                .cloned(),
            _ => None,
        }
    };
    if let Some(pr) = &cached {
        tab.sync_from(pr);
    }

    if let Some(panel) = view.panel_mut() {
        panel.pr = Some(tab);
        panel.tab = PanelTab::PullRequest;
        panel.focused = true;
    }

    effects.extend(fetch_pr(view, pane, canonical_url));
    if sub_tab == PrSubTab::Code {
        effects.extend(ensure_diff(view, pane));
    }
    effects
}

fn resolve_identity(view: &ClientView, pane: PaneId, url: Option<&str>) -> (String, u64, String) {
    if let Some(raw) = url {
        if let Some(t) = TrackedPr::from_url(raw, 0) {
            return (t.url, t.number, t.repo);
        }
        return (raw.to_owned(), 0, String::new());
    }
    if let Some(pr) = view.facts.get(&pane).and_then(|f| f.pr()) {
        if let Some(t) = TrackedPr::from_url(&pr.url, 0) {
            return (t.url, pr.number, t.repo);
        }
        return (pr.url.clone(), pr.number, String::new());
    }
    (String::new(), 0, String::new())
}

/// How often an open PR Preview re-checks GitHub while the PR is still open.
const PR_OPEN_REFRESH_MS: i64 = 15_000;

/// How often an open PR Preview re-checks GitHub once merged or closed.
const PR_SETTLED_REFRESH_MS: i64 = 60_000;

/// Timeout after which an in-flight PR refresh is considered stale and retried.
const PR_STALE_MS: i64 = 30_000;

/// Fetches the currently inspected PR's latest details from `pane`'s daemon.
/// Always queries by canonical URL when known so branch switches, deleted
/// branches, or merged PRs never return stale branch lookups.
pub fn fetch_pr(view: &mut ClientView, pane: PaneId, url: String) -> Vec<Effect> {
    let now = view.now_ms;
    let canonical = if url.is_empty() {
        String::new()
    } else {
        TrackedPr::from_url(&url, 0).map_or(url, |t| t.url)
    };
    let f = view.facts.entry(pane).or_default();
    if canonical.is_empty() {
        f.pull_request.loading = true;
        f.pull_request.asked_ms = now;
        vec![Effect::Query(
            Query::PullRequest { pane },
            QueryFor::PullRequest { pane },
        )]
    } else {
        let entry = f.tracked_prs.entry(canonical.clone()).or_default();
        entry.loading = true;
        entry.asked_ms = now;
        vec![Effect::Query(
            Query::PullRequestByUrl {
                pane,
                url: canonical.clone(),
            },
            QueryFor::TrackedPullRequest {
                pane,
                url: canonical,
            },
        )]
    }
}

/// Auto-refreshes an open PR Preview tab on a timer so external merges,
/// closes, reviews, and check transitions show up without closing the panel.
pub fn tick(view: &mut ClientView) -> Vec<Effect> {
    let Some(panel) = view.panel().filter(|p| p.tab == PanelTab::PullRequest) else {
        return Vec::new();
    };
    let Some(pr_tab) = panel.pr.as_ref() else {
        return Vec::new();
    };
    if pr_tab.checks.is_some() {
        return super::checks::tick(view);
    }
    let pane = panel.pane;
    let url = pr_tab.url.clone();
    let now = view.now_ms;
    let settled = current_reply(view, panel)
        .and_then(|r| r.pr.as_ref())
        .is_some_and(|pr| pr.state != "OPEN");
    let every = if settled {
        PR_SETTLED_REFRESH_MS
    } else {
        PR_OPEN_REFRESH_MS
    };
    let (loading, asked_ms) = view.facts.get(&pane).map_or((false, 0), |facts| {
        if url.is_empty() {
            (facts.pull_request.loading, facts.pull_request.asked_ms)
        } else {
            facts
                .tracked_prs
                .get(&url)
                .or_else(|| {
                    facts
                        .tracked_prs
                        .iter()
                        .find(|(u, _)| same_pr_url(u, &url))
                        .map(|(_, f)| f)
                })
                .map_or((false, 0), |f| (f.loading, f.asked_ms))
        }
    });
    let since = now - asked_ms;
    if since >= every && (!loading || since >= PR_STALE_MS) {
        fetch_pr(view, pane, url)
    } else {
        Vec::new()
    }
}

/// Reacts to daemon `SessionPrUpdated` / `SessionPrRedirected` events across
/// all open panels (including background tabs) so PR Previews refresh when the
/// background watcher notices a state, review, title, or check change.
pub fn on_pr_event(
    view: &mut ClientView,
    session: SessionId,
    old_url: Option<&str>,
    pr: &TrackedPr,
) -> Vec<Effect> {
    let matches: Vec<(termada_proto::TabId, PaneId, bool)> = view
        .panels
        .iter()
        .filter_map(|(&tab_id, panel)| {
            if view.model.session_in(panel.pane).map(|s| s.id) != Some(session) {
                return None;
            }
            let tab = panel.pr.as_ref()?;
            if !tab.url.is_empty() && same_pr_url(&tab.url, &pr.url) {
                return Some((tab_id, panel.pane, false));
            }
            if let Some(old) = old_url
                && !tab.url.is_empty()
                && same_pr_url(&tab.url, old)
            {
                return Some((tab_id, panel.pane, true));
            }
            if tab.url.is_empty() && tab.number > 0 && tab.number == pr.number {
                return Some((tab_id, panel.pane, false));
            }
            None
        })
        .collect();
    let mut effects = Vec::new();
    for (tab_id, pane, redirected) in matches {
        if redirected && let Some(tab) = view.panels.get_mut(&tab_id).and_then(|p| p.pr.as_mut()) {
            tab.checks = None;
            tab.url = pr.url.clone();
            tab.number = pr.number;
            if !pr.repo.is_empty() {
                tab.repo = pr.repo.clone();
            }
        }
        let changed = view.panels.get(&tab_id).is_none_or(|panel| {
            let Some(cached) = current_reply(view, panel).and_then(|r| r.pr.as_ref()) else {
                return true;
            };
            let state_differs = pr
                .state
                .as_deref()
                .is_some_and(|state| state != cached.state);
            let review_differs = pr.review.is_some() && pr.review != cached.review;
            let title_differs = pr
                .title
                .as_deref()
                .is_some_and(|title| title != cached.title);
            let cached_failed = u16::try_from(
                cached
                    .checks
                    .iter()
                    .filter(|c| c.state == PrCheckState::Failed)
                    .count(),
            )
            .unwrap_or(u16::MAX);
            let cached_pending = u16::try_from(
                cached
                    .checks
                    .iter()
                    .filter(|c| c.state == PrCheckState::Pending)
                    .count(),
            )
            .unwrap_or(u16::MAX);
            let cached_passed = u16::try_from(
                cached
                    .checks
                    .iter()
                    .filter(|c| c.state == PrCheckState::Passed)
                    .count(),
            )
            .unwrap_or(u16::MAX);
            let checks_differ = pr.checks_failed != cached_failed
                || pr.checks_pending != cached_pending
                || pr.checks_passed != cached_passed;
            redirected || state_differs || review_differs || title_differs || checks_differ
        });
        if changed {
            effects.extend(fetch_pr(view, pane, pr.url.clone()));
        }
    }
    effects
}

/// Closes any open PR Preview for `url` on `session` when removed via API or
/// another client.
pub fn on_pr_removed(view: &mut ClientView, session: SessionId, url: &str) {
    let tab_ids: Vec<termada_proto::TabId> = view
        .panels
        .iter()
        .filter_map(|(&tab_id, panel)| {
            if view.model.session_in(panel.pane).map(|s| s.id) != Some(session) {
                return None;
            }
            let pr_tab = panel.pr.as_ref()?;
            (!pr_tab.url.is_empty() && same_pr_url(&pr_tab.url, url)).then_some(tab_id)
        })
        .collect();
    for tab_id in tab_ids {
        if let Some(panel) = view.panels.get_mut(&tab_id) {
            panel.pr = None;
            if panel.tab == PanelTab::PullRequest {
                panel.tab = PanelTab::Diff;
            }
        }
    }
}

/// Syncs any open PR Preview panel (active or background) when a `PullRequest`
/// or `TrackedPullRequest` query reply arrives for `pane`.
pub fn on_reply(view: &mut ClientView, pane: PaneId) {
    let tab_ids: Vec<termada_proto::TabId> = view
        .panels
        .iter()
        .filter(|(_, p)| p.pane == pane && p.pr.is_some())
        .map(|(&id, _)| id)
        .collect();
    for tab_id in tab_ids {
        let pr = view
            .panels
            .get(&tab_id)
            .and_then(|panel| current_reply(view, panel))
            .and_then(|r| r.pr.clone());
        if let Some(pr) = pr
            && let Some(pr_tab) = view.panels.get_mut(&tab_id).and_then(|p| p.pr.as_mut())
        {
            pr_tab.sync_from(&pr);
        }
    }
}

/// Handles a `Query::PullRequestDiff` answer for `pane` and `url`.
pub fn on_diff_reply(
    view: &mut ClientView,
    pane: PaneId,
    url: &str,
    result: Result<QueryReply, CommandError>,
) {
    let Some(panel) = view.panel_on(pane) else {
        return;
    };
    let Some(pr_tab) = panel.pr.as_mut() else {
        return;
    };
    if !same_pr_url(&pr_tab.url, url) {
        return;
    }
    let reply = match result {
        Ok(QueryReply::Diff(reply)) => reply,
        Ok(_) => return,
        Err(e) => DiffReply {
            problem: Some(e.to_string()),
            ..Default::default()
        },
    };
    pr_tab.code.show(reply);
}

/// Fetches `Query::PullRequestDiff` when the `Code` sub-tab has not loaded yet.
fn ensure_diff(view: &mut ClientView, pane: PaneId) -> Vec<Effect> {
    let url = view
        .panel()
        .filter(|p| p.pane == pane)
        .and_then(|p| {
            let t = p.pr.as_ref()?;
            if t.code.reply.is_some() || t.code.loading {
                return None;
            }
            if !t.url.is_empty() {
                Some(t.url.clone())
            } else {
                current_reply(view, p).and_then(|r| r.pr.as_ref().map(|pr| pr.url.clone()))
            }
        })
        .filter(|u| !u.is_empty());
    let Some(url) = url else {
        return Vec::new();
    };
    fetch_diff(view, pane, url)
}

/// Unconditionally fetches `Query::PullRequestDiff` for `url`.
fn fetch_diff(view: &mut ClientView, pane: PaneId, url: String) -> Vec<Effect> {
    if url.is_empty() {
        return Vec::new();
    }
    if let Some(t) = view.panel_on(pane).and_then(|p| p.pr.as_mut()) {
        t.code.loading = true;
    }
    vec![Effect::Query(
        Query::PullRequestDiff {
            pane,
            url: url.clone(),
        },
        QueryFor::PullRequestDiff { pane, url },
    )]
}

/// Handles completion of a PR job (`PrMerge` or `PrAction`): clears the busy
/// indicator, displays the result, and refreshes the PR state immediately.
pub fn on_merge_done(
    view: &mut ClientView,
    pane: PaneId,
    url: String,
    result: Result<String, String>,
) -> Vec<Effect> {
    if let Some(panel) = view.panel_on(pane)
        && let Some(pr_tab) = panel.pr.as_mut()
        && (pr_tab.url.is_empty() || same_pr_url(&pr_tab.url, &url))
    {
        pr_tab.merging = false;
    }
    match result {
        Ok(notice) => {
            view.tell(notice);
            fetch_pr(view, pane, url)
        }
        Err(why) => {
            view.message = Some(why);
            Vec::new()
        }
    }
}

/// Handles a key press while the PR Preview tab has focus. Returns `None` on
/// `Esc` so the panel controller can hand focus back to the pane (or close on
/// phone).
pub fn key(view: &mut ClientView, area: Rect, key: &KeyInput) -> Option<Vec<Effect>> {
    let ctrl = key.mods.contains(Mods::CTRL);
    let panel = view.panel()?;
    let pane = panel.pane;
    if panel.pr.as_ref()?.checks.is_some() {
        return Some(super::checks::key(view, key));
    }
    let pr_tab = panel.pr.clone()?;
    let sub_tab = pr_tab.sub_tab;

    if pr_tab.confirm.is_some() {
        return Some(confirm_key(view, area, pane, key));
    }

    if sub_tab == PrSubTab::Code && pr_tab.code.filtering {
        if let Some(code) = view
            .panel_mut()
            .and_then(|p| p.pr.as_mut())
            .map(|t| &mut t.code)
        {
            match key.code {
                KeyCode::Esc => {
                    code.filtering = false;
                    code.set_filter(String::new());
                }
                KeyCode::Enter => {
                    code.filtering = false;
                    if let Some(PrCodeRow::File(fi)) = code.rows.first().copied() {
                        code.unfold_and_jump(fi);
                    }
                }
                KeyCode::Backspace => {
                    let mut next = code.filter.clone();
                    next.pop();
                    code.set_filter(next);
                }
                KeyCode::Char('u') if ctrl => {
                    code.set_filter(String::new());
                }
                KeyCode::Char(c) if !ctrl => {
                    let mut next = code.filter.clone();
                    next.push(c);
                    code.set_filter(next);
                }
                _ => {}
            }
        }
        return Some(Vec::new());
    }

    match key.code {
        KeyCode::Esc => {
            if sub_tab == PrSubTab::Code && !pr_tab.code.filter.is_empty() {
                if let Some(code) = view
                    .panel_mut()
                    .and_then(|p| p.pr.as_mut())
                    .map(|t| &mut t.code)
                {
                    code.set_filter(String::new());
                }
                return Some(Vec::new());
            }
            return None;
        }
        KeyCode::Left | KeyCode::Char('h') if !ctrl => {
            return Some(set_sub_tab(view, pane, sub_tab.step(-1)));
        }
        KeyCode::Right | KeyCode::Char('l') if !ctrl => {
            return Some(set_sub_tab(view, pane, sub_tab.step(1)));
        }
        KeyCode::Char('c') if !ctrl => return Some(super::checks::open_first(view)),
        KeyCode::Char('[') => return Some(step_pr(view, pane, -1)),
        KeyCode::Char(']') => return Some(step_pr(view, pane, 1)),
        KeyCode::Char('r') if !ctrl => {
            let diff_url = if sub_tab == PrSubTab::Code {
                if !pr_tab.url.is_empty() {
                    pr_tab.url.clone()
                } else {
                    current_reply(view, panel)
                        .and_then(|r| r.pr.as_ref().map(|pr| pr.url.clone()))
                        .unwrap_or_default()
                }
            } else {
                String::new()
            };
            let mut effects = fetch_pr(view, pane, pr_tab.url);
            if sub_tab == PrSubTab::Code {
                effects.extend(fetch_diff(view, pane, diff_url));
            }
            return Some(effects);
        }
        KeyCode::Char('m') if !ctrl => {
            ask_merge(view, pane);
            return Some(Vec::new());
        }
        KeyCode::Char('M') => {
            let anchor = Position::new(area.right().saturating_sub(6), area.y + 1);
            open_pr_menu(view, MenuTarget::PrMergeMethods(pane), anchor);
            return Some(Vec::new());
        }
        KeyCode::Char('.') if !ctrl => {
            let anchor = Position::new(area.right().saturating_sub(4), area.y + 1);
            open_pr_menu(view, MenuTarget::PrActions(pane), anchor);
            return Some(Vec::new());
        }
        KeyCode::Char('o') if !ctrl => return Some(open_browser(view).into_iter().collect()),
        KeyCode::Char('e') if !ctrl => {
            let (scope, count) = pr_draw::current_details_count(view, panel, &pr_tab);
            if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
                t.toggle_all_details(scope, count);
            }
            return Some(Vec::new());
        }
        _ => {}
    }

    match sub_tab {
        PrSubTab::Summary => {
            let (max_scroll, page) = pr_draw::summary_scroll_bounds(view, area, panel, &pr_tab);
            let delta = match key.code {
                KeyCode::Down | KeyCode::Char('j') if !ctrl => Some(1isize),
                KeyCode::Up | KeyCode::Char('k') if !ctrl => Some(-1isize),
                KeyCode::PageDown | KeyCode::Char('d') if key.code == KeyCode::PageDown || ctrl => {
                    Some(isize::try_from(page).unwrap_or(10))
                }
                KeyCode::PageUp | KeyCode::Char('u') if key.code == KeyCode::PageUp || ctrl => {
                    Some(-isize::try_from(page).unwrap_or(10))
                }
                KeyCode::Char('g') | KeyCode::Home if !ctrl => {
                    if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
                        t.summary_scroll = 0;
                    }
                    None
                }
                KeyCode::Char('G') | KeyCode::End => {
                    if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
                        t.summary_scroll = max_scroll;
                    }
                    None
                }
                _ => None,
            };
            if let Some(d) = delta
                && let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut())
            {
                scroll_value(&mut t.summary_scroll, d, max_scroll);
            }
            Some(Vec::new())
        }
        PrSubTab::Timeline => {
            let visible = pr_tab.visible_indices();
            let last = visible.len().saturating_sub(1);
            let (max_scroll, page) = pr_draw::detail_scroll_bounds(view, area, panel, &pr_tab);
            match key.code {
                KeyCode::Down | KeyCode::Char('j') if !ctrl => {
                    if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut())
                        && t.cursor < last
                    {
                        t.cursor += 1;
                        t.detail_scroll = 0;
                    }
                }
                KeyCode::Up | KeyCode::Char('k') if !ctrl => {
                    if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut())
                        && t.cursor > 0
                    {
                        t.cursor -= 1;
                        t.detail_scroll = 0;
                    }
                }
                KeyCode::Char('J') => {
                    if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
                        scroll_value(&mut t.detail_scroll, 3, max_scroll);
                    }
                }
                KeyCode::Char('K') => {
                    if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
                        scroll_value(&mut t.detail_scroll, -3, max_scroll);
                    }
                }
                KeyCode::PageDown | KeyCode::Char('d') if key.code == KeyCode::PageDown || ctrl => {
                    if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
                        scroll_value(
                            &mut t.detail_scroll,
                            isize::try_from(page).unwrap_or(4),
                            max_scroll,
                        );
                    }
                }
                KeyCode::PageUp | KeyCode::Char('u') if key.code == KeyCode::PageUp || ctrl => {
                    if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
                        scroll_value(
                            &mut t.detail_scroll,
                            -isize::try_from(page).unwrap_or(4),
                            max_scroll,
                        );
                    }
                }
                KeyCode::Char('g') | KeyCode::Home if !ctrl => {
                    if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
                        t.detail_scroll = 0;
                    }
                }
                KeyCode::Char('G') | KeyCode::End => {
                    if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
                        t.detail_scroll = max_scroll;
                    }
                }
                KeyCode::Char(' ' | 'x') => {
                    if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
                        let cursor = t.cursor;
                        toggle_at(t, cursor);
                    }
                }
                KeyCode::Char('A') => {
                    if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
                        toggle_all_visible(t);
                    }
                }
                KeyCode::Char('a') => {
                    if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
                        toggle_show_all(t);
                    }
                }
                KeyCode::Enter | KeyCode::Char('s') => return Some(submit(view, true)),
                KeyCode::Char('Q') => return Some(submit(view, false)),
                _ => {}
            }
            Some(Vec::new())
        }
        PrSubTab::Code => {
            if key.code == KeyCode::Char('W') {
                view.review_wrap = !view.review_wrap;
                let wrap = view.review_wrap;
                for panel in view.panels.values_mut() {
                    panel.wrap = wrap;
                }
                return Some(Vec::new());
            }
            let panel_snap = panel.clone();
            let page = pr_draw::code_page_height(view, area, &panel_snap, &pr_tab);
            let half = (page / 2).max(1);
            let last = pr_tab.code.rows.len().saturating_sub(1);
            let move_target = match key.code {
                KeyCode::Down | KeyCode::Char('j') if !ctrl => Some(pr_tab.code.cursor + 1),
                KeyCode::Up | KeyCode::Char('k') if !ctrl => {
                    Some(pr_tab.code.cursor.saturating_sub(1))
                }
                KeyCode::PageDown => Some(pr_tab.code.cursor + page),
                KeyCode::PageUp => Some(pr_tab.code.cursor.saturating_sub(page)),
                KeyCode::Char('d') if ctrl => Some(pr_tab.code.cursor + half),
                KeyCode::Char('u') if ctrl => Some(pr_tab.code.cursor.saturating_sub(half)),
                KeyCode::Char('g') | KeyCode::Home if !ctrl => Some(0),
                KeyCode::Char('G') | KeyCode::End => Some(last),
                KeyCode::Char('n') => (pr_tab.code.cursor + 1..pr_tab.code.rows.len())
                    .find(|&i| matches!(pr_tab.code.rows[i], PrCodeRow::File(_))),
                KeyCode::Char('N') => (0..pr_tab.code.cursor)
                    .rev()
                    .find(|&i| matches!(pr_tab.code.rows[i], PrCodeRow::File(_))),
                _ => None,
            };
            if let Some(target) = move_target {
                let target = target.min(last);
                let scroll = pr_draw::code_scroll_to_fit(view, area, &panel_snap, &pr_tab, target);
                if let Some(code) = view
                    .panel_mut()
                    .and_then(|p| p.pr.as_mut())
                    .map(|t| &mut t.code)
                {
                    code.move_to_with_scroll(target, scroll);
                }
                return Some(Vec::new());
            }
            if let Some(code) = view
                .panel_mut()
                .and_then(|p| p.pr.as_mut())
                .map(|t| &mut t.code)
            {
                match key.code {
                    KeyCode::Char('/') if !ctrl => {
                        code.filtering = true;
                    }
                    KeyCode::Enter => {
                        let file = code.rows.get(code.cursor).map_or(code.file, |r| r.file());
                        code.toggle_fold(file);
                    }
                    KeyCode::Char('z') if !ctrl => {
                        code.toggle_all_folds();
                    }
                    KeyCode::Char('v') if !ctrl => {
                        let file = code.rows.get(code.cursor).map_or(code.file, |r| r.file());
                        if code.toggle_viewed(file)
                            && let Some(next) = (code.cursor + 1..code.rows.len())
                                .find(|&i| matches!(code.rows[i], PrCodeRow::File(_)))
                        {
                            code.move_to(next, page);
                        }
                    }
                    _ => {}
                }
            }
            Some(Vec::new())
        }
    }
}

/// Handles a mouse event inside the PR Preview body `area`.
pub fn mouse(view: &mut ClientView, area: Rect, at: Position, kind: MouseKind) -> Vec<Effect> {
    if view
        .panel()
        .and_then(|p| p.pr.as_ref())
        .is_some_and(|pr| pr.checks.is_some())
    {
        return super::checks::mouse(view, area, at, kind);
    }
    let Some(panel) = view.panel().cloned() else {
        return Vec::new();
    };
    let Some(pr_tab) = panel.pr.clone() else {
        return Vec::new();
    };
    let pane = panel.pane;

    match kind {
        MouseKind::ScrollUp | MouseKind::ScrollDown => {
            let step = if kind == MouseKind::ScrollUp {
                -isize::try_from(WHEEL).unwrap_or(3)
            } else {
                isize::try_from(WHEEL).unwrap_or(3)
            };
            match pr_draw::scroll_target(view, area, &panel, &pr_tab, at) {
                PrScrollTarget::Summary => {
                    let (max_scroll, _) =
                        pr_draw::summary_scroll_bounds(view, area, &panel, &pr_tab);
                    if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
                        scroll_value(&mut t.summary_scroll, step, max_scroll);
                    }
                }
                PrScrollTarget::List => {
                    let last = pr_tab.visible_indices().len().saturating_sub(1);
                    if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
                        let next = if step < 0 {
                            t.cursor.saturating_sub(1)
                        } else {
                            (t.cursor + 1).min(last)
                        };
                        if next != t.cursor {
                            t.cursor = next;
                            t.detail_scroll = 0;
                        }
                    }
                }
                PrScrollTarget::Detail => {
                    let (max_scroll, _) =
                        pr_draw::detail_scroll_bounds(view, area, &panel, &pr_tab);
                    if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
                        scroll_value(&mut t.detail_scroll, step, max_scroll);
                    }
                }
                PrScrollTarget::Code => {
                    let page = pr_draw::code_page_height(view, area, &panel, &pr_tab);
                    if let Some(code) = view
                        .panel_mut()
                        .and_then(|p| p.pr.as_mut())
                        .map(|t| &mut t.code)
                    {
                        let max_scroll = code.rows.len().saturating_sub(page);
                        scroll_value(&mut code.scroll, step, max_scroll);
                        if code.cursor < code.scroll {
                            code.move_to(code.scroll, page);
                        } else if code.cursor >= code.scroll + page {
                            code.move_to(code.scroll + page - 1, page);
                        }
                    }
                }
                PrScrollTarget::CodeTree => {
                    let max_scroll = pr_draw::code_tree_max_scroll(view, area, &panel, &pr_tab);
                    if let Some(code) = view
                        .panel_mut()
                        .and_then(|p| p.pr.as_mut())
                        .map(|t| &mut t.code)
                    {
                        scroll_value(&mut code.tree_scroll, step, max_scroll);
                    }
                }
            }
            Vec::new()
        }
        MouseKind::Down(MouseButton::Left) => {
            if let Some(p) = view.panel_mut() {
                p.focused = true;
            }
            match pr_draw::hit(view, area, &panel, &pr_tab, at) {
                PrHit::OpenBrowser => pr_url_for(view).map(Effect::Open).into_iter().collect(),
                PrHit::OpenItem => open_browser(view).into_iter().collect(),
                PrHit::Check(target) => super::checks::open(view, target),
                PrHit::OpenUrl(url) => vec![Effect::Open(url)],
                PrHit::ToggleDetails { item, block } => {
                    if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
                        t.toggle_detail(item, block);
                    }
                    Vec::new()
                }
                PrHit::PrevPr => step_pr(view, pane, -1),
                PrHit::NextPr => step_pr(view, pane, 1),
                PrHit::Merge => {
                    ask_merge(view, pane);
                    Vec::new()
                }
                PrHit::MergeMenu(rect) => {
                    open_pr_menu(
                        view,
                        MenuTarget::PrMergeMethods(pane),
                        Position::new(rect.x, rect.bottom()),
                    );
                    Vec::new()
                }
                PrHit::MoreMenu(rect) => {
                    open_pr_menu(
                        view,
                        MenuTarget::PrActions(pane),
                        Position::new(rect.x, rect.bottom()),
                    );
                    Vec::new()
                }
                PrHit::ConfirmYes => run_confirm(view, pane),
                PrHit::ConfirmCancel => {
                    if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
                        t.confirm = None;
                    }
                    Vec::new()
                }
                PrHit::ConfirmToggleAuto => {
                    if let Some(PrConfirm::Merge {
                        auto,
                        auto_allowed: true,
                        ..
                    }) = view
                        .panel_mut()
                        .and_then(|p| p.pr.as_mut())
                        .and_then(|t| t.confirm.as_mut())
                    {
                        *auto = !*auto;
                    }
                    Vec::new()
                }
                PrHit::ConfirmMethodMenu(rect) => {
                    open_pr_menu(
                        view,
                        MenuTarget::PrMergeMethods(pane),
                        Position::new(rect.x, rect.bottom()),
                    );
                    Vec::new()
                }
                PrHit::Refresh => {
                    let mut effects = fetch_pr(view, pane, pr_tab.url.clone());
                    if pr_tab.sub_tab == PrSubTab::Code {
                        let url = if !pr_tab.url.is_empty() {
                            pr_tab.url
                        } else {
                            current_reply(view, &panel)
                                .and_then(|r| r.pr.as_ref().map(|pr| pr.url.clone()))
                                .unwrap_or_default()
                        };
                        effects.extend(fetch_diff(view, pane, url));
                    }
                    effects
                }
                PrHit::SubTab(sub) => set_sub_tab(view, pane, sub),
                PrHit::Checkbox(i) => {
                    if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
                        if t.cursor != i {
                            t.cursor = i;
                            t.detail_scroll = 0;
                        }
                        toggle_at(t, i);
                    }
                    Vec::new()
                }
                PrHit::Row(i) => {
                    if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
                        if t.cursor == i {
                            toggle_at(t, i);
                        } else {
                            t.cursor = i;
                            t.detail_scroll = 0;
                        }
                    }
                    Vec::new()
                }
                PrHit::Send => submit(view, true),
                PrHit::Queue => submit(view, false),
                PrHit::ToggleAll => {
                    if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
                        toggle_show_all(t);
                    }
                    Vec::new()
                }
                PrHit::Code(hit) => {
                    let page = pr_draw::code_page_height(view, area, &panel, &pr_tab);
                    if let Some(code) = view
                        .panel_mut()
                        .and_then(|p| p.pr.as_mut())
                        .map(|t| &mut t.code)
                    {
                        match hit {
                            pr_draw::CodeHit::ToggleAllFolds => {
                                code.toggle_all_folds();
                            }
                            pr_draw::CodeHit::FocusFilter => {
                                code.filtering = true;
                            }
                            pr_draw::CodeHit::ClearFilter => {
                                code.filtering = false;
                                code.set_filter(String::new());
                            }
                            pr_draw::CodeHit::TreeFile(fi) => {
                                code.unfold_and_jump(fi);
                            }
                            pr_draw::CodeHit::TreeFolder(dir) => {
                                code.toggle_dir_fold(dir);
                            }
                            pr_draw::CodeHit::FoldFile {
                                file,
                                was_sticky,
                                screen_offset,
                            } => {
                                code.toggle_fold_stable(file, was_sticky, screen_offset);
                            }
                            pr_draw::CodeHit::PrevFile(file) => {
                                if let Some(pos) =
                                    code.rows.iter().position(|r| *r == PrCodeRow::File(file))
                                    && let Some(prev_fi) = (0..pos).rev().find_map(|i| {
                                        if let PrCodeRow::File(fi) = code.rows[i] {
                                            Some(fi)
                                        } else {
                                            None
                                        }
                                    })
                                {
                                    code.unfold_and_jump(prev_fi);
                                }
                            }
                            pr_draw::CodeHit::NextFile(file) => {
                                if let Some(pos) =
                                    code.rows.iter().position(|r| *r == PrCodeRow::File(file))
                                    && let Some(next_fi) =
                                        (pos + 1..code.rows.len()).find_map(|i| {
                                            if let PrCodeRow::File(fi) = code.rows[i] {
                                                Some(fi)
                                            } else {
                                                None
                                            }
                                        })
                                {
                                    code.unfold_and_jump(next_fi);
                                }
                            }
                            pr_draw::CodeHit::BodyRow(row) => {
                                code.move_to(row, page);
                            }
                            pr_draw::CodeHit::Inside => {}
                        }
                    }
                    Vec::new()
                }
                PrHit::Inside => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}

fn set_sub_tab(view: &mut ClientView, pane: PaneId, sub: PrSubTab) -> Vec<Effect> {
    if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
        t.sub_tab = sub;
    }
    if sub == PrSubTab::Code {
        ensure_diff(view, pane)
    } else {
        Vec::new()
    }
}

fn step_pr(view: &mut ClientView, pane: PaneId, step: isize) -> Vec<Effect> {
    let list = pr_list(view, pane);
    if list.len() <= 1 {
        return Vec::new();
    }
    let Some((cur_url, cur_num, sub_tab)) = view
        .panel()
        .and_then(|p| p.pr.as_ref())
        .map(|t| (t.url.clone(), t.number, t.sub_tab))
    else {
        return Vec::new();
    };
    let at = list
        .iter()
        .position(|(u, n, _)| (!cur_url.is_empty() && same_pr_url(u, &cur_url)) || *n == cur_num)
        .unwrap_or(0);
    let len = list.len().cast_signed();
    let next = (at.cast_signed() + step).rem_euclid(len).cast_unsigned();
    let (next_url, _, _) = &list[next];
    open(view, pane, Some(next_url.clone()), sub_tab)
}

fn open_pr_menu(view: &mut ClientView, target: MenuTarget, at: Position) {
    if crate::menu::items(view, target).is_empty() {
        return;
    }
    view.overlay = Some(Overlay::Menu {
        target,
        at,
        cursor: vec![0],
    });
}

/// Runs a PR Preview menu action (`PrSetMergeMethod`, `PrAutoMerge`,
/// `PrLifecycle`, `PrCopyUrl`, `PrOpenBrowser`, `PrResolveConflicts`).
pub(super) fn dispatch_action(view: &mut ClientView, action: Action) -> Vec<Effect> {
    let Some(panel) = view.panel() else {
        return Vec::new();
    };
    let pane = panel.pane;
    match action {
        Action::PrSetMergeMethod(method) => {
            view.last_pr_merge_method = Some(method);
            if let Some(PrConfirm::Merge { method: cur, .. }) = view
                .panel_mut()
                .and_then(|p| p.pr.as_mut())
                .and_then(|t| t.confirm.as_mut())
            {
                *cur = method;
            }
            view.tell(format!("merge method: {}", method.label()));
            Vec::new()
        }
        Action::PrAutoMerge => {
            open_merge_prompt(view, pane, true);
            Vec::new()
        }
        Action::PrLifecycle(lifecycle) => {
            ask_lifecycle_action(view, pane, lifecycle);
            Vec::new()
        }
        Action::PrCopyUrl => match pr_url_for(view) {
            Some(url) => {
                view.tell("copied pull request URL");
                vec![Effect::Clipboard(url)]
            }
            None => Vec::new(),
        },
        Action::PrOpenBrowser => pr_url_for(view).map(Effect::Open).into_iter().collect(),
        Action::PrResolveConflicts => {
            ask_resolve_conflicts(view, pane);
            Vec::new()
        }
        Action::PrRemoveFromChat => remove_from_chat(view, pane),
        _ => Vec::new(),
    }
}

fn remove_from_chat(view: &mut ClientView, pane: PaneId) -> Vec<Effect> {
    let Some(url) = pr_url_for(view) else {
        return Vec::new();
    };
    let (number, sub_tab) = view
        .panel()
        .and_then(|p| p.pr.as_ref())
        .map_or((0, PrSubTab::Summary), |t| (t.number, t.sub_tab));
    let next_url = pr_list(view, pane)
        .into_iter()
        .find(|(u, _, _)| !same_pr_url(u, &url))
        .map(|(u, _, _)| u);
    let mut effects = vec![Effect::Command(
        Command::SessionRemovePr { pane, url },
        After::Nothing,
    )];
    if let Some(other) = next_url {
        effects.extend(open(view, pane, Some(other), sub_tab));
    } else if let Some(panel) = view.panel_mut() {
        panel.pr = None;
        panel.tab = PanelTab::Diff;
    }
    if number > 0 {
        view.tell(format!("removed #{number} from this chat"));
    } else {
        view.tell("removed pull request from this chat");
    }
    effects
}

fn pr_url_for(view: &ClientView) -> Option<String> {
    let panel = view.panel()?;
    let pr_tab = panel.pr.as_ref()?;
    current_reply(view, panel)
        .and_then(|r| r.pr.as_ref().map(|p| p.url.clone()))
        .or_else(|| (!pr_tab.url.is_empty()).then(|| pr_tab.url.clone()))
}

fn ask_merge(view: &mut ClientView, pane: PaneId) {
    let Some(panel) = view.panel() else {
        return;
    };
    let Some(pr_tab) = panel.pr.as_ref() else {
        return;
    };
    if pr_tab.merging {
        return;
    }
    let Some(pr) = current_reply(view, panel).and_then(|r| r.pr.clone()) else {
        return;
    };
    match primary_control(&pr) {
        PrPrimaryControl::Merged | PrPrimaryControl::Closed => {
            view.message = Some(format!(
                "pull request #{} is already {}",
                pr.number,
                pr.state.to_lowercase()
            ));
        }
        PrPrimaryControl::Conflicts => ask_resolve_conflicts(view, pane),
        PrPrimaryControl::Ready => ask_lifecycle_action(view, pane, PrLifecycleAction::Ready),
        PrPrimaryControl::AutoMergeArmed(_) => {
            ask_lifecycle_action(view, pane, PrLifecycleAction::DisableAutoMerge);
        }
        ctrl @ (PrPrimaryControl::Merge
        | PrPrimaryControl::EnableAutoMerge
        | PrPrimaryControl::BlockedMerge) => {
            open_merge_prompt(view, pane, ctrl == PrPrimaryControl::EnableAutoMerge);
        }
    }
}

fn confirm_key(view: &mut ClientView, area: Rect, pane: PaneId, key: &KeyInput) -> Vec<Effect> {
    match key.code {
        KeyCode::Enter | KeyCode::Char('y' | 'Y') => {
            let visible = view.panel().is_some_and(|panel| {
                panel
                    .pr
                    .as_ref()
                    .is_some_and(|pr_tab| pr_draw::confirm_visible(view, area, panel, pr_tab))
            });
            if !visible {
                view.message = Some("enlarge the review panel to confirm (Esc cancels)".into());
                return Vec::new();
            }
            run_confirm(view, pane)
        }
        KeyCode::Esc | KeyCode::Char('n' | 'N') => {
            if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
                t.confirm = None;
            }
            Vec::new()
        }
        KeyCode::Char('a') => {
            if let Some(PrConfirm::Merge {
                auto,
                auto_allowed: true,
                ..
            }) = view
                .panel_mut()
                .and_then(|p| p.pr.as_mut())
                .and_then(|t| t.confirm.as_mut())
            {
                *auto = !*auto;
            }
            Vec::new()
        }
        KeyCode::Char('M') => {
            let anchor = Position::new(area.right().saturating_sub(6), area.y + 5);
            open_pr_menu(view, MenuTarget::PrMergeMethods(pane), anchor);
            Vec::new()
        }
        KeyCode::Char(c @ ('s' | 'm' | 'b')) => {
            let want = match c {
                's' => termada_proto::PrMergeMethod::Squash,
                'm' => termada_proto::PrMergeMethod::Merge,
                _ => termada_proto::PrMergeMethod::Rebase,
            };
            let switched = if let Some(PrConfirm::Merge {
                method, methods, ..
            }) = view
                .panel_mut()
                .and_then(|p| p.pr.as_mut())
                .and_then(|t| t.confirm.as_mut())
                && methods.contains(&want)
            {
                *method = want;
                true
            } else {
                false
            };
            if switched {
                view.last_pr_merge_method = Some(want);
            }
            Vec::new()
        }
        _ => Vec::new(),
    }
}

fn run_confirm(view: &mut ClientView, pane: PaneId) -> Vec<Effect> {
    let Some(confirm) = view
        .panel_mut()
        .and_then(|p| p.pr.as_mut())
        .and_then(|t| t.confirm.take())
    else {
        return Vec::new();
    };
    match confirm {
        PrConfirm::Merge {
            url,
            method,
            auto,
            head_oid,
            ..
        } => {
            view.last_pr_merge_method = Some(method);
            if let Some(t) = view.panel_on(pane).and_then(|p| p.pr.as_mut()) {
                t.merging = true;
            }
            vec![Effect::PrMerge {
                pane,
                url,
                method,
                auto,
                expected_head_oid: head_oid,
            }]
        }
        PrConfirm::Action { url, action, .. } => {
            if let Some(t) = view.panel_on(pane).and_then(|p| p.pr.as_mut()) {
                t.merging = true;
            }
            vec![Effect::PrAction { pane, url, action }]
        }
        PrConfirm::ResolveConflicts {
            number, head, base, ..
        } => send_resolve_conflicts(view, pane, number, &base, &head),
    }
}

fn open_merge_prompt(view: &mut ClientView, _pane: PaneId, force_auto: bool) {
    let Some(panel) = view.panel() else {
        return;
    };
    let Some(pr_tab) = panel.pr.as_ref() else {
        return;
    };
    if pr_tab.merging {
        return;
    }
    if !force_auto && matches!(pr_tab.confirm, Some(PrConfirm::Merge { .. })) {
        if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
            t.confirm = None;
        }
        return;
    }
    let Some(pr) = current_reply(view, panel).and_then(|r| r.pr.clone()) else {
        return;
    };
    if pr.state != "OPEN" || pr.draft || pr.mergeable.as_deref() == Some("CONFLICTING") {
        return;
    }
    let methods = allowed_methods(&pr);
    let method = selected_merge_method(&pr, view.last_pr_merge_method);
    let auto = force_auto && pr.auto_merge_allowed;
    let warning = merge_warning(&pr);
    if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
        t.confirm = Some(PrConfirm::Merge {
            url: pr.url,
            number: pr.number,
            title: pr.title,
            head: pr.head,
            base: pr.base,
            head_oid: pr.head_oid,
            method,
            methods,
            auto,
            auto_allowed: pr.auto_merge_allowed,
            warning,
        });
    }
}

fn ask_lifecycle_action(view: &mut ClientView, _pane: PaneId, action: PrLifecycleAction) {
    let Some(panel) = view.panel() else {
        return;
    };
    let Some(pr_tab) = panel.pr.as_ref() else {
        return;
    };
    if pr_tab.merging {
        return;
    }
    let Some(pr) = current_reply(view, panel).and_then(|r| r.pr.clone()) else {
        return;
    };
    let detail = match action {
        PrLifecycleAction::Ready => format!("Mark #{} ready for review? {}", pr.number, pr.title),
        PrLifecycleAction::ConvertToDraft => {
            format!("Convert #{} to draft? {}", pr.number, pr.title)
        }
        PrLifecycleAction::UpdateBranch => {
            format!("Update {} from {} on #{}?", pr.head, pr.base, pr.number)
        }
        PrLifecycleAction::DisableAutoMerge => {
            format!("Disable auto-merge on #{}? {}", pr.number, pr.title)
        }
        PrLifecycleAction::Close => format!("Close #{} without merging? {}", pr.number, pr.title),
        PrLifecycleAction::Reopen => format!("Reopen #{}? {}", pr.number, pr.title),
    };
    if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
        t.confirm = Some(PrConfirm::Action {
            url: pr.url,
            number: pr.number,
            action,
            detail,
        });
    }
}

fn ask_resolve_conflicts(view: &mut ClientView, pane: PaneId) {
    let Some(panel) = view.panel() else {
        return;
    };
    let Some(pr) = current_reply(view, panel).and_then(|r| r.pr.clone()) else {
        return;
    };
    if !pane_has_agent(view, pane) {
        view.message = Some(format!(
            "pull request #{} has merge conflicts; resolve them before merging",
            pr.number
        ));
        return;
    }
    if let Some(t) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
        t.confirm = Some(PrConfirm::ResolveConflicts {
            number: pr.number,
            head: pr.head,
            base: pr.base,
        });
    }
}

/// Queues a conflict-resolution request onto `pane`'s agent session and sends
/// it immediately.
pub(super) fn send_resolve_conflicts(
    view: &mut ClientView,
    pane: PaneId,
    number: u64,
    base: &str,
    head: &str,
) -> Vec<Effect> {
    let Some(session) = view
        .model
        .session_in(pane)
        .filter(|s| s.agent.is_some())
        .map(|s| s.id)
    else {
        view.message = Some("no agent session in this pane".into());
        return Vec::new();
    };
    let top = view
        .panel()
        .filter(|p| p.pane == pane)
        .and_then(|p| current_reply(view, p).and_then(|r| r.top.clone()))
        .or_else(|| view.model.panes.get(&pane).map(|p| p.cwd.clone()));
    let Some(top) = top else {
        view.message = Some("the pane is not in a git repository".into());
        return Vec::new();
    };
    let text = format!(
        "Pull request #{number} has merge conflicts between {head} and {base}. \
         Fetch {base}, resolve the merge conflicts cleanly, run checks, and summarize what you changed."
    );
    view.tell(format!("sent conflict resolution for #{number} to agent"));
    vec![
        Effect::Command(
            Command::CommentAdd {
                session,
                scope: DiffScope::Branch,
                top,
                path: PathBuf::new(),
                lines: None,
                excerpt: Vec::new(),
                text,
            },
            After::Nothing,
        ),
        Effect::Command(Command::CommentSend { session }, After::Nothing),
    ]
}

fn open_browser(view: &ClientView) -> Option<Effect> {
    let panel = view.panel()?;
    let pr_tab = panel.pr.as_ref()?;
    let url = if pr_tab.sub_tab == PrSubTab::Timeline {
        pr_tab
            .current()
            .and_then(|i| i.url.clone())
            .or_else(|| {
                current_reply(view, panel).and_then(|r| r.pr.as_ref().map(|p| p.url.clone()))
            })
            .or_else(|| (!pr_tab.url.is_empty()).then(|| pr_tab.url.clone()))
    } else {
        current_reply(view, panel)
            .and_then(|r| r.pr.as_ref().map(|p| p.url.clone()))
            .or_else(|| (!pr_tab.url.is_empty()).then(|| pr_tab.url.clone()))
    }?;
    Some(Effect::Open(url))
}

fn scroll_value(cur: &mut usize, delta: isize, max_scroll: usize) {
    let base = (*cur).min(max_scroll);
    *cur = if delta >= 0 {
        base.saturating_add(delta.unsigned_abs()).min(max_scroll)
    } else {
        base.saturating_sub(delta.unsigned_abs())
    };
}

fn toggle_at(state: &mut PrTab, visible_index: usize) {
    let visible = state.visible_indices();
    if let Some(&item_index) = visible.get(visible_index)
        && let Some(item) = state.items.get_mut(item_index)
    {
        item.checked = !item.checked;
    }
}

fn toggle_all_visible(state: &mut PrTab) {
    let visible = state.visible_indices();
    if visible.is_empty() {
        return;
    }
    let all_checked = visible.iter().all(|&i| state.items[i].checked);
    let next = !all_checked;
    for i in visible {
        state.items[i].checked = next;
    }
}

fn toggle_show_all(state: &mut PrTab) {
    let current = state.visible_indices().get(state.cursor).copied();
    state.show_all = !state.show_all;
    let visible = state.visible_indices();
    state.cursor = current
        .and_then(|idx| visible.iter().position(|&i| i == idx))
        .unwrap_or_else(|| state.cursor.min(visible.len().saturating_sub(1)));
    state.detail_scroll = 0;
}

/// Queues checked Timeline items onto the pane's agent session, and either
/// sends them immediately (`send_now = true`) or switches to the Diff tab
/// (`send_now = false`).
fn submit(view: &mut ClientView, send_now: bool) -> Vec<Effect> {
    let Some(panel) = view.panel() else {
        return Vec::new();
    };
    let pane = panel.pane;
    let Some(pr_tab) = panel.pr.as_ref() else {
        return Vec::new();
    };
    let Some(session) = view
        .model
        .session_in(pane)
        .filter(|s| s.agent.is_some())
        .map(|s| s.id)
    else {
        view.message = Some("no agent session in this pane".into());
        return Vec::new();
    };
    let top = current_reply(view, panel)
        .and_then(|r| r.top.clone())
        .or_else(|| view.model.panes.get(&pane).map(|p| p.cwd.clone()));
    let Some(top) = top else {
        view.message = Some("the pane is not in a git repository".into());
        return Vec::new();
    };
    let chosen: Vec<FeedbackItem> = pr_tab
        .items
        .iter()
        .filter(|item| item.checked && (pr_tab.show_all || !item.is_settled()))
        .cloned()
        .collect();
    if chosen.is_empty() {
        view.message = Some("select at least one item first".into());
        return Vec::new();
    }
    let count = chosen.len();
    let mut effects: Vec<Effect> = chosen
        .iter()
        .map(|item| {
            let (path, lines, excerpt, text) = to_comment(item);
            Effect::Command(
                Command::CommentAdd {
                    session,
                    scope: DiffScope::Branch,
                    top: top.clone(),
                    path,
                    lines,
                    excerpt,
                    text,
                },
                After::Nothing,
            )
        })
        .collect();
    if send_now {
        if let Some(pr_tab) = view.panel_mut().and_then(|p| p.pr.as_mut()) {
            let show_all = pr_tab.show_all;
            for item in &mut pr_tab.items {
                if item.checked && (show_all || !item.is_settled()) {
                    item.checked = false;
                }
            }
        }
        view.tell(format!("sent {count} to the agent's queue"));
        effects.push(Effect::Command(
            Command::CommentSend { session },
            After::Nothing,
        ));
    } else {
        view.tell(format!("queued {count} in Diff — press S to send"));
        effects.extend(super::panel::open_scope(view, pane, DiffScope::Branch));
    }
    effects
}

fn to_comment(item: &FeedbackItem) -> (PathBuf, Option<LineRange>, Vec<String>, String) {
    match &item.kind {
        FeedbackKind::Check { name } => {
            let text = match &item.url {
                Some(url) => format!("The check {name} failed: {url}"),
                None => format!("The check {name} failed."),
            };
            (PathBuf::new(), None, Vec::new(), text)
        }
        FeedbackKind::Inline {
            author,
            path,
            line,
            hunk,
            ..
        } => {
            let lines = line.map(|l| LineRange {
                side: DiffSide::New,
                start: l,
                end: l,
            });
            (
                path.clone(),
                lines,
                hunk.clone(),
                format!("{author}: {}", item.body.trim()),
            )
        }
        FeedbackKind::Conversation { author, .. } => (
            PathBuf::new(),
            None,
            Vec::new(),
            format!("{author}: {}", item.body.trim()),
        ),
    }
}
