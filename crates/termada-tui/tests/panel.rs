//! The diff panel: its rows, layout, and drawing, with no daemon.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::PathBuf;

use common::{NOW_MS, add_turn, golden, render};
use ratatui::layout::Rect;
use termada_proto::{
    Check, CheckKind, Command, Comment, CommentId, CommentStatus, DiffReply, DiffScope, DiffSide,
    Event, FileTones, InputEvent, KeyCode, KeyInput, LineKind, LineRange, Mods, Query, QueryReply,
    Restore, RestorePlan, SessionId, SplitDirection, Staged, Tone, ToneSpan, TurnId,
};
use termada_tui::card::GitAction;
use termada_tui::control::{self, After, Effect, QueryFor};
use termada_tui::panel::{DiffMode, Panel, PanelRow, PanelTab, ToneCache, rows};
use termada_tui::view::{ClientView, Confirmed, Overlay, Prompt, ScopePage, TextTarget};

/// A window whose review panels show every file open, as most of these
/// tests read the lines.
fn view_at(cols: u16) -> ClientView {
    let mut view = common::view_at(cols);
    view.review_all_open = true;
    view
}

const AREA: Rect = Rect {
    x: 0,
    y: 0,
    width: 200,
    height: 40,
};

const DIFF: &str = r#"diff --git a/src/store.rs b/src/store.rs
index 1111111..2222222 100644
--- a/src/store.rs
+++ b/src/store.rs
@@ -10,6 +10,7 @@ impl Store {
     pub fn open(path: &Path) -> Result<Self> {
         let file = File::open(path)?;
-        let limit = 100;
+        let limit = 250;
+        let cache = Cache::new(limit);
         Ok(Self { file, limit })
     }
 }
diff --git a/README.md b/README.md
new file mode 100644
index 0000000..3333333
--- /dev/null
+++ b/README.md
@@ -0,0 +1,2 @@
+# Store
+A small key-value store that keeps its index in memory and its values on disk, compacting the log when it grows past twice its live size.
diff --git a/assets/logo.png b/assets/logo.png
new file mode 100644
index 0000000..4444444
Binary files /dev/null and b/assets/logo.png differ
diff --git a/Cargo.toml b/Cargo.toml
index 5555555..6666666 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1,3 +1,3 @@
 [[package]]
 name = "store"
-version = "0.1.0"
+version = "0.2.0"
\ No newline at end of file
"#;

/// The fixture diff as the daemon answers it for a turn: `Cargo.toml`
/// changed by someone else.
fn reply() -> DiffReply {
    let mut view = termada_review::diff::parse(DIFF.as_bytes());
    view.files[3].also = true;
    DiffReply {
        top: Some(PathBuf::from("/srv/api")),
        view,
        ..DiffReply::default()
    }
}

fn open(view: &mut ClientView, scope: DiffScope, reply: DiffReply) {
    let mut panel = Panel::new(view.focused().unwrap(), scope);
    panel.all_open = view.review_all_open;
    panel.show(reply);
    panel.focused = true;
    panel.cursor = 3;
    view.set_panel(Some(panel));
}

#[test]
fn card_shows_latest_checks() {
    let mut view = view_at(200);
    let turn = add_turn(&mut view);
    let check = |kind: CheckKind, exit_code: i32| Check {
        kind,
        command: "x".into(),
        exit_code,
        at_ms: NOW_MS - 90_000,
    };
    view.model.turns.get_mut(&turn).unwrap().checks = vec![
        check(CheckKind::Test, 1),
        check(CheckKind::Test, 0),
        check(CheckKind::Lint, 2),
    ];
    open(&mut view, DiffScope::Turn(turn), reply());
    let got = render(&view, 200, 40);
    assert!(got.contains("finished · ✓ tests · ✗ lint"), "{got}");
}

#[test]
fn diff_panel_docked() {
    let mut view = view_at(200);
    let turn = add_turn(&mut view);
    open(&mut view, DiffScope::Turn(turn), reply());
    let got = render(&view, 200, 40);
    assert!(
        got.contains("Turn 3 ▾  4 files · +5 −2 · 3 min · finished"),
        "{got}"
    );
    // The turn's prompt and summary stay out of the header.
    assert!(!got.contains("Raised the store limit"), "{got}");
    golden("diff_panel_docked_200x40", &got);
}

#[test]
fn diff_panel_narrow() {
    let mut view = view_at(60);
    open(&mut view, DiffScope::Uncommitted, reply());
    let got = render(&view, 60, 20);
    assert!(got.contains("src/store.rs"), "{got}");
    golden("diff_panel_narrow_60x20", &got);
}

#[test]
fn side_by_side_pairs_lines() {
    let reply = reply();
    let text = |hunk: usize, line: Option<usize>| {
        line.map(|i| reply.view.files[0].hunks[hunk].lines[i].text.clone())
    };
    let pairs: Vec<(Option<String>, Option<String>)> = rows(&reply, DiffMode::SideBySide, &[])
        .into_iter()
        .filter_map(|row| match row {
            PanelRow::Pair {
                file: 0,
                hunk,
                old,
                new,
            } => Some((text(hunk, old), text(hunk, new))),
            _ => None,
        })
        .collect();
    let limit = |n: &str| Some(format!("        let limit = {n};"));
    assert!(pairs.contains(&(limit("100"), limit("250"))), "{pairs:?}");
    assert!(
        pairs.contains(&(None, Some("        let cache = Cache::new(limit);".into()))),
        "{pairs:?}"
    );
    assert_eq!(pairs.len(), 7, "{pairs:?}");
    let unified = rows(&reply, DiffMode::Unified, &[]);
    let lines = unified
        .iter()
        .filter(|r| matches!(r, PanelRow::Line { file: 0, .. }))
        .count();
    assert_eq!(lines, 8);
    assert_eq!(
        reply.view.files[0].hunks[0].lines[2].kind,
        LineKind::Removed
    );
}

#[test]
fn switching_layout_keeps_the_cursor_on_a_hunk_heading() {
    let mut view = view_at(200);
    open(&mut view, DiffScope::Uncommitted, reply());
    let heading = |view: &ClientView| {
        let panel = view.panel().unwrap();
        panel
            .rows
            .iter()
            .position(|r| matches!(r, PanelRow::Hunk { .. }))
            .unwrap()
    };
    let at = heading(&view);
    view.panel_mut().unwrap().cursor = at;
    let was = view.panel().unwrap().rows[at];
    press(&mut view, KeyCode::Char('d'));
    let panel = view.panel().unwrap();
    assert_eq!(panel.rows[panel.cursor], was);
}

#[test]
fn problem_is_shown() {
    let mut view = view_at(140);
    let reply = DiffReply {
        problem: Some("/srv/api is not in a git repository".into()),
        ..DiffReply::default()
    };
    open(&mut view, DiffScope::Uncommitted, reply);
    let got = render(&view, 140, 40);
    assert!(got.contains("/srv/api is not in a git repository"), "{got}");
}

fn press(view: &mut ClientView, code: KeyCode) -> Vec<Effect> {
    control::key(view, AREA, KeyInput::press(code))
}

fn prefix(view: &mut ClientView, c: char) -> Vec<Effect> {
    assert!(control::key(view, AREA, KeyInput::new(KeyCode::Char('b'), Mods::CTRL)).is_empty());
    press(view, KeyCode::Char(c))
}

fn diff_query(view: &ClientView, scope: DiffScope) -> Effect {
    let pane = view.panel().unwrap().pane;
    Effect::Query(
        Query::Diff {
            pane,
            scope,
            place: None,
            open: None,
            hide_whitespace: false,
        },
        QueryFor::Diff {
            pane,
            scope,
            place: None,
            hide_whitespace: false,
        },
    )
}

/// Hands the panel a diff answer; returns what it asks next.
fn answer(view: &mut ClientView, scope: DiffScope, reply: DiffReply) -> Vec<Effect> {
    let pane = view.panel().unwrap().pane;
    control::on_query(
        view,
        QueryFor::Diff {
            pane,
            scope,
            place: None,
            hide_whitespace: false,
        },
        Ok(QueryReply::Diff(reply)),
    )
}

/// The files the effects ask tones for.
fn asked_tones(effects: &[Effect]) -> Vec<PathBuf> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::Query(Query::Highlight { path, .. }, _) => Some(path.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn prefix_d_opens_and_closes_the_panel() {
    let mut view = view_at(200);
    let turn = add_turn(&mut view);
    let scope = DiffScope::Turn(turn);
    let effects = prefix(&mut view, 'd');
    assert_eq!(effects, vec![diff_query(&view, scope)]);
    assert!(view.panel().unwrap().focused);
    answer(&mut view, scope, reply());
    // An answer for a scope the panel no longer shows is dropped.
    assert!(answer(&mut view, DiffScope::Uncommitted, DiffReply::default()).is_empty());
    let panel = view.panel().unwrap();
    assert_eq!(panel.rows, rows(&reply(), DiffMode::Unified, &[]));
    assert!(press(&mut view, KeyCode::Char('j')).is_empty());
    assert_eq!(view.panel().unwrap().cursor, 1);
    assert!(press(&mut view, KeyCode::Esc).is_empty());
    assert!(!view.panel().unwrap().focused);
    assert_eq!(
        press(&mut view, KeyCode::Char('j')),
        vec![Effect::Forward(InputEvent::Key(KeyInput::press(
            KeyCode::Char('j')
        )))]
    );
    prefix(&mut view, 'd');
    assert!(view.panel().unwrap().focused);
    prefix(&mut view, 'd');
    assert!(view.panel().is_none());
}

/// Regression: the panel was one per window, so opening it in one tab
/// showed it, reviewing that tab's agent, in every other tab too.
#[test]
fn a_panel_belongs_to_the_tab_it_opened_in() {
    use termada_tui::draw;
    let mut view = view_at(200);
    let first = view.focused().unwrap();
    let here = view.tab().unwrap().id;
    let other = view
        .model
        .tabs
        .values()
        .find(|t| t.id != here)
        .map(|t| t.layout.panes()[0])
        .unwrap();
    prefix(&mut view, 'd');
    assert!(draw::regions(&view, AREA).panel.is_some());
    view.reveal(other);
    assert_eq!(draw::regions(&view, AREA).panel, None);
    view.reveal(first);
    assert!(draw::regions(&view, AREA).panel.is_some());
}

#[test]
fn scope_keys_query_again() {
    let mut view = view_at(200);
    add_turn(&mut view);
    let session = view.focused_session().unwrap().id;
    prefix(&mut view, 'd');
    assert_eq!(
        press(&mut view, KeyCode::Char('u')),
        vec![diff_query(&view, DiffScope::Uncommitted)]
    );
    assert_eq!(
        press(&mut view, KeyCode::Char('b')),
        vec![diff_query(&view, DiffScope::Branch)]
    );
    let pane = view.panel().unwrap().pane;
    assert_eq!(
        press(&mut view, KeyCode::Char('b')),
        vec![Effect::Query(
            Query::Branches { pane, place: None },
            QueryFor::Branches { pane }
        )]
    );
    let branches = vec!["main".to_owned(), "work".to_owned()];
    control::on_query(
        &mut view,
        QueryFor::Branches { pane },
        Ok(QueryReply::Branches(branches.clone())),
    );
    assert_eq!(
        view.overlay,
        Some(Overlay::ScopeMenu {
            page: ScopePage::Bases {
                query: String::new(),
                branches: Some(branches),
            },
            cursor: 0,
        })
    );
    press(&mut view, KeyCode::Char('m'));
    press(&mut view, KeyCode::Down);
    let effects = press(&mut view, KeyCode::Enter);
    assert!(
        effects.contains(&Effect::Command(
            Command::SessionSetBase {
                session,
                base: Some("main".into()),
            },
            After::Nothing,
        )),
        "{effects:?}"
    );
    assert_eq!(view.overlay, None);
}

#[test]
fn e_opens_the_editor_at_the_line() {
    let mut view = view_at(200);
    prefix(&mut view, 'd');
    answer(&mut view, DiffScope::Uncommitted, reply());
    let pane = view.panel().unwrap().pane;
    let open = |line| Effect::OpenPath {
        pane,
        path: PathBuf::from("/srv/api/src/store.rs"),
        line: Some(line),
    };
    // File, hunk, two context lines, the removed line (old 12), then the
    // added lines (new 12 and 13).
    for _ in 0..6 {
        press(&mut view, KeyCode::Char('j'));
    }
    assert_eq!(press(&mut view, KeyCode::Char('e')), vec![open(13)]);
    press(&mut view, KeyCode::Char('k'));
    assert_eq!(press(&mut view, KeyCode::Char('e')), vec![open(12)]);
    press(&mut view, KeyCode::Char('k'));
    assert_eq!(press(&mut view, KeyCode::Char('e')), vec![open(12)]);
}

/// Regression: a branch answer with no base opened the base picker by
/// itself, over the agent's pane, and the problem was cut off at the
/// panel's edge.
#[test]
fn a_missing_base_opens_nothing_and_says_what_to_do() {
    let mut view = view_at(200);
    prefix(&mut view, 'd');
    press(&mut view, KeyCode::Char('b'));
    let pane = view.panel().unwrap().pane;
    let problem = "no base found (no gh-merge-base, repository default, origin, main, or \
                   master); choose a base";
    let none = || DiffReply {
        top: Some(PathBuf::from("/srv/api")),
        problem: Some(problem.into()),
        ..DiffReply::default()
    };
    let what = QueryFor::Diff {
        pane,
        scope: DiffScope::Branch,
        place: None,
        hide_whitespace: false,
    };
    let effects = control::on_query(&mut view, what, Ok(QueryReply::Diff(none())));
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::Query(Query::Branches { .. }, _))),
        "{effects:?}"
    );
    assert_eq!(view.overlay, None);
    let got = render(&view, 200, 40);
    let words = got.split_whitespace().collect::<Vec<_>>().join(" ");
    let panel_only: String = got
        .lines()
        .map(|l| l.chars().skip(125).collect::<String>())
        .collect::<Vec<_>>()
        .join(" ");
    let panel_words = panel_only.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(panel_words.contains(problem), "{got}");
    assert!(words.contains("b picks another base"), "{got}");
}

#[test]
fn covering_panel_hides_when_unfocused() {
    use termada_tui::draw;
    // At 100 columns (Rail) the panes cannot keep 40 beside the panel, so
    // it covers them; once the pane has the keys it must show the pane.
    let mut view = view_at(100);
    prefix(&mut view, 'd');
    let area = Rect::new(0, 0, 100, 30);
    let r = draw::regions(&view, area);
    assert_eq!(r.panel, Some(r.panes));
    press(&mut view, KeyCode::Esc);
    assert_eq!(draw::regions(&view, area).panel, None);
    // Wide enough to sit beside the panes, it stays shown unfocused.
    let mut wide = view_at(200);
    prefix(&mut wide, 'd');
    press(&mut wide, KeyCode::Esc);
    assert!(draw::regions(&wide, AREA).panel.is_some());
}

/// Regression: the prefix pressed twice went to a focused panel, which
/// drops ctrl keys, so the agent never got it.
#[test]
fn the_doubled_prefix_reaches_the_agent_from_a_focused_panel() {
    let mut view = view_at(200);
    prefix(&mut view, 'd');
    let ctrl_b = KeyInput::new(KeyCode::Char('b'), Mods::CTRL);
    assert!(control::key(&mut view, AREA, ctrl_b.clone()).is_empty());
    assert_eq!(
        control::key(&mut view, AREA, ctrl_b.clone()),
        vec![Effect::Forward(InputEvent::Key(ctrl_b))]
    );
}

/// Regression: a panel covering the panes blanked its cells with an empty
/// style, so the agent's own backgrounds, such as its diff's red and green,
/// showed through every cell the panel left blank.
#[test]
fn covering_panel_leaves_no_pane_colour_under_it() {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use termada_proto::{Color, Size};
    use termada_tui::draw;
    let mut view = view_at(100);
    let pane = view.focused().unwrap();
    let line = "x".repeat(100);
    let mut screen = common::text_screen(
        &vec![line.as_str(); 30],
        Size {
            cols: 100,
            rows: 30,
        },
    );
    for cell in screen.rows.iter_mut().flatten() {
        cell.style.bg = Color::Rgb(61, 1, 0);
    }
    view.screens.insert(pane, screen);
    let drawn = |view: &ClientView| {
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        term.draw(|f| {
            draw::frame(f, view);
        })
        .unwrap();
        term.backend().buffer().clone()
    };
    let area = Rect::new(0, 0, 100, 30);
    let panes = draw::regions(&view, area).panes;
    let pane_bg = drawn(&view)[(panes.x + 1, panes.y + 1)].bg;
    prefix(&mut view, 'd');
    let covered = draw::regions(&view, area).panel.unwrap();
    let buf = drawn(&view);
    for y in covered.top()..covered.bottom() {
        for x in covered.left()..covered.right() {
            assert_ne!(
                buf[(x, y)].bg,
                pane_bg,
                "({x}, {y}) {:?}",
                buf[(x, y)].symbol()
            );
        }
    }
}

#[test]
fn panel_follows_the_focused_agent() {
    let mut view = view_at(200);
    let older = add_turn(&mut view);
    let newer = add_turn(&mut view);
    view.model.turns.get_mut(&newer).unwrap().number = 4;
    view.model.turns.get_mut(&newer).unwrap().started_ms = NOW_MS;
    prefix(&mut view, 'd');
    assert_eq!(view.panel().unwrap().scope, DiffScope::Turn(newer));
    press(&mut view, KeyCode::Char('['));
    assert_eq!(view.panel().unwrap().scope, DiffScope::Turn(older));
    // `t` goes back to the newest turn.
    press(&mut view, KeyCode::Char('t'));
    assert_eq!(view.panel().unwrap().scope, DiffScope::Turn(newer));
    // Focus another agent; prefix+d reviews that one.
    press(&mut view, KeyCode::Esc);
    let first = view.panel().unwrap().pane;
    control::dispatch(
        &mut view,
        AREA,
        termada_tui::action::Action::FocusPane(termada_proto::Direction::Right),
    );
    let other = view.focused().unwrap();
    assert_ne!(other, first);
    let effects = prefix(&mut view, 'd');
    let panel = view.panel().unwrap();
    assert_eq!((panel.pane, panel.focused), (other, true));
    assert_eq!(effects, vec![diff_query(&view, DiffScope::Uncommitted)]);
}

/// Tones for `src/store.rs`: `let` on new line 12 is a keyword.
fn store_tones() -> FileTones {
    let mut new = vec![Vec::new(); 16];
    new[11] = vec![ToneSpan {
        start: 8,
        end: 11,
        tone: Tone::Keyword,
    }];
    FileTones {
        old: vec![Vec::new(); 15],
        new,
        new_text: Vec::new(),
    }
}

/// Answers every tone question in `effects` with `tones_for(path)`.
fn answer_tones(
    view: &mut ClientView,
    effects: &[Effect],
    tones_for: impl Fn(&std::path::Path) -> FileTones,
) -> Vec<Effect> {
    let mut next = Vec::new();
    for effect in effects {
        if let Effect::Query(Query::Highlight { path, .. }, what) = effect {
            next.extend(control::on_query(
                view,
                what.clone(),
                Ok(QueryReply::Highlight(tones_for(path))),
            ));
        }
    }
    next
}

fn has_tones(view: &ClientView, path: &str) -> bool {
    view.panel()
        .unwrap()
        .tones
        .get(std::path::Path::new(path))
        .is_some()
}

#[test]
fn tones_colour_lines() {
    use ratatui::style::Color;
    let mut view = view_at(200);
    prefix(&mut view, 'd');
    let asked = answer(&mut view, DiffScope::Uncommitted, reply());
    answer_tones(&mut view, &asked, |p| {
        if p == std::path::Path::new("src/store.rs") {
            store_tones()
        } else {
            FileTones::default()
        }
    });
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(200, 40)).unwrap();
    term.draw(|f| {
        termada_tui::draw::frame(f, &view);
    })
    .unwrap();
    let buf = term.backend().buffer();
    let (x, y) = (0..40)
        .find_map(|y| {
            let line: String = (0..200).map(|x| buf[(x, y)].symbol()).collect();
            let at = line.find("let limit = 250")?;
            Some((u16::try_from(line[..at].chars().count()).unwrap(), y))
        })
        .unwrap();
    assert_eq!(buf[(x, y)].fg, Color::Magenta, "let");
    assert_eq!(buf[(x + 4, y)].fg, Color::Reset, "limit");
    let sign = (0..x).rev().find(|c| buf[(*c, y)].symbol() == "+").unwrap();
    assert_eq!(buf[(sign, y)].fg, Color::Green, "sign");
}

#[test]
fn visible_files_are_asked_once() {
    let mut view = view_at(200);
    prefix(&mut view, 'd');
    let asked = answer(&mut view, DiffScope::Uncommitted, reply());
    // The binary file has no text to colour.
    assert_eq!(
        asked_tones(&asked),
        ["src/store.rs", "README.md", "Cargo.toml"].map(PathBuf::from)
    );
    assert!(asked_tones(&press(&mut view, KeyCode::Char('j'))).is_empty());
    let next = answer_tones(&mut view, &asked, |_| FileTones::default());
    assert!(asked_tones(&next).is_empty(), "{next:?}");
    // A refresh with the same diff asks nothing again.
    assert!(asked_tones(&answer(&mut view, DiffScope::Uncommitted, reply())).is_empty());
}

#[test]
fn changed_files_drop_tones() {
    let mut view = view_at(200);
    prefix(&mut view, 'd');
    let asked = answer(&mut view, DiffScope::Uncommitted, reply());
    let store = asked
        .iter()
        .find(|e| asked_tones(std::slice::from_ref(*e)) == [PathBuf::from("src/store.rs")])
        .unwrap()
        .clone();
    // README.md is answered; src/store.rs's question is still out.
    let readme: Vec<Effect> = asked.iter().filter(|e| **e != store).cloned().collect();
    answer_tones(&mut view, &readme, |_| FileTones::default());
    let mut changed = reply();
    changed.view.files[0].hunks[0].lines[3].text = "        let limit = 300;".into();
    let again = answer(&mut view, DiffScope::Uncommitted, changed.clone());
    // Its question is still out, so nothing new is asked yet.
    assert!(asked_tones(&again).is_empty(), "{again:?}");
    assert!(has_tones(&view, "README.md"));
    // The answer asked before the change lands after it: dropped, asked again.
    let after = answer_tones(&mut view, &[store], |_| store_tones());
    assert!(!has_tones(&view, "src/store.rs"));
    assert_eq!(asked_tones(&after), [PathBuf::from("src/store.rs")]);
    answer_tones(&mut view, &after, |_| store_tones());
    assert!(has_tones(&view, "src/store.rs"));
    // A later change drops the tones it has and asks again.
    let mut later = changed;
    later.view.files[0].hunks[0].lines[3].text = "        let limit = 400;".into();
    let last = answer(&mut view, DiffScope::Uncommitted, later);
    assert!(!has_tones(&view, "src/store.rs"));
    assert!(has_tones(&view, "README.md"));
    assert_eq!(asked_tones(&last), [PathBuf::from("src/store.rs")]);
}

#[test]
fn cache_evicts_least_recent() {
    let one = store_tones();
    let size = termada_tui::panel::tones_size(&one);
    let mut cache = ToneCache::new(size * 2);
    for name in ["a", "b", "c"] {
        cache.insert(PathBuf::from(name), one.clone());
    }
    let has = |c: &ToneCache, n: &str| c.get(std::path::Path::new(n)).is_some();
    assert!(!has(&cache, "a") && has(&cache, "b") && has(&cache, "c"));
    cache.touch(std::path::Path::new("b"));
    cache.insert(PathBuf::from("d"), one);
    assert!(has(&cache, "b") && !has(&cache, "c") && has(&cache, "d"));
}

/// The panel open on the uncommitted diff, answered, with the cursor on
/// the first row.
fn uncommitted(view: &mut ClientView) -> SessionId {
    prefix(view, 'd');
    answer(view, DiffScope::Uncommitted, reply());
    view.focused_session().unwrap().id
}

fn type_text(view: &mut ClientView, text: &str) {
    for c in text.chars() {
        assert!(press(view, KeyCode::Char(c)).is_empty());
    }
}

fn down(view: &mut ClientView, n: usize) {
    for _ in 0..n {
        press(view, KeyCode::Char('j'));
    }
}

#[test]
fn c_writes_a_comment_on_the_selection() {
    let mut view = view_at(200);
    let session = uncommitted(&mut view);
    // Row 5 is new line 12, `let limit = 250;`; row 6 is new line 13.
    down(&mut view, 5);
    press(&mut view, KeyCode::Char('V'));
    down(&mut view, 1);
    assert!(press(&mut view, KeyCode::Char('c')).is_empty());
    let got = render(&view, 200, 40);
    assert!(got.contains("Comment on lines 12-13"), "{got}");
    type_text(&mut view, "smaller");
    let effects = press(&mut view, KeyCode::Enter);
    assert_eq!(
        effects,
        vec![Effect::Command(
            Command::CommentAdd {
                session,
                scope: DiffScope::Uncommitted,
                top: PathBuf::from("/srv/api"),
                path: PathBuf::from("src/store.rs"),
                lines: Some(LineRange {
                    side: DiffSide::New,
                    start: 12,
                    end: 13,
                }),
                excerpt: vec![
                    "+        let limit = 250;".into(),
                    "+        let cache = Cache::new(limit);".into(),
                ],
                text: "smaller".into(),
            },
            After::Nothing,
        )]
    );
    assert_eq!(view.overlay, None);
    assert_eq!(view.panel().unwrap().anchor, None);
}

#[test]
fn c_on_a_file_row_comments_the_file() {
    let mut view = view_at(200);
    uncommitted(&mut view);
    // Row 10 is README.md's heading.
    down(&mut view, 10);
    press(&mut view, KeyCode::Char('c'));
    type_text(&mut view, "why");
    // alt+enter starts a new line.
    control::key(&mut view, AREA, KeyInput::new(KeyCode::Enter, Mods::ALT));
    type_text(&mut view, "this");
    let effects = press(&mut view, KeyCode::Enter);
    let [
        Effect::Command(
            Command::CommentAdd {
                path, lines, text, ..
            },
            _,
        ),
    ] = effects.as_slice()
    else {
        panic!("{effects:?}")
    };
    assert_eq!((path, lines), (&PathBuf::from("README.md"), &None));
    assert_eq!(text, "why\nthis");
    // Esc cancels writing; nothing is sent.
    press(&mut view, KeyCode::Char('c'));
    type_text(&mut view, "never");
    assert!(press(&mut view, KeyCode::Esc).is_empty());
    assert_eq!(view.overlay, None);
}

fn comment(
    session: SessionId,
    scope: DiffScope,
    path: &str,
    lines: Option<LineRange>,
    text: &str,
) -> Comment {
    Comment {
        id: CommentId::new(),
        session,
        conversation: None,
        scope,
        top: PathBuf::from("/srv/api"),
        path: path.into(),
        lines,
        excerpt: vec![],
        text: text.into(),
        status: CommentStatus::Queued,
        reason: None,
        created_ms: NOW_MS,
        changed_ms: NOW_MS,
    }
}

/// Puts `c` in the model and tells the panel, as the event stream does.
fn add_comment(view: &mut ClientView, c: Comment) -> CommentId {
    let id = c.id;
    let event = Event::CommentAdded { comment: c };
    view.model.apply(&event);
    control::panel_event(view, &event);
    id
}

fn line(side: DiffSide, n: u32) -> Option<LineRange> {
    Some(LineRange {
        side,
        start: n,
        end: n,
    })
}

#[test]
fn comment_rows_follow_their_line() {
    let mut view = view_at(200);
    let session = uncommitted(&mut view);
    let scope = DiffScope::Uncommitted;
    let new = add_comment(
        &mut view,
        comment(
            session,
            scope,
            "src/store.rs",
            line(DiffSide::New, 12),
            "Use a cache",
        ),
    );
    let old = add_comment(
        &mut view,
        comment(
            session,
            scope,
            "src/store.rs",
            line(DiffSide::Old, 12),
            "Why 100?",
        ),
    );
    let file = add_comment(
        &mut view,
        comment(session, scope, "README.md", None, "Shorter"),
    );
    add_comment(
        &mut view,
        comment(
            session,
            DiffScope::Branch,
            "src/store.rs",
            line(DiffSide::New, 12),
            "Elsewhere",
        ),
    );
    let panel = view.panel().unwrap();
    let at = |id: CommentId| {
        panel
            .rows
            .iter()
            .position(|r| matches!(r, PanelRow::Comment { comment, .. } if *comment == id))
    };
    // Rows 4 and 5 are old line 12 and new line 12; row 10 is README.md.
    assert_eq!(at(old), Some(5));
    assert_eq!(at(new), Some(7));
    assert_eq!(at(file), Some(13));
    assert_eq!(
        panel.rows.len(),
        rows(&reply(), DiffMode::Unified, &[]).len() + 3
    );
    let got = render(&view, 200, 40);
    assert!(got.contains("You · line 12 (before the change)"), "{got}");
    assert!(got.contains("Use a cache"), "{got}");
    assert!(!got.contains("Elsewhere"), "{got}");
    // Every queued comment of the session counts, in any scope.
    assert!(got.contains("4 comments · S send"), "{got}");
}

#[test]
fn x_deletes_and_shift_s_sends() {
    let mut view = view_at(200);
    let session = uncommitted(&mut view);
    let id = add_comment(
        &mut view,
        comment(
            session,
            DiffScope::Uncommitted,
            "src/store.rs",
            line(DiffSide::New, 12),
            "Use a cache",
        ),
    );
    // The comment row follows new line 12, row 5.
    down(&mut view, 6);
    assert_eq!(
        press(&mut view, KeyCode::Char('x')),
        vec![Effect::Command(
            Command::CommentDelete { comment: id },
            After::Nothing
        )]
    );
    // `c` on a comment edits it.
    press(&mut view, KeyCode::Char('c'));
    type_text(&mut view, " now");
    assert_eq!(
        press(&mut view, KeyCode::Enter),
        vec![Effect::Command(
            Command::CommentEdit {
                comment: id,
                text: "Use a cache now".into()
            },
            After::Nothing
        )]
    );
    assert_eq!(
        press(&mut view, KeyCode::Char('S')),
        vec![Effect::Command(
            Command::CommentSend { session },
            After::Nothing
        )]
    );
}

#[test]
fn esc_clears_the_selection_first() {
    let mut view = view_at(200);
    uncommitted(&mut view);
    down(&mut view, 3);
    press(&mut view, KeyCode::Char('V'));
    assert_eq!(view.panel().unwrap().anchor, Some(3));
    press(&mut view, KeyCode::Esc);
    let panel = view.panel().unwrap();
    assert_eq!((panel.anchor, panel.focused), (None, true));
    press(&mut view, KeyCode::Esc);
    assert!(!view.panel().unwrap().focused);
}

fn restore_plan(
    turn: TurnId,
    files: &[&str],
    unrestorable: &[&str],
    head_moved: bool,
) -> RestorePlan {
    RestorePlan {
        turn,
        files: files.iter().map(PathBuf::from).collect(),
        unrestorable: unrestorable.iter().map(PathBuf::from).collect(),
        head_moved,
        top: PathBuf::from("/srv/api"),
        edited_since: Vec::new(),
        unreported: Vec::new(),
        shared: Vec::new(),
        ignored: Vec::new(),
        elsewhere: Vec::new(),
    }
}

/// The effects other than tone questions.
fn without_tones(effects: Vec<Effect>) -> Vec<Effect> {
    effects
        .into_iter()
        .filter(|e| !matches!(e, Effect::Query(Query::Highlight { .. }, _)))
        .collect()
}

#[test]
fn shift_r_asks_for_a_restore_plan() {
    let mut view = view_at(200);
    let turn = add_turn(&mut view);
    open(&mut view, DiffScope::Turn(turn), reply());
    assert_eq!(
        without_tones(press(&mut view, KeyCode::Char('R'))),
        vec![Effect::Query(
            Query::RestorePlan {
                turn,
                place: Some(PathBuf::from("/srv/api")),
            },
            QueryFor::RestorePlan { turn }
        )]
    );
    open(&mut view, DiffScope::Uncommitted, reply());
    assert!(without_tones(press(&mut view, KeyCode::Char('R'))).is_empty());
    assert_eq!(
        view.message.as_deref(),
        Some("restore works on a turn: press t")
    );
}

#[test]
fn restore_question_lists_files_and_warns() {
    let turn = TurnId::new();
    let q = |plan: &RestorePlan| control::restore_question(plan, 4);
    assert_eq!(
        q(&restore_plan(turn, &["a.rs", "b.rs", "c.rs"], &[], false)).as_deref(),
        Some("restore 3 files in api to before turn 4: a.rs, b.rs, c.rs?")
    );
    assert_eq!(
        q(&restore_plan(
            turn,
            &["a.rs", "b.rs", "c.rs", "d.rs", "e.rs"],
            &[],
            false
        ))
        .as_deref(),
        Some("restore 5 files in api to before turn 4: a.rs, b.rs, c.rs and 2 more?")
    );
    assert_eq!(
        q(&restore_plan(turn, &["a.rs"], &["big.bin"], true)).as_deref(),
        Some(
            "restore 1 file in api to before turn 4: a.rs? HEAD moved since this turn. \
             1 file is too large to restore."
        )
    );
    assert_eq!(q(&restore_plan(turn, &[], &["big.bin"], false)), None);
}

#[test]
fn plan_reply_opens_the_confirm_prompt() {
    let mut view = view_at(200);
    let turn = add_turn(&mut view);
    open(&mut view, DiffScope::Turn(turn), reply());
    let plan = restore_plan(turn, &["src/store.rs"], &[], false);
    let files = plan.files.clone();
    control::on_query(
        &mut view,
        QueryFor::RestorePlan { turn },
        Ok(QueryReply::RestorePlan(plan)),
    );
    assert_eq!(
        view.prompt,
        Some(Prompt::Confirm {
            question: "restore 1 file in api to before turn 3: src/store.rs?".into(),
            on_yes: Confirmed::RestoreTurn {
                turn,
                files: files.clone(),
                place: Some(PathBuf::from("/srv/api")),
                retry: false,
            },
        })
    );
    assert_eq!(
        press(&mut view, KeyCode::Char('y')),
        vec![Effect::Command(
            Command::TurnRestore {
                turn,
                files,
                place: Some(PathBuf::from("/srv/api")),
            },
            After::Nothing
        )]
    );

    control::on_query(
        &mut view,
        QueryFor::RestorePlan { turn },
        Ok(QueryReply::RestorePlan(restore_plan(turn, &[], &[], false))),
    );
    assert_eq!(view.prompt, None);
    assert_eq!(
        view.message.as_deref(),
        Some("nothing to restore: the agent's files match before this turn")
    );
}

#[test]
fn shift_u_undoes_a_restore() {
    let mut view = view_at(200);
    let turn = add_turn(&mut view);
    open(&mut view, DiffScope::Turn(turn), reply());
    without_tones(press(&mut view, KeyCode::Char('U')));
    assert_eq!(view.message.as_deref(), Some("nothing to undo"));
    assert_eq!(view.prompt, None);

    let point = view.model.turns[&turn].places[0].end.clone().unwrap();
    view.model.turns.get_mut(&turn).unwrap().restored = Some(Restore {
        point,
        files: vec!["a.rs".into(), "b.rs".into()],
        at_ms: NOW_MS,
    });
    without_tones(press(&mut view, KeyCode::Char('U')));
    assert_eq!(
        view.prompt,
        Some(Prompt::Confirm {
            question: "undo the restore of 2 files in api from turn 3?".into(),
            on_yes: Confirmed::UndoRestore(turn),
        })
    );
    assert_eq!(
        press(&mut view, KeyCode::Char('y')),
        vec![Effect::Command(
            Command::TurnRestoreUndo { turn },
            After::Nothing
        )]
    );
}

#[test]
fn card_marks_a_restored_turn() {
    let mut view = view_at(200);
    let turn = add_turn(&mut view);
    let point = view.model.turns[&turn].places[0].end.clone().unwrap();
    view.model.turns.get_mut(&turn).unwrap().restored = Some(Restore {
        point,
        files: vec!["a.rs".into()],
        at_ms: NOW_MS,
    });
    open(&mut view, DiffScope::Turn(turn), reply());
    let got = render(&view, 200, 40);
    assert!(got.contains("finished · restored"), "{got}");
}

fn tab_of(view: &ClientView) -> PanelTab {
    view.panel().unwrap().tab
}

#[test]
fn digits_and_tab_switch_panel_tabs() {
    let mut view = view_at(200);
    open(&mut view, DiffScope::Uncommitted, reply());
    press(&mut view, KeyCode::Char('2'));
    assert_eq!(tab_of(&view), PanelTab::Files);
    press(&mut view, KeyCode::Char('3'));
    assert_eq!(tab_of(&view), PanelTab::Processes);
    press(&mut view, KeyCode::Tab);
    assert_eq!(tab_of(&view), PanelTab::Diff);
    press(&mut view, KeyCode::BackTab);
    assert_eq!(tab_of(&view), PanelTab::Processes);
    press(&mut view, KeyCode::Char('1'));
    assert_eq!(tab_of(&view), PanelTab::Diff);
}

#[test]
fn diff_keys_do_nothing_on_other_tabs() {
    let mut view = view_at(200);
    open(&mut view, DiffScope::Branch, reply());
    press(&mut view, KeyCode::Char('3'));
    assert!(press(&mut view, KeyCode::Char('u')).is_empty());
    assert_eq!(view.panel().unwrap().scope, DiffScope::Branch);
}

#[test]
fn tab_line_names_every_tab() {
    let mut view = view_at(200);
    open(&mut view, DiffScope::Uncommitted, reply());
    press(&mut view, KeyCode::Char('3'));
    let got = render(&view, 200, 40);
    assert!(got.contains(" Diff   Files   Processes"), "{got}");
}

#[test]
fn clicking_a_tab_name_switches_to_it() {
    let mut view = view_at(200);
    open(&mut view, DiffScope::Uncommitted, reply());
    let rect = termada_tui::draw::regions(&view, AREA).panel.unwrap();
    let (_, from, _) = termada_tui::draw::panel::tab_columns()
        .into_iter()
        .find(|(tab, ..)| *tab == PanelTab::Processes)
        .unwrap();
    let click = termada_proto::MouseInput {
        kind: termada_proto::MouseKind::Down(termada_proto::MouseButton::Left),
        col: rect.x + from,
        row: rect.y,
        mods: Mods::NONE,
    };
    control::mouse(&mut view, AREA, click);
    assert_eq!(tab_of(&view), PanelTab::Processes);
}

/// The uncommitted diff with `staged` marks, cursor on `src/store.rs`.
fn uncommitted_with(staged: &[(&str, Staged)]) -> ClientView {
    let mut view = view_at(200);
    let mut r = reply();
    r.view.files[3].also = false;
    r.staged = staged.iter().map(|(p, s)| (PathBuf::from(p), *s)).collect();
    open(&mut view, DiffScope::Uncommitted, r);
    view.panel_mut().unwrap().cursor = 0;
    view
}

fn stage_command(view: &ClientView, paths: &[&str], stage: bool) -> Effect {
    Effect::Command(
        Command::GitStage {
            pane: view.panel().unwrap().pane,
            paths: paths.iter().map(PathBuf::from).collect(),
            stage,
            place: termada_tui::control::shown_top(view.panel().unwrap()),
        },
        After::RefreshPanel,
    )
}

#[test]
fn space_toggles_staging_of_the_file() {
    let mut view = uncommitted_with(&[]);
    let effects = without_tones(press(&mut view, KeyCode::Char(' ')));
    assert_eq!(effects, vec![stage_command(&view, &["src/store.rs"], true)]);

    let mut view = uncommitted_with(&[("src/store.rs", Staged::All)]);
    let effects = without_tones(press(&mut view, KeyCode::Char(' ')));
    assert_eq!(
        effects,
        vec![stage_command(&view, &["src/store.rs"], false)]
    );

    // Part staged: space stages the rest.
    let mut view = uncommitted_with(&[("src/store.rs", Staged::Part)]);
    let effects = without_tones(press(&mut view, KeyCode::Char(' ')));
    assert_eq!(effects, vec![stage_command(&view, &["src/store.rs"], true)]);
}

#[test]
fn space_outside_uncommitted_explains() {
    let mut view = view_at(200);
    open(&mut view, DiffScope::Branch, reply());
    assert!(without_tones(press(&mut view, KeyCode::Char(' '))).is_empty());
    assert_eq!(
        view.message.as_deref(),
        Some("staging works on uncommitted changes: press u")
    );
}

#[test]
fn shift_a_stages_every_file() {
    let mut view = uncommitted_with(&[("README.md", Staged::All)]);
    let effects = without_tones(press(&mut view, KeyCode::Char('A')));
    assert_eq!(
        effects,
        vec![stage_command(
            &view,
            &["src/store.rs", "README.md", "assets/logo.png", "Cargo.toml"],
            true
        )]
    );
}

#[test]
fn tree_marks_staged_files() {
    let view = uncommitted_with(&[("src/store.rs", Staged::All), ("README.md", Staged::Part)]);
    let got = render(&view, 200, 40);
    assert!(got.contains("2 staged"), "{got}");
    assert!(got.contains("● store.rs"), "{got}");
    assert!(got.contains("◐ README.md"), "{got}");
}

fn split(view: &ClientView, argv: Vec<String>) -> Effect {
    Effect::Command(
        Command::PaneSplit {
            pane: view.panel().unwrap().pane,
            direction: SplitDirection::SideBySide,
            cwd: None,
            argv,
            temporary: true,
        },
        After::Reveal,
    )
}

#[test]
fn shift_c_asks_for_a_commit_message() {
    let mut view = uncommitted_with(&[("src/store.rs", Staged::All)]);
    let pane = view.panel().unwrap().pane;
    assert!(without_tones(press(&mut view, KeyCode::Char('C'))).is_empty());
    assert_eq!(
        view.prompt,
        Some(Prompt::Text {
            target: TextTarget::Commit(pane, GitAction::Commit),
            text: String::new(),
            at: None,
        })
    );
    type_text(&mut view, "Fix it");
    let effects = without_tones(press(&mut view, KeyCode::Enter));
    assert_eq!(
        effects,
        vec![split(
            &view,
            control::git_argv(GitAction::Commit, "Fix it", "")
        )]
    );
    assert_eq!(view.prompt, None);
}

#[test]
fn commit_with_nothing_staged_takes_every_change() {
    let mut view = uncommitted_with(&[]);
    let pane = view.panel().unwrap().pane;
    assert!(without_tones(press(&mut view, KeyCode::Char('C'))).is_empty());
    assert!(
        matches!(
            view.prompt,
            Some(Prompt::Text {
                target: TextTarget::Commit(p, GitAction::Commit),
                ..
            }) if p == pane
        ),
        "{:?}",
        view.prompt
    );
}

#[test]
fn empty_commit_message_does_nothing() {
    let mut view = uncommitted_with(&[("src/store.rs", Staged::All)]);
    press(&mut view, KeyCode::Char('C'));
    type_text(&mut view, "  ");
    assert!(without_tones(press(&mut view, KeyCode::Enter)).is_empty());
    assert_eq!(view.prompt, None);
}

#[test]
fn commit_prompt_is_labelled() {
    let mut view = uncommitted_with(&[("src/store.rs", Staged::All)]);
    press(&mut view, KeyCode::Char('C'));
    type_text(&mut view, "Fix");
    let got = render(&view, 200, 40);
    assert!(got.contains("Commit message"), "{got}");
    assert!(got.contains("Fix█"), "{got}");
}

#[test]
fn shift_p_confirms_then_pushes() {
    let mut view = view_at(200);
    open(&mut view, DiffScope::Branch, reply());
    let pane = view.panel().unwrap().pane;
    assert!(without_tones(press(&mut view, KeyCode::Char('P'))).is_empty());
    assert_eq!(
        view.prompt,
        Some(Prompt::Confirm {
            question: "push the branch to its remote?".into(),
            on_yes: Confirmed::Git(pane, GitAction::Push)
        })
    );
    let effects = without_tones(press(&mut view, KeyCode::Char('y')));
    assert_eq!(
        effects,
        vec![split(&view, control::git_argv(GitAction::Push, "", ""))]
    );
}

#[test]
fn shift_o_confirms_then_opens_a_pull_request() {
    let mut view = view_at(200);
    let turn = add_turn(&mut view);
    open(&mut view, DiffScope::Turn(turn), reply());
    let pane = view.panel().unwrap().pane;
    press(&mut view, KeyCode::Char('O'));
    assert_eq!(
        view.prompt,
        Some(Prompt::Confirm {
            question: "open a pull request for the branch?".into(),
            on_yes: Confirmed::Git(pane, GitAction::CreatePr)
        })
    );
    let effects = without_tones(press(&mut view, KeyCode::Char('y')));
    assert_eq!(
        effects,
        vec![split(&view, control::git_argv(GitAction::CreatePr, "", ""))]
    );
}

#[test]
fn a_revealed_new_pane_takes_the_keys_from_the_panel() {
    // C, P, O, and e open a pane whose prompts need the keyboard.
    let mut view = uncommitted_with(&[("src/store.rs", Staged::All)]);
    let agent = view.panel().unwrap().pane;
    let tab = view.model.panes[&agent].tab;
    let other = view
        .model
        .panes
        .values()
        .find(|p| p.id != agent && p.tab == tab)
        .or_else(|| view.model.panes.values().find(|p| p.id != agent))
        .unwrap()
        .id;
    control::reveal_new(&mut view, other, false);
    assert_eq!(view.focused(), Some(other));
    assert!(!view.panel().unwrap().focused);
    assert!(!view.zoomed);
}

/// Regression: a diff refresh that kept failing the same way put its error
/// back on the status line every 2 s, after each key or timeout cleared it.
#[test]
fn a_repeated_refresh_error_shows_once() {
    let mut view = view_at(200);
    prefix(&mut view, 'd');
    let pane = view.panel().unwrap().pane;
    let what = QueryFor::Diff {
        pane,
        scope: DiffScope::Uncommitted,
        place: None,
        hide_whitespace: false,
    };
    let failed = || {
        Err(termada_proto::CommandError::Invalid {
            reason: "git failed".into(),
        })
    };
    control::on_query(&mut view, what.clone(), failed());
    assert_eq!(view.message.as_deref(), Some("git failed"));
    view.message = None;
    control::on_query(&mut view, what.clone(), failed());
    assert_eq!(view.message, None, "the same error again stays quiet");
    control::on_query(
        &mut view,
        what.clone(),
        Ok(QueryReply::Diff(DiffReply::default())),
    );
    control::on_query(&mut view, what, failed());
    assert!(view.message.is_some(), "after a success it shows again");
}

/// Regression: a panel that covers the panes (too little room beside
/// them) hides after Esc, but went on asking for its diff every 2 s.
#[test]
fn a_hidden_covering_panel_does_not_refresh() {
    let narrow = Rect::new(0, 0, 100, 30);
    let mut view = view_at(100);
    assert!(
        control::key(
            &mut view,
            narrow,
            KeyInput::new(KeyCode::Char('b'), Mods::CTRL)
        )
        .is_empty()
    );
    control::key(&mut view, narrow, KeyInput::press(KeyCode::Char('d')));
    let scope = view.panel().unwrap().scope;
    answer(&mut view, scope, DiffReply::default());
    control::key(&mut view, narrow, KeyInput::press(KeyCode::Esc));
    let panel = view.panel().unwrap();
    assert!(!panel.focused);
    assert!(
        termada_tui::draw::regions(&view, narrow).panel.is_none(),
        "hidden"
    );
    view.now_ms += control::REFRESH_MS;
    assert!(control::panel_tick(&mut view, narrow).is_empty());
}

/// Regression: `C` in a pane outside a repository said "nothing staged".
#[test]
fn commit_outside_a_repository_says_so() {
    let mut view = view_at(200);
    prefix(&mut view, 'd');
    let scope = view.panel().unwrap().scope;
    let problem = "/srv/notes is not in a git repository";
    answer(
        &mut view,
        scope,
        DiffReply {
            problem: Some(problem.into()),
            ..DiffReply::default()
        },
    );
    press(&mut view, KeyCode::Char('C'));
    assert_eq!(view.prompt, None);
    assert_eq!(view.message.as_deref(), Some(problem));
}

/// Regression: the panel drew its shown tab, its header buttons, the
/// cursor row and a line's changed words in reverse video, which a phone
/// terminal over mosh redrew as stray coloured blocks. Every highlight is
/// an explicit colour now.
#[test]
fn the_panel_draws_no_reverse_video() {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::style::Modifier;

    let mut view = view_at(200);
    let turn = add_turn(&mut view);
    let reply = reply();
    let lines = reply.view.files.iter().flat_map(|f| &f.hunks);
    assert!(
        lines.flat_map(|h| &h.lines).any(|l| !l.words.is_empty()),
        "the fixture has a changed word"
    );
    open(&mut view, DiffScope::Turn(turn), reply);
    let area = Rect::new(0, 0, 200, 40);
    let panel = termada_tui::draw::regions(&view, area).panel.unwrap();
    let mut term = Terminal::new(TestBackend::new(200, 40)).unwrap();
    term.draw(|f| {
        termada_tui::draw::frame(f, &view);
    })
    .unwrap();
    let buf = term.backend().buffer();
    let reversed: Vec<(u16, u16)> = panel
        .positions()
        .filter(|p| buf[*p].modifier.contains(Modifier::REVERSED))
        .map(|p| (p.x, p.y))
        .collect();
    assert!(reversed.is_empty(), "reversed cells {reversed:?}");
}

/// Regression: the file heading kept in sight over a scrolled line drew
/// its uncoloured letters in that line's colour.
#[test]
fn the_sticky_heading_takes_no_colour_from_the_line_under_it() {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::style::Color;

    let mut view = view_at(200);
    open(&mut view, DiffScope::Uncommitted, reply());
    let panel = view.panel_mut().unwrap();
    let files = &panel.reply.as_ref().unwrap().view.files;
    let added = panel
        .rows
        .iter()
        .position(|row| match *row {
            PanelRow::Line { file, hunk, line } => {
                files[file].hunks[hunk].lines[line].kind == termada_proto::LineKind::Added
            }
            _ => false,
        })
        .expect("the fixture adds a line");
    let path = files[panel.rows[added].file()]
        .path
        .to_string_lossy()
        .into_owned();
    panel.scroll = added;
    panel.cursor = added + 1;
    let area = Rect::new(0, 0, 200, 40);
    let mut term = Terminal::new(TestBackend::new(200, 40)).unwrap();
    term.draw(|f| {
        termada_tui::draw::frame(f, &view);
    })
    .unwrap();
    let buf = term.backend().buffer();
    let row = (0..area.height)
        .map(|y| {
            let text: String = (0..area.width).map(|x| buf[(x, y)].symbol()).collect();
            (y, text)
        })
        .find(|(_, text)| text.contains(&path))
        .expect("the sticky heading is drawn");
    // The heading's file name, after its dimmed folder; the file list
    // names the file without its folder.
    let name = path.rsplit('/').next().unwrap();
    let start = row.1.rfind(&path).unwrap() + path.len() - name.len();
    let x0 = u16::try_from(row.1[..start].chars().count()).unwrap();
    let coloured: Vec<u16> = (x0..x0 + u16::try_from(name.len()).unwrap())
        .filter(|x| buf[(*x, row.0)].fg != Color::Reset)
        .collect();
    assert!(
        coloured.is_empty(),
        "coloured columns {coloured:?} in {}",
        row.1
    );
}

/// Stepping to another worktree shows what the agent did there, not the
/// turn the panel was on, which did nothing there; a worktree the agent
/// never worked in shows its whole change against its base, and the next
/// worktree it worked in its turn again. The repository's checkouts stay
/// offered while each answer is on its way.
#[test]
fn each_worktree_shows_its_own_changes() {
    let mut view = view_at(200);
    let first = add_turn(&mut view);
    let wrote = |top: &str| vec![PathBuf::from(top).join("src/store.rs")];
    view.model.turns.get_mut(&first).unwrap().authored = wrote("/srv/api");
    let mut second = view.model.turns[&first].clone();
    second.id = TurnId::new();
    second.number = 4;
    second.started_ms += 120_000;
    second.places[0].top = PathBuf::from("/srv/api-cache");
    second.authored = wrote("/srv/api-cache");
    view.model.turns.insert(second.id, second.clone());
    let mut r = reply();
    r.top = Some(PathBuf::from("/srv/api-cache"));
    r.worktrees = vec![termada_proto::Checkout {
        top: PathBuf::from("/srv/api-login"),
        branch: Some("login".into()),
    }];
    open(&mut view, DiffScope::Turn(second.id), r);
    view.panel_mut().unwrap().follow = true;
    let asked = |effects: Vec<Effect>| {
        effects.into_iter().find_map(|e| match e {
            Effect::Query(Query::Diff { scope, place, .. }, _) => Some((scope, place)),
            _ => None,
        })
    };

    let effects = press(&mut view, KeyCode::Char('>'));
    assert_eq!(
        asked(effects),
        Some((DiffScope::Turn(first), Some(PathBuf::from("/srv/api"))))
    );
    let effects = press(&mut view, KeyCode::Char('>'));
    assert_eq!(
        asked(effects),
        Some((DiffScope::Branch, Some(PathBuf::from("/srv/api-login"))))
    );
    let effects = press(&mut view, KeyCode::Char('>'));
    assert_eq!(
        asked(effects),
        Some((
            DiffScope::Turn(second.id),
            Some(PathBuf::from("/srv/api-cache"))
        ))
    );
}

/// Regression: with the cursor on the last row in sight, the wheel could
/// not scroll the diff up: drawing kept the cursor in sight and undid
/// each step.
#[test]
fn the_wheel_scrolls_up_past_the_cursor() {
    let mut view = view_at(200);
    let added: String = (0..120).map(|n| format!("+line {n}\n")).collect();
    let diff = format!(
        "diff --git a/long.txt b/long.txt\nnew file mode 100644\nindex 0000000..1111111\n\
         --- /dev/null\n+++ b/long.txt\n@@ -0,0 +1,120 @@\n{added}"
    );
    let reply = DiffReply {
        top: Some(PathBuf::from("/srv/api")),
        view: termada_review::diff::parse(diff.as_bytes()),
        ..DiffReply::default()
    };
    open(&mut view, DiffScope::Uncommitted, reply);
    let rect = termada_tui::draw::regions(&view, AREA).panel.unwrap();
    let panel = view.panel_mut().unwrap();
    panel.cursor = panel.rows.len() - 1;
    panel.scroll = panel.rows.len() - 30;
    let before = render(&view, 200, 40);
    assert!(before.contains("line 119"), "{before}");
    let wheel = termada_proto::MouseInput {
        kind: termada_proto::MouseKind::ScrollUp,
        col: rect.x + rect.width / 2,
        row: rect.y + rect.height / 2,
        mods: Mods::NONE,
    };
    for _ in 0..10 {
        control::mouse(&mut view, AREA, wheel);
    }
    let after = render(&view, 200, 40);
    assert!(!after.contains("line 119"), "{after}");
    assert!(after.contains("line 70"), "{after}");
}

/// Regression: the diff scrolled down with the wheel jumped back to the
/// top when the next answer came, every 2 s: the cursor stayed above the
/// view, and an answer puts the view back around the cursor.
#[test]
fn the_wheel_keeps_its_place_when_the_diff_comes_again() {
    let mut view = view_at(200);
    let added: String = (0..120).map(|n| format!("+line {n}\n")).collect();
    let diff = format!(
        "diff --git a/long.txt b/long.txt\nnew file mode 100644\nindex 0000000..1111111\n\
         --- /dev/null\n+++ b/long.txt\n@@ -0,0 +1,120 @@\n{added}"
    );
    let reply = || DiffReply {
        top: Some(PathBuf::from("/srv/api")),
        view: termada_review::diff::parse(diff.as_bytes()),
        ..DiffReply::default()
    };
    open(&mut view, DiffScope::Uncommitted, reply());
    let rect = termada_tui::draw::regions(&view, AREA).panel.unwrap();
    let wheel = termada_proto::MouseInput {
        kind: termada_proto::MouseKind::ScrollDown,
        col: rect.x + rect.width / 2,
        row: rect.y + rect.height / 2,
        mods: Mods::NONE,
    };
    for _ in 0..10 {
        control::mouse(&mut view, AREA, wheel);
    }
    let panel = view.panel_mut().unwrap();
    let scrolled = panel.scroll;
    assert!(scrolled > 0);
    panel.show(reply());
    assert_eq!(
        panel.scroll, scrolled,
        "the view moved when the diff came again"
    );
}

/// Wrapped lines take several rows each, so the wheel has to count rows as
/// drawn: each step moves the view, both ways, and the last line is reached.
#[test]
fn every_wheel_step_moves_a_wrapped_diff_until_its_end() {
    let mut view = view_at(200);
    let words = "a line long enough to wrap ".repeat(8);
    let added: String = (0..120).map(|n| format!("+line {n} {words}\n")).collect();
    let diff = format!(
        "diff --git a/long.txt b/long.txt\nnew file mode 100644\nindex 0000000..1111111\n\
         --- /dev/null\n+++ b/long.txt\n@@ -0,0 +1,120 @@\n{added}"
    );
    let reply = DiffReply {
        top: Some(PathBuf::from("/srv/api")),
        view: termada_review::diff::parse(diff.as_bytes()),
        ..DiffReply::default()
    };
    open(&mut view, DiffScope::Uncommitted, reply);
    let rect = termada_tui::draw::regions(&view, AREA).panel.unwrap();
    let mut before = render(&view, 200, 40);
    let mut step = |view: &mut ClientView, kind| {
        let wheel = termada_proto::MouseInput {
            kind,
            col: rect.x + rect.width / 2,
            row: rect.y + rect.height / 2,
            mods: Mods::NONE,
        };
        control::mouse(view, AREA, wheel);
        let after = render(view, 200, 40);
        let moved = after != before;
        before = after;
        moved
    };

    for (way, kind) in [
        ("down", termada_proto::MouseKind::ScrollDown),
        ("back up", termada_proto::MouseKind::ScrollUp),
        ("down again", termada_proto::MouseKind::ScrollDown),
    ] {
        for n in 1..=10 {
            assert!(step(&mut view, kind), "step {n} {way} did nothing");
        }
    }
    for _ in 0..120 {
        step(&mut view, termada_proto::MouseKind::ScrollDown);
    }
    let end = render(&view, 200, 40);
    assert!(end.contains("line 119"), "{end}");
}

#[test]
fn empty_new_turn_keeps_previous_diff_until_the_agent_edits_a_file() {
    let mut view = view_at(200);
    let first = add_turn(&mut view);
    let mut r = reply();
    r.top = Some(PathBuf::from("/srv/api"));
    open(&mut view, DiffScope::Turn(first), r);
    view.panel_mut().unwrap().follow = true;

    // Starting a new turn with no file edits yet keeps the previous turn's diff visible.
    let second = TurnId::new();
    let mut running = view.model.turns[&first].clone();
    running.id = second;
    running.number = 4;
    running.prompt = Some("follow-up".into());
    running.started_ms = NOW_MS + 10_000;
    running.ended_ms = None;
    running.outcome = None;
    running.authored.clear();
    for place in &mut running.places {
        place.end = None;
        place.files = None;
    }
    let started = Event::TurnStarted { turn: running };
    view.model.apply(&started);
    let effects = control::panel_event(&mut view, &started);
    let panel = view.panel().unwrap();
    assert_eq!(panel.scope, DiffScope::Turn(first));
    assert!(
        panel.reply.is_some(),
        "empty new turn must not blank out the open diff"
    );
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::Query(Query::Diff { .. }, _))),
        "should not re-query Diff for an empty new turn: {effects:?}"
    );

    // Once the new turn actually edits a file, follow_latest advances cleanly to Turn 4.
    let authored = Event::TurnAuthored {
        turn: second,
        paths: vec![PathBuf::from("/srv/api/src/store.rs")],
    };
    view.model.apply(&authored);
    let effects = control::panel_event(&mut view, &authored);
    let panel = view.panel().unwrap();
    assert_eq!(panel.scope, DiffScope::Turn(second));
    assert!(
        effects.iter().any(|e| matches!(
            e,
            Effect::Query(Query::Diff { scope, .. }, _) if *scope == DiffScope::Turn(second)
        )),
        "should query Diff once the new turn edits a file: {effects:?}"
    );
}

#[test]
fn diff_tree_unfolds_on_click_collapses_folders_filters_and_scrolls_independently() {
    use termada_proto::{MouseButton, MouseInput, MouseKind};

    let mut view = view_at(200);
    let mut diff = String::new();
    for i in 0..45 {
        let dir = if i < 25 { "alpha" } else { "beta" };
        diff.push_str(&format!(
            "diff --git a/{dir}/f{i:02}.rs b/{dir}/f{i:02}.rs\n\
             new file mode 100644\nindex 0000000..1111111\n\
             --- /dev/null\n+++ b/{dir}/f{i:02}.rs\n@@ -0,0 +1,20 @@\n"
        ));
        for ln in 0..20 {
            diff.push_str(&format!("+let v_{i}_{ln} = {ln};\n"));
        }
    }
    let r = DiffReply {
        top: Some(PathBuf::from("/srv/api")),
        view: termada_review::diff::parse(diff.as_bytes()),
        ..DiffReply::default()
    };
    open(&mut view, DiffScope::Uncommitted, r);

    // Fold every file first so we can prove clicking a file in the tree auto-unfolds it.
    press(&mut view, KeyCode::Char('z'));
    assert!(
        !view.panel().unwrap().all_open,
        "z should collapse all files"
    );

    let panel_rect = termada_tui::draw::regions(&view, AREA).panel.unwrap();
    let parts = termada_tui::draw::panel::parts(&view, view.panel().unwrap(), panel_rect);
    let tree = parts.tree.expect("wide panel should show file tree");

    // Clicking the first file row under `alpha/` (tree.y + 1) auto-unfolds and jumps to it.
    control::mouse(
        &mut view,
        AREA,
        MouseInput {
            kind: MouseKind::Down(MouseButton::Left),
            col: tree.x + 3,
            row: tree.y + 1,
            mods: Mods::NONE,
        },
    );
    let panel = view.panel().unwrap();
    assert_eq!(panel.file, 0);
    assert!(
        panel
            .rows
            .iter()
            .any(|r| matches!(r, PanelRow::Line { file: 0, .. })),
        "clicking a folded file in the tree should unfold it"
    );

    // Scrolling the wheel over the tree scrolls tree_scroll without moving body scroll.
    let body_scroll_before = panel.scroll;
    control::mouse(
        &mut view,
        AREA,
        MouseInput {
            kind: MouseKind::ScrollDown,
            col: tree.x + 3,
            row: tree.y + 2,
            mods: Mods::NONE,
        },
    );
    assert!(
        view.panel().unwrap().tree_scroll > 0,
        "wheel over tree should scroll the file tree"
    );
    assert_eq!(
        view.panel().unwrap().scroll,
        body_scroll_before,
        "wheel over tree must not scroll the diff body"
    );

    // Scroll back to top of tree and click the `alpha/` folder row to collapse it.
    view.panel_mut().unwrap().tree_scroll = 0;
    control::mouse(
        &mut view,
        AREA,
        MouseInput {
            kind: MouseKind::Down(MouseButton::Left),
            col: tree.x + 3,
            row: tree.y,
            mods: Mods::NONE,
        },
    );
    assert!(
        view.panel()
            .unwrap()
            .folded_dirs
            .contains(&PathBuf::from("alpha")),
        "clicking a folder row should collapse it"
    );
    let collapsed_screen = render(&view, 200, 40);
    assert!(
        collapsed_screen.contains("▸ alpha/ (25)"),
        "{collapsed_screen}"
    );

    // `/` filters files by path; Esc clears the filter without leaving the panel.
    press(&mut view, KeyCode::Char('/'));
    for ch in "f44".chars() {
        press(&mut view, KeyCode::Char(ch));
    }
    press(&mut view, KeyCode::Enter);
    let filtered = view.panel().unwrap();
    assert_eq!(filtered.filter, "f44");
    assert!(!filtered.filtering);
    assert!(
        filtered.rows.iter().all(|r| r.file() == 44),
        "only matching file should remain in diff rows"
    );
    press(&mut view, KeyCode::Esc);
    assert!(view.panel().unwrap().focused);
    assert!(view.panel().unwrap().filter.is_empty());

    // Sticky header controls: scroll inside file 0, verify clean `▲ ▼` without
    // `[ ] Viewed` clutter, and click `▼` to jump cleanly to file 1.
    let panel = view.panel_mut().unwrap();
    panel.unfold(0);
    panel.scroll = 5;
    panel.cursor = 6;
    let sticky_screen = render(&view, 200, 40);
    assert!(!sticky_screen.contains("[ ] Viewed"), "{sticky_screen}");
    assert!(sticky_screen.contains("▲ ▼"), "{sticky_screen}");
    let body = parts.body;
    let line_text = sticky_screen.lines().nth(usize::from(body.y)).unwrap();
    let next_col =
        u16::try_from(line_text[..line_text.find("▼").unwrap()].chars().count()).unwrap();
    control::mouse(
        &mut view,
        AREA,
        MouseInput {
            kind: MouseKind::Down(MouseButton::Left),
            col: next_col,
            row: body.y,
            mods: Mods::NONE,
        },
    );
    assert_eq!(
        view.panel().unwrap().file,
        1,
        "clicking ▼ on the sticky header should jump to the next file"
    );

    // Side-by-side mode wraps long code lines by default so the end is never cut off.
    let mut long_view = view_at(200);
    let long_diff = "diff --git a/src/long.rs b/src/long.rs\n\
         index 1111111..2222222 100644\n\
         --- a/src/long.rs\n+++ b/src/long.rs\n@@ -1,1 +1,1 @@\n\
         -let before = \"old_value\";\n\
         +let after = \"a_long_line_that_must_wrap_cleanly_in_side_by_side_diff_end_marker\";\n";
    let long_reply = DiffReply {
        top: Some(PathBuf::from("/srv/api")),
        view: termada_review::diff::parse(long_diff.as_bytes()),
        ..DiffReply::default()
    };
    open(&mut long_view, DiffScope::Uncommitted, long_reply);
    press(&mut long_view, KeyCode::Char('d'));
    assert_eq!(long_view.panel().unwrap().mode, DiffMode::SideBySide);
    let sbs = render(&long_view, 200, 40);
    assert!(
        sbs.contains("_marker") && !sbs.contains('›'),
        "side-by-side diff must wrap long lines by default:\n{sbs}"
    );
}
