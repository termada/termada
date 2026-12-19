//! The chat card: asking for the followed chats' branch, pull request and
//! commands, the card's keys, and what its rows do.

use termada_proto::{
    CommandError, KeyCode, KeyInput, PaneId, PaneStatus, PrCheckState, Query, QueryReply,
};

use super::panel::REFRESH_MS;
use super::{After, Effect, QueryFor, custom};
use crate::card::{ChatFacts, Fetched, GitAction};
use crate::draw::card::{Act, rows};
use crate::panel::PanelTab;
use crate::view::{ClientView, Confirmed, Overlay, Prompt, TextTarget};

/// How often the branch is read: one `git status`.
const BRANCH_EVERY_MS: i64 = 4_000;

/// How often the commands are listed while the Processes tab is hidden.
const PROCESSES_EVERY_MS: i64 = 5_000;

/// How often the pull request is read: `gh` reaches the network.
const PR_EVERY_MS: i64 = 60_000;

/// Faster poll while an open pull request has running checks or none reported yet.
const PR_ACTIVE_EVERY_MS: i64 = 15_000;

/// How soon the pull request is read again after a git step starts, so
/// one it opened shows.
const PR_AFTER_STEP_MS: i64 = 10_000;

/// The chats followed: the focused one, and the review panel's.
fn followed(view: &ClientView) -> Vec<PaneId> {
    let mut panes: Vec<PaneId> = view.focused().into_iter().collect();
    if let Some(p) = view.panel()
        && !panes.contains(&p.pane)
    {
        panes.push(p.pane);
    }
    panes.retain(|pane| {
        view.model
            .panes
            .get(pane)
            .is_some_and(|p| matches!(p.status, PaneStatus::Running { .. }))
    });
    panes
}

/// Marks `f` asked now and returns the question.
fn ask<T>(f: &mut Fetched<T>, now: i64, query: Query, purpose: QueryFor) -> Effect {
    f.loading = true;
    f.asked_ms = now;
    Effect::Query(query, purpose)
}

/// Asks what is due for the followed chats, and forgets closed ones.
pub fn card_tick(view: &mut ClientView) -> Vec<Effect> {
    let now = view.now_ms;
    let listing = view
        .panel()
        .filter(|p| p.tab == PanelTab::Processes)
        .map(|p| p.pane);
    let inspected_pr = view
        .panel()
        .and_then(|p| p.pr.as_ref().map(|t| (p.pane, t.url.clone())))
        .filter(|(_, u)| !u.is_empty());
    let mut out = Vec::new();
    for pane in followed(view) {
        let f = view.facts.entry(pane).or_default();
        if f.branch.due(now, BRANCH_EVERY_MS) {
            out.push(ask(
                &mut f.branch,
                now,
                Query::Branch { pane },
                QueryFor::Branch { pane },
            ));
        }
        let every = if listing == Some(pane) {
            REFRESH_MS
        } else {
            PROCESSES_EVERY_MS
        };
        if f.processes.due(now, every) {
            out.push(ask(
                &mut f.processes,
                now,
                Query::Processes { pane },
                QueryFor::Processes { pane },
            ));
        }
        let remote = f.status().is_some_and(|s| s.has_remote);
        let pr_every = if f.pr().is_some_and(|pr| {
            pr.state == "OPEN"
                && (pr.checks.is_empty()
                    || pr.checks.iter().any(|c| c.state == PrCheckState::Pending))
        }) {
            PR_ACTIVE_EVERY_MS
        } else {
            PR_EVERY_MS
        };
        if remote && f.pull_request.due(now, pr_every) {
            out.push(ask(
                &mut f.pull_request,
                now,
                Query::PullRequest { pane },
                QueryFor::PullRequest { pane },
            ));
        }
        // Fetch full comments and threads for open tracked PRs (worktrees /
        // sibling repos) while this pane's card is open, skipping the branch
        // PR already fetched by `Query::PullRequest`.
        let card_open =
            matches!(view.overlay, Some(Overlay::Card { pane: open, .. }) if open == pane);
        if card_open {
            let branch_url = f.pr().map(|pr| {
                termada_proto::TrackedPr::from_url(&pr.url, 0)
                    .map_or_else(|| pr.url.clone(), |t| t.url)
            });
            let open_urls: Vec<(String, bool)> = view
                .model
                .session_in(pane)
                .map(|s| {
                    s.prs
                        .iter()
                        .filter(|pr| pr.state.as_deref() == Some("OPEN"))
                        .filter(|pr| branch_url.as_deref() != Some(pr.url.as_str()))
                        .map(|pr| (pr.url.clone(), pr.checks_pending > 0))
                        .collect()
                })
                .unwrap_or_default();
            let inspected_url = inspected_pr
                .as_ref()
                .filter(|(p, _)| *p == pane)
                .map(|(_, u)| u.as_str());
            f.tracked_prs.retain(|url, _| {
                open_urls.iter().any(|(u, _)| u == url)
                    || inspected_url
                        .is_some_and(|cur| crate::draw::panel::pr::same_pr_url(url, cur))
            });
            for (url, pending) in open_urls {
                let entry = f.tracked_prs.entry(url.clone()).or_default();
                let every = if pending {
                    PR_ACTIVE_EVERY_MS
                } else {
                    PR_EVERY_MS
                };
                if entry.due(now, every) {
                    out.push(ask(
                        entry,
                        now,
                        Query::PullRequestByUrl {
                            pane,
                            url: url.clone(),
                        },
                        QueryFor::TrackedPullRequest { pane, url },
                    ));
                }
            }
        }
    }
    let model = &view.model;
    view.facts.retain(|pane, _| model.panes.contains_key(pane));
    out
}

/// The connection that `panes` were asked about ended: no answer to the
/// questions out will come, so each is asked again on the next tick.
pub fn card_lost(view: &mut ClientView, panes: &[PaneId]) {
    for pane in panes {
        let Some(f) = view.facts.get_mut(pane) else {
            continue;
        };
        for (loading, asked_ms) in [
            (&mut f.branch.loading, &mut f.branch.asked_ms),
            (&mut f.processes.loading, &mut f.processes.asked_ms),
            (&mut f.pull_request.loading, &mut f.pull_request.asked_ms),
        ] {
            *loading = false;
            *asked_ms = 0;
        }
        for entry in f.tracked_prs.values_mut() {
            entry.loading = false;
            entry.asked_ms = 0;
        }
    }
}

/// Asks everything about `pane` again at once, as `r` does.
fn refresh(view: &mut ClientView, pane: PaneId) {
    if let Some(f) = view.facts.get_mut(&pane) {
        for asked in [
            &mut f.branch.asked_ms,
            &mut f.processes.asked_ms,
            &mut f.pull_request.asked_ms,
        ] {
            *asked = 0;
        }
        for entry in f.tracked_prs.values_mut() {
            entry.asked_ms = 0;
        }
    }
}

/// An answer about `pane` arrived.
pub(super) fn on_reply(
    view: &mut ClientView,
    purpose: QueryFor,
    result: Result<QueryReply, CommandError>,
) {
    let error = |e: CommandError| Some(e.to_string());
    match purpose {
        QueryFor::Branch { pane } => {
            let f = view.facts.entry(pane).or_default();
            f.branch.loading = false;
            let reply = match result {
                Ok(QueryReply::Branch(reply)) => reply,
                Ok(_) => return,
                Err(e) => termada_proto::BranchReply {
                    status: None,
                    problem: error(e),
                },
            };
            // A push or a new upstream can open or close a pull request.
            let moved = |f: &ChatFacts| {
                f.status()
                    .map(|s| (s.branch.clone(), s.upstream.clone(), s.ahead))
            };
            let before = moved(f);
            f.branch.reply = Some(reply);
            if before.is_some() && moved(f) != before {
                f.pull_request.asked_ms = 0;
            }
        }
        QueryFor::Processes { pane } => {
            let f = view.facts.entry(pane).or_default();
            f.processes.loading = false;
            f.processes.reply = match result {
                Ok(QueryReply::Processes(reply)) => Some(reply),
                Ok(_) => return,
                Err(e) => Some(termada_proto::ProcessesReply {
                    processes: Vec::new(),
                    problem: error(e),
                }),
            };
            let n = f.processes.reply.as_ref().map_or(0, |r| r.processes.len());
            if let Some(panel) = view.panel_on(pane) {
                panel.processes.cursor = panel.processes.cursor.min(n.saturating_sub(1));
            }
        }
        QueryFor::PullRequest { pane } => {
            let now = view.now_ms;
            let f = view.facts.entry(pane).or_default();
            f.pull_request.loading = false;
            let reply = match result {
                Ok(QueryReply::PullRequest(reply)) => reply,
                Ok(_) => return,
                Err(e) => termada_proto::PullRequestReply {
                    problem: error(e),
                    ..Default::default()
                },
            };
            if let Some(fresh) = &reply.pr {
                for (u, entry) in &mut f.tracked_prs {
                    if crate::draw::panel::pr::same_pr_url(u, &fresh.url) {
                        entry.loading = false;
                        entry.asked_ms = now;
                        entry.reply = Some(reply.clone());
                    }
                }
            }
            f.pull_request.reply = Some(reply);
            super::pr::on_reply(view, pane);
        }
        QueryFor::TrackedPullRequest { pane, url } => {
            let now = view.now_ms;
            let key = termada_proto::TrackedPr::from_url(&url, 0).map_or(url, |t| t.url);
            let f = view.facts.entry(pane).or_default();
            let reply = match result {
                Ok(QueryReply::PullRequest(reply)) => reply,
                Ok(_) => return,
                Err(e) => termada_proto::PullRequestReply {
                    problem: error(e),
                    ..Default::default()
                },
            };
            // Drop any non-canonical duplicate keys for the same PR so lookups
            // always see the newest reply.
            f.tracked_prs
                .retain(|u, _| u == &key || !crate::draw::panel::pr::same_pr_url(u, &key));
            if let Some(fresh) = &reply.pr
                && f.pull_request
                    .reply
                    .as_ref()
                    .and_then(|r| r.pr.as_ref())
                    .is_some_and(|old| crate::draw::panel::pr::same_pr_url(&old.url, &fresh.url))
            {
                f.pull_request.loading = false;
                f.pull_request.asked_ms = now;
                f.pull_request.reply = Some(reply.clone());
            }
            let entry = f.tracked_prs.entry(key).or_default();
            entry.loading = false;
            entry.asked_ms = now;
            entry.reply = Some(reply);
            super::pr::on_reply(view, pane);
        }
        _ => {}
    }
}

/// Opens the card of `pane`, or closes it when it is open.
pub fn toggle(view: &mut ClientView, pane: PaneId) {
    if matches!(view.overlay, Some(Overlay::Card { pane: open, .. }) if open == pane) {
        view.overlay = None;
        return;
    }
    refresh(view, pane);
    // Enter runs the next git step at once.
    let cursor = rows(view, pane, false, false)
        .into_iter()
        .filter_map(|r| r.act)
        .position(|act| matches!(act, Act::Git(_)))
        .unwrap_or(0);
    view.overlay = Some(Overlay::Card {
        pane,
        cursor,
        hover: None,
        more: false,
        settled_prs: false,
    });
}

/// A key while the card is open.
pub(super) fn key(view: &mut ClientView, key: &KeyInput) -> Vec<Effect> {
    let Some(Overlay::Card {
        pane,
        cursor,
        more,
        settled_prs,
        ..
    }) = view.overlay.clone()
    else {
        return Vec::new();
    };
    let acts: Vec<Act> = rows(view, pane, more, settled_prs)
        .into_iter()
        .filter_map(|r| r.act)
        .collect();
    let last = acts.len().saturating_sub(1);
    let set = |view: &mut ClientView, cursor: usize| {
        view.overlay = Some(Overlay::Card {
            pane,
            cursor,
            hover: None,
            more,
            settled_prs,
        });
    };
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => view.overlay = None,
        KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => set(view, (cursor + 1).min(last)),
        KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => {
            set(view, cursor.saturating_sub(1));
        }
        KeyCode::Char('r') => refresh(view, pane),
        KeyCode::Delete => {
            if let Some(Act::PreviewPr(Some(url))) = acts.get(cursor) {
                return act_on(view, pane, Act::RemovePr(url.clone()));
            }
        }
        KeyCode::Enter | KeyCode::Char(' ') => {
            if let Some(act) = acts.get(cursor).cloned() {
                return act_on(view, pane, act);
            }
        }
        _ => {}
    }
    Vec::new()
}

/// Does what row `act` of `pane`'s card does.
pub fn act_on(view: &mut ClientView, pane: PaneId, act: Act) -> Vec<Effect> {
    let facts = view.facts.get(&pane).cloned().unwrap_or_default();
    match act {
        Act::More => {
            if let Some(Overlay::Card {
                more,
                cursor,
                settled_prs,
                ..
            }) = view.overlay.clone()
            {
                let more = !more;
                let max = rows(view, pane, more, settled_prs)
                    .into_iter()
                    .filter(|r| r.act.is_some())
                    .count()
                    .saturating_sub(1);
                view.overlay = Some(Overlay::Card {
                    pane,
                    cursor: cursor.min(max),
                    hover: None,
                    more,
                    settled_prs,
                });
            }
            Vec::new()
        }
        Act::ToggleSettledPrs => {
            if let Some(Overlay::Card {
                more,
                cursor,
                settled_prs,
                ..
            }) = view.overlay.clone()
            {
                let settled_prs = !settled_prs;
                let acts: Vec<Act> = rows(view, pane, more, settled_prs)
                    .into_iter()
                    .filter_map(|r| r.act)
                    .collect();
                let next_cursor = acts
                    .iter()
                    .position(|a| matches!(a, Act::ToggleSettledPrs))
                    .unwrap_or_else(|| cursor.min(acts.len().saturating_sub(1)));
                view.overlay = Some(Overlay::Card {
                    pane,
                    cursor: next_cursor,
                    hover: None,
                    more,
                    settled_prs,
                });
            }
            Vec::new()
        }
        Act::OpenPr => {
            view.overlay = None;
            facts
                .pr()
                .map(|pr| vec![Effect::Open(pr.url.clone())])
                .unwrap_or_default()
        }
        Act::OpenUrl(url) => {
            view.overlay = None;
            vec![Effect::Open(url)]
        }
        Act::RemovePr(url) => vec![Effect::Command(
            termada_proto::Command::SessionRemovePr { pane, url },
            After::Nothing,
        )],
        Act::PreviewPr(url) => {
            view.overlay = None;
            super::pr::open(view, pane, url, crate::panel::PrSubTab::Summary)
        }
        Act::ReviewFeedback(url) => {
            view.overlay = None;
            super::pr::open(view, pane, url, crate::panel::PrSubTab::Timeline)
        }
        Act::SignIn => {
            view.overlay = None;
            vec![custom::temporary_split(
                pane,
                super::git::sign_in_argv(),
                After::Reveal,
            )]
        }
        Act::Git(action) => {
            view.overlay = None;
            ask_git(view, pane, action);
            Vec::new()
        }
        Act::OpenPage(port) => {
            view.overlay = None;
            vec![Effect::OpenPort { pane, port }]
        }
        Act::Review => {
            view.overlay = None;
            let show_branch = facts
                .status()
                .is_some_and(|s| s.changed == 0 && !s.on_base && s.past_base > 0);
            if show_branch {
                super::panel::open_scope(view, pane, termada_proto::DiffScope::Branch)
            } else {
                super::panel::open_tab(view, pane, PanelTab::Diff)
            }
        }
        Act::Processes => {
            view.overlay = None;
            super::panel::open_tab(view, pane, PanelTab::Processes)
        }
    }
}

/// Asks before running git step `action` in `pane`'s repository: its
/// commit message when it commits, else whether to go ahead.
pub fn ask_git(view: &mut ClientView, pane: PaneId, action: GitAction) {
    if action.commits() {
        view.prompt = Some(Prompt::Text {
            target: TextTarget::Commit(pane, action),
            text: String::new(),
            at: None,
        });
        return;
    }
    let folder = view
        .facts
        .get(&pane)
        .and_then(ChatFacts::status)
        .and_then(|s| s.top.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let question = match action {
        GitAction::Push => "push the branch to its remote?".to_owned(),
        GitAction::PushPr => "push the branch and open a pull request?".to_owned(),
        GitAction::CreatePr => "open a pull request for the branch?".to_owned(),
        GitAction::Pull => "pull the remote's commits (fast-forward only)?".to_owned(),
        GitAction::Publish => {
            format!("create a private GitHub repository named {folder} and push the branch?")
        }
        GitAction::Commit | GitAction::CommitPush | GitAction::CommitPushPr => return,
    };
    view.prompt = Some(Prompt::Confirm {
        question,
        on_yes: Confirmed::Git(pane, action),
    });
}

/// Runs git step `action` in a temporary pane beside `pane`, with the
/// commit `message` when it commits; the pull request is read again soon
/// after.
pub fn run_git(
    view: &mut ClientView,
    pane: PaneId,
    action: GitAction,
    message: Option<&str>,
) -> Effect {
    let now = view.now_ms;
    let f = view.facts.entry(pane).or_default();
    f.pull_request.asked_ms = now - PR_EVERY_MS + PR_AFTER_STEP_MS;
    f.branch.asked_ms = 0;
    let folder = f
        .status()
        .and_then(|s| s.top.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let argv = super::git::argv(action, message.unwrap_or(""), &folder);
    custom::temporary_split(pane, argv, After::Reveal)
}
