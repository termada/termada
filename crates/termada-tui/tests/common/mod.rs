//! The 19-agent fixture shared by the render and controller tests.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use termada_proto::{
    AgentState, Cell, Checkpoint, Event, FileChange, Layout, Model, Pane, PaneId, PaneStatus,
    Pending, PendingKind, Session, SessionId, Size, SplitDirection, StateSource, Style, Tab, TabId,
    Turn, TurnId, TurnOutcome, TurnPlace, Workspace, WorkspaceId,
};
use termada_tui::draw;
use termada_tui::layout;
use termada_tui::view::{ClientView, PaneView};

/// One fixture session: workspace, agent, state, task title (none for a
/// shell), and minutes since it last changed.
pub type Spec = (
    &'static str,
    Option<&'static str>,
    &'static str,
    Option<&'static str>,
    i64,
);

/// The fixture's sessions.
pub const SESSIONS: &[Spec] = &[
    (
        "api",
        Some("claude"),
        "working",
        Some("Refactor the session store"),
        1,
    ),
    (
        "api",
        Some("claude"),
        "needs",
        Some("Rate limiter for the public API"),
        3,
    ),
    (
        "web",
        Some("claude"),
        "idle",
        Some("Landing page copy"),
        120,
    ),
    ("web", None, "shell", None, 300),
    (
        "billing",
        Some("claude"),
        "finished",
        Some("Invoice export"),
        4,
    ),
    (
        "billing",
        Some("codex"),
        "working",
        Some("Stripe webhook retries"),
        2,
    ),
    ("search", Some("claude"), "failed", Some("Reindex job"), 15),
    (
        "search",
        Some("claude"),
        "settled",
        Some("Query parser"),
        1440,
    ),
    (
        "infra",
        Some("claude"),
        "working",
        Some("Terraform plan review"),
        6,
    ),
    ("infra", None, "shell", None, 2880),
    (
        "docs",
        Some("claude"),
        "idle",
        Some("Analytics, UI, Email"),
        180,
    ),
    ("docs", Some("claude"), "needs", Some("Release notes"), 0),
    (
        "mobile",
        Some("claude"),
        "working",
        Some("Push notifications"),
        9,
    ),
    ("mobile", Some("claude"), "idle", Some("Offline cache"), 600),
    (
        "data",
        Some("claude"),
        "finished",
        Some("Backfill events"),
        30,
    ),
    ("auth", Some("claude"), "settled", Some("Passkeys"), 4320),
    ("ops", Some("claude"), "working", Some("Pager rotation"), 12),
    ("design", Some("claude"), "settled", Some("Icon set"), 2000),
    (
        "research",
        Some("claude"),
        "working",
        Some("Vector index benchmarks"),
        45,
    ),
];

/// The fixture's clock: ten days after the epoch, in milliseconds.
pub const NOW_MS: i64 = 10 * 86_400_000;

/// Nineteen agents in twelve workspaces; the first workspace's two panes
/// are split side by side.
pub fn nineteen_agents() -> (Model, PaneId) {
    let mut model = Model::default();
    let mut tabs: Vec<(String, WorkspaceId, TabId, Vec<PaneId>)> = Vec::new();
    for (ws_label, agent, state, title, minutes) in SESSIONS {
        let ws_label = (*ws_label).to_owned();
        if !tabs.iter().any(|(l, ..)| *l == ws_label) {
            let ws = WorkspaceId::new();
            model.apply(&Event::WorkspaceCreated {
                workspace: Workspace {
                    id: ws,
                    label: ws_label.clone(),
                    cwd: PathBuf::from(format!("/srv/{ws_label}")),
                    tabs: vec![],
                    tokens: Default::default(),
                },
            });
            tabs.push((ws_label.clone(), ws, TabId::new(), Vec::new()));
        }
        let entry = tabs.iter_mut().find(|(l, ..)| *l == ws_label).unwrap();
        let pane = PaneId::new();
        let session = SessionId::new();
        let mut s = Session::new(session, pane, 0);
        s.agent = agent.map(str::to_owned);
        s.title = title.map(str::to_owned);
        s.last_change_ms = NOW_MS - minutes * 60_000;
        // One row read off the screen, so the goldens show the `~` marker.
        s.state_source = if *agent == Some("codex") {
            StateSource::ScreenGuess
        } else {
            StateSource::Report
        };
        match *state {
            "working" => s.activity = AgentState::Working,
            "idle" => s.activity = AgentState::Idle,
            // Put aside by the user a day or more after it went quiet.
            "settled" => {
                s.activity = AgentState::Idle;
                s.settled = true;
            }
            "failed" => s.activity = AgentState::Failed,
            "finished" => {
                s.activity = AgentState::Idle;
                s.finished_unseen = true;
            }
            "needs" => {
                s.activity = AgentState::Blocked;
                s.pending = Some(Pending {
                    kind: PendingKind::Permission,
                    message: Some("Bash".into()),
                    since_ms: 0,
                });
            }
            _ => {}
        }
        model.panes.insert(
            pane,
            Pane {
                id: pane,
                tab: entry.2,
                label: None,
                cwd: PathBuf::from(format!("/srv/{ws_label}")),
                argv: vec![],
                status: PaneStatus::Running { child_pid: 1 },
                session,
                temporary: false,
                pinned_size: None,
                right_click_to_program: false,
                scopes: Vec::new(),
                lead: None,
                watches_pr: false,
            },
        );
        model.sessions.insert(session, s);
        entry.3.push(pane);
    }
    for (_, ws, tab, panes) in &tabs {
        let layout = panes[1..].iter().fold(Layout::Pane(panes[0]), |l, p| {
            l.split(*l.panes().last().unwrap(), *p, SplitDirection::SideBySide)
                .unwrap()
        });
        model.apply(&Event::TabCreated {
            tab: Tab {
                id: *tab,
                workspace: *ws,
                label: None,
                layout,
            },
        });
    }
    // Two workspaces in a repository, so the goldens show the branch line.
    for (label, branch, behind, ahead) in [("api", "main", 2, 1), ("web", "landing-copy", 0, 0)] {
        if let Some((_, ws, ..)) = tabs.iter().find(|(l, ..)| l == label) {
            model.apply(&Event::WorkspaceGit {
                id: *ws,
                git: Some(termada_proto::WorkspaceGit {
                    branch: branch.into(),
                    behind,
                    ahead,
                    remote: None,
                    main: None,
                    linked: false,
                }),
            });
        }
    }
    let first = tabs[0].3[0];
    (model, first)
}

pub fn text_screen(lines: &[&str], size: Size) -> PaneView {
    let rows = (0..size.rows)
        .map(|y| {
            let text = lines.get(usize::from(y)).copied().unwrap_or("");
            let mut row: Vec<Cell> = Vec::new();
            for ch in text.chars() {
                let w = if matches!(ch, '漢' | '字' | '🙂') {
                    2
                } else {
                    1
                };
                row.push(Cell {
                    text: ch.to_string(),
                    width: w,
                    style: Style::default(),
                });
                if w == 2 {
                    row.push(Cell {
                        text: String::new(),
                        width: 0,
                        style: Style::default(),
                    });
                }
            }
            row
        })
        .collect();
    PaneView {
        size,
        rows,
        ..PaneView::default()
    }
}

pub fn view_at(cols: u16) -> ClientView {
    let (model, first) = nineteen_agents();
    let mut view = ClientView::new(model, layout::width_class(cols, 64), "devbox".into());
    view.now_ms = NOW_MS;
    // Most goldens show the tab line; the bell's show it hidden too.
    view.tab_bar = true;
    let size = Size { cols: 80, rows: 40 };
    view.screens.insert(
        first,
        text_screen(
            &[
                "$ claude",
                "",
                "> Refactor the session store",
                "",
                "  Working…",
            ],
            size,
        ),
    );
    view
}

pub fn render(view: &ClientView, cols: u16, rows: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(cols, rows)).unwrap();
    term.draw(|f| {
        draw::frame(f, view);
    })
    .unwrap();
    let buf = term.backend().buffer().clone();
    (0..rows)
        .map(|y| {
            (0..cols)
                .map(|x| buf[(x, y)].symbol().to_owned())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Compares `got` with the golden file `name`, or writes it when
/// `TERMADA_UPDATE_GOLDEN` is set.
pub fn golden(name: &str, got: &str) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(format!("{name}.txt"));
    if std::env::var_os("TERMADA_UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, got).unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path).unwrap_or_else(|_| {
        panic!(
            "missing {}; run with TERMADA_UPDATE_GOLDEN=1",
            path.display()
        )
    });
    assert_eq!(got, want, "{name} changed");
}

/// Turn 3 of the focused pane's session: three minutes, finished.
pub fn add_turn(view: &mut ClientView) -> TurnId {
    let session = view.focused_session().unwrap().id;
    let id = TurnId::new();
    let checkpoint = |commit: &str, at: i64| Checkpoint {
        opened_from: None,
        top: PathBuf::from("/srv/api"),
        commit: commit.into(),
        head: None,
        captured_ms: at,
        skipped: vec![],
        repo: None,
    };
    view.model.turns.insert(
        id,
        Turn {
            id,
            session,
            number: 3,
            agent_turn_id: None,
            prompt: Some("Raise the limit".into()),
            started_ms: NOW_MS - 240_000,
            ended_ms: Some(NOW_MS - 60_000),
            outcome: Some(TurnOutcome::Finished),
            summary: Some("Raised the store limit to 250 and added a cache.\nDetails.".into()),
            places: vec![TurnPlace {
                top: PathBuf::from("/srv/api"),
                start: Some(checkpoint("a", NOW_MS - 240_000)),
                end: Some(checkpoint("b", NOW_MS - 60_000)),
                counts: None,
                files: Some(vec![FileChange {
                    path: "src/store.rs".into(),
                    added: 2,
                    removed: 1,
                }]),
            }],
            authored: vec![],
            checks: vec![],
            changes_unavailable: false,
            restored: None,
            source: termada_proto::TurnSource::Report,
        },
    );
    id
}
