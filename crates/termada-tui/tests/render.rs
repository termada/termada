//! Golden renders and key handling, with no daemon: a fixture model drawn
//! into ratatui's test backend.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{golden, nineteen_agents, render, text_screen, view_at};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::layout::Position;
use termada_proto::attention::Sort;
use termada_proto::{KeyCode, KeyInput, Size};
use termada_tui::action::Action;
use termada_tui::control;
use termada_tui::copy::{self, CopyState};
use termada_tui::draw;
use termada_tui::layout::{self, WidthClass};
use termada_tui::menu::{self, MenuTarget};
use termada_tui::view::{
    ClientView, Confirmed, MachineState, Overlay, Prompt, TextTarget, Trouble,
};

#[test]
fn golden_renders() {
    for (cols, rows) in [(140, 40), (40, 30)] {
        let view = view_at(cols);
        golden(
            &format!("nineteen_agents_{cols}x{rows}"),
            &render(&view, cols, rows),
        );
    }
    // A hidden sidebar leaves the header and its switcher.
    let mut hidden = view_at(100);
    hidden.show_sidebar(false);
    let shown = render(&hidden, 100, 30);
    assert!(shown.contains("Refactor the session"), "{shown}");
    assert!(!shown.contains("Search agents"), "{shown}");
}

#[test]
fn navigator_renders_folded_projects_machines_and_phone_switcher() {
    let mut view = view_at(140);
    for label in ["web", "auth"] {
        let id = view
            .model
            .workspaces
            .values()
            .find(|w| w.label == label)
            .unwrap()
            .id;
        view.nav.collapsed.insert(id);
    }
    let area = ratatui::layout::Rect::new(0, 0, 140, 40);
    control::dispatch(&mut view, area, Action::OpenNavigator);
    let shown = render(&view, 140, 60);
    assert!(shown.contains("web") && shown.contains("auth"), "{shown}");

    // Three machines: this one, one being reached again, and one online.
    let mut view = view_at(140);
    let order = view.model.workspace_order.clone();
    for (i, ws) in order.iter().enumerate() {
        let name = match i {
            0..4 => "devbox",
            4..8 => "laptop",
            _ => "buildbox",
        };
        view.machine_of.insert(*ws, name.into());
    }
    view.machine_state
        .insert("laptop".into(), MachineState::Reconnecting);
    view.machine_state
        .insert("buildbox".into(), MachineState::Online);
    let machines = render(&view, 140, 60);
    for name in ["devbox", "laptop", "buildbox"] {
        assert!(machines.contains(name), "{name} missing:\n{machines}");
    }

    // The phone switcher: the sidebar over the screen, under the header.
    let mut view = view_at(46);
    let area = ratatui::layout::Rect::new(0, 0, 46, 30);
    control::dispatch(&mut view, area, Action::OpenNavigator);
    golden("switcher_spaces_46x30", &render(&view, 46, 30));

    let mut view = view_at(46);
    view.nav.sort = Sort::Attention;
    control::dispatch(&mut view, area, Action::OpenNavigator);

    // A card names its machine only when most chats are on another.
    let order = view.model.workspace_order.clone();
    for (i, ws) in order.iter().enumerate() {
        view.machine_of
            .insert(*ws, if i < 4 { "devbox" } else { "laptop" }.into());
    }
    let phone_machines = render(&view, 46, 30);
    assert!(
        phone_machines.contains("devbox") && !phone_machines.contains("laptop"),
        "{phone_machines}"
    );
}

#[test]
fn on_a_phone_a_tapped_heading_does_not_keep_the_highlight() {
    let mut view = view_at(46);
    view.nav.sort = Sort::Attention;
    let area = ratatui::layout::Rect::new(0, 0, 46, 30);
    control::dispatch(&mut view, area, Action::OpenNavigator);
    let tap = |view: &mut termada_tui::view::ClientView, heading: &str| {
        let screen = render(view, 46, 30);
        let row = screen
            .lines()
            .position(|l| l.starts_with(heading))
            .unwrap_or_else(|| panic!("no {heading} heading:\n{screen}"));
        let tap = termada_proto::MouseInput {
            kind: termada_proto::MouseKind::Down(termada_proto::MouseButton::Left),
            col: 4,
            row: u16::try_from(row).unwrap(),
            mods: termada_proto::Mods::NONE,
        };
        control::mouse(view, area, tap);
    };
    // Folded, then opened again: the highlight never lands on the heading.
    for _ in 0..2 {
        tap(&mut view, " Active");
        let rows = termada_tui::navigator::rows(&view, view.now_ms);
        let at = termada_tui::draw::navigator::highlight(&view, &rows);
        assert!(
            at.is_some_and(|i| !rows[i].is_heading()),
            "highlight on {:?}",
            at.map(|i| &rows[i])
        );
    }
}

#[test]
fn a_worktrees_chats_are_listed_under_its_repositorys_heading() {
    use termada_tui::navigator::NavRow;
    let mut view = view_at(140);
    let [worktree, main] = view.model.workspace_order[..2] else {
        panic!("two workspaces");
    };
    for (ws, linked) in [(worktree, true), (main, false)] {
        view.model.git.insert(
            ws,
            termada_proto::WorkspaceGit {
                branch: if linked { "fix-login" } else { "main" }.into(),
                behind: 0,
                ahead: 0,
                remote: Some("https://example.com/demo/shop.git".into()),
                main: None,
                linked,
            },
        );
    }
    // Narrowed to the project, the worktree's chats stay.
    view.nav.project = Some(main);
    let rows = termada_tui::navigator::rows(&view, view.now_ms);
    let heading = |ws| {
        rows.iter()
            .position(|r| matches!(r, NavRow::Project { id, .. } if *id == ws))
    };
    assert_eq!(heading(worktree), None, "{rows:?}");
    let from = heading(main).unwrap();
    let chats: Vec<_> = rows[from + 1..]
        .iter()
        .map_while(|r| match r {
            NavRow::Session { pane, branch, .. } => {
                Some((view.model.workspace_of(*pane)?, branch.as_deref()))
            }
            _ => None,
        })
        .collect();
    assert!(chats.contains(&(main, None)), "{chats:?}");
    assert!(chats.contains(&(worktree, Some("fix-login"))), "{chats:?}");
}

#[test]
fn a_machine_with_no_workspaces_is_listed() {
    let mut view = view_at(140);
    for ws in view.model.workspace_order.clone() {
        view.machine_of.insert(ws, "devbox".into());
    }
    view.machines = ["devbox", "idlebox"]
        .map(|name| termada_tui::view::KnownMachine {
            name: name.into(),
            state: MachineState::Online,
            home: None,
            projects: None,
            folders: true,
            addresses: Vec::new(),
        })
        .into();
    view.machine_state
        .insert("idlebox".into(), MachineState::Online);
    let machines: Vec<String> = termada_tui::navigator::rows(&view, 0)
        .into_iter()
        .filter_map(|row| match row {
            termada_tui::navigator::NavRow::Machine { name, .. } => Some(name),
            _ => None,
        })
        .collect();
    assert_eq!(machines, ["idlebox"], "the others head no row of their own");
}

#[test]
fn copy_mode_renders_selection_and_search_counts() {
    let mut view = view_at(100);
    let pane = view.focused().unwrap();
    let text: Vec<String> = (1..=60)
        .map(|n| format!("line {n} of the history"))
        .collect();
    let mut state = CopyState::new(pane, &text.join("\n"), 27);
    for c in "kkkwvjje".chars() {
        copy::key(&mut state, &KeyInput::press(KeyCode::Char(c)));
    }
    view.copy = Some(state);
    let selected = render(&view, 100, 30);
    assert!(selected.contains("line 60 of the history"), "{selected}");
    assert!(selected.contains(" COPY "), "{selected}");
    // After a search and `n`, the bar counts the matches.
    let mut state = CopyState::new(pane, &text.join("\n"), 27);
    for key in [
        KeyCode::Char('/'),
        KeyCode::Char('4'),
        KeyCode::Char('0'),
        KeyCode::Enter,
        KeyCode::Char('n'),
    ] {
        copy::key(&mut state, &KeyInput::press(key));
    }
    view.copy = Some(state);
    let screen = render(&view, 100, 30);
    assert!(screen.contains("n/N repeat 1/1"), "{screen}");
    assert!(screen.contains("line 40 of the history"), "{screen}");
}

#[test]
fn pane_and_global_menus_render_items_and_submenus() {
    let mut view = view_at(140);
    let pane = view.focused().unwrap();
    let target = MenuTarget::Pane(pane);
    let submenu = menu::items(&view, target)
        .iter()
        .position(|i| i.label == "Move to ›")
        .unwrap();
    view.overlay = Some(Overlay::Menu {
        target,
        at: Position::new(60, 12),
        cursor: vec![submenu, 2],
    });
    let pane_menu = render(&view, 140, 40);
    assert!(pane_menu.contains("Move to ›"), "{pane_menu}");
    assert!(pane_menu.contains("New tab"), "{pane_menu}");
    assert!(pane_menu.contains("Close (keeps running)"), "{pane_menu}");
    // The sidebar's `menu` button opens the short menu above itself.
    let mut view = view_at(140);
    let screen = render(&view, 140, 40);
    let (row, line) = screen
        .lines()
        .enumerate()
        .find(|(_, l)| l.starts_with(" settings  keys  menu"))
        .unwrap();
    let col = line[..line.find("menu").unwrap()].chars().count();
    let click = termada_proto::MouseInput {
        kind: termada_proto::MouseKind::Down(termada_proto::MouseButton::Left),
        col: u16::try_from(col).unwrap(),
        row: u16::try_from(row).unwrap(),
        mods: termada_proto::Mods::NONE,
    };
    control::mouse(&mut view, ratatui::layout::Rect::new(0, 0, 140, 40), click);
    let global_menu = render(&view, 140, 40);
    assert!(
        global_menu.contains("All commands") && global_menu.contains("Reload config"),
        "{global_menu}"
    );
}

#[test]
fn palette_settings_and_prompts_render() {
    let mut view = view_at(100);
    view.overlay = Some(Overlay::Palette {
        query: "sp".into(),
        cursor: 1,
    });
    let palette = render(&view, 100, 30);
    assert!(palette.contains("sp"), "{palette}");
    assert!(palette.contains("Split"), "{palette}");

    let mut view = view_at(100);
    view.config_source = Some(termada_config::Source::Termada(
        "/home/me/.config/termada/config.toml".into(),
    ));
    view.overlay = Some(Overlay::Settings(Box::default()));
    let settings = render(&view, 100, 30);
    assert!(
        settings.contains("Settings") && settings.contains("Reload when the file changes"),
        "{settings}"
    );

    let mut view = view_at(100);
    view.prompt = Some(Prompt::Text {
        target: TextTarget::NewWorkspace,
        text: "api".into(),
        at: None,
    });
    let prompt_text = render(&view, 100, 30);
    assert!(prompt_text.contains("api"), "{prompt_text}");

    let mut view = view_at(40);
    control::dispatch(&mut view, AREA_40, Action::CloseWorkspace);
    let confirm = render(&view, 40, 30);
    assert!(
        confirm.contains("Are you sure?")
            && confirm.contains("[ yes ]")
            && confirm.contains("[ no ]"),
        "{confirm}"
    );
}

const AREA_40: ratatui::layout::Rect = ratatui::layout::Rect {
    x: 0,
    y: 0,
    width: 40,
    height: 30,
};

#[test]
fn one_machine_goes_unnamed() {
    // The machine is named only when several show.
    let out = render(&view_at(200), 200, 50);
    assert_eq!(out.matches("devbox").count(), 0, "{out}");
    for ws in ["api", "research"] {
        assert!(out.contains(ws), "{ws} missing:\n{out}");
    }
}

#[test]
fn wide_chars_align() {
    let (model, first) = nineteen_agents();
    let mut view = ClientView::new(model, WidthClass::Phone, "devbox".into());
    view.zoomed = true;
    let size = Size { cols: 60, rows: 10 };
    view.screens
        .insert(first, text_screen(&["漢字🙂✻ ok"], size));
    let mut term = Terminal::new(TestBackend::new(60, 12)).unwrap();
    term.draw(|f| {
        draw::frame(f, &view);
    })
    .unwrap();
    let buf = term.backend().buffer();
    // Row 3, column 0 is the pane's first cell (the two header lines and
    // the pane's name row above it). 漢 字 🙂 take two columns each and ✻
    // one, so "ok" starts 7 columns in.
    for (x, symbol) in [(0, "漢"), (2, "字"), (4, "🙂"), (6, "✻"), (8, "o")] {
        assert_eq!(buf[(x, 3)].symbol(), symbol, "column {x}");
    }
    assert_eq!(buf[(9, 3)].symbol(), "k");
}

#[test]
fn resize_into_the_phone_layout_keeps_focus() {
    let mut view = view_at(150);
    assert_eq!(view.width_class, WidthClass::Docked);
    let focused = view.focused().unwrap();
    let docked = render(&view, 150, 40);
    view.width_class = layout::width_class(60, 64);
    assert_eq!(view.width_class, WidthClass::Phone);
    assert_eq!(view.focused(), Some(focused));
    assert_ne!(docked, render(&view, 60, 40));
    assert_eq!(layout::width_class(65, 64), WidthClass::Docked);
}

/// Regression: on a phone, a tap on a project's name folded it, and a
/// folded project hid its agents from the switcher.
#[test]
fn a_folded_project_still_lists_its_agents_on_a_phone() {
    let mut view = view_at(57);
    assert_eq!(view.width_class, WidthClass::Phone);
    view.nav.sort = Sort::Manual;
    let pane = view.focused().unwrap();
    let workspace = view.workspace.unwrap();
    for s in view.model.sessions.values_mut() {
        s.pending = None;
        s.activity = termada_proto::AgentState::Idle;
    }
    view.nav.collapsed.insert(workspace);
    let rows = termada_tui::navigator::rows(&view, view.now_ms);
    assert!(
        rows.iter().any(
            |r| matches!(r, termada_tui::navigator::NavRow::Session { pane: p, .. } if *p == pane)
        ),
        "{rows:#?}"
    );
}

#[test]
fn ui_settings_affect_tab_bar_and_borders() {
    use termada_config::{PaneBorders, TabBarPosition};
    let top_tabs = render(&view_at(100), 100, 30);
    let mut view = view_at(100);
    view.config.config.ui.tab_bar_position = TabBarPosition::Bottom;
    let bottom_tabs = render(&view, 100, 30);
    assert!(
        bottom_tabs
            .lines()
            .last()
            .is_some_and(|l| l.contains("Refactor")),
        "{bottom_tabs}"
    );
    assert_ne!(top_tabs, bottom_tabs);

    let mut view = view_at(100);
    view.config.config.ui.hide_tab_bar_when_single_tab = true;
    let hidden_tab = render(&view, 100, 30);
    assert_ne!(top_tabs, hidden_tab);

    let mut view = view_at(140);
    view.config.config.ui.show_agent_labels_on_pane_borders = true;
    let labels = render(&view, 140, 40);
    assert!(labels.contains("claude"), "{labels}");
    // A lone pane gets a frame only when borders are always drawn.
    let mut view = view_at(140);
    view.zoomed = true;
    view.config.config.ui.pane_borders = PaneBorders::Always;
    let framed = render(&view, 140, 40);
    assert!(framed.contains('┌') && framed.contains('┘'), "{framed}");
    // With borders off the divider between split panes goes.
    view.zoomed = false;
    view.config.config.ui.pane_borders = PaneBorders::Auto;
    let lines = |out: String| out.matches('│').count();
    let auto = lines(render(&view, 140, 40));
    view.config.config.ui.pane_borders = PaneBorders::Off;
    assert!(lines(render(&view, 140, 40)) < auto);
}

#[test]
fn window_title_template_expands() {
    let mut view = view_at(140);
    let pane = view.focused().unwrap();
    view.screens.get_mut(&pane).unwrap().title = Some("vim notes.md".into());
    view.config.config.ui.window_title =
        "{hostname}: {workspace} / {tab} / {pane} / {terminal_title}".into();
    assert_eq!(
        view.window_title().as_deref(),
        Some("devbox: api / Refactor the session st… / claude / vim notes.md")
    );
    view.config.config.ui.window_title = String::new();
    assert_eq!(view.window_title(), None);
}

#[test]
fn row_shows_mode_and_context() {
    use termada_proto::Usage;
    let mut view = view_at(140);
    view.config.config.ui.sidebar_width = 64;
    // The focused session, a plan, a reported Codex mode, a context with
    // no window, and the default mode, which shows nothing.
    let set =
        |view: &mut ClientView, title: &str, mode: Option<&str>, used: Option<u64>, window| {
            let s = view
                .model
                .sessions
                .values_mut()
                .find(|s| s.title.as_deref() == Some(title))
                .unwrap();
            s.permission_mode = mode.map(str::to_owned);
            s.usage = used.map(|used| Usage {
                context_used: Some(used),
                context_window: window,
                limit_resets_at: None,
            });
        };
    set(
        &mut view,
        "Refactor the session store",
        Some("bypassPermissions"),
        Some(124_000),
        Some(200_000),
    );
    set(
        &mut view,
        "Rate limiter for the public API",
        Some("plan"),
        None,
        None,
    );
    set(
        &mut view,
        "Stripe webhook retries",
        Some("on-request"),
        Some(31_000),
        Some(258_000),
    );
    set(&mut view, "Reindex job", None, Some(120_400), None);
    set(&mut view, "Query parser", Some("default"), None, None);
    let shown = render(&view, 140, 40);
    assert!(
        shown.contains("Refactor the session store")
            && shown.contains("Rate limiter for the public API"),
        "{shown}"
    );
    assert!(
        !shown.contains("bypassPermissions"),
        "raw mode name should not leak:\n{shown}"
    );
}

#[test]
fn agent_rows_show_title_state_and_place() {
    let mut view = view_at(140);
    view.nav.sort = Sort::Attention;
    // The Working shelf alone, so it fits on the screen.
    view.nav.filter = termada_proto::attention::Filter::Working;
    let screen = render(&view, 140, 40);
    let side: Vec<String> = screen
        .lines()
        .map(|l| {
            let side = l.split('│').next().unwrap();
            side.trim_end().trim_end_matches('▕').trim_end().to_owned()
        })
        .collect();
    let working = side.iter().position(|l| l.starts_with(" Working "));
    let working = working.unwrap_or_else(|| panic!("no Working section:\n{screen}"));
    // Two lines: its project with the state and age on the right, then its
    // title. A screen guess puts `~` before the age.
    let title = (working..side.len())
        .find(|i| side[*i].ends_with("Stripe webhook retries"))
        .unwrap_or_else(|| panic!("no billing row:\n{screen}"));
    let place = &side[title - 1];
    assert!(place.starts_with(" billing "), "{place}");
    assert!(place.ends_with(" ~2m"), "{place}");
}

/// Each project is one line (its folder only when another project has its
/// name), and each agent under it one line, its title and then its state.
#[test]
fn projects_list_each_agent_on_one_line() {
    let mut view = view_at(140);
    view.nav.sort = Sort::Manual;
    let screen = render(&view, 140, 40);
    let side: Vec<String> = screen
        .lines()
        .map(|l| {
            let side = l.split('│').next().unwrap();
            side.trim_end().trim_end_matches('▕').trim_end().to_owned()
        })
        .collect();
    let billing = side
        .iter()
        .position(|l| l.starts_with(" billing "))
        .unwrap_or_else(|| panic!("no billing project:\n{screen}"));
    assert!(!screen.contains("/srv/billing"), "{screen}");
    let row = (billing..side.len())
        .find(|i| side[*i].contains("Invoice export"))
        .unwrap_or_else(|| panic!("no billing agent:\n{screen}"));
    assert!(side[row].ends_with(" Done"), "{}", side[row]);
}

/// Regression: a tab nobody named showed only its number, a new tab's
/// name, so the tab bar said `1` over an agent's work. It now shows
/// its agent's title; a tab with a name keeps it.
#[test]
fn an_unnamed_tab_shows_its_agents_title() {
    let mut view = view_at(140);
    let bar = |view: &ClientView| {
        let screen = render(view, 140, 40);
        let top = screen.lines().next().unwrap();
        top.split_once('│').unwrap().1.to_owned()
    };
    assert!(
        bar(&view).contains("Refactor the session"),
        "{}",
        bar(&view)
    );
    let tab = view.tab().unwrap().id;
    view.model.tabs.get_mut(&tab).unwrap().label = Some("Store".into());
    let named = bar(&view);
    assert!(named.contains("Store"), "{named}");
    assert!(!named.contains("Refactor"), "{named}");
}

#[test]
fn selected_inverse_cells_flip() {
    use ratatui::style::Modifier;
    use termada_tui::select::Selection;
    let mut view = view_at(140);
    let pane = view.focused().unwrap();
    // `> Refactor…` on row 2: the `R` is drawn inverse by the program.
    view.screens.get_mut(&pane).unwrap().rows[2][2].style.attrs = termada_proto::attr::INVERSE;
    view.selection = Some(Selection {
        pane,
        anchor: (0, 2),
        head: (5, 2),
        dragging: false,
    });
    let area = ratatui::layout::Rect::new(0, 0, 140, 40);
    let rect = draw::pane_rects(&view, draw::regions(&view, area).panes)
        .into_iter()
        .find(|(p, _)| *p == pane)
        .unwrap()
        .1;
    let mut term = Terminal::new(TestBackend::new(140, 40)).unwrap();
    term.draw(|f| {
        draw::frame(f, &view);
    })
    .unwrap();
    let buf = term.backend().buffer();
    let cell = |x: u16| &buf[(rect.x + x, rect.y + 2)];
    assert_eq!(cell(2).symbol(), "R");
    assert!(
        !cell(2).modifier.contains(Modifier::REVERSED),
        "inverse cell"
    );
    assert!(cell(3).modifier.contains(Modifier::REVERSED), "plain cell");
}

#[test]
fn the_shown_tab_stays_on_a_full_tab_line() {
    use termada_proto::{Event, Layout, Tab, TabId};
    let mut view = view_at(100);
    let ws = view.workspace.unwrap();
    let pane = view.focused().unwrap();
    let mut last = None;
    for i in 0..30 {
        let id = TabId::new();
        view.model.apply(&Event::TabCreated {
            tab: Tab {
                id,
                workspace: ws,
                label: Some(format!("tab{i}")),
                layout: Layout::Pane(pane),
            },
        });
        last = Some(id);
    }
    view.show_tab(last.unwrap());
    let out = render(&view, 100, 30);
    assert!(out.contains("tab29"), "shown tab cut off:\n{out}");
    assert!(
        out.lines().next().is_some_and(|l| l.contains(" < …")),
        "no mark for tabs hidden on the left:\n{out}"
    );
}

#[test]
fn a_lost_machine_shows_only_on_the_bar() {
    let mut view = view_at(150);
    view.banner = Some(Trouble::Waiting("devbox: quiet 7s".into()));
    let screen = render(&view, 150, 40);
    let lines: Vec<&str> = screen.lines().collect();
    assert!(!lines[0].contains("quiet 7s"), "{screen}");
    // Trouble Termada is getting past is not an error.
    assert!(lines[39].contains(" ◌ devbox: quiet 7s"), "{screen}");
    assert!(!lines[39].contains("ERROR"), "{screen}");
    view.update = Some(termada_tui::view::UpdateNotice {
        stage: termada_tui::view::UpdateStage::Available,
        text: "Termada abc1234 is available".into(),
    });
    view.banner = Some(Trouble::Error("devbox unreachable: refused".into()));
    let screen = render(&view, 150, 40);
    let last = screen.lines().nth(39).unwrap_or_default();
    assert!(last.contains(" ERROR  devbox unreachable"), "{screen}");
}

#[test]
fn update_notices_leave_the_prompt_and_its_clicks_to_the_pane() {
    use termada_tui::view::{UpdateNotice, UpdateStage};

    for cols in [160, 46] {
        let mut view = view_at(cols);
        let area = ratatui::layout::Rect::new(0, 0, cols, 30);
        let pane = view.focused().unwrap();
        let rect = draw::regions(&view, area).panes;
        let size = Size {
            cols: rect.width,
            rows: rect.height,
        };
        let mut lines = vec![""; usize::from(size.rows)];
        *lines.last_mut().unwrap() = "Chat input >";
        view.screens.insert(pane, text_screen(&lines, size));
        for stage in [
            UpdateStage::Updating,
            UpdateStage::Updated,
            UpdateStage::Differs,
            UpdateStage::Available,
        ] {
            view.update = Some(UpdateNotice {
                stage,
                text: "Termada abc1234".into(),
            });
            let screen = render(&view, cols, area.height);
            let row = screen.lines().nth(usize::from(rect.bottom() - 1)).unwrap();
            assert!(row.contains("Chat input >"), "{cols} {stage:?}: {row}");
        }
        let click = termada_proto::MouseInput {
            kind: termada_proto::MouseKind::Down(termada_proto::MouseButton::Left),
            col: rect.x + 1,
            row: rect.bottom() - 1,
            mods: termada_proto::Mods::NONE,
        };
        assert!(!control::mouse(&mut view, area, click).contains(&control::Effect::Update));
    }
}

#[test]
fn a_phone_keeps_the_update_in_reach() {
    let mut view = view_at(46);
    view.update = Some(termada_tui::view::UpdateNotice {
        stage: termada_tui::view::UpdateStage::Available,
        text: "Termada abc1234 is available for first-machine and second-machine".into(),
    });
    let screen = render(&view, 46, 30);
    let header: Vec<&str> = screen.lines().take(2).collect();
    let col = header[1]
        .find("update")
        .map(|at| header[1][..at].chars().count())
        .unwrap_or_else(|| panic!("no update button: {screen}"));
    for row in 0..2 {
        let tap = termada_proto::MouseInput {
            kind: termada_proto::MouseKind::Down(termada_proto::MouseButton::Left),
            col: u16::try_from(col).unwrap(),
            row,
            mods: termada_proto::Mods::NONE,
        };
        let area = ratatui::layout::Rect::new(0, 0, 46, 30);
        assert_eq!(
            control::mouse(&mut view, area, tap),
            vec![control::Effect::Update]
        );
    }
}

#[test]
fn bell_renders_at_desktop_phone_and_empty_states() {
    for (cols, rows) in [(140, 40), (46, 30)] {
        let mut view = view_at(cols);
        let area = ratatui::layout::Rect::new(0, 0, cols, rows);
        control::dispatch(&mut view, area, Action::Bell);
        let shown = render(&view, cols, rows);
        assert!(shown.contains("NEEDS YOU"), "{cols}x{rows}:\n{shown}");
    }
    // Nothing waiting: a dim bell with no count, and the list says so.
    let mut view = view_at(140);
    for s in view.model.sessions.values_mut() {
        s.pending = None;
        s.activity = termada_proto::AgentState::Idle;
        s.finished_unseen = false;
    }
    let area = ratatui::layout::Rect::new(0, 0, 140, 40);
    control::dispatch(&mut view, area, Action::Bell);
    let empty = render(&view, 140, 40);
    assert!(
        !empty.contains("NEEDS YOU") && empty.contains("nothing needs you"),
        "{empty}"
    );
}

#[test]
fn bell_hides_settled_and_acknowledges_failed() {
    let mut view = view_at(140);
    let area = ratatui::layout::Rect::new(0, 0, 140, 40);

    // Settled sessions never linger in DONE.
    for s in view.model.sessions.values_mut() {
        if s.finished_unseen {
            s.finished_unseen = false;
            s.settled = true;
            s.last_finished_ms = Some(view.now_ms - 60_000);
        }
    }
    let items = termada_tui::bell::items(&view);
    assert!(
        !items
            .iter()
            .any(|i| i.kind == termada_tui::bell::BellKind::Finished),
        "settled sessions leaked into DONE: {items:?}"
    );

    control::dispatch(&mut view, area, Action::Bell);
    // Pressing `r` marks failed items seen so they stop keeping the bell unread.
    let before_unread = termada_tui::bell::unread(&termada_tui::bell::items(&view));
    control::key(
        &mut view,
        area,
        termada_proto::KeyInput::press(termada_proto::KeyCode::Char('r')),
    );
    let after_unread = termada_tui::bell::unread(&termada_tui::bell::items(&view));
    assert!(
        after_unread < before_unread,
        "mark all read should acknowledge unread failed turns ({before_unread} -> {after_unread})"
    );
}

#[test]
fn the_sidebars_foot_offers_an_update_and_shows_its_progress() {
    use termada_tui::view::{UpdateNotice, UpdateStage};

    for cols in [46, 140] {
        let mut view = view_at(cols);
        let area = ratatui::layout::Rect::new(0, 0, cols, 30);
        if cols == 46 {
            control::dispatch(&mut view, area, Action::OpenNavigator);
        }
        let mut shown = |stage, text: &str| {
            view.update = Some(UpdateNotice {
                stage,
                text: text.into(),
            });
            render(&view, cols, area.height)
        };
        let updating = shown(UpdateStage::Updating, "Updating worker to Termada abc1234…");
        assert!(updating.contains("Updating worker"), "{updating}");
        assert!(!updating.contains("Update now"), "{updating}");
        let offered = shown(UpdateStage::Available, "Termada abc1234 is available");
        let (row, line) = offered
            .lines()
            .enumerate()
            .find(|(_, line)| line.contains("Update now"))
            .unwrap_or_else(|| panic!("no button: {offered}"));
        let at = line.find("Update now").unwrap();
        let click = termada_proto::MouseInput {
            kind: termada_proto::MouseKind::Down(termada_proto::MouseButton::Left),
            col: u16::try_from(line[..at].chars().count()).unwrap(),
            row: u16::try_from(row).unwrap(),
            mods: termada_proto::Mods::NONE,
        };
        assert_eq!(
            control::mouse(&mut view, area, click),
            vec![control::Effect::Update]
        );
    }
}

/// Regression: a click on the search box, then anywhere else, left an
/// empty search open, and while a search is open no section folds: the
/// folded ones opened and a click on a heading did nothing.
#[test]
fn leaving_an_empty_search_keeps_sections_folding() {
    let mut view = view_at(140);
    view.nav.sort = Sort::Attention;
    let area = ratatui::layout::Rect::new(0, 0, 140, 40);
    let settled_open = |view: &termada_tui::view::ClientView| {
        termada_tui::navigator::rows(view, view.now_ms)
            .iter()
            .any(|r| {
                matches!(
                    r,
                    termada_tui::navigator::NavRow::Section {
                        section: termada_tui::navigator::Section::Settled,
                        folded: false,
                        ..
                    }
                )
            })
    };
    assert!(!settled_open(&view), "Settled starts folded");
    control::dispatch(&mut view, area, Action::SearchAgents);
    let click = termada_proto::MouseInput {
        kind: termada_proto::MouseKind::Down(termada_proto::MouseButton::Left),
        col: 100,
        row: 20,
        mods: termada_proto::Mods::NONE,
    };
    control::mouse(&mut view, area, click);
    assert!(!view.nav.typing);
    assert!(
        !settled_open(&view),
        "Settled stays folded once the empty search is left"
    );
}

#[test]
fn the_wheel_scrolls_the_sidebar_and_an_opened_group_shows() {
    let mut view = view_at(140);
    view.nav.sort = Sort::Attention;
    let area = ratatui::layout::Rect::new(0, 0, 140, 24);
    let mouse = |kind, row: usize| termada_proto::MouseInput {
        kind,
        col: 3,
        row: u16::try_from(row).unwrap(),
        mods: termada_proto::Mods::NONE,
    };
    let settled_heading = |screen: &str| screen.lines().position(|l| l.starts_with(" Settled"));
    let screen = render(&view, 140, 24);
    assert!(settled_heading(&screen).is_none(), "{screen}");
    for _ in 0..20 {
        control::mouse(
            &mut view,
            area,
            mouse(termada_proto::MouseKind::ScrollDown, 15),
        );
    }
    let screen = render(&view, 140, 24);
    let heading =
        settled_heading(&screen).unwrap_or_else(|| panic!("no Settled heading:\n{screen}"));
    assert!(!screen.contains("Passkeys"), "{screen}");
    let click = termada_proto::MouseKind::Down(termada_proto::MouseButton::Left);
    control::mouse(&mut view, area, mouse(click, heading));
    let screen = render(&view, 140, 24);
    assert!(screen.contains("Passkeys"), "{screen}");
}

#[test]
fn phone_switcher_scrolls_past_the_active_row_and_shows_an_opened_section() {
    let mut view = view_at(46);
    view.nav.sort = Sort::Attention;
    let area = ratatui::layout::Rect::new(0, 0, 46, 30);
    control::dispatch(&mut view, area, Action::OpenNavigator);
    let mouse = |kind, row: usize| termada_proto::MouseInput {
        kind,
        col: 4,
        row: u16::try_from(row).unwrap(),
        mods: termada_proto::Mods::NONE,
    };
    let settled_heading = |screen: &str| screen.lines().position(|l| l.starts_with(" Settled"));
    // Before scrolling, the agents list sits at the top where the active
    // session is highlighted and Settled is off the bottom.
    let screen = render(&view, 46, 30);
    assert!(settled_heading(&screen).is_none(), "{screen}");
    // Scrolling down moves past the highlighted row until Settled appears.
    for _ in 0..20 {
        control::mouse(
            &mut view,
            area,
            mouse(termada_proto::MouseKind::ScrollDown, 20),
        );
    }
    let screen = render(&view, 46, 30);
    let heading =
        settled_heading(&screen).unwrap_or_else(|| panic!("no Settled heading:\n{screen}"));
    assert!(!screen.contains("Passkeys"), "{screen}");
    // Tapping Settled unfolds it and keeps its rows in view.
    let tap = termada_proto::MouseKind::Down(termada_proto::MouseButton::Left);
    control::mouse(&mut view, area, mouse(tap, heading));
    let screen = render(&view, 46, 30);
    assert!(screen.contains("Passkeys"), "{screen}");
    // Keyboard navigation still brings the cursor back into view.
    control::key(
        &mut view,
        area,
        termada_proto::KeyInput::press(termada_proto::KeyCode::Down),
    );
    assert_eq!(view.nav.list_top, None);
}

#[test]
fn message_strip_goldens() {
    let mut view = view_at(140);
    let pane = view.focused().unwrap();
    // Zoomed, so the pane is wide enough for the strip.
    view.zoomed = true;
    view.chats.insert(pane, six_messages());
    // The screen shows the last three messages, then the input box.
    view.screens.insert(
        pane,
        text_screen(
            &[
                "⏺ Added a backoff with a cap of 30 seconds.",
                "",
                "❯ Run the tests",
                "",
                "⏺ All 212 tests pass.",
                "",
                "❯ /review",
                "",
                "⏺ No findings.",
                "",
                "────────────────────────────────────────",
                "❯ ",
                "────────────────────────────────────────",
            ],
            Size {
                cols: 100,
                rows: 38,
            },
        ),
    );
    let base = render(&view, 140, 40);
    assert!(base.contains("All 212 tests pass."), "{base}");
    // Pointing at the third bar opens its card and shows the preview.
    let area = ratatui::layout::Rect::new(0, 0, 140, 40);
    let r = draw::regions(&view, area);
    let (_, rect) = draw::pane_areas(&view, r.panes)
        .into_iter()
        .find(|(p, _)| *p == pane)
        .unwrap();
    let row = draw::jumps::tick_rows(6, rect.height)[2];
    control::mouse(
        &mut view,
        area,
        termada_proto::MouseInput {
            kind: termada_proto::MouseKind::Moved,
            col: rect.x + 1,
            row: rect.y + row,
            mods: termada_proto::Mods::NONE,
        },
    );
    let hovered = render(&view, 140, 40);
    assert!(
        hovered.contains("Why does the retry loop spin"),
        "{hovered}"
    );
}

/// A chat of six messages, two of them the same.
fn six_messages() -> termada_tui::view::Chat {
    let asks = [
        (
            "Refactor the session store",
            "Split the store into a reader and a writer.",
        ),
        (
            "continue",
            "Moved the cache behind the writer and kept the API.",
        ),
        (
            "Why does the retry loop spin when the socket closes?",
            "The loop treated a closed socket as a timeout, so it retried at once. \
             It now stops on a close and reports the error to the caller.",
        ),
        ("continue", "Added a backoff with a cap of 30 seconds."),
        ("Run the tests", "All 212 tests pass."),
        ("/review", "No findings."),
    ];
    termada_tui::view::Chat {
        messages: asks
            .iter()
            .map(|(prompt, reply)| termada_proto::ChatMessage {
                prompt: (*prompt).into(),
                reply: (*reply).into(),
                compacted: false,
            })
            .collect(),
        keys: asks
            .iter()
            .map(|(p, _)| termada_tui::jumps::key(p))
            .collect(),
        ..Default::default()
    }
}

#[test]
fn phone_chat_switcher_lists_messages_and_jumps() {
    let mut view = view_at(46);
    let pane = view.focused().unwrap();
    let mut chat = six_messages();
    chat.current = Some(4);
    view.chats.insert(pane, chat);
    let area = ratatui::layout::Rect::new(0, 0, 46, 30);
    control::dispatch(&mut view, area, Action::OpenNavigator);
    let tabs = render(&view, 46, 30);
    assert!(tabs.contains("This chat"), "{tabs}");
    // Tapping "This chat" lists the messages, the one on screen marked.
    let s = draw::phone::layout(&view, area);
    let (tab, _) = s
        .hits
        .iter()
        .find(|(_, t)| *t == draw::phone::SwitchTarget::Tab(draw::navigator::Tab::ThisChat))
        .unwrap();
    control::mouse(
        &mut view,
        area,
        termada_proto::MouseInput {
            kind: termada_proto::MouseKind::Down(termada_proto::MouseButton::Left),
            col: tab.x + 1,
            row: tab.y,
            mods: termada_proto::Mods::NONE,
        },
    );
    let messages = render(&view, 46, 30);
    assert!(
        messages.contains("Run the tests") && messages.contains("Refactor the session"),
        "{messages}"
    );
    // Tapping a message closes the switcher and starts the jump there.
    let s = draw::phone::layout(&view, area);
    let (row, _) = s
        .hits
        .iter()
        .find(|(_, t)| *t == draw::phone::SwitchTarget::Message(2))
        .unwrap();
    control::mouse(
        &mut view,
        area,
        termada_proto::MouseInput {
            kind: termada_proto::MouseKind::Down(termada_proto::MouseButton::Left),
            col: row.x + 2,
            row: row.y,
            mods: termada_proto::Mods::NONE,
        },
    );
    assert_eq!(view.overlay, None);
    assert_eq!(
        view.jump.as_ref().map(|j| (j.pane, j.target)),
        Some((pane, 2))
    );
}

/// When no theme is named, the panels come from the terminal's own colours,
/// light or dark, and change when the terminal's do.
#[test]
fn the_terminals_colours_follow_host_light_and_dark() {
    use ratatui::style::Color;
    use termada_tui::theme::HostColors;
    let mut view = view_at(140);
    let brightness = |c: Color| match c {
        Color::Rgb(r, g, b) => (u32::from(r) + u32::from(g) + u32::from(b)) / 3,
        other => panic!("{other:?} is not a colour of the terminal's"),
    };
    view.set_host_colors(HostColors {
        text: Some((76, 79, 105)),
        background: Some((239, 241, 245)),
    });
    let light = view.palette;
    view.set_host_colors(HostColors {
        text: Some((190, 190, 190)),
        background: Some((18, 18, 18)),
    });
    let dark = view.palette;
    assert!(brightness(light.panel_bg) > 200, "{:?}", light.panel_bg);
    assert!(brightness(dark.panel_bg) < 60, "{:?}", dark.panel_bg);
    assert_eq!((light.text, dark.text), (Color::Reset, Color::Reset));
}

#[test]
fn an_exited_pane_without_a_screen_says_so() {
    let mut view = view_at(140);
    let pane = view.focused().unwrap();
    view.screens.remove(&pane);
    view.model.panes.get_mut(&pane).unwrap().status = termada_proto::PaneStatus::Exited {
        code: Some(1),
        reason: termada_proto::ExitReason::ProcessEnded,
    };
    // The workspace's other pane, with no screen yet, is still starting.
    let shown = render(&view, 140, 40);
    assert!(shown.contains("exited with code 1"), "{shown}");
}

/// The top left and bottom right corners of the popup titled `title`.
fn popup_corners(buf: &ratatui::buffer::Buffer, title: &str) -> ((u16, u16), (u16, u16)) {
    let area = buf.area;
    let row = |y: u16| -> String { (0..area.width).map(|x| buf[(x, y)].symbol()).collect() };
    let (y, col) = (0..area.height)
        .find_map(|y| row(y).find(title).map(|i| (y, i)))
        .unwrap();
    // The title sits one cell in from the border, under the top edge.
    let at = |x: usize, y: u16| buf[(u16::try_from(x).unwrap(), y)].symbol().to_owned();
    let left = u16::try_from(row(y)[..col].chars().count() - 2).unwrap();
    assert_eq!(at(usize::from(left), y - 1), "┌");
    let right = (left..area.width)
        .find(|&x| buf[(x, y - 1)].symbol() == "┐")
        .unwrap();
    let bottom = (y..area.height)
        .find(|&b| buf[(left, b)].symbol() == "└")
        .unwrap();
    ((left, y - 1), (right, bottom))
}

#[test]
fn a_popup_leaves_no_trace_of_the_text_under_it() {
    use ratatui::style::Modifier;
    use termada_proto::attr;
    let mut view = view_at(140);
    let pane = view.focused().unwrap();
    // Faint, italic, underlined text everywhere: no popup style uses these.
    let line = "x".repeat(80);
    let mut screen = text_screen(&vec![line.as_str(); 40], Size { cols: 80, rows: 40 });
    for cell in screen.rows.iter_mut().flatten() {
        cell.style.attrs = attr::FAINT | attr::ITALIC | attr::UNDERLINE;
    }
    view.screens.insert(pane, screen);
    view.overlay = Some(Overlay::Settings(Box::default()));
    let mut term = Terminal::new(TestBackend::new(140, 40)).unwrap();
    term.draw(|f| {
        draw::frame(f, &view);
    })
    .unwrap();
    let buf = term.backend().buffer();
    let ((left, top), (right, bottom)) = popup_corners(buf, "Settings");
    let traces = Modifier::DIM | Modifier::ITALIC | Modifier::UNDERLINED;
    for y in top..=bottom {
        for x in left..=right {
            assert!(
                !buf[(x, y)].modifier.intersects(traces),
                "({x}, {y}) {:?} keeps {:?}",
                buf[(x, y)].symbol(),
                buf[(x, y)].modifier
            );
        }
    }
}

/// Regression: the mode bar blanked the panes' last row with a style that
/// set its colours only, so the agent's italic and underlined text there
/// showed through the bar's words.
#[test]
fn the_mode_bar_leaves_no_trace_of_the_text_under_it() {
    use ratatui::layout::Rect;
    use ratatui::style::Modifier;
    use termada_proto::{Mods, attr};
    let mut view = view_at(140);
    let pane = view.focused().unwrap();
    let line = "x".repeat(80);
    let mut screen = text_screen(&vec![line.as_str(); 40], Size { cols: 80, rows: 40 });
    for cell in screen.rows.iter_mut().flatten() {
        cell.style.attrs = attr::ITALIC | attr::UNDERLINE;
    }
    view.screens.insert(pane, screen);
    let area = Rect::new(0, 0, 140, 40);
    control::key(
        &mut view,
        area,
        KeyInput::new(KeyCode::Char('b'), Mods::CTRL),
    );
    let bar = draw::regions(&view, area).status;
    assert!(bar.height > 0, "the prefix shows the mode bar");
    let mut term = Terminal::new(TestBackend::new(140, 40)).unwrap();
    term.draw(|f| {
        draw::frame(f, &view);
    })
    .unwrap();
    let buf = term.backend().buffer();
    let traces = Modifier::ITALIC | Modifier::UNDERLINED;
    for x in bar.left()..bar.right() {
        let cell = &buf[(x, bar.y)];
        assert!(
            !cell.modifier.intersects(traces),
            "({x}, {}) {:?} keeps {:?}",
            bar.y,
            cell.symbol(),
            cell.modifier
        );
    }
}

/// Regression: a `[theme.custom]` colour the window could not read was
/// left out of the palette with no word.
#[test]
fn an_unreadable_theme_colour_is_named() {
    let file = std::path::Path::new("config.toml");
    let mut view = view_at(140);
    let notices = view.set_config(
        termada_config::parse("[theme.custom]\naccent = \"#12345\"\n", file),
        &termada_config::Source::Termada(file.into()),
    );
    assert!(
        notices.iter().any(|n| n.contains("theme.custom.accent")),
        "{notices:?}"
    );
}

/// Regression: the chat of a pane that closed stayed in the view for good.
#[test]
fn a_closed_panes_chat_is_dropped() {
    let mut view = view_at(140);
    let pane = view.focused().unwrap();
    view.chats.insert(pane, six_messages());
    let mut model = view.model.clone();
    model.apply(&termada_proto::Event::PaneClosed { pane });
    view.set_model(model, None);
    assert!(!view.chats.contains_key(&pane));
}

/// Regression: lists and menus longer than the window cut off their
/// last rows, so moving down highlighted rows that were never drawn.
#[test]
fn a_long_list_keeps_the_highlighted_row_in_view() {
    let mut view = view_at(100);
    let last = view.model.workspace_order.len() - 1;
    let id = view.model.workspace_order[last];
    view.model.workspaces.get_mut(&id).unwrap().label = "the-last-workspace".into();
    view.overlay = Some(Overlay::Picker(last));
    let screen = render(&view, 100, 10);
    assert!(screen.contains("the-last-workspace"), "{screen}");

    let mut view = view_at(140);
    let target = MenuTarget::Pane(view.focused().unwrap());
    let items = menu::items(&view, target);
    let last = items.len() - 1;
    view.overlay = Some(Overlay::Menu {
        target,
        at: Position::new(60, 0),
        cursor: vec![last],
    });
    let screen = render(&view, 140, 8);
    assert!(screen.contains(&items[last].label), "{screen}");
}

/// Regression: a long question on a short window drew its buttons below
/// the box, over the panes, where a click still pressed them.
#[test]
fn a_long_question_keeps_its_buttons_in_the_box() {
    let mut view = view_at(100);
    view.prompt = Some(Prompt::Confirm {
        question: "A line that goes on.\n".repeat(20),
        on_yes: Confirmed::ClosePane(view.focused().unwrap()),
    });
    let screen = ratatui::layout::Rect::new(0, 0, 100, 12);
    let b = draw::prompt::layout(&view, screen).unwrap();
    assert!(b.yes.bottom() < b.outer.bottom(), "{b:?}");
    render(&view, 100, 12);
}

/// Regression: the phone switcher fills the screen, so nothing was left to
/// tap away from a search box opened and left empty, and while it stayed
/// open no heading folded.
#[test]
fn a_heading_folds_after_the_search_box_on_a_phone() {
    let mut view = view_at(46);
    view.nav.sort = Sort::Attention;
    let area = ratatui::layout::Rect::new(0, 0, 46, 30);
    control::dispatch(&mut view, area, Action::OpenNavigator);
    let tap = |view: &mut ClientView, word: &str| {
        let screen = render(view, 46, 30);
        let (row, line) = screen
            .lines()
            .enumerate()
            .find(|(_, l)| l.contains(word))
            .unwrap_or_else(|| panic!("no {word} in\n{screen}"));
        let col = line[..line.find(word).unwrap()].chars().count() + 1;
        control::mouse(
            view,
            area,
            termada_proto::MouseInput {
                kind: termada_proto::MouseKind::Down(termada_proto::MouseButton::Left),
                col: u16::try_from(col).unwrap(),
                row: u16::try_from(row).unwrap(),
                mods: termada_proto::Mods::NONE,
            },
        );
        row
    };
    tap(&mut view, "Search agents");
    let row = tap(&mut view, " Working ");
    let screen = render(&view, 46, 30);
    let heading = screen.lines().nth(row).unwrap();
    assert!(
        heading.contains('\u{eab6}'),
        "Working did not fold:\n{screen}"
    );
}

#[test]
fn narrow_viewport_reflows_wider_desktop_screen_without_clipping() {
    let mut view = view_at(46);
    view.overlay = None;
    view.zoomed = true;
    let pane = view.focused().unwrap();
    let mut lines = vec![
        "This long desktop response explains every detail cleanly across the full width".to_owned(),
        "─".repeat(120),
        "> testing".to_owned(),
        "─".repeat(120),
        format!("{:>120}", "auto · default · ready"),
    ];
    let mut screen = text_screen(
        &lines.iter().map(String::as_str).collect::<Vec<_>>(),
        Size {
            cols: 120,
            rows: 40,
        },
    );
    screen.cursor = Some(termada_proto::CursorState {
        x: 9,
        y: 2,
        visible: true,
        ..termada_proto::CursorState::default()
    });
    lines.clear();
    view.screens.insert(pane, screen);

    let shown = render(&view, 46, 24);
    assert!(
        shown.contains("across the full width"),
        "long desktop line should wrap instead of clipping:\n{shown}"
    );
    assert!(
        shown.contains("> testing") && shown.contains("auto · default · ready"),
        "prompt and footer should remain visible:\n{shown}"
    );
    assert!(
        !shown.contains("click to fit") && !shown.contains("sized for smaller"),
        "unexpected smaller-window bar:\n{shown}"
    );
}

#[test]
fn script_prompt_draws_choices_at_desktop_and_phone_without_reverse_video() {
    use ratatui::style::Modifier;
    use termada_proto::{Steer, UiPrompt, UiPromptKind};

    for (cols, rows) in [(140u16, 40u16), (46u16, 24u16)] {
        let mut view = view_at(cols);
        let area = ratatui::layout::Rect::new(0, 0, cols, rows);
        control::steer(
            &mut view,
            area,
            Steer::Prompt {
                id: 7,
                prompt: UiPrompt {
                    title: "Deploy target".into(),
                    message: Some("Pick an environment".into()),
                    kind: UiPromptKind::Choice {
                        options: vec!["staging".into(), "production".into()],
                    },
                },
            },
        );
        let mut buf = ratatui::buffer::Buffer::empty(area);
        draw::prompt::draw(&mut buf, area, &view);
        let box_rect = draw::prompt::layout(&view, area).unwrap().outer;
        assert!(box_rect.right() <= cols && box_rect.bottom() <= rows);
        for y in box_rect.top()..box_rect.bottom() {
            for x in box_rect.left()..box_rect.right() {
                assert!(
                    !buf[(x, y)].modifier.contains(Modifier::REVERSED),
                    "script prompt used reverse video at ({x},{y}) for {cols}x{rows}"
                );
            }
        }
        let shown = render(&view, cols, rows);
        assert!(shown.contains("Deploy target"), "{shown}");
        assert!(shown.contains("1. staging"), "{shown}");
        assert!(shown.contains("2. production"), "{shown}");
    }
}

#[test]
fn phone_switcher_opens_settings_and_keys_on_tap() {
    use ratatui::style::Modifier;

    let area = ratatui::layout::Rect::new(0, 0, 46, 30);
    let click = |view: &mut ClientView, col: u16, row: u16| {
        control::mouse(
            view,
            area,
            termada_proto::MouseInput {
                kind: termada_proto::MouseKind::Down(termada_proto::MouseButton::Left),
                col,
                row,
                mods: termada_proto::Mods::NONE,
            },
        );
    };
    let find_word = |view: &ClientView, word: &str| -> (u16, u16) {
        let screen = render(view, 46, 30);
        let (row, line) = screen
            .lines()
            .enumerate()
            .find(|(_, l)| l.contains(word))
            .unwrap_or_else(|| panic!("no {word} in\n{screen}"));
        let col = line[..line.find(word).unwrap()].chars().count();
        (u16::try_from(col).unwrap(), u16::try_from(row).unwrap())
    };
    let assert_no_reverse = |view: &ClientView| {
        let backend = TestBackend::new(46, 30);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| {
            draw::frame(f, view);
        })
        .unwrap();
        let buf = term.backend().buffer();
        for y in 0..30 {
            for x in 0..46 {
                assert!(
                    !buf[(x, y)].modifier.contains(Modifier::REVERSED),
                    "reverse video at ({x},{y})"
                );
            }
        }
    };

    // Tap `switch`, then tap `settings` (including its leading padding cell).
    let mut view = view_at(46);
    let (sc, sr) = find_word(&view, "switch");
    click(&mut view, sc, sr);
    assert_eq!(view.overlay, Some(Overlay::Navigator));
    let (col, row) = find_word(&view, "settings");
    click(&mut view, col.saturating_sub(1), row);
    assert!(
        matches!(view.overlay, Some(Overlay::Settings(_))),
        "expected Settings overlay, got {:?}",
        view.overlay
    );
    assert!(render(&view, 46, 30).contains("Settings"));
    assert_no_reverse(&view);

    // Tap `switch`, then tap `keys` (including its trailing padding cell).
    let mut view = view_at(46);
    let (sc, sr) = find_word(&view, "switch");
    click(&mut view, sc, sr);
    let (col, row) = find_word(&view, "keys");
    click(&mut view, col + 4, row);
    assert!(
        matches!(view.overlay, Some(Overlay::Settings(_))),
        "expected Keys overlay, got {:?}",
        view.overlay
    );
    assert!(render(&view, 46, 30).contains("Keys"));
    assert_no_reverse(&view);

    // Out-of-bounds tap while the switcher is open is ignored without panicking.
    let mut view = view_at(46);
    click(&mut view, sc, sr);
    click(&mut view, 50, 0);
    assert_eq!(view.overlay, Some(Overlay::Navigator));
}

#[test]
fn phone_layout_hides_hover_message_strip_at_sixty_four_cols() {
    let mut view = view_at(64);
    view.zoomed = true;
    let pane = view.focused().unwrap();
    view.chats.insert(pane, six_messages());
    view.screens.insert(
        pane,
        text_screen(&["hello from phone"], Size { cols: 64, rows: 28 }),
    );
    let screen = render(&view, 64, 30);
    assert!(screen.contains("hello from phone"), "{screen}");
    assert!(
        !screen.contains('━') && !screen.contains('╍'),
        "phone layout should not draw the desktop hover message strip:\n{screen}"
    );
}
