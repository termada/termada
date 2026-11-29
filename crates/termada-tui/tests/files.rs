//! The review panel's Files tab: the tree, the search, opening files, the
//! history, and drawing, with no daemon.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::PathBuf;

use common::{NOW_MS, add_turn, golden, render, view_at};
use ratatui::layout::Rect;
use termada_proto::{
    CommitInfo, DiffScope, FileText, FilesAt, FilesReply, History, KeyCode, KeyInput, Query,
    QueryReply, Tone, ToneSpan,
};
use termada_tui::control::{self, Effect, QueryFor};
use termada_tui::panel::{Panel, PanelTab};
use termada_tui::view::ClientView;

const AREA: Rect = Rect {
    x: 0,
    y: 0,
    width: 200,
    height: 40,
};

fn press(view: &mut ClientView, code: KeyCode) -> Vec<Effect> {
    control::key(view, AREA, KeyInput::press(code))
}

fn typed(view: &mut ClientView, text: &str) {
    for c in text.chars() {
        press(view, KeyCode::Char(c));
    }
}

fn panel(view: &ClientView) -> &Panel {
    view.panel().unwrap()
}

fn rel(names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(PathBuf::from).collect()
}

fn listing(at: FilesAt, label: &str) -> FilesReply {
    FilesReply {
        top: Some(PathBuf::from("/srv/api")),
        at,
        label: label.into(),
        files: rel(&["Cargo.toml", "README.md", "src/lib.rs", "src/store.rs"]),
        changed: rel(&["src/store.rs"]),
        ..FilesReply::default()
    }
}

/// A focused panel on the Files tab, before any answer.
fn on_files_tab(view: &mut ClientView) -> Vec<Effect> {
    let mut p = Panel::new(view.focused().unwrap(), DiffScope::Uncommitted);
    p.focused = true;
    view.set_panel(Some(p));
    press(view, KeyCode::Char('2'))
}

fn files_query(view: &ClientView, at: FilesAt) -> Effect {
    let pane = panel(view).pane;
    Effect::Query(
        Query::Files {
            pane,
            at: at.clone(),
        },
        QueryFor::Files { pane, at },
    )
}

/// Hands the tab a listing for `at`.
fn answer(view: &mut ClientView, at: FilesAt, label: &str) -> Vec<Effect> {
    let pane = panel(view).pane;
    control::on_query(
        view,
        QueryFor::Files {
            pane,
            at: at.clone(),
        },
        Ok(QueryReply::Files(listing(at, label))),
    )
}

/// A Files tab showing the worktree listing.
fn browsing() -> ClientView {
    let mut view = view_at(200);
    on_files_tab(&mut view);
    answer(&mut view, FilesAt::Worktree, "worktree");
    view
}

/// The paths of the rows shown, folders and files.
fn shown(view: &ClientView) -> Vec<PathBuf> {
    panel(view)
        .files
        .rows
        .iter()
        .map(|r| r.path().to_path_buf())
        .collect()
}

#[test]
fn opening_files_tab_asks_for_the_worktree() {
    let mut view = view_at(200);
    let effects = on_files_tab(&mut view);
    assert_eq!(effects, vec![files_query(&view, FilesAt::Worktree)]);
    assert_eq!(panel(&view).tab, PanelTab::Files);
    assert!(panel(&view).files.loading);
}

/// Regression: digits, tab, `q` and `?` typed into the search switched
/// tabs instead of searching.
#[test]
fn the_search_takes_every_character() {
    let mut view = browsing();
    press(&mut view, KeyCode::Char('/'));
    typed(&mut view, "v2q?");
    assert_eq!(panel(&view).tab, PanelTab::Files);
    assert_eq!(panel(&view).files.search, "v2q?");
}

#[test]
fn search_finds_files_in_closed_folders() {
    let mut view = browsing();
    assert_eq!(shown(&view), rel(&["src", "Cargo.toml", "README.md"]));
    press(&mut view, KeyCode::Char('/'));
    typed(&mut view, "LIB");
    assert_eq!(shown(&view), rel(&["src/lib.rs"]));
    press(&mut view, KeyCode::Backspace);
    press(&mut view, KeyCode::Backspace);
    assert_eq!(shown(&view), rel(&["src/lib.rs", "Cargo.toml"]));
    press(&mut view, KeyCode::Esc);
    assert!(!panel(&view).files.searching);
    assert_eq!(panel(&view).files.search, "L");
    press(&mut view, KeyCode::Esc);
    assert_eq!(panel(&view).files.search, "");
    assert_eq!(shown(&view).len(), 3);
    assert!(panel(&view).focused);
}

#[test]
fn changed_only_switch() {
    let mut view = browsing();
    press(&mut view, KeyCode::Char('c'));
    assert_eq!(shown(&view), rel(&["src", "src/store.rs"]));
    press(&mut view, KeyCode::Char('c'));
    assert_eq!(shown(&view).len(), 3);
}

#[test]
fn enter_opens_a_folder_then_a_file_and_asks_for_its_text() {
    let mut view = browsing();
    press(&mut view, KeyCode::Enter);
    assert_eq!(
        shown(&view),
        rel(&[
            "src",
            "src/lib.rs",
            "src/store.rs",
            "Cargo.toml",
            "README.md"
        ])
    );
    press(&mut view, KeyCode::Char('j'));
    let effects = press(&mut view, KeyCode::Enter);
    let pane = panel(&view).pane;
    let path = PathBuf::from("src/lib.rs");
    assert_eq!(
        effects,
        vec![Effect::Query(
            Query::FileText {
                pane,
                at: FilesAt::Worktree,
                path: path.clone()
            },
            QueryFor::FileText {
                pane,
                at: FilesAt::Worktree,
                path: path.clone()
            }
        )]
    );
    assert_eq!(panel(&view).files.open.as_ref().unwrap().path, path);
    // `n` steps to the next file, the list's cursor with it.
    press(&mut view, KeyCode::Char('n'));
    let open = panel(&view).files.open.as_ref().unwrap();
    assert_eq!(open.path, PathBuf::from("src/store.rs"));
    assert_eq!(open.number, Some((2, 4)));
    assert_eq!(panel(&view).files.cursor, 2);
}

#[test]
fn esc_returns_from_file_and_history() {
    let mut view = browsing();
    press(&mut view, KeyCode::Char('j'));
    press(&mut view, KeyCode::Enter);
    assert!(panel(&view).files.open.is_some());
    press(&mut view, KeyCode::Esc);
    assert!(panel(&view).files.open.is_none());
    press(&mut view, KeyCode::Char('h'));
    assert!(panel(&view).files.history.is_some());
    press(&mut view, KeyCode::Esc);
    assert!(panel(&view).files.history.is_none());
    press(&mut view, KeyCode::Esc);
    assert!(!panel(&view).focused);
}

fn history() -> History {
    let commit = |id: &str, subject: &str| CommitInfo {
        id: id.into(),
        subject: subject.into(),
        author: "Ada".into(),
        at_ms: NOW_MS - 3_600_000,
    };
    History {
        branches: vec!["main".into(), "work".into()],
        commits: vec![
            commit("1111111aaaa", "Second"),
            commit("2222222bbbb", "First"),
        ],
    }
}

fn open_history(view: &mut ClientView) {
    let pane = panel(view).pane;
    assert_eq!(
        press(view, KeyCode::Char('h')),
        vec![Effect::Query(
            Query::History { pane },
            QueryFor::History { pane }
        )]
    );
    control::on_query(
        view,
        QueryFor::History { pane },
        Ok(QueryReply::History(history())),
    );
}

#[test]
fn history_enter_browses_at_commit() {
    let mut view = browsing();
    open_history(&mut view);
    // Rows: main, work, Second, First.
    for _ in 0..3 {
        press(&mut view, KeyCode::Char('j'));
    }
    let effects = press(&mut view, KeyCode::Enter);
    let at = FilesAt::Commit("2222222bbbb".into());
    assert_eq!(effects, vec![files_query(&view, at.clone())]);
    assert_eq!(panel(&view).files.at, at);
    assert!(panel(&view).files.history.is_none());
}

#[test]
fn history_enter_on_branch_browses_at_branch() {
    let mut view = browsing();
    open_history(&mut view);
    press(&mut view, KeyCode::Char('j'));
    press(&mut view, KeyCode::Enter);
    assert_eq!(panel(&view).files.at, FilesAt::Commit("work".into()));
}

#[test]
fn turn_keys_step_through_turns() {
    let mut view = browsing();
    let turn = add_turn(&mut view);
    let effects = press(&mut view, KeyCode::Char('t'));
    assert_eq!(effects, vec![files_query(&view, FilesAt::Turn(turn))]);
    assert!(press(&mut view, KeyCode::Char('[')).is_empty());
    let effects = press(&mut view, KeyCode::Char('w'));
    assert_eq!(effects, vec![files_query(&view, FilesAt::Worktree)]);
}

fn give_text(view: &mut ClientView, path: &str, lines: usize) {
    let pane = panel(view).pane;
    let at = panel(view).files.at.clone();
    control::on_query(
        view,
        QueryFor::FileText {
            pane,
            at,
            path: PathBuf::from(path),
        },
        Ok(QueryReply::FileText(FileText {
            lines: (1..=lines).map(|n| format!("line {n}")).collect(),
            tones: Vec::new(),
            note: None,
        })),
    );
}

#[test]
fn e_opens_the_editor_only_in_worktree() {
    let mut view = browsing();
    press(&mut view, KeyCode::Char('j'));
    press(&mut view, KeyCode::Enter);
    give_text(&mut view, "Cargo.toml", 10);
    for _ in 0..4 {
        press(&mut view, KeyCode::Char('j'));
    }
    let pane = panel(&view).pane;
    assert_eq!(
        press(&mut view, KeyCode::Char('e')),
        vec![Effect::OpenPath {
            pane,
            path: PathBuf::from("/srv/api/Cargo.toml"),
            line: Some(5)
        }]
    );
    press(&mut view, KeyCode::Esc);
    open_history(&mut view);
    press(&mut view, KeyCode::Enter);
    answer(&mut view, FilesAt::Commit("main".into()), "main");
    assert!(press(&mut view, KeyCode::Char('e')).is_empty());
    assert_eq!(
        view.message.as_deref(),
        Some("editing works on the worktree: press w")
    );
}

#[test]
fn stale_answers_are_dropped() {
    let mut view = browsing();
    answer(&mut view, FilesAt::Commit("old".into()), "old");
    assert_eq!(panel(&view).files.reply.as_ref().unwrap().label, "worktree");
}

#[test]
fn files_tab_draws_list_and_file() {
    let mut view = browsing();
    press(&mut view, KeyCode::Enter);
    let got = render(&view, 200, 40);
    assert!(got.contains("worktree · 4 files · 1 changed"), "{got}");
    golden("files_list_200x40", &got);
    press(&mut view, KeyCode::Char('j'));
    press(&mut view, KeyCode::Enter);
    let pane = panel(&view).pane;
    control::on_query(
        &mut view,
        QueryFor::FileText {
            pane,
            at: FilesAt::Worktree,
            path: PathBuf::from("src/lib.rs"),
        },
        Ok(QueryReply::FileText(FileText {
            lines: vec!["pub fn one() -> u32 {".into(), "    1".into(), "}".into()],
            tones: vec![
                vec![ToneSpan {
                    start: 0,
                    end: 6,
                    tone: Tone::Keyword,
                }],
                Vec::new(),
                Vec::new(),
            ],
            note: None,
        })),
    );
    let got = render(&view, 200, 40);
    assert!(got.contains("src/lib.rs · 1 of 4"), "{got}");
    assert!(got.contains("1 pub fn one() -> u32 {"), "{got}");
    golden("files_view_200x40", &got);
}

#[test]
fn changed_only_and_search_stay_fast_on_a_large_repository() {
    // Every file changed, as in a new repository: the switch must not
    // compare each file with each change.
    let mut view = view_at(200);
    on_files_tab(&mut view);
    let files: Vec<PathBuf> = (0..20_000)
        .map(|i| PathBuf::from(format!("src/{i:05}.rs")))
        .collect();
    let pane = panel(&view).pane;
    control::on_query(
        &mut view,
        QueryFor::Files {
            pane,
            at: FilesAt::Worktree,
        },
        Ok(QueryReply::Files(FilesReply {
            top: Some(PathBuf::from("/srv/api")),
            label: "worktree".into(),
            changed: files.clone(),
            files,
            ..FilesReply::default()
        })),
    );
    let start = std::time::Instant::now();
    press(&mut view, KeyCode::Char('c'));
    assert_eq!(shown(&view).len(), 20_001);
    render(&view, 200, 40);
    press(&mut view, KeyCode::Char('/'));
    typed(&mut view, "123");
    // A match at the start of the name first.
    assert_eq!(shown(&view)[0], PathBuf::from("src/12300.rs"));
    render(&view, 200, 40);
    let took = start.elapsed();
    assert!(took < std::time::Duration::from_secs(1), "{took:?}");
}
