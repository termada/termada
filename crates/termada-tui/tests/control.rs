//! The controller: actions in, client state and effects out, with no
//! terminal and no daemon.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::view_at;
use ratatui::layout::{Position, Rect};
use termada_proto::{
    Command, Direction, InputEvent, KeyCode, KeyInput, Mods, MouseButton, MouseInput, MouseKind,
    MoveTarget, SplitDirection, Steer,
};
use termada_tui::action::Action;
use termada_tui::control::{self, After, Effect, WorktreeJob};
use termada_tui::draw;
use termada_tui::menu::{self, DragSource, DropTarget, MenuItem, MenuTarget};
use termada_tui::view::{Overlay, Prompt};

const AREA: Rect = Rect {
    x: 0,
    y: 0,
    width: 200,
    height: 50,
};

#[test]
fn split_vertical_asks_the_daemon_and_reveals() {
    let mut view = view_at(200);
    let pane = view.focused().unwrap();
    // A split opens a shell at once, asking nothing.
    let effects = control::dispatch(&mut view, AREA, Action::SplitVertical);
    assert_eq!(view.overlay, None);
    assert_eq!(
        effects,
        vec![Effect::Command(
            Command::PaneSplit {
                pane,
                direction: SplitDirection::SideBySide,
                cwd: None,
                argv: vec![],
                temporary: false,
            },
            After::Reveal,
        )]
    );
}

#[test]
fn focus_moves_without_a_command() {
    let mut view = view_at(200);
    let tab = view.tab().unwrap().layout.panes();
    let effects = control::dispatch(&mut view, AREA, Action::FocusPane(Direction::Right));
    assert_eq!(effects, vec![]);
    assert_eq!(view.focused(), Some(tab[1]));
}

#[test]
fn detach_quits() {
    let mut view = view_at(200);
    assert_eq!(
        control::dispatch(&mut view, AREA, Action::Detach),
        vec![Effect::Quit]
    );
}

#[test]
fn close_workspace_asks_first() {
    let mut view = view_at(200);
    let effects = control::dispatch(&mut view, AREA, Action::CloseWorkspace);
    assert_eq!(effects, vec![]);
    assert!(matches!(view.prompt, Some(Prompt::Confirm { .. })));
}

/// Regression: closing an agent's pane beside another ended its chat;
/// it now leaves this screen for a tab of its own and keeps running.
#[test]
fn closing_a_chat_beside_another_keeps_it_running() {
    let mut view = view_at(200);
    let pane = view.focused().unwrap();
    assert!(view.tab().unwrap().layout.panes().len() > 1);
    let session = view.model.session_in(pane).unwrap().id;
    view.model.sessions.get_mut(&session).unwrap().agent = Some("claude".into());
    let effects = control::dispatch(&mut view, AREA, Action::ClosePane);
    assert_eq!(view.prompt, None);
    assert_eq!(
        effects,
        vec![Effect::Command(
            Command::PaneMove {
                pane,
                to: MoveTarget::NewTab,
            },
            After::Nothing,
        )]
    );
}

/// Regression: hiding the sidebar in a wide window left a strip of
/// numbers that named nothing; the header and its switcher take its place.
#[test]
fn a_hidden_sidebar_leaves_the_header() {
    let mut view = view_at(200);
    control::dispatch(&mut view, AREA, Action::ToggleSidebar);
    let r = draw::regions(&view, AREA);
    assert_eq!(r.sidebar, None);
    assert!(r.header.is_some(), "{r:?}");
}

fn workspace_named(
    view: &termada_tui::view::ClientView,
    label: &str,
) -> termada_proto::WorkspaceId {
    view.model
        .workspaces
        .values()
        .find(|w| w.label == label)
        .unwrap()
        .id
}

fn labels(items: &[MenuItem]) -> Vec<&str> {
    items.iter().map(|i| i.label.as_str()).collect()
}

/// Every item of a menu, its submenus' included.
fn all_items(items: &[MenuItem]) -> Vec<MenuItem> {
    items
        .iter()
        .flat_map(|i| std::iter::once(i.clone()).chain(all_items(&i.submenu)))
        .collect()
}

#[test]
fn a_worktree_on_another_machine_can_be_removed() {
    // Its folder is not on this disk: only its own daemon can say what it is.
    let mut view = view_at(200);
    let ws = view.workspace.unwrap();
    view.model.apply(&termada_proto::Event::WorkspaceGit {
        id: ws,
        git: Some(termada_proto::WorkspaceGit {
            branch: "feature".into(),
            behind: 0,
            ahead: 0,
            remote: None,
            main: Some("/home/me/api".into()),
            linked: true,
        }),
    });
    let items = menu::items(&view, MenuTarget::Workspace(ws));
    assert!(labels(&items).contains(&"Remove worktree"));
}

#[test]
fn a_renamed_worktree_shows_its_new_name_on_its_chats() {
    let mut view = view_at(200);
    let ws = view.workspace.unwrap();
    let shown = |view: &mut termada_tui::view::ClientView, label: &str| {
        view.model.apply(&termada_proto::Event::WorkspaceRenamed {
            id: ws,
            label: label.into(),
        });
        termada_tui::projects::name(view, ws)
    };
    view.model.apply(&termada_proto::Event::WorkspaceGit {
        id: ws,
        git: Some(termada_proto::WorkspaceGit {
            branch: "feat/login".into(),
            behind: 0,
            ahead: 0,
            remote: None,
            main: Some("/srv/shop".into()),
            linked: true,
        }),
    });
    assert_eq!(shown(&mut view, "feat-login"), "shop");
    assert_eq!(shown(&mut view, "Shop Data"), "Shop Data");
}

#[test]
fn pane_menu_lists_herdr_items_and_moves() {
    let view = view_at(200);
    let panes = view.tab().unwrap().layout.panes();
    let items = menu::items(&view, MenuTarget::Pane(panes[1]));
    assert_eq!(
        labels(&items),
        vec![
            "Rename…",
            "Rename project…",
            "",
            "Split right",
            "Split down",
            "New pane with…",
            "Flip split",
            "Zoom",
            "Move to ›",
            "",
            "Pin to top",
            "Settle",
            "Snooze ›",
            "Group ›",
            "Hand off to…",
            "Agent ›",
            "Terminal ›",
            "",
            "Archive",
            "Close (keeps running)",
            "End chat",
        ]
    );
    let move_to = items.iter().find(|i| i.label == "Move to ›").unwrap();
    let projects = move_to
        .submenu
        .iter()
        .filter(|i| i.label.starts_with("Project "))
        .count();
    assert_eq!(projects, 11, "every other workspace");
    let web = workspace_named(&view, "web");
    assert!(move_to.submenu.iter().any(|i| i.label == "Project web"
        && i.action == Some(Action::MovePane(MoveTarget::Workspace(web)))));
    assert_eq!(
        move_to.submenu.last().map(|i| i.label.as_str()),
        Some("Swap with focused pane")
    );
    // The focused pane cannot swap with itself.
    let own = menu::items(&view, MenuTarget::Pane(panes[0]));
    assert!(!labels(&all_items(&own)).contains(&"Swap with focused pane"));
}

#[test]
fn menu_item_runs_the_same_action_as_its_key() {
    let base = view_at(200);
    let target_pane = base.tab().unwrap().layout.panes()[1];
    let targets = [
        MenuTarget::Pane(target_pane),
        MenuTarget::Tab(base.tab().unwrap().id),
        MenuTarget::Workspace(workspace_named(&base, "docs")),
        MenuTarget::Global,
    ];
    for target in targets {
        let items = menu::items(&base, target);
        let mut leaves = Vec::new();
        for (i, item) in items.iter().enumerate() {
            if let Some(action) = item.action {
                leaves.push((vec![i], action));
            }
            for (j, sub) in item.submenu.iter().enumerate() {
                if let Some(action) = sub.action {
                    leaves.push((vec![i, j], action));
                }
            }
        }
        assert!(!leaves.is_empty());
        for (path, action) in leaves {
            let mut by_menu = base.clone();
            by_menu.overlay = Some(Overlay::Menu {
                target,
                at: Position::new(10, 10),
                cursor: path.clone(),
            });
            let menu_effects = control::key(&mut by_menu, AREA, KeyInput::press(KeyCode::Enter));
            let mut by_key = base.clone();
            menu::point_at(&mut by_key, target);
            let key_effects = control::dispatch(&mut by_key, AREA, action);
            assert_eq!(menu_effects, key_effects, "{target:?} {path:?} {action:?}");
            assert_eq!(by_menu, by_key, "{target:?} {path:?} {action:?}");
        }
    }
}

#[test]
fn drop_session_on_tab_moves_it() {
    let view = view_at(200);
    let pane = view.focused().unwrap();
    let web = workspace_named(&view, "web");
    let web_tab = view.model.workspaces[&web].tabs[0];
    assert_eq!(
        menu::drop_action(&view, DragSource::Session(pane), DropTarget::Tab(web_tab)),
        Some(Action::MovePane(MoveTarget::Tab(web_tab)))
    );
    let own_tab = view.tab().unwrap().id;
    assert_eq!(
        menu::drop_action(&view, DragSource::Session(pane), DropTarget::Tab(own_tab)),
        None
    );
    assert_eq!(
        menu::drop_action(&view, DragSource::Session(pane), DropTarget::NewTab),
        Some(Action::MovePane(MoveTarget::NewTab))
    );
    // The Settled heading settles it; the Active heading only brings back a
    // settled one.
    use termada_tui::navigator::Section;
    let onto = |s| menu::drop_action(&view, DragSource::Session(pane), DropTarget::Section(s));
    assert_eq!(onto(Section::Settled), Some(Action::SettleSession));
    assert_eq!(onto(Section::Active), None);
    assert_eq!(onto(Section::Working), None);
}

#[test]
fn drop_tab_on_workspace_moves_it() {
    let view = view_at(200);
    let tab = view.tab().unwrap().id;
    let api = view.workspace.unwrap();
    let web = workspace_named(&view, "web");
    assert_eq!(
        menu::drop_action(&view, DragSource::Tab(tab), DropTarget::Workspace(web)),
        Some(Action::MoveTabTo(web))
    );
    assert_eq!(
        menu::drop_action(&view, DragSource::Tab(tab), DropTarget::Workspace(api)),
        None
    );
    let order = &view.model.workspace_order;
    let to = order.iter().position(|w| *w == web).unwrap();
    assert_eq!(
        menu::drop_action(
            &view,
            DragSource::Workspace(api),
            DropTarget::Workspace(web)
        ),
        Some(Action::PlaceWorkspace(u32::try_from(to).unwrap()))
    );
}

#[test]
fn right_click_passthrough_goes_to_the_program() {
    let mut view = view_at(200);
    let pane = view.focused().unwrap();
    view.screens.get_mut(&pane).unwrap().mouse_tracking = true;
    view.config.config.ui.right_click_passthrough_modifier = Some(Mods::CTRL);
    let r = draw::regions(&view, AREA);
    let rect = draw::pane_rects(&view, r.panes)
        .into_iter()
        .find(|(p, _)| *p == pane)
        .unwrap()
        .1;
    let press = |mods| MouseInput {
        kind: MouseKind::Down(MouseButton::Right),
        col: rect.x + 3,
        row: rect.y + 2,
        mods,
    };
    let effects = control::mouse(&mut view, AREA, press(Mods::CTRL));
    assert_eq!(
        effects,
        vec![Effect::Input(
            pane,
            InputEvent::Mouse(MouseInput {
                col: 3,
                row: 2,
                ..press(Mods::CTRL)
            })
        )]
    );
    assert_eq!(view.overlay, None);
    let effects = control::mouse(&mut view, AREA, press(Mods::NONE));
    assert_eq!(effects, vec![]);
    assert!(matches!(
        view.overlay,
        Some(Overlay::Menu {
            target: MenuTarget::Pane(p),
            ..
        }) if p == pane
    ));
}

#[test]
fn pane_custom_command_runs_with_the_origin_ids() {
    let mut view = view_at(200);
    let origin = view.focused().unwrap();
    let ws = view.workspace.unwrap();
    view.config
        .config
        .keys
        .command
        .push(termada_config::CommandKeyConfig {
            key: "prefix+alt+g".into(),
            command: "htop".into(),
            kind: termada_config::CommandKind::Popup {
                width: None,
                height: None,
            },
            description: None,
        });
    let effects = control::dispatch(&mut view, AREA, Action::RunCommand(0));
    let shell = view.shell.clone();
    assert_eq!(
        effects,
        vec![Effect::Command(
            Command::PaneSplit {
                pane: origin,
                direction: SplitDirection::SideBySide,
                cwd: None,
                argv: vec![
                    "env".into(),
                    format!("TERMADA_PANE_ID={origin}"),
                    format!("TERMADA_WORKSPACE_ID={ws}"),
                    shell,
                    "-c".into(),
                    "htop".into(),
                ],
                temporary: true,
            },
            After::RevealFloating(None, None),
        )]
    );
}

#[test]
fn palette_entry_runs_the_same_action_as_its_key() {
    let mut by_key = view_at(200);
    let mut by_palette = by_key.clone();
    let want = control::dispatch(&mut by_key, AREA, Action::SplitVertical);
    control::dispatch(&mut by_palette, AREA, Action::CommandPalette);
    for c in "split side".chars() {
        control::key(&mut by_palette, AREA, KeyInput::press(KeyCode::Char(c)));
    }
    let got = control::key(&mut by_palette, AREA, KeyInput::press(KeyCode::Enter));
    assert_eq!(got, want);
    assert_eq!(by_palette, by_key);
}

#[test]
fn switch_mode_sends_the_agents_key() {
    let mut view = view_at(200);
    let pane = view.focused().unwrap();
    let items = all_items(&menu::items(&view, MenuTarget::Pane(pane)));
    let item = items.iter().find(|i| i.label == "Switch mode").unwrap();
    assert_eq!(item.action, Some(Action::SwitchMode));
    assert_eq!(
        control::dispatch(&mut view, AREA, Action::SwitchMode),
        vec![Effect::Input(
            pane,
            InputEvent::Key(KeyInput::press(KeyCode::BackTab))
        )]
    );
    // Codex's manifest names no mode key, and a shell has no agent.
    for agent in [Some("codex"), None] {
        let session = view.model.session_in(pane).unwrap().id;
        view.model.sessions.get_mut(&session).unwrap().agent = agent.map(str::to_owned);
        let items = all_items(&menu::items(&view, MenuTarget::Pane(pane)));
        assert!(!labels(&items).contains(&"Switch mode"), "{agent:?}");
        assert_eq!(
            control::dispatch(&mut view, AREA, Action::SwitchMode),
            vec![]
        );
    }
}

#[test]
fn steer_focuses_and_zooms() {
    let mut view = view_at(200);
    let first = view.focused().unwrap();
    let other = view.tab().unwrap().layout.panes()[1];
    assert_eq!(
        control::steer(&mut view, AREA, Steer::FocusPane(other)),
        vec![]
    );
    assert_eq!(view.focused(), Some(other));
    assert!(!view.zoomed);
    assert_eq!(
        control::steer(&mut view, AREA, Steer::ZoomPane(first)),
        vec![]
    );
    assert_eq!(view.focused(), Some(first));
    assert!(view.zoomed);
    // Zooming the zoomed pane again keeps it zoomed.
    control::steer(&mut view, AREA, Steer::ZoomPane(first));
    assert!(view.zoomed);
    assert_eq!(
        control::steer(&mut view, AREA, Steer::Detach),
        vec![Effect::Quit]
    );
}

#[test]
fn new_worktree_prompts_then_runs() {
    let mut view = view_at(200);
    let ws = view.workspace.unwrap();
    assert_eq!(
        control::dispatch(&mut view, AREA, Action::NewWorktree),
        vec![]
    );
    assert!(matches!(view.prompt, Some(Prompt::Text { .. })));
    for c in "fix-x".chars() {
        control::key(&mut view, AREA, KeyInput::press(KeyCode::Char(c)));
    }
    assert_eq!(
        control::key(&mut view, AREA, KeyInput::press(KeyCode::Enter)),
        vec![Effect::Worktree(WorktreeJob::New {
            workspace: ws,
            branch: Some("fix-x".into()),
            argv: Vec::new(),
        })]
    );
    // An empty name asks for a generated one.
    control::dispatch(&mut view, AREA, Action::NewWorktree);
    assert_eq!(
        control::key(&mut view, AREA, KeyInput::press(KeyCode::Enter)),
        vec![Effect::Worktree(WorktreeJob::New {
            workspace: ws,
            branch: None,
            argv: Vec::new(),
        })]
    );
    // Removing asks first.
    assert_eq!(
        control::dispatch(&mut view, AREA, Action::RemoveWorktree),
        vec![]
    );
    assert!(matches!(view.prompt, Some(Prompt::Confirm { .. })));
    assert_eq!(
        control::key(&mut view, AREA, KeyInput::press(KeyCode::Char('y'))),
        vec![Effect::Worktree(WorktreeJob::Remove {
            workspace: ws,
            force: false,
        })]
    );
}

#[test]
fn margin_clicks_stay_out_of_the_program() {
    let mut view = view_at(200);
    let pane = view.focused().unwrap();
    let screen = view.screens.get_mut(&pane).unwrap();
    screen.mouse_tracking = true;
    // Pinned smaller than its slot: the rest of the slot is margin.
    screen.size = termada_proto::Size { cols: 10, rows: 5 };
    let r = draw::regions(&view, AREA);
    let rect = draw::pane_rects(&view, r.panes)
        .into_iter()
        .find(|(p, _)| *p == pane)
        .unwrap()
        .1;
    let click = |col: u16, row: u16| MouseInput {
        kind: MouseKind::Down(MouseButton::Left),
        col: rect.x + col,
        row: rect.y + row,
        mods: Mods::NONE,
    };
    assert_eq!(control::mouse(&mut view, AREA, click(20, 1)), vec![]);
    assert_eq!(control::mouse(&mut view, AREA, click(3, 7)), vec![]);
    // A resize or a closing popup can put the release back inside the grid.
    let release = MouseInput {
        kind: MouseKind::Up(MouseButton::Left),
        ..click(3, 1)
    };
    assert!(control::mouse(&mut view, AREA, release).is_empty());
    // In the grid the press waits: the mouse coming up on the same cell
    // makes it the program's click.
    assert_eq!(control::mouse(&mut view, AREA, click(3, 1)), vec![]);
    let down = MouseInput {
        col: 3,
        row: 1,
        ..click(3, 1)
    };
    let up = MouseInput {
        kind: MouseKind::Up(MouseButton::Left),
        ..down
    };
    assert_eq!(
        control::mouse(&mut view, AREA, release),
        vec![
            Effect::Input(pane, InputEvent::Mouse(down)),
            Effect::Input(pane, InputEvent::Mouse(up)),
        ]
    );
}

#[test]
fn a_paste_goes_into_the_palette_query() {
    let mut view = view_at(200);
    view.overlay = Some(Overlay::Palette {
        query: "sp".into(),
        cursor: 3,
    });
    let effects = control::paste(&mut view, "lit\nvert\n".into());
    assert_eq!(effects, vec![]);
    assert_eq!(
        view.overlay,
        Some(Overlay::Palette {
            query: "split vert".into(),
            cursor: 0
        })
    );
}

#[test]
fn a_paste_goes_into_a_rename() {
    let mut view = view_at(200);
    let pane = view.focused().unwrap();
    view.prompt = Some(Prompt::Text {
        target: termada_tui::view::TextTarget::Pane(pane),
        text: "api ".into(),
        at: None,
    });
    assert_eq!(control::paste(&mut view, "server\u{7}\n".into()), vec![]);
    assert_eq!(
        view.prompt,
        Some(Prompt::Text {
            target: termada_tui::view::TextTarget::Pane(pane),
            text: "api server".into(),
            at: None,
        })
    );
}

#[test]
fn a_paste_keeps_lines_in_a_comment() {
    let mut view = view_at(200);
    let target = termada_tui::view::CommentTarget::Edit(termada_proto::CommentId::new());
    view.overlay = Some(Overlay::Comment {
        target: target.clone(),
        text: "a ".into(),
    });
    assert_eq!(control::paste(&mut view, "b\nc".into()), vec![]);
    assert_eq!(
        view.overlay,
        Some(Overlay::Comment {
            target,
            text: "a b\nc".into()
        })
    );
}

#[test]
fn a_paste_never_reaches_the_pane_behind_a_list() {
    let mut view = view_at(200);
    view.overlay = Some(Overlay::Navigator);
    view.nav.cursor = 2;
    assert_eq!(control::paste(&mut view, "jjk\n".into()), vec![]);
    assert_eq!(view.overlay, Some(Overlay::Navigator));
    assert_eq!(view.nav.cursor, 2);
    assert_eq!(view.message.as_deref(), Some("close this first to paste"));

    view.nav.typing = true;
    view.nav.search = Some("ap".into());
    assert_eq!(control::paste(&mut view, "i\n".into()), vec![]);
    assert_eq!(view.nav.search.as_deref(), Some("api"));
}

#[test]
fn a_paste_with_carriage_returns_still_breaks_lines() {
    // Terminals send a pasted line break as a carriage return.
    let mut view = view_at(200);
    view.overlay = Some(Overlay::Palette {
        query: String::new(),
        cursor: 0,
    });
    control::paste(&mut view, "build\rbox\r".into());
    assert!(matches!(&view.overlay, Some(Overlay::Palette { query, .. }) if query == "build box"));

    let target = termada_tui::view::CommentTarget::Edit(termada_proto::CommentId::new());
    view.overlay = Some(Overlay::Comment {
        target: target.clone(),
        text: String::new(),
    });
    control::paste(&mut view, "b\r\nc\rd".into());
    assert_eq!(
        view.overlay,
        Some(Overlay::Comment {
            target,
            text: "b\nc\nd".into()
        })
    );
}

#[test]
fn a_click_on_a_palette_row_runs_it() {
    let mut view = view_at(200);
    let pane = view.focused().unwrap();
    view.overlay = Some(Overlay::Palette {
        query: "split side".into(),
        cursor: 0,
    });
    let screen = common::render(&view, AREA.width, AREA.height);
    let (row, line) = screen
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains("Split side by side") && !l.contains('>'))
        .unwrap();
    let col = line.find("Split side by side").unwrap();
    let click = MouseInput {
        kind: MouseKind::Down(MouseButton::Left),
        col: u16::try_from(line[..col].chars().count()).unwrap(),
        row: u16::try_from(row).unwrap(),
        mods: Mods::NONE,
    };
    let effects = control::mouse(&mut view, AREA, click);
    // The row runs at once: the split opens a shell beside the pane.
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Command(
                Command::PaneSplit {
                    direction: SplitDirection::SideBySide,
                    ..
                },
                _
            )]
        ),
        "{effects:?}"
    );
    assert_eq!(view.overlay, None);
    assert_eq!(view.focused(), Some(pane));
}

#[test]
fn plus_opens_new_chat() {
    let mut view = view_at(200);
    let screen = common::render(&view, AREA.width, AREA.height);
    // `+` sits at the right of the search box, under the agents heading.
    let (row, col) = screen
        .lines()
        .enumerate()
        .find_map(|(i, l)| {
            let side = l.split('│').next()?;
            side.contains("Search agents")
                .then(|| side.rfind(" + "))
                .flatten()
                .map(|at| (i, side[..at].chars().count() + 1))
        })
        .unwrap();
    let click = MouseInput {
        kind: MouseKind::Down(MouseButton::Left),
        col: u16::try_from(col).unwrap(),
        row: u16::try_from(row).unwrap(),
        mods: Mods::NONE,
    };
    let effects = control::mouse(&mut view, AREA, click);
    assert_eq!(
        effects,
        vec![
            Effect::NewChat(control::NewChatJob::FindMachines),
            Effect::NewChat(control::NewChatJob::Recent),
        ]
    );
    assert!(
        matches!(view.overlay, Some(Overlay::NewChat(_))),
        "{:?}",
        view.overlay
    );
}

/// A click on New chat's agent chip opens the agent list, and Enter there
/// starts the chat.
#[test]
fn enter_after_picking_the_agent_starts_the_chat() {
    let mut view = view_at(200);
    control::dispatch(&mut view, AREA, Action::NewChat);
    let screen = common::render(&view, AREA.width, AREA.height);
    let (row, col) = screen
        .lines()
        .enumerate()
        .find_map(|(i, l)| {
            let at = l.find(" ▾")?;
            l.contains(" on ").then(|| (i, l[..at].chars().count() - 1))
        })
        .unwrap();
    let click = MouseInput {
        kind: MouseKind::Down(MouseButton::Left),
        col: u16::try_from(col).unwrap(),
        row: u16::try_from(row).unwrap(),
        mods: Mods::NONE,
    };
    control::mouse(&mut view, AREA, click);
    let effects = control::key(&mut view, AREA, KeyInput::press(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Command(termada_proto::Command::TabNew { .. }, _)]
        ),
        "{effects:?}"
    );
}

#[test]
fn a_lower_panes_title_row_is_its_own_not_the_dividers() {
    let mut view = view_at(200);
    let tab = view.tab().unwrap().id;
    let panes = view.tab().unwrap().layout.panes();
    let (upper, lower) = (panes[0], panes[1]);
    view.model.tabs.get_mut(&tab).unwrap().layout = termada_proto::Layout::Split {
        direction: SplitDirection::Stacked,
        ratio_permille: 500,
        a: Box::new(termada_proto::Layout::Pane(upper)),
        b: Box::new(termada_proto::Layout::Pane(lower)),
    };
    let r = draw::regions(&view, AREA);
    let (_, slot) = draw::pane_slots(&view, r.panes)
        .into_iter()
        .find(|(p, _)| *p == lower)
        .unwrap();
    let press = MouseInput {
        kind: MouseKind::Down(MouseButton::Left),
        col: slot.x + 3,
        row: slot.y,
        mods: Mods::NONE,
    };
    control::mouse(&mut view, AREA, press);
    // The press lands on the lower pane's name, as on any other pane's.
    assert_eq!(view.dragging_divider, None);
    assert_eq!(view.focused(), Some(lower));
}

#[test]
fn resize_mode_from_the_palette_resizes() {
    use termada_tui::keymap::PrefixState;
    let mut view = view_at(200);
    control::dispatch(&mut view, AREA, Action::ResizeMode);
    assert_eq!(view.keys, PrefixState::Resize);
    let effects = control::key(&mut view, AREA, KeyInput::press(KeyCode::Left));
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::Command(Command::PaneResize { .. }, _))),
        "{effects:?}"
    );
    control::key(&mut view, AREA, KeyInput::press(KeyCode::Esc));
    assert_eq!(view.keys, PrefixState::Normal);
}

#[test]
fn script_prompt_handles_confirm_text_and_choice_answers() {
    use termada_proto::{Steer, UiPrompt, UiPromptAnswer, UiPromptKind};

    let mut view = view_at(140);
    // Confirm yes
    control::steer(
        &mut view,
        AREA,
        Steer::Prompt {
            id: 1,
            prompt: UiPrompt {
                title: "Ship?".into(),
                message: None,
                kind: UiPromptKind::Confirm,
            },
        },
    );
    let effects = control::key(&mut view, AREA, KeyInput::press(KeyCode::Char('y')));
    assert_eq!(
        effects,
        vec![Effect::PromptAnswer {
            machine: 0,
            id: 1,
            answer: UiPromptAnswer::Confirmed(true),
        }]
    );
    assert!(view.prompt.is_none());

    // Text with default + typing + Enter
    control::steer(
        &mut view,
        AREA,
        Steer::Prompt {
            id: 2,
            prompt: UiPrompt {
                title: "Tag".into(),
                message: None,
                kind: UiPromptKind::Text {
                    default: Some("v1.".into()),
                },
            },
        },
    );
    control::key(&mut view, AREA, KeyInput::press(KeyCode::Char('2')));
    let effects = control::key(&mut view, AREA, KeyInput::press(KeyCode::Enter));
    assert_eq!(
        effects,
        vec![Effect::PromptAnswer {
            machine: 0,
            id: 2,
            answer: UiPromptAnswer::Text("v1.2".into()),
        }]
    );

    // Choice via Down + Enter
    control::steer(
        &mut view,
        AREA,
        Steer::Prompt {
            id: 3,
            prompt: UiPrompt {
                title: "Env".into(),
                message: None,
                kind: UiPromptKind::Choice {
                    options: vec!["dev".into(), "prod".into()],
                },
            },
        },
    );
    control::key(&mut view, AREA, KeyInput::press(KeyCode::Down));
    let effects = control::key(&mut view, AREA, KeyInput::press(KeyCode::Enter));
    assert_eq!(
        effects,
        vec![Effect::PromptAnswer {
            machine: 0,
            id: 3,
            answer: UiPromptAnswer::Choice {
                index: 1,
                value: "prod".into(),
            },
        }]
    );
}

#[test]
fn pane_menu_offers_detach_from_lead_only_for_workers_and_dispatches_unlead() {
    let mut view = view_at(200);
    let panes = view.tab().unwrap().layout.panes();
    let worker = panes[0];
    let lead = panes[1];

    let without_lead = menu::items(&view, MenuTarget::Pane(worker));
    assert!(
        !without_lead
            .iter()
            .any(|i| i.action == Some(Action::DetachWorker)),
        "standalone pane should not offer Detach from lead"
    );

    view.model.panes.get_mut(&worker).unwrap().lead = Some(termada_proto::Lead::Pane(lead));
    let with_lead = menu::items(&view, MenuTarget::Pane(worker));
    assert!(
        with_lead
            .iter()
            .any(|i| i.label == "Detach from lead" && i.action == Some(Action::DetachWorker)),
        "worker pane should offer Detach from lead"
    );

    let effects = control::dispatch(&mut view, AREA, Action::DetachWorker);
    assert_eq!(
        effects,
        vec![Effect::Command(
            Command::PaneUnlead { pane: worker },
            After::Nothing,
        )]
    );
}
