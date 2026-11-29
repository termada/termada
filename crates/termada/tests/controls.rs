//! Every layout action gives the same layout whether it comes from a key,
//! a menu, or the command line. Each way runs against its own daemon from
//! the same starting layout.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::process::Command as Process;
use std::time::Duration;

use common::{BIN, Client, Daemon};
use ratatui::layout::{Position, Rect};
use termada_config::{KeysConfig, Loaded};
use termada_proto::{
    Command, KeyCode, KeyInput, Layout, Model, Mods, MoveTarget, PaneId, ReplyBody, SplitDirection,
    TabId, WorkspaceId,
};
use termada_tui::action::Action;
use termada_tui::control::{self, Effect};
use termada_tui::layout::WidthClass;
use termada_tui::menu::{self, MenuTarget};
use termada_tui::palette;
use termada_tui::view::{ClientView, Overlay, Prompt};

const AREA: Rect = Rect {
    x: 0,
    y: 0,
    width: 200,
    height: 50,
};

/// Each case starts with tab one holding A beside B, tab two holding C,
/// and a second workspace to move things to.
#[derive(Debug, Clone, Copy)]
struct Start {
    ws: WorkspaceId,
    t1: TabId,
    t2: TabId,
    a: PaneId,
    b: PaneId,
    c: PaneId,
    target: WorkspaceId,
}

/// One way of driving a daemon, with names for the panes each case
/// started there.
struct Run {
    d: Daemon,
    c: Client,
    names: HashMap<PaneId, String>,
}

fn sleeper() -> Vec<String> {
    vec!["sh".into(), "-c".into(), "sleep 600".into()]
}

impl Run {
    fn new() -> Self {
        let d = Daemon::start();
        let c = Client::ready(&d.sock());
        Self {
            d,
            c,
            names: HashMap::new(),
        }
    }

    fn start(&mut self, cwd: &Path, case: &str) -> Start {
        let new_ws = |label: String| Command::WorkspaceNew {
            label: Some(label),
            cwd: cwd.to_path_buf(),
            argv: sleeper(),
        };
        let ReplyBody::Workspace {
            workspace: target, ..
        } = self.c.command(new_ws(format!("{case}-target"))).unwrap()
        else {
            panic!("no target workspace")
        };
        let ReplyBody::Workspace {
            workspace: ws,
            tab: t1,
            pane: a,
        } = self.c.command(new_ws(case.into())).unwrap()
        else {
            panic!("no workspace")
        };
        let ReplyBody::Pane { pane: b } = self
            .c
            .command(Command::PaneSplit {
                pane: a,
                direction: SplitDirection::SideBySide,
                cwd: None,
                argv: sleeper(),
                temporary: false,
            })
            .unwrap()
        else {
            panic!("no split")
        };
        let ReplyBody::Tab { tab: t2, pane: c } = self
            .c
            .command(Command::TabNew {
                workspace: ws,
                cwd: None,
                argv: sleeper(),
                label: None,
            })
            .unwrap()
        else {
            panic!("no tab")
        };
        for (pane, role) in [(a, "A"), (b, "B"), (c, "C")] {
            self.names.insert(pane, format!("{case}.{role}"));
        }
        Start {
            ws,
            t1,
            t2,
            a,
            b,
            c,
            target,
        }
    }

    fn model(&mut self) -> Model {
        self.c.wait_model(Duration::from_secs(1), |_| true)
    }

    /// A client view of the daemon's model, showing and focusing `pane`.
    fn view_at(&mut self, pane: PaneId) -> ClientView {
        let mut view = ClientView::new(self.model(), WidthClass::Docked, "host".into());
        view.reveal(pane);
        view
    }

    /// Sends the commands the controller asked for.
    fn apply(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Command(command, _) => {
                    self.c.command(command).unwrap();
                }
                other => panic!("a layout action asked for {other:?}"),
            }
        }
    }

    /// Presses keys through the keymap and controller, answering yes to a
    /// close question.
    fn press(&mut self, view: &mut ClientView, keys: &[KeyInput]) {
        for key in keys {
            let effects = control::key(view, AREA, key.clone());
            self.apply(effects);
        }
        if matches!(view.prompt, Some(Prompt::Confirm { .. })) {
            let effects = control::key(view, AREA, chr('y'));
            self.apply(effects);
        }
    }

    /// Chooses a menu item by its labels, one per level, with the menu's
    /// own enter key. An empty label takes the first item.
    fn menu(&mut self, view: &mut ClientView, target: MenuTarget, path: &[&str]) {
        let mut items = menu::items(view, target);
        let mut cursor = Vec::new();
        for label in path {
            let i = items
                .iter()
                .position(|it| it.label.starts_with(label))
                .unwrap_or_else(|| panic!("no menu item {label:?} in {items:?}"));
            cursor.push(i);
            items = items[i].submenu.clone();
        }
        view.overlay = Some(Overlay::Menu {
            target,
            at: Position::new(10, 10),
            cursor,
        });
        self.press(view, &[key(KeyCode::Enter)]);
    }

    fn cli(&self, args: &[&str]) {
        let out = Process::new(BIN)
            .args(args)
            .env("TERMADA_HOME", self.d.path())
            // Never the real Herdr: its socket, and the folder a pane looks in
            // once the keeper drops HERDR_*, stay in the test home.
            .env("HERDR_SOCKET_PATH", self.d.path().join("no-herdr.sock"))
            .env("XDG_CONFIG_HOME", self.d.path().join("xdg"))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "termada {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// Every workspace's tabs and layouts with panes named by role, so
    /// three daemons can be compared.
    fn shape(&mut self) -> String {
        let model = self.model();
        let name = |p: &PaneId| self.names.get(p).cloned().unwrap_or_else(|| "new".into());
        model
            .workspace_order
            .iter()
            .filter_map(|w| model.workspaces.get(w))
            .map(|ws| {
                let tabs: Vec<String> = ws
                    .tabs
                    .iter()
                    .filter_map(|t| model.tabs.get(t))
                    .map(|t| {
                        let labels: Vec<String> = t
                            .layout
                            .panes()
                            .iter()
                            .filter_map(|p| {
                                let label = model.panes.get(p)?.label.clone()?;
                                Some(format!("{}={label}", name(p)))
                            })
                            .collect();
                        format!(
                            "[{}] {} {}",
                            t.label.clone().unwrap_or_default(),
                            tree(&t.layout, &name),
                            labels.join(",")
                        )
                    })
                    .collect();
                format!("{}: {}", ws.label, tabs.join(" "))
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// A layout as text, with its split ratios.
fn tree(l: &Layout, name: &dyn Fn(&PaneId) -> String) -> String {
    match l {
        Layout::Pane(p) => name(p),
        Layout::Split {
            direction,
            ratio_permille,
            a,
            b,
        } => {
            let way = match direction {
                SplitDirection::SideBySide => "|",
                SplitDirection::Stacked => "/",
            };
            format!(
                "({} {way}{ratio_permille} {})",
                tree(a, name),
                tree(b, name)
            )
        }
    }
}

fn key(code: KeyCode) -> KeyInput {
    KeyInput::press(code)
}

fn chr(c: char) -> KeyInput {
    key(KeyCode::Char(c))
}

fn prefix() -> KeyInput {
    KeyInput::new(KeyCode::Char('b'), Mods::CTRL)
}

/// The prefix, then `c`.
fn prefixed(c: char) -> Vec<KeyInput> {
    vec![prefix(), chr(c)]
}

/// Typed text.
fn text(s: &str) -> Vec<KeyInput> {
    s.chars().map(chr).collect()
}

/// Typed text, then enter.
fn typed(s: &str) -> Vec<KeyInput> {
    [text(s), vec![key(KeyCode::Enter)]].concat()
}

type Drive = fn(&mut Run, &Start, &str);

/// One action, driven three ways. A `None` menu means the mouse does it
/// another way (dragging a divider), so the command line stands in to
/// keep that daemon in step.
struct Case {
    name: &'static str,
    key: Drive,
    menu: Option<Drive>,
    cli: Drive,
}

fn cases() -> Vec<Case> {
    vec![
        Case {
            name: "split",
            // A split opens a shell at once.
            key: |r, s, _| {
                let mut v = r.view_at(s.a);
                r.press(&mut v, &prefixed('v'));
            },
            menu: Some(|r, s, _| {
                let mut v = r.view_at(s.a);
                r.menu(&mut v, MenuTarget::Pane(s.a), &["Split right"]);
            }),
            cli: |r, s, _| {
                let a = s.a.to_string();
                r.cli(&["pane", "split", &a, "--direction", "side-by-side"]);
            },
        },
        Case {
            name: "close-pane",
            key: |r, s, _| {
                let mut v = r.view_at(s.a);
                r.press(&mut v, &prefixed('x'));
            },
            menu: Some(|r, s, _| {
                let mut v = r.view_at(s.a);
                r.menu(&mut v, MenuTarget::Pane(s.a), &["Close"]);
            }),
            cli: |r, s, _| r.cli(&["pane", "close", &s.a.to_string()]),
        },
        Case {
            name: "swap",
            key: |r, s, _| {
                let mut v = r.view_at(s.a);
                r.press(&mut v, &prefixed('L'));
            },
            menu: Some(|r, s, _| {
                let mut v = r.view_at(s.a);
                r.menu(
                    &mut v,
                    MenuTarget::Pane(s.b),
                    &["Move to", "Swap with focused pane"],
                );
            }),
            cli: |r, s, _| r.cli(&["pane", "swap", &s.a.to_string(), &s.b.to_string()]),
        },
        Case {
            name: "resize",
            key: |r, s, _| {
                let mut v = r.view_at(s.a);
                let keys = [prefix(), chr('r'), key(KeyCode::Right), key(KeyCode::Esc)];
                r.press(&mut v, &keys);
            },
            menu: None,
            cli: |r, s, _| {
                let a = s.a.to_string();
                r.cli(&["pane", "resize", &a, "--toward", "right"]);
            },
        },
        Case {
            name: "rename-pane",
            key: |r, s, _| {
                let mut v = r.view_at(s.a);
                r.press(&mut v, &[prefixed('P'), typed("logs")].concat());
            },
            menu: Some(|r, s, _| {
                let mut v = r.view_at(s.a);
                r.menu(&mut v, MenuTarget::Pane(s.a), &["Rename"]);
                r.press(&mut v, &typed("logs"));
            }),
            cli: |r, s, _| r.cli(&["pane", "rename", &s.a.to_string(), "logs"]),
        },
        Case {
            name: "new-tab",
            key: |r, s, _| {
                let mut v = r.view_at(s.a);
                r.press(&mut v, &[prefixed('c'), typed("two")].concat());
            },
            menu: Some(|r, s, _| {
                let mut v = r.view_at(s.a);
                r.menu(&mut v, MenuTarget::TabBar, &["New tab"]);
                r.press(&mut v, &typed("two"));
            }),
            cli: |r, s, _| {
                let ws = s.ws.to_string();
                r.cli(&["tab", "new", "--workspace", &ws, "--label", "two"]);
            },
        },
        Case {
            name: "close-tab",
            key: |r, s, _| {
                let mut v = r.view_at(s.a);
                r.press(&mut v, &prefixed('X'));
            },
            menu: Some(|r, s, _| {
                let mut v = r.view_at(s.a);
                r.menu(&mut v, MenuTarget::Tab(s.t1), &["Close"]);
            }),
            cli: |r, s, _| r.cli(&["tab", "close", &s.t1.to_string()]),
        },
        Case {
            name: "move-new-tab",
            key: |r, s, _| {
                let mut v = r.view_at(s.a);
                r.press(&mut v, &prefixed('m'));
            },
            menu: Some(|r, s, _| {
                let mut v = r.view_at(s.a);
                r.menu(&mut v, MenuTarget::Pane(s.a), &["Move to", "New tab"]);
            }),
            cli: |r, s, _| {
                let a = s.a.to_string();
                r.cli(&["pane", "move", &a, "--to", "new-tab"]);
            },
        },
        Case {
            name: "move-workspace",
            key: |r, s, case| {
                let mut v = r.view_at(s.a);
                r.press(&mut v, &prefixed('M'));
                r.press(&mut v, &text(&format!("{case}-target")));
                assert_top_entry(&v, Action::MovePane(MoveTarget::Workspace(s.target)));
                r.press(&mut v, &[key(KeyCode::Enter)]);
            },
            menu: Some(|r, s, case| {
                let mut v = r.view_at(s.a);
                let target = format!("{case}-target");
                let target = format!("Project {target}");
                let path = ["Move to", target.as_str()];
                r.menu(&mut v, MenuTarget::Pane(s.a), &path);
            }),
            cli: |r, s, _| {
                let (a, to) = (s.a.to_string(), format!("workspace:{}", s.target));
                r.cli(&["pane", "move", &a, "--to", &to]);
            },
        },
        Case {
            name: "move-new-workspace",
            key: |r, s, _| {
                let mut v = r.view_at(s.a);
                r.press(&mut v, &prefixed('M'));
                r.press(&mut v, &text("a new project"));
                assert_top_entry(&v, Action::MovePane(MoveTarget::NewWorkspace));
                r.press(&mut v, &[key(KeyCode::Enter)]);
            },
            menu: Some(|r, s, _| {
                let mut v = r.view_at(s.a);
                r.menu(
                    &mut v,
                    MenuTarget::Pane(s.a),
                    &["Move to", "New project here"],
                );
            }),
            cli: |r, s, _| {
                let a = s.a.to_string();
                r.cli(&["pane", "move", &a, "--to", "new-workspace"]);
            },
        },
        Case {
            name: "move-tab",
            // No key is bound to this by default, so the case binds one
            // the way a config file does.
            key: |r, s, _| {
                let mut v = r.view_at(s.a);
                let mut loaded = Loaded::default();
                loaded.config.keys = KeysConfig {
                    bindings: BTreeMap::from([(
                        "move_tab_next".to_owned(),
                        vec!["prefix+.".to_owned()],
                    )]),
                    ..KeysConfig::default()
                };
                v.set_config(
                    Ok(loaded),
                    &termada_config::Source::Termada("config.toml".into()),
                );
                r.press(&mut v, &prefixed('.'));
            },
            // A tab moves by dragging or the palette; its menu leaves it out.
            menu: None,
            cli: |r, s, _| r.cli(&["tab", "move", &s.t1.to_string(), "--index", "1"]),
        },
        Case {
            name: "join-tab",
            // Joining has no key in Herdr or here; the palette is the
            // keyboard's way to it.
            key: |r, s, _| {
                let mut v = r.view_at(s.c);
                r.press(&mut v, &prefixed(':'));
                r.press(&mut v, &text("join tab into"));
                assert_top_entry(&v, Action::JoinTab(s.t1));
                r.press(&mut v, &[key(KeyCode::Enter)]);
            },
            menu: Some(|r, s, _| {
                let mut v = r.view_at(s.c);
                r.menu(&mut v, MenuTarget::Tab(s.t2), &["Join into tab", ""]);
            }),
            cli: |r, s, _| {
                let (t2, t1) = (s.t2.to_string(), s.t1.to_string());
                r.cli(&["tab", "join", &t2, "--into", &t1]);
            },
        },
    ]
}

/// The open palette's first entry runs `want`.
fn assert_top_entry(view: &ClientView, want: Action) {
    let Some(Overlay::Palette { query, .. }) = &view.overlay else {
        panic!("the palette is not open: {:?}", view.overlay);
    };
    let all = palette::entries(view);
    let found = palette::filter(&all, query);
    assert_eq!(
        found.first().map(|e| e.action),
        Some(want),
        "palette top entry for {query:?}"
    );
}

#[test]
fn every_layout_action_gives_the_same_result_by_key_menu_and_command_line() {
    let cwd = tempfile::tempdir().unwrap();
    let mut by_key = Run::new();
    let mut by_menu = Run::new();
    let mut by_cli = Run::new();
    for case in cases() {
        let s = by_key.start(cwd.path(), case.name);
        (case.key)(&mut by_key, &s, case.name);
        let s = by_cli.start(cwd.path(), case.name);
        (case.cli)(&mut by_cli, &s, case.name);
        let s = by_menu.start(cwd.path(), case.name);
        match case.menu {
            Some(menu) => menu(&mut by_menu, &s, case.name),
            None => (case.cli)(&mut by_menu, &s, case.name),
        }
        let want = by_cli.shape();
        assert_eq!(
            by_key.shape(),
            want,
            "{}: key against command line",
            case.name
        );
        assert_eq!(
            by_menu.shape(),
            want,
            "{}: menu against command line",
            case.name
        );
    }
}
