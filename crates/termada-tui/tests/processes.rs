//! The review panel's Processes tab: the commands running in the chat,
//! opening the pages they serve and stopping them, with no daemon.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{NOW_MS, golden, render, view_at};
use ratatui::layout::Rect;
use termada_proto::{
    DiffScope, KeyCode, KeyInput, Port, ProcessesReply, Query, QueryReply, RunningProcess, WebPage,
};
use termada_tui::control::{self, Effect, QueryFor};
use termada_tui::panel::{Panel, PanelTab};
use termada_tui::view::{ClientView, Confirmed, Prompt};

const AREA: Rect = Rect {
    x: 0,
    y: 0,
    width: 200,
    height: 40,
};

fn press(view: &mut ClientView, code: KeyCode) -> Vec<Effect> {
    control::key(view, AREA, KeyInput::press(code))
}

/// A focused panel switched to the Processes tab.
fn on_processes_tab(view: &mut ClientView) {
    let mut p = Panel::new(view.focused().unwrap(), DiffScope::Uncommitted);
    p.focused = true;
    view.set_panel(Some(p));
    let at = PanelTab::ALL
        .iter()
        .position(|t| *t == PanelTab::Processes)
        .unwrap();
    let digit = char::from(b'1' + u8::try_from(at).unwrap());
    press(view, KeyCode::Char(digit));
}

fn port(port: u16, program: &str, pid: u32, title: Option<&str>) -> Port {
    Port {
        port,
        address: "127.0.0.1".into(),
        pid,
        program: program.into(),
        page: title.map(|t| WebPage {
            title: Some(t.into()),
        }),
    }
}

/// A dev server serving a page, and a watcher serving none.
fn running() -> Vec<RunningProcess> {
    vec![
        RunningProcess {
            pid: 4242,
            program: "vite".into(),
            command: "npm run dev".into(),
            started_ms: Some(NOW_MS - 180_000),
            ports: vec![port(5173, "node", 4243, Some("Store admin"))],
        },
        RunningProcess {
            pid: 4300,
            program: "cargo-watch".into(),
            command: "cargo watch -x test".into(),
            started_ms: Some(NOW_MS - 45_000),
            ports: Vec::new(),
        },
    ]
}

/// Hands the tab `processes`.
fn answer(view: &mut ClientView, processes: Vec<RunningProcess>) {
    let pane = view.panel().unwrap().pane;
    control::on_query(
        view,
        QueryFor::Processes { pane },
        Ok(QueryReply::Processes(ProcessesReply {
            processes,
            problem: None,
        })),
    );
}

#[test]
fn processes_tab_lists_commands_and_their_pages() {
    let mut view = view_at(200);
    on_processes_tab(&mut view);
    let pane = view.panel().unwrap().pane;
    assert!(control::card_tick(&mut view).contains(&Effect::Query(
        Query::Processes { pane },
        QueryFor::Processes { pane }
    )));
    answer(&mut view, running());
    let got = render(&view, 200, 40);
    for want in [
        "2 commands running",
        "vite",
        "3 min",
        "npm run dev",
        "↳ Store admin  localhost:5173",
        "Open ↗",
        "■ Stop",
        "cargo watch -x test",
    ] {
        assert!(got.contains(want), "{want}\n{got}");
    }
    golden("processes_tab_200x40", &got);
}

#[test]
fn enter_opens_the_page_and_x_asks_to_stop() {
    let mut view = view_at(200);
    on_processes_tab(&mut view);
    answer(&mut view, running());
    let pane = view.panel().unwrap().pane;
    assert_eq!(
        press(&mut view, KeyCode::Enter),
        vec![Effect::OpenPort {
            pane,
            port: port(5173, "node", 4243, Some("Store admin"))
        }]
    );
    press(&mut view, KeyCode::Char('j'));
    // The watcher serves no page.
    assert!(press(&mut view, KeyCode::Char('o')).is_empty());
    press(&mut view, KeyCode::Char('x'));
    assert_eq!(
        view.prompt,
        Some(Prompt::Confirm {
            question: "stop cargo-watch (pid 4300)?".into(),
            on_yes: Confirmed::StopProcess(pane, 4300),
        })
    );
}

#[test]
fn processes_tab_with_nothing_running() {
    let mut view = view_at(200);
    on_processes_tab(&mut view);
    answer(&mut view, Vec::new());
    let got = render(&view, 200, 40);
    assert!(got.contains("Nothing running."), "{got}");
}

#[test]
fn processes_tab_refreshes_while_shown() {
    let mut view = view_at(200);
    on_processes_tab(&mut view);
    control::card_tick(&mut view);
    answer(&mut view, Vec::new());
    let pane = view.panel().unwrap().pane;
    let asks = |view: &mut ClientView| {
        control::card_tick(view).contains(&Effect::Query(
            Query::Processes { pane },
            QueryFor::Processes { pane },
        ))
    };
    assert!(!asks(&mut view));
    view.now_ms += control::REFRESH_MS;
    assert!(asks(&mut view));
}

#[test]
fn a_link_clicked_in_a_pane_opens_from_that_pane() {
    // A localhost link from another machine's pane is that machine's page,
    // so the link keeps its pane on the way to being opened.
    let mut view = view_at(200);
    let pane = view.focused().unwrap();
    let url = "http://localhost:5173/admin?tab=orders";
    let effects = control::on_query(
        &mut view,
        QueryFor::OpenLink { pane, x: 3, y: 1 },
        Ok(QueryReply::Text(url.into())),
    );
    assert_eq!(
        effects,
        vec![Effect::OpenLink {
            pane,
            url: url.into()
        }]
    );
}
