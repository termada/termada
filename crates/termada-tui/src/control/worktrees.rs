//! The review panel's worktree menu: the worktrees its agent worked in,
//! newest first, the repository's other checkouts, each naming the other
//! agents working there, and a row to review each other agent of its
//! workspace, so changes spread over several worktrees are one keypress
//! apart.

use std::path::{Path, PathBuf};

use termada_proto::{PaneId, Turn};

use super::scope::MenuRow;
use crate::panel::Panel;
use crate::view::ClientView;

/// What a row of the worktree menu does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// Follow the panel's agent into the worktree it works in.
    Follow,
    /// Show this worktree.
    Place(PathBuf),
    /// Review another agent, following it.
    Agent(PaneId),
}

/// The newest work of one session in one worktree.
struct Work<'a> {
    top: &'a Path,
    turn: &'a Turn,
}

/// The menu's rows and what each does: follow the agent; its worktrees by
/// newest work, then its own folder if no turn worked there; then the
/// repository's other checkouts, by branch and the other agents working
/// there; then a row to review each other agent of the workspace, by
/// newest work.
pub fn choices(view: &ClientView, panel: &Panel) -> Vec<(MenuRow, Choice)> {
    let now = view.now_ms;
    let mut rows = vec![(
        MenuRow::new(
            "Follow the agent",
            followed(view, panel.pane).map_or_else(String::new, |top| format!("now {}", name(top))),
            panel.place.is_none(),
        ),
        Choice::Follow,
    )];
    let works = works(view, panel.pane);
    for work in &works {
        rows.push((
            MenuRow::new(
                name(work.top),
                detail(work.turn, work.top, now),
                panel.place.as_deref() == Some(work.top),
            ),
            Choice::Place(work.top.to_path_buf()),
        ));
    }
    if let Some(cwd) = view.model.panes.get(&panel.pane).map(|p| &p.cwd)
        && !works.iter().any(|w| cwd.starts_with(w.top))
    {
        rows.push((
            MenuRow::new(
                name(cwd),
                "the agent's folder",
                panel.place.as_ref() == Some(cwd),
            ),
            Choice::Place(cwd.clone()),
        ));
    }
    let others = others(view, panel.pane);
    for checkout in &panel.checkouts {
        let listed = rows
            .iter()
            .any(|(_, c)| matches!(c, Choice::Place(top) if *top == checkout.top));
        if !listed {
            let branch = checkout.branch.as_deref().unwrap_or("detached");
            let here: Vec<String> = others
                .iter()
                .filter(|(pane, work)| at(view, panel, *pane, work.as_ref()) == Some(&checkout.top))
                .map(|(pane, _)| view.pane_label(*pane))
                .collect();
            let detail = match here.is_empty() {
                true => branch.to_owned(),
                false => format!("{branch} · {}", here.join(", ")),
            };
            rows.push((
                MenuRow::new(
                    name(&checkout.top),
                    detail,
                    panel.place.as_ref() == Some(&checkout.top),
                ),
                Choice::Place(checkout.top.clone()),
            ));
        }
    }
    for (pane, work) in others {
        let agent = view.pane_label(pane);
        let detail = match work {
            Some(work) => format!(
                "in {} · {}",
                name(work.top),
                detail(work.turn, work.top, now)
            ),
            None => "no turns yet".to_owned(),
        };
        rows.push((
            MenuRow::new(format!("Review {agent}"), detail, false),
            Choice::Agent(pane),
        ));
    }
    rows
}

/// Whether the menu offers more than following the agent where it is: a
/// second worktree, or another agent. Every frame asks, so it looks for
/// another agent first: that takes no agent's turns.
pub fn has_choice(view: &ClientView, panel: &Panel) -> bool {
    other_agents(view, panel.pane).next().is_some() || choices(view, panel).len() > 2
}

/// The worktree `step` places along the menu's worktrees from the one the
/// panel shows, wrapping around; none with fewer than two.
pub fn step(view: &ClientView, panel: &Panel, step: isize) -> Option<PathBuf> {
    let places: Vec<PathBuf> = choices(view, panel)
        .into_iter()
        .filter_map(|(_, c)| match c {
            Choice::Place(top) => Some(top),
            _ => None,
        })
        .collect();
    if places.len() < 2 {
        return None;
    }
    let shown = crate::control::shown_top(panel);
    let at = places
        .iter()
        .position(|p| Some(p) == shown.as_ref())
        .map_or(-1, |i| i.cast_signed());
    let len = places.len().cast_signed();
    let next = if at < 0 && step < 0 {
        len - 1
    } else {
        (at + step).rem_euclid(len)
    };
    places.into_iter().nth(next.cast_unsigned())
}

/// The worktrees the agent in `pane` worked in, each with its newest turn
/// that worked there, newest first.
fn works(view: &ClientView, pane: PaneId) -> Vec<Work<'_>> {
    let Some(session) = view.model.session_in(pane) else {
        return Vec::new();
    };
    let mut works: Vec<Work<'_>> = Vec::new();
    for turn in view.model.turns_of(session.id) {
        for place in turn.places.iter().filter(|p| turn.work_in(p) > 0) {
            if !works.iter().any(|w| w.top == place.top) {
                works.push(Work {
                    top: &place.top,
                    turn,
                });
            }
        }
    }
    works
}

/// The worktree following the agent in `pane` shows: where its newest
/// turn that changed files in the pane's repository worked.
pub fn followed(view: &ClientView, pane: PaneId) -> Option<&Path> {
    let session = view.model.session_in(pane)?;
    let cwd = &view.model.panes.get(&pane)?.cwd;
    view.model
        .turns_of(session.id)
        .into_iter()
        .find_map(|t| t.followed_place(cwd))
        .map(|p| p.top.as_path())
}

/// The checkout another agent in `pane` works in: where its newest turn
/// worked, else the innermost of the repository's checkouts holding its
/// folder.
fn at<'a>(
    view: &ClientView,
    panel: &'a Panel,
    pane: PaneId,
    work: Option<&'a Work<'_>>,
) -> Option<&'a Path> {
    if let Some(work) = work {
        return Some(work.top);
    }
    let cwd = &view.model.panes.get(&pane)?.cwd;
    panel
        .checkouts
        .iter()
        .filter(|c| cwd.starts_with(&c.top))
        .max_by_key(|c| c.top.components().count())
        .map(|c| c.top.as_path())
}

/// The other agent panes of `pane`'s workspace.
fn other_agents(view: &ClientView, pane: PaneId) -> impl Iterator<Item = PaneId> {
    let workspace = |tab| view.model.tabs.get(tab).map(|t| t.workspace);
    let here = view.model.panes.get(&pane).and_then(|p| workspace(&p.tab));
    view.model
        .panes
        .values()
        .filter(move |p| p.id != pane && here.is_some() && workspace(&p.tab) == here)
        .filter(|p| {
            let session = view.model.sessions.get(&p.session);
            session.is_some_and(|s| s.agent.is_some())
        })
        .map(|p| p.id)
}

/// The other agent panes of `pane`'s workspace, each with its newest
/// work, those that worked most lately first.
fn others(view: &ClientView, pane: PaneId) -> Vec<(PaneId, Option<Work<'_>>)> {
    let mut others: Vec<(PaneId, Option<Work<'_>>, i64)> = other_agents(view, pane)
        .map(|id| {
            let newest = works(view, id).into_iter().next();
            let at = newest.as_ref().map_or(0, |w| w.turn.started_ms);
            (id, newest, at)
        })
        .collect();
    others.sort_by_key(|(id, _, at)| (std::cmp::Reverse(*at), *id));
    others.into_iter().map(|(id, work, _)| (id, work)).collect()
}

/// `Turn 41 · 4 files · 5m ago`, or `running` for a turn still going.
fn detail(turn: &Turn, top: &Path, now_ms: i64) -> String {
    let files = turn.place(top).map_or(0, |p| turn.work_in(p));
    let when = match turn.ended_ms {
        None => "running".to_owned(),
        Some(ended) => match crate::navigator::age(now_ms, ended) {
            now if now == "now" => "just now".to_owned(),
            ago => format!("{ago} ago"),
        },
    };
    format!(
        "Turn {} · {files} file{} · {when}",
        turn.number,
        if files == 1 { "" } else { "s" }
    )
}

/// A worktree's folder name.
pub fn name(top: &Path) -> String {
    top.file_name().map_or_else(
        || top.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}
