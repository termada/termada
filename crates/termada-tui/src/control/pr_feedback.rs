//! Controller for the pull request feedback triage overlay: toggling checks
//! and comments, sending selected items to the agent, queuing them in the
//! Diff panel without sending, or opening a comment in the browser.

use std::path::PathBuf;

use ratatui::layout::{Position, Rect};
use termada_proto::{
    Command, DiffScope, DiffSide, KeyCode, KeyInput, LineRange, Mods, MouseButton, MouseKind,
    PaneId, PrCheckState, PullRequest,
};

use super::{After, Effect};
use crate::draw::pr_feedback::{self, Hit, ScrollTarget};
use crate::view::{ClientView, FeedbackItem, FeedbackKind, Overlay, PrFeedbackState};

/// Opens the PR feedback triage overlay for `pane`'s branch pull request
/// (`url = None`) or one open tracked pull request (`url = Some(...)`).
pub(super) fn open(view: &mut ClientView, pane: PaneId, url: Option<&str>) {
    let Some(facts) = view.facts.get(&pane) else {
        view.overlay = None;
        return;
    };
    let reply = match url {
        Some(url) => facts.tracked_prs.get(url).and_then(|f| f.reply.as_ref()),
        None => facts.pull_request.reply.as_ref(),
    };
    let Some(reply) = reply else {
        view.overlay = None;
        return;
    };
    let Some(pr) = &reply.pr else {
        view.overlay = None;
        return;
    };
    let top = reply.top.clone();
    let items = build_items(pr);
    let show_all = !items.is_empty() && items.iter().all(FeedbackItem::is_settled);
    view.overlay = Some(Overlay::PrFeedback(Box::new(PrFeedbackState {
        pane,
        pr_number: pr.number,
        pr_title: pr.title.clone(),
        pr_url: pr.url.clone(),
        top,
        items,
        cursor: 0,
        show_all,
        detail_scroll: 0,
    })));
}

/// True when a top-level PR comment starts with an HTML comment marker
/// (`<!-- ... -->`), which automated linkbacks and walkthrough summaries use.
fn is_automated_summary(body: &str) -> bool {
    body.trim_start().starts_with("<!--")
}

/// Builds the triage item list from a pull request's failing checks and comments.
fn build_items(pr: &PullRequest) -> Vec<FeedbackItem> {
    let checks = pr
        .checks
        .iter()
        .filter(|c| c.state == PrCheckState::Failed)
        .map(|c| FeedbackItem {
            kind: FeedbackKind::Check {
                name: c.name.clone(),
            },
            body: format!("The check {} failed.", c.name),
            at_ms: 0,
            url: c.url.clone(),
            checked: true,
        });
    let comments = pr.comments.iter().map(|c| {
        let (kind, checked) = match &c.path {
            Some(path) => (
                FeedbackKind::Inline {
                    author: c.author.clone(),
                    path: path.clone(),
                    line: c.line,
                    hunk: c.hunk.clone(),
                    resolved: c.resolved,
                    outdated: c.outdated,
                },
                c.is_open(),
            ),
            None => (
                FeedbackKind::Conversation {
                    author: c.author.clone(),
                },
                !is_automated_summary(&c.body),
            ),
        };
        FeedbackItem {
            kind,
            body: c.body.clone(),
            at_ms: c.at_ms,
            url: c.url.clone(),
            checked,
        }
    });
    checks.chain(comments).collect()
}

/// Handles a key press while the PR feedback overlay is open.
pub(super) fn key(
    view: &mut ClientView,
    area: Rect,
    mut state: PrFeedbackState,
    key: &KeyInput,
) -> Vec<Effect> {
    let visible = state.visible_indices();
    let last = visible.len().saturating_sub(1);
    let ctrl = key.mods.contains(Mods::CTRL);
    match key.code {
        KeyCode::Esc => {
            view.overlay = None;
            return Vec::new();
        }
        KeyCode::Down | KeyCode::Char('j') if !ctrl => {
            if state.cursor < last {
                state.cursor += 1;
                state.detail_scroll = 0;
            }
        }
        KeyCode::Up | KeyCode::Char('k') if !ctrl => {
            if state.cursor > 0 {
                state.cursor -= 1;
                state.detail_scroll = 0;
            }
        }
        KeyCode::PageDown => {
            let (max_scroll, page) = pr_feedback::detail_scroll_bounds(view, area, &state);
            state.detail_scroll = state
                .detail_scroll
                .min(max_scroll)
                .saturating_add(page)
                .min(max_scroll);
        }
        KeyCode::PageUp => {
            let (max_scroll, page) = pr_feedback::detail_scroll_bounds(view, area, &state);
            state.detail_scroll = state.detail_scroll.min(max_scroll).saturating_sub(page);
        }
        KeyCode::Char('d') if ctrl => {
            let (max_scroll, page) = pr_feedback::detail_scroll_bounds(view, area, &state);
            state.detail_scroll = state
                .detail_scroll
                .min(max_scroll)
                .saturating_add(page)
                .min(max_scroll);
        }
        KeyCode::Char('u') if ctrl => {
            let (max_scroll, page) = pr_feedback::detail_scroll_bounds(view, area, &state);
            state.detail_scroll = state.detail_scroll.min(max_scroll).saturating_sub(page);
        }
        KeyCode::Char('J') => {
            let (max_scroll, _) = pr_feedback::detail_scroll_bounds(view, area, &state);
            state.detail_scroll = state
                .detail_scroll
                .min(max_scroll)
                .saturating_add(3)
                .min(max_scroll);
        }
        KeyCode::Char('K') => {
            let (max_scroll, _) = pr_feedback::detail_scroll_bounds(view, area, &state);
            state.detail_scroll = state.detail_scroll.min(max_scroll).saturating_sub(3);
        }
        KeyCode::Char('g') if !ctrl => {
            state.detail_scroll = 0;
        }
        KeyCode::Char('G') => {
            let (max_scroll, _) = pr_feedback::detail_scroll_bounds(view, area, &state);
            state.detail_scroll = max_scroll;
        }
        KeyCode::Char(' ' | 'x') => {
            let cursor = state.cursor;
            toggle_at(&mut state, cursor);
        }
        KeyCode::Char('A') => {
            toggle_all_visible(&mut state);
        }
        KeyCode::Char('a') => {
            toggle_show_all(&mut state);
        }
        KeyCode::Char('o') => {
            let effect = open_current_url(&state);
            view.overlay = Some(Overlay::PrFeedback(Box::new(state)));
            return effect.into_iter().collect();
        }
        KeyCode::Enter | KeyCode::Char('s') => {
            return submit(view, state, true);
        }
        KeyCode::Char('q') => {
            return submit(view, state, false);
        }
        _ => {}
    }
    view.overlay = Some(Overlay::PrFeedback(Box::new(state)));
    Vec::new()
}

/// Handles a mouse event while the PR feedback overlay is open.
pub(super) fn mouse(
    view: &mut ClientView,
    area: Rect,
    mut state: PrFeedbackState,
    at: Position,
    kind: MouseKind,
) -> Vec<Effect> {
    let visible = state.visible_indices();
    let last = visible.len().saturating_sub(1);
    match kind {
        MouseKind::ScrollUp => {
            match pr_feedback::scroll_target(view, area, &state, at) {
                ScrollTarget::List => {
                    if state.cursor > 0 {
                        state.cursor -= 1;
                        state.detail_scroll = 0;
                    }
                }
                ScrollTarget::Detail => {
                    let (max_scroll, _) = pr_feedback::detail_scroll_bounds(view, area, &state);
                    state.detail_scroll = state.detail_scroll.min(max_scroll).saturating_sub(3);
                }
            }
            view.overlay = Some(Overlay::PrFeedback(Box::new(state)));
            Vec::new()
        }
        MouseKind::ScrollDown => {
            match pr_feedback::scroll_target(view, area, &state, at) {
                ScrollTarget::List => {
                    if state.cursor < last {
                        state.cursor += 1;
                        state.detail_scroll = 0;
                    }
                }
                ScrollTarget::Detail => {
                    let (max_scroll, _) = pr_feedback::detail_scroll_bounds(view, area, &state);
                    state.detail_scroll = state
                        .detail_scroll
                        .min(max_scroll)
                        .saturating_add(3)
                        .min(max_scroll);
                }
            }
            view.overlay = Some(Overlay::PrFeedback(Box::new(state)));
            Vec::new()
        }
        MouseKind::Down(MouseButton::Left) => match pr_feedback::hit(view, area, &state, at) {
            Hit::Outside => {
                view.overlay = None;
                Vec::new()
            }
            Hit::Inside => {
                view.overlay = Some(Overlay::PrFeedback(Box::new(state)));
                Vec::new()
            }
            Hit::Checkbox(i) => {
                if state.cursor != i {
                    state.cursor = i;
                    state.detail_scroll = 0;
                }
                toggle_at(&mut state, i);
                view.overlay = Some(Overlay::PrFeedback(Box::new(state)));
                Vec::new()
            }
            Hit::Row(i) => {
                if state.cursor == i {
                    toggle_at(&mut state, i);
                } else {
                    state.cursor = i;
                    state.detail_scroll = 0;
                }
                view.overlay = Some(Overlay::PrFeedback(Box::new(state)));
                Vec::new()
            }
            Hit::Send => submit(view, state, true),
            Hit::Queue => submit(view, state, false),
            Hit::Open => {
                let effect = open_current_url(&state);
                view.overlay = Some(Overlay::PrFeedback(Box::new(state)));
                effect.into_iter().collect()
            }
            Hit::ToggleAll => {
                toggle_show_all(&mut state);
                view.overlay = Some(Overlay::PrFeedback(Box::new(state)));
                Vec::new()
            }
        },
        _ => {
            view.overlay = Some(Overlay::PrFeedback(Box::new(state)));
            Vec::new()
        }
    }
}

fn toggle_at(state: &mut PrFeedbackState, visible_index: usize) {
    let visible = state.visible_indices();
    if let Some(&item_index) = visible.get(visible_index)
        && let Some(item) = state.items.get_mut(item_index)
    {
        item.checked = !item.checked;
    }
}

fn toggle_all_visible(state: &mut PrFeedbackState) {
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

fn toggle_show_all(state: &mut PrFeedbackState) {
    let current = state.visible_indices().get(state.cursor).copied();
    state.show_all = !state.show_all;
    let visible = state.visible_indices();
    state.cursor = current
        .and_then(|idx| visible.iter().position(|&i| i == idx))
        .unwrap_or_else(|| state.cursor.min(visible.len().saturating_sub(1)));
    state.detail_scroll = 0;
}

fn open_current_url(state: &PrFeedbackState) -> Option<Effect> {
    let url = state
        .current()
        .and_then(|item| item.url.clone())
        .or_else(|| (!state.pr_url.is_empty()).then(|| state.pr_url.clone()))?;
    Some(Effect::Open(url))
}

/// Queues checked items onto the pane's agent session, and either sends them
/// immediately (`send_now = true`) or opens the Diff panel on the branch scope
/// so the user can edit or send them later (`send_now = false`).
fn submit(view: &mut ClientView, state: PrFeedbackState, send_now: bool) -> Vec<Effect> {
    let agent = view
        .model
        .session_in(state.pane)
        .filter(|s| s.agent.is_some());
    let Some(session) = agent.map(|s| s.id) else {
        view.message = Some("no agent session in this pane".into());
        view.overlay = Some(Overlay::PrFeedback(Box::new(state)));
        return Vec::new();
    };
    let Some(top) = state.top.clone() else {
        view.message = Some("the pane is not in a git repository".into());
        view.overlay = Some(Overlay::PrFeedback(Box::new(state)));
        return Vec::new();
    };
    let chosen: Vec<&FeedbackItem> = state
        .items
        .iter()
        .filter(|item| item.checked && (state.show_all || !item.is_settled()))
        .collect();
    if chosen.is_empty() {
        view.message = Some("select at least one item first".into());
        view.overlay = Some(Overlay::PrFeedback(Box::new(state)));
        return Vec::new();
    }
    let count = chosen.len();
    let mut effects: Vec<Effect> = chosen
        .into_iter()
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
    let pane = state.pane;
    view.overlay = None;
    if send_now {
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
        FeedbackKind::Conversation { author } => (
            PathBuf::new(),
            None,
            Vec::new(),
            format!("{author}: {}", item.body.trim()),
        ),
    }
}
