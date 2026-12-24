//! The review panel's scope menu: which changes the Diff tab shows, in
//! which worktree, and the base the branch is compared against. It opens
//! inside the panel.

use std::path::Path;

use termada_proto::{Command, DiffScope, KeyCode, KeyInput, KeyKind, PaneId, Query, TurnId};

use super::worktrees::{self, Choice};
use super::{After, Effect, QueryFor};
use crate::view::{ClientView, Overlay, ScopePage};

/// The first row of the base list, before the branches.
pub const AUTOMATIC: &str = "Automatic";

/// The rows of the menu's first page, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Main {
    Latest,
    Turns,
    Session,
    Uncommitted,
    Branch,
    Base,
}

const MAIN: [Main; 6] = [
    Main::Latest,
    Main::Turns,
    Main::Session,
    Main::Uncommitted,
    Main::Branch,
    Main::Base,
];

/// One row of the menu as drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuRow {
    /// What it is.
    pub label: String,
    /// More about it, drawn after it, dimmed.
    pub detail: String,
    /// It is what the panel shows now.
    pub current: bool,
    /// Why it cannot be picked, when it cannot.
    pub unusable: Option<String>,
}

impl MenuRow {
    pub(super) fn new(label: impl Into<String>, detail: impl Into<String>, current: bool) -> Self {
        Self {
            label: label.into(),
            detail: detail.into(),
            current,
            unusable: None,
        }
    }
}

/// The turn Latest turn shows for `pane`'s session. Following the agent
/// (`place` `None`): the newest turn that has actually changed files (so a
/// brand-new turn that is still thinking never wipes out the previous turn's
/// diff); falling back to an uncounted running turn only when no earlier turn
/// has changes, then the newest turn. A turn whose changes are unavailable
/// counts as changed, so an older diff never stands in for it. In a picked worktree: the newest that
/// changed files there.
pub fn latest_turn(view: &ClientView, pane: PaneId, place: Option<&Path>) -> Option<TurnId> {
    let session = view.model.session_in(pane)?;
    let turns = view.model.turns_of(session.id);
    let cwd = &view.model.panes.get(&pane)?.cwd;
    match place {
        None => turns
            .iter()
            .find(|t| t.changes_unavailable || t.followed_place(cwd).is_some())
            .or_else(|| turns.iter().find(|t| t.changed().is_none()))
            .or(turns.first()),
        Some(top) => turns
            .iter()
            .find(|t| t.place_of(top).is_some_and(|p| t.work_in(p) > 0)),
    }
    .map(|t| t.id)
}

/// The base list's rows: `Automatic`, then the branches containing
/// `query`, ignoring case.
pub fn base_rows<'a>(query: &str, branches: &'a [String]) -> Vec<&'a str> {
    let query = query.to_lowercase();
    std::iter::once(AUTOMATIC)
        .chain(
            branches
                .iter()
                .filter(|b| b.to_lowercase().contains(&query))
                .map(String::as_str),
        )
        .collect()
}

/// The rows `page` shows for the current tab's panel.
pub fn menu_rows(view: &ClientView, page: &ScopePage) -> Vec<MenuRow> {
    let Some(panel) = view.panel() else {
        return Vec::new();
    };
    let session = view.model.session_in(panel.pane);
    let turns = session
        .map(|s| view.model.turns_of(s.id))
        .unwrap_or_default();
    let chosen = session.and_then(|s| s.review_base.clone());
    match page {
        ScopePage::Main => MAIN
            .iter()
            .map(|row| match row {
                Main::Latest => {
                    let latest = latest_turn(view, panel.pane, panel.place.as_deref())
                        .and_then(|id| view.model.turns.get(&id))
                        .map(|t| format!("Turn {}", t.number));
                    MenuRow {
                        unusable: latest.is_none().then(|| "no turns yet".to_owned()),
                        ..MenuRow::new(
                            "Latest turn",
                            latest.unwrap_or_default(),
                            panel.follow && matches!(panel.scope, DiffScope::Turn(_)),
                        )
                    }
                }
                Main::Turns => {
                    let n = turns.len();
                    let current = matches!(panel.scope, DiffScope::Turn(_)) && !panel.follow;
                    MenuRow {
                        unusable: (n == 0).then(|| "no turns yet".to_owned()),
                        ..MenuRow::new(
                            "Turn ▸",
                            format!("{n} turn{}", if n == 1 { "" } else { "s" }),
                            current,
                        )
                    }
                }
                Main::Session => MenuRow {
                    unusable: turns.is_empty().then(|| "no turns yet".to_owned()),
                    ..MenuRow::new(
                        "All turns",
                        "every turn, first to last",
                        panel.scope == DiffScope::Session,
                    )
                },
                Main::Uncommitted => MenuRow::new(
                    "Uncommitted",
                    "since the last commit",
                    panel.scope == DiffScope::Uncommitted,
                ),
                Main::Branch => MenuRow::new(
                    format!(
                        "Changes vs {}",
                        crate::draw::panel::branch_base(view, panel)
                    ),
                    "the branch since its base",
                    panel.scope == DiffScope::Branch,
                ),
                Main::Base => MenuRow::new(
                    "Change base ▸",
                    chosen.clone().unwrap_or_else(|| "automatic".into()),
                    false,
                ),
            })
            .collect(),
        ScopePage::Turns => {
            let shown = super::panel::shown_top(panel);
            turns
                .iter()
                .map(|t| {
                    let about = t
                        .summary
                        .as_deref()
                        .or(t.prompt.as_deref())
                        .and_then(|s| s.lines().next())
                        .unwrap_or("");
                    // A turn that worked in another worktree says where.
                    let main = view
                        .model
                        .panes
                        .get(&panel.pane)
                        .and_then(|p| t.followed_place(&p.cwd))
                        .or(t.main_place())
                        .map(|p| p.top.as_path());
                    let detail = match (t.review_problem(), main) {
                        (Some(problem), _) => problem.to_owned(),
                        (None, Some(top)) if shown.as_deref().is_some_and(|s| s != top) => {
                            format!("in {} · {about}", worktrees::name(top))
                        }
                        _ => about.to_owned(),
                    };
                    MenuRow::new(
                        format!("Turn {}", t.number),
                        detail,
                        panel.scope == DiffScope::Turn(t.id) && !panel.follow,
                    )
                })
                .collect()
        }
        ScopePage::Worktrees => worktrees::choices(view, panel)
            .into_iter()
            .map(|(row, _)| row)
            .collect(),
        ScopePage::Bases { query, branches } => match branches {
            None => vec![MenuRow::new(
                AUTOMATIC,
                "loading branches…",
                chosen.is_none(),
            )],
            Some(branches) => base_rows(query, branches)
                .into_iter()
                .enumerate()
                .map(|(i, name)| {
                    let current = if i == 0 {
                        chosen.is_none()
                    } else {
                        chosen.as_deref() == Some(name)
                    };
                    let detail = if i == 0 {
                        "gh-merge-base, the default branch, origin, main or master"
                    } else {
                        ""
                    };
                    MenuRow::new(name, detail, current)
                })
                .collect(),
        },
    }
}

/// Opens the menu's first page on the row the panel shows.
pub(super) fn open_menu(view: &mut ClientView) {
    let page = ScopePage::Main;
    let cursor = menu_rows(view, &page)
        .iter()
        .position(|r| r.current)
        .unwrap_or(0);
    view.overlay = Some(Overlay::ScopeMenu { page, cursor });
}

/// Opens the worktree menu on the row the panel shows.
pub(super) fn open_worktrees(view: &mut ClientView) {
    let page = ScopePage::Worktrees;
    let cursor = menu_rows(view, &page)
        .iter()
        .position(|r| r.current)
        .unwrap_or(0);
    view.overlay = Some(Overlay::ScopeMenu { page, cursor });
}

/// Opens the base list and asks for the branches.
pub(super) fn open_bases(view: &mut ClientView) -> Vec<Effect> {
    let Some((pane, place)) = view.panel().map(|p| (p.pane, super::panel::shown_top(p))) else {
        return Vec::new();
    };
    view.overlay = Some(Overlay::ScopeMenu {
        page: ScopePage::Bases {
            query: String::new(),
            branches: None,
        },
        cursor: 0,
    });
    vec![Effect::Query(
        Query::Branches { pane, place },
        QueryFor::Branches { pane },
    )]
}

/// The branch list arrived: shown when the base list is still open for
/// that pane, with the cursor on the chosen base.
pub(super) fn on_branches(view: &mut ClientView, pane: PaneId, branches: Vec<String>) {
    let waiting = matches!(
        view.overlay,
        Some(Overlay::ScopeMenu {
            page: ScopePage::Bases { .. },
            ..
        })
    ) && view.panel().is_some_and(|p| p.pane == pane);
    if !waiting {
        return;
    }
    let Some(Overlay::ScopeMenu {
        page: ScopePage::Bases { query, .. },
        ..
    }) = view.overlay.take()
    else {
        return;
    };
    let page = ScopePage::Bases {
        query,
        branches: Some(branches),
    };
    let cursor = menu_rows(view, &page)
        .iter()
        .position(|r| r.current)
        .unwrap_or(0);
    view.overlay = Some(Overlay::ScopeMenu { page, cursor });
}

/// A key while the menu is open: up and down move, enter or right picks
/// or opens a list, left goes back, esc closes; in the base list typing
/// filters; in the worktree menu 1 to 9 pick a row.
pub(super) fn menu_key(
    view: &mut ClientView,
    page: ScopePage,
    cursor: usize,
    key: &KeyInput,
) -> Vec<Effect> {
    if key.kind == KeyKind::Release {
        view.overlay = Some(Overlay::ScopeMenu { page, cursor });
        return Vec::new();
    }
    let rows = menu_rows(view, &page);
    let last = rows.len().saturating_sub(1);
    let cursor = cursor.min(last);
    let filtering = matches!(page, ScopePage::Bases { .. });
    let stay = |view: &mut ClientView, page: ScopePage, cursor: usize| {
        view.overlay = Some(Overlay::ScopeMenu { page, cursor });
        Vec::new()
    };
    match key.code {
        KeyCode::Esc => {
            view.overlay = None;
            Vec::new()
        }
        KeyCode::Up => stay(view, page, cursor.saturating_sub(1)),
        KeyCode::Down => stay(view, page, (cursor + 1).min(last)),
        KeyCode::Char('k') if !filtering => stay(view, page, cursor.saturating_sub(1)),
        KeyCode::Char('j') if !filtering => stay(view, page, (cursor + 1).min(last)),
        KeyCode::Home => stay(view, page, 0),
        KeyCode::End => stay(view, page, last),
        KeyCode::Left if matches!(page, ScopePage::Main | ScopePage::Worktrees) => {
            view.overlay = None;
            Vec::new()
        }
        KeyCode::Char(c @ '1'..='9') if page == ScopePage::Worktrees => {
            let row = c.to_digit(10).map_or(0, |d| d as usize - 1);
            if row > last {
                return stay(view, page, cursor);
            }
            pick(view, page, row, &rows)
        }
        KeyCode::Left => back(view, &page),
        KeyCode::Enter | KeyCode::Right => pick(view, page, cursor, &rows),
        KeyCode::Backspace => match page {
            ScopePage::Bases { query, branches } if !query.is_empty() => {
                let mut query = query;
                query.pop();
                stay(view, ScopePage::Bases { query, branches }, 0)
            }
            ScopePage::Main | ScopePage::Worktrees => stay(view, page, cursor),
            _ => back(view, &page),
        },
        KeyCode::Char(c) => match page {
            ScopePage::Bases {
                mut query,
                branches,
            } => {
                query.push(c);
                stay(view, ScopePage::Bases { query, branches }, 0)
            }
            page => stay(view, page, cursor),
        },
        _ => stay(view, page, cursor),
    }
}

/// Back to the first page, on the row `page` came from.
fn back(view: &mut ClientView, page: &ScopePage) -> Vec<Effect> {
    let from = match page {
        ScopePage::Bases { .. } => Main::Base,
        _ => Main::Turns,
    };
    let cursor = MAIN.iter().position(|r| *r == from).unwrap_or(0);
    view.overlay = Some(Overlay::ScopeMenu {
        page: ScopePage::Main,
        cursor,
    });
    Vec::new()
}

/// Does what row `cursor` of `page` says.
fn pick(view: &mut ClientView, page: ScopePage, cursor: usize, rows: &[MenuRow]) -> Vec<Effect> {
    if let Some(why) = rows.get(cursor).and_then(|r| r.unusable.clone()) {
        view.message = Some(why);
        view.overlay = Some(Overlay::ScopeMenu { page, cursor });
        return Vec::new();
    }
    view.overlay = None;
    match page {
        ScopePage::Main => match MAIN.get(cursor) {
            Some(Main::Latest) => show_latest(view),
            Some(Main::Turns) => {
                let turns = view
                    .panel()
                    .map(|p| super::panel::turns(view, p.pane))
                    .unwrap_or_default();
                let at = view.panel().and_then(|p| match p.scope {
                    DiffScope::Turn(id) => turns.iter().position(|t| *t == id),
                    _ => None,
                });
                view.overlay = Some(Overlay::ScopeMenu {
                    page: ScopePage::Turns,
                    cursor: at.unwrap_or(0),
                });
                Vec::new()
            }
            Some(Main::Session) => super::panel::set_scope(view, DiffScope::Session),
            Some(Main::Uncommitted) => super::panel::set_scope(view, DiffScope::Uncommitted),
            Some(Main::Branch) => super::panel::set_scope(view, DiffScope::Branch),
            Some(Main::Base) => open_bases(view),
            None => Vec::new(),
        },
        ScopePage::Turns => {
            let turns = view
                .panel()
                .map(|p| super::panel::turns(view, p.pane))
                .unwrap_or_default();
            match turns.get(cursor) {
                Some(turn) => super::panel::set_scope(view, DiffScope::Turn(*turn)),
                None => Vec::new(),
            }
        }
        ScopePage::Worktrees => {
            let choice = view
                .panel()
                .and_then(|p| worktrees::choices(view, p).into_iter().nth(cursor))
                .map(|(_, choice)| choice);
            match choice {
                Some(Choice::Follow) => super::panel::set_place(view, None),
                Some(Choice::Place(top)) => super::panel::set_place(view, Some(top)),
                Some(Choice::Agent(pane)) => {
                    view.reveal(pane);
                    super::panel::open_following(view, pane)
                }
                None => Vec::new(),
            }
        }
        ScopePage::Bases { branches: None, .. } => Vec::new(),
        ScopePage::Bases {
            query,
            branches: Some(branches),
        } => {
            // Row 0 is Automatic: find a base again.
            let base = base_rows(&query, &branches)
                .get(cursor)
                .filter(|_| cursor > 0)
                .map(|r| (*r).to_owned());
            let session = view
                .panel()
                .and_then(|p| view.model.session_in(p.pane))
                .map(|s| s.id);
            let Some(session) = session else {
                return Vec::new();
            };
            let mut effects = vec![Effect::Command(
                Command::SessionSetBase { session, base },
                After::Nothing,
            )];
            if view.panel().is_some_and(|p| p.scope != DiffScope::Branch) {
                effects.extend(super::panel::set_scope(view, DiffScope::Branch));
            }
            effects
        }
    }
}

/// Shows the latest turn and follows newer ones; with no turn, says so.
pub(super) fn show_latest(view: &mut ClientView) -> Vec<Effect> {
    let Some((pane, place)) = view.panel().map(|p| (p.pane, p.place.clone())) else {
        return Vec::new();
    };
    let Some(turn) = latest_turn(view, pane, place.as_deref()) else {
        view.message = Some(match place {
            None => "no turns yet: this agent has not been asked anything".into(),
            Some(top) => format!(
                "no turn of this agent changed files in {}: press w to pick another worktree",
                worktrees::name(&top)
            ),
        });
        return Vec::new();
    };
    let shown = view
        .panel()
        .is_some_and(|p| p.scope == DiffScope::Turn(turn));
    let effects = if shown {
        Vec::new()
    } else {
        super::panel::set_scope(view, DiffScope::Turn(turn))
    };
    if let Some(panel) = view.panel_mut() {
        panel.follow = true;
    }
    effects
}

/// Moves every panel following the latest turn to it when a newer one
/// actually has changes; a shown Diff panel asks at once, while panels on
/// other tabs (such as PR Preview or Files) or hidden tabs update their
/// scope silently and mark themselves stale so they refresh when opened.
pub fn follow_latest(view: &mut ClientView) -> Vec<Effect> {
    let moves: Vec<(termada_proto::TabId, TurnId)> = view
        .panels
        .iter()
        .filter(|(_, p)| p.follow)
        .filter_map(|(tab, p)| {
            let latest = latest_turn(view, p.pane, p.place.as_deref())?;
            (p.scope != DiffScope::Turn(latest)).then_some((*tab, latest))
        })
        .collect();
    let shown = view.tab_id();
    let mut effects = Vec::new();
    for (tab, turn) in moves {
        let on_diff_tab = Some(tab) == shown
            && view
                .panels
                .get(&tab)
                .is_some_and(|p| p.tab == crate::panel::PanelTab::Diff);
        if on_diff_tab {
            effects.extend(super::panel::set_scope(view, DiffScope::Turn(turn)));
            if let Some(panel) = view.panel_mut() {
                panel.follow = true;
            }
        } else if let Some(panel) = view.panels.get_mut(&tab) {
            panel.rescope(DiffScope::Turn(turn));
            panel.follow = true;
            panel.stale = true;
        }
    }
    effects
}
