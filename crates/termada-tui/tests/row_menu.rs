//! The row menu's session actions: fork and start fresh, offered on agent
//! rows and sent to the daemon, which opens the new tab; and Add project,
//! which opens New chat with a folder half typed.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::view_at;
use ratatui::layout::Rect;
use termada_proto::{Command, KeyCode, KeyInput, Mods, MouseButton, MouseInput, MouseKind, PaneId};
use termada_tui::action::{Action, AgentKind};
use termada_tui::control::{self, After, Effect, NewChatJob};
use termada_tui::menu::{self, MenuTarget};
use termada_tui::view::{ClientView, FolderList, KnownMachine, MachineState, Overlay};

const AREA: Rect = Rect {
    x: 0,
    y: 0,
    width: 160,
    height: 40,
};

/// Every label of the pane's menu, its submenus' included.
fn labels(view: &ClientView, pane: PaneId) -> Vec<String> {
    fn all(items: Vec<menu::MenuItem>) -> Vec<String> {
        items
            .into_iter()
            .flat_map(|i| std::iter::once(i.label).chain(all(i.submenu)))
            .collect()
    }
    all(menu::items(view, MenuTarget::Pane(pane)))
}

/// The focused pane, running `agent` with conversation `id` when given.
fn focused_agent(view: &mut ClientView, agent: Option<&str>, id: Option<&str>) -> PaneId {
    let pane = view.focused().unwrap();
    let session = view.model.panes[&pane].session;
    let s = view.model.sessions.get_mut(&session).unwrap();
    s.agent = agent.map(str::to_owned);
    s.agent_session_id = id.map(str::to_owned);
    pane
}

#[test]
fn fork_and_start_fresh_are_offered_on_agent_rows() {
    let mut view = view_at(160);
    let pane = focused_agent(&mut view, Some("claude"), Some("abc"));
    let shown = labels(&view, pane);
    assert!(shown.contains(&"Fork".to_owned()), "{shown:?}");
    assert!(shown.contains(&"Start fresh".to_owned()), "{shown:?}");

    // No conversation reported yet: no fork, but a fresh start.
    focused_agent(&mut view, Some("claude"), None);
    let shown = labels(&view, pane);
    assert!(!shown.contains(&"Fork".to_owned()), "{shown:?}");
    assert!(shown.contains(&"Start fresh".to_owned()), "{shown:?}");

    // A shell: neither.
    focused_agent(&mut view, None, None);
    let shown = labels(&view, pane);
    assert!(!shown.iter().any(|l| l == "Fork" || l == "Start fresh"));
}

#[test]
fn fork_and_start_fresh_send_their_commands() {
    let mut view = view_at(160);
    let pane = focused_agent(&mut view, Some("codex"), Some("c1"));
    let session = view.model.panes[&pane].session;
    assert_eq!(
        control::dispatch(&mut view, AREA, Action::ForkSession),
        vec![Effect::Command(
            Command::SessionFork { session },
            After::Reveal
        )]
    );
    assert_eq!(
        control::dispatch(&mut view, AREA, Action::StartFresh),
        vec![Effect::Command(
            Command::SessionStartFresh { session },
            After::Reveal
        )]
    );
    let palette = Action::palette_actions();
    assert!(palette.contains(&Action::ForkSession) && palette.contains(&Action::StartFresh));
    assert_eq!(Action::ForkSession.title(), "Fork session");
    assert_eq!(Action::StartFresh.title(), "Start fresh like this");
}

/// Opens Add project on a window showing one machine, `here`, and types
/// `text` in place of the `~/` it starts with; returns what typing asked.
fn type_project(view: &mut ClientView, text: &str) -> Vec<Effect> {
    view.machines = vec![KnownMachine {
        name: "here".into(),
        state: MachineState::Online,
        home: Some("/home/me".into()),
        projects: None,
        folders: true,
        addresses: Vec::new(),
    }];
    control::dispatch(view, AREA, Action::AddProject);
    for _ in 0..2 {
        control::key(view, AREA, KeyInput::press(KeyCode::Backspace));
    }
    control::paste(view, text.to_owned())
}

/// Types `text` at Add project and presses Enter.
fn add_project(view: &mut ClientView, text: &str) -> Vec<Effect> {
    type_project(view, text);
    control::key(view, AREA, KeyInput::press(KeyCode::Enter))
}

#[test]
fn add_project_starts_a_chat_in_a_folder() {
    let start = |label: Option<&str>| {
        vec![Effect::NewChat(NewChatJob::Start {
            machine: "here".into(),
            path: "/srv/app".into(),
            argv: AgentKind::named("claude").unwrap().argv(),
            label: label.map(str::to_owned),
        })]
    };
    // The new project is named first, as New project asks.
    let mut view = view_at(160);
    assert_eq!(add_project(&mut view, "/srv/app"), Vec::new());
    assert!(view.prompt.is_some(), "a new folder asks for its name");
    control::paste(&mut view, "Bankers Growth".into());
    assert_eq!(
        control::key(&mut view, AREA, KeyInput::press(KeyCode::Enter)),
        start(Some("Bankers Growth"))
    );
    // Without the question, it starts at once.
    let mut view = view_at(160);
    view.config.config.ui.prompt_new_workspace_name = false;
    assert_eq!(add_project(&mut view, "/srv/app"), start(None));
    assert!(Action::palette_actions().contains(&Action::AddProject));
    assert_eq!(Action::AddProject.title(), "Add project…");
}

#[test]
fn add_project_with_a_url_clones_beside_the_newest_project() {
    let mut view = view_at(160);
    let ws = view.workspace.unwrap();
    view.model.workspaces.get_mut(&ws).unwrap().cwd = "/home/me/code/api".into();
    for (url, repo) in [
        ("https://example.com/team/web.git", "web"),
        ("git@example.com:team/tools", "tools"),
    ] {
        assert_eq!(
            add_project(&mut view, url),
            vec![Effect::NewChat(NewChatJob::Clone {
                machine: "here".into(),
                url: url.to_owned(),
                dest: format!("/home/me/code/{repo}").into(),
                argv: AgentKind::named("claude").unwrap().argv(),
            })]
        );
        assert_eq!(view.note, Some(format!("cloning {url}…")));
    }
}

/// Regression: Add project looked for the folder on the computer the
/// window runs on, so a folder on another machine was "no such folder".
#[test]
fn a_typed_folder_is_looked_up_on_its_machine() {
    let mut view = view_at(160);
    assert_eq!(
        type_project(&mut view, "~/code/ap"),
        vec![Effect::NewChat(NewChatJob::Folders {
            machine: "here".into(),
            dir: "~/code/".into(),
        })]
    );
}

#[test]
fn part_of_a_folders_name_picks_that_folder() {
    let mut view = view_at(160);
    view.config.config.ui.prompt_new_workspace_name = false;
    type_project(&mut view, "~/code/pr");
    control::folders_listed(
        &mut view,
        FolderList {
            machine: "here".into(),
            dir: "~/code/".into(),
            names: vec!["notes".into(), "products".into(), "prototypes".into()],
            missing: false,
            repos: Vec::new(),
            unreadable: None,
        },
    );
    control::key(&mut view, AREA, KeyInput::press(KeyCode::Char('o')));
    let effects = control::key(&mut view, AREA, KeyInput::press(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::NewChat(NewChatJob::Start { path, .. })] if path.ends_with("code/products")
        ),
        "{effects:?}"
    );
}

/// Regression: a machine paired under the name it gives itself was offered
/// again under its tailnet name, and adding it failed.
#[test]
fn a_paired_machine_is_not_offered_again_under_its_tailnet_name() {
    let mut view = view_at(160);
    let address: std::net::IpAddr = "100.64.0.7".parse().unwrap();
    view.machines = vec![KnownMachine {
        name: "office".into(),
        state: MachineState::Online,
        home: Some("/home/me".into()),
        projects: None,
        folders: true,
        addresses: vec![address],
    }];
    let peer = |name: &str, ip: &str| termada_link::tailnet::Peer {
        host_name: name.into(),
        dns_name: Some(format!("{name}.example.ts.net")),
        ips: vec![ip.parse().unwrap()],
        online: true,
        os: "linux".into(),
    };
    let offered: Vec<String> = termada_tui::new_chat::addable(
        &view,
        &[],
        &[
            peer("office-linux", "100.64.0.7"),
            peer("lab", "100.64.0.9"),
        ],
    )
    .into_iter()
    .map(|m| m.name)
    .collect();
    assert_eq!(offered, vec!["lab".to_owned()]);
}

/// Regression: the heading of a machine the window had not reached yet
/// opened no menu, so nothing on screen offered to try it again.
#[test]
fn an_unreached_machine_offers_to_try_it_now() {
    let mut view = view_at(160);
    // Tall enough for every project and the machine after them.
    let area = Rect::new(0, 0, 160, 60);
    for ws in view.model.workspace_order.clone() {
        view.machine_of.insert(ws, "devbox".into());
    }
    let known = |name: &str, state| KnownMachine {
        name: name.into(),
        state,
        home: None,
        projects: None,
        folders: true,
        addresses: Vec::new(),
    };
    view.machines = vec![
        known("devbox", MachineState::Online),
        known("farbox", MachineState::Offline),
    ];
    view.machine_state
        .insert("farbox".into(), MachineState::Offline);
    let screen = common::render(&view, area.width, area.height);
    let (row, line) = screen
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains("farbox"))
        .unwrap_or_else(|| panic!("no farbox heading:\n{screen}"));
    let at = |word: &str| {
        let col = line[..line.find(word).unwrap()].chars().count();
        (u16::try_from(col).unwrap(), u16::try_from(row).unwrap())
    };
    let click = |button, (col, row)| MouseInput {
        kind: MouseKind::Down(button),
        col,
        row,
        mods: Mods::NONE,
    };

    control::mouse(&mut view, area, click(MouseButton::Right, at("farbox")));
    let Some(Overlay::Menu { target, .. }) = view.overlay.clone() else {
        panic!("no menu: {:?}", view.overlay);
    };
    assert_eq!(target, MenuTarget::Machine(1));
    let first = &menu::items(&view, target)[0];
    assert_eq!(
        (first.label.as_str(), first.action),
        ("Try now", Some(Action::TryMachine(1)))
    );

    // Its offline word tries it too, as on a phone with no right-click.
    view.overlay = None;
    let effects = control::mouse(&mut view, area, click(MouseButton::Left, at("○ offline")));
    assert_eq!(effects, vec![Effect::TryMachine(1)]);
}

#[test]
fn an_offline_machine_is_called_offline_not_out_of_date() {
    let mut view = view_at(160);
    type_project(&mut view, "~/code/");
    view.machines[0].state = MachineState::Offline;
    view.machines[0].folders = false;
    let screen = common::render(&view, AREA.width, AREA.height);
    assert!(screen.contains("here is offline"), "{screen}");
    assert!(!screen.contains("update Termada"), "{screen}");
}

#[test]
fn a_project_on_two_machines_is_one_row_naming_both() {
    let mut view = view_at(160);
    let order = view.model.workspace_order.clone();
    let (first, second) = (order[0], order[1]);
    let (label, cwd) = {
        let w = &view.model.workspaces[&first];
        (w.label.clone(), w.cwd.clone())
    };
    let twin = view.model.workspaces.get_mut(&second).unwrap();
    twin.label.clone_from(&label);
    twin.cwd = cwd;
    let machine = |name: &str| KnownMachine {
        name: name.into(),
        state: MachineState::Online,
        home: Some("/srv".into()),
        projects: None,
        folders: true,
        addresses: Vec::new(),
    };
    view.machines = vec![machine("devbox"), machine("laptop")];
    for ws in &order {
        view.machine_of.insert(*ws, "devbox".into());
    }
    view.machine_of.insert(second, "laptop".into());
    control::dispatch(&mut view, AREA, Action::NewChat);
    let screen = common::render(&view, AREA.width, AREA.height);
    let rows: Vec<&str> = screen
        .lines()
        .filter(|l| l.contains(&format!(" {label} ")))
        .collect();
    let listed: Vec<&&str> = rows
        .iter()
        .filter(|l| l.contains("devbox · laptop"))
        .collect();
    assert_eq!(listed.len(), 1, "{screen}");
    assert!(screen.contains("enter start on devbox"), "{screen}");
}

#[test]
fn recent_lists_every_machines_folders_newest_first_each_once() {
    let mut view = view_at(160);
    let machine = |name: &str| KnownMachine {
        name: name.into(),
        state: MachineState::Online,
        home: Some("/home/me".into()),
        projects: None,
        folders: true,
        addresses: Vec::new(),
    };
    view.machines = vec![machine("devbox"), machine("laptop")];
    let hit = |folder: &str, minutes: i64| termada_proto::SessionHit {
        id: format!("{folder}-{minutes}"),
        agent: "claude".into(),
        transcript: format!("/home/me/.claude/projects/{folder}.jsonl").into(),
        folder: Some(format!("/home/me/code/{folder}").into()),
        branch: None,
        title: None,
        first_prompt: None,
        first_ms: None,
        last_ms: Some(common::NOW_MS - minutes * 60_000),
        turns: 1,
        pane: None,
        archived: None,
        matches: Vec::new(),
        matched_turns: 0,
    };
    control::recent_found(
        &mut view,
        "devbox".into(),
        vec![hit("app", 60), hit("app", 120), hit("web", 3 * 1440)],
    );
    control::recent_found(&mut view, "laptop".into(), vec![hit("tools", 5)]);
    control::dispatch(&mut view, AREA, Action::NewChat);
    let screen = common::render(&view, AREA.width, AREA.height);
    let at = |text: &str| {
        screen
            .find(text)
            .unwrap_or_else(|| panic!("no {text}:\n{screen}"))
    };
    assert!(
        at("Recent") < at("tools") && at("tools") < at(" app ") && at(" app ") < at(" web "),
        "{screen}"
    );
    assert!(
        screen.contains("laptop · 5m") && screen.contains("devbox · 1h"),
        "{screen}"
    );
    assert_eq!(screen.matches("devbox · 2h").count(), 0, "{screen}");
}

#[test]
fn ctrl_o_lists_the_machines_holding_the_project_first_and_copies_it_to_another() {
    let mut view = view_at(160);
    let ws = view.workspace.unwrap();
    let label = view.model.workspaces[&ws].label.clone();
    view.model.apply(&termada_proto::Event::WorkspaceGit {
        id: ws,
        git: Some(termada_proto::WorkspaceGit {
            branch: "main".into(),
            behind: 0,
            ahead: 0,
            remote: Some("https://example.com/team/api.git".into()),
            main: None,
            linked: false,
        }),
    });
    let machine = |name: &str| KnownMachine {
        name: name.into(),
        state: MachineState::Online,
        home: Some("/srv".into()),
        projects: None,
        folders: true,
        addresses: Vec::new(),
    };
    view.machines = vec![machine("devbox"), machine("laptop")];
    for ws in view.model.workspace_order.clone() {
        view.machine_of.insert(ws, "devbox".into());
    }
    control::dispatch(&mut view, AREA, Action::NewChat);
    let ctrl_o = KeyInput {
        mods: Mods::CTRL,
        ..KeyInput::press(KeyCode::Char('o'))
    };
    control::key(&mut view, AREA, ctrl_o);
    // Beside the sidebar, whose rows name their machines too.
    let screen: String = common::render(&view, AREA.width, AREA.height)
        .lines()
        .map(|l| l.chars().skip(30).chain(['\n']).collect::<String>())
        .collect();
    let at = |text: &str| {
        screen
            .find(text)
            .unwrap_or_else(|| panic!("no {text}:\n{screen}"))
    };
    assert!(at(&format!("Has {label}")) < at("devbox"), "{screen}");
    assert!(
        at("devbox") < at("Other machines") && at("Other machines") < at("laptop"),
        "{screen}"
    );
    control::key(&mut view, AREA, KeyInput::press(KeyCode::Down));
    let effects = control::key(&mut view, AREA, KeyInput::press(KeyCode::Enter));
    assert!(
        effects.iter().any(|e| matches!(
            e,
            Effect::NewChat(NewChatJob::Clone { machine, url, .. })
                if machine == "laptop" && url == "https://example.com/team/api.git"
        )),
        "{effects:?}"
    );
}

#[test]
fn the_agent_picker_says_why_an_agent_cannot_install_and_installs_one_that_can() {
    let mut view = view_at(160);
    let tool = |agent: &str, name: &str, installed: bool| termada_proto::Tool {
        agent: agent.into(),
        name: name.into(),
        installed,
        version: installed.then(|| "1.0.0".into()),
        by: None,
        latest: None,
        can_install: agent == "amp",
        can_update: false,
        how: (agent == "amp").then(|| "npm".into()),
        why_not: (agent == "gemini")
            .then(|| "installing it needs npm (Node.js) on this machine".into()),
        installing: false,
    };
    view.machines = vec![KnownMachine {
        name: "here".into(),
        state: MachineState::Online,
        home: Some("/srv".into()),
        projects: None,
        folders: true,
        addresses: Vec::new(),
    }];
    view.tools.insert(
        "here".into(),
        vec![
            tool("claude", "Claude Code", true),
            tool("gemini", "Gemini CLI", false),
            tool("amp", "Amp", false),
        ],
    );
    control::dispatch(&mut view, AREA, Action::NewChat);
    let ctrl_a = KeyInput {
        mods: Mods::CTRL,
        ..KeyInput::press(KeyCode::Char('a'))
    };
    control::key(&mut view, AREA, ctrl_a);
    let screen = common::render(&view, AREA.width, AREA.height);
    let at = |text: &str| {
        screen
            .find(text)
            .unwrap_or_else(|| panic!("no {text}:\n{screen}"))
    };
    assert!(at("Recent") < at("Claude Code"), "{screen}");
    assert!(at("Termada installs these") < at("Gemini CLI"), "{screen}");
    at("Enter installs it with npm");
    let typed = |view: &mut ClientView, text: &str| {
        for c in text.chars() {
            control::key(view, AREA, KeyInput::press(KeyCode::Char(c)));
        }
    };
    typed(&mut view, "gem");
    assert_eq!(
        control::key(&mut view, AREA, KeyInput::press(KeyCode::Enter)),
        Vec::new()
    );
    let screen = common::render(&view, AREA.width, AREA.height);
    assert!(screen.contains("needs npm (Node.js)"), "{screen}");
    assert_ne!(view.agent, AgentKind::named("gemini"));
    for _ in 0..3 {
        control::key(&mut view, AREA, KeyInput::press(KeyCode::Backspace));
    }
    typed(&mut view, "amp");
    let effects = control::key(&mut view, AREA, KeyInput::press(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::NewChat(NewChatJob::Install { machine, agent, .. })]
                if machine == "here" && agent == "amp"
        ),
        "{effects:?}"
    );
    assert_eq!(view.agent, AgentKind::named("amp"));
}

#[test]
fn an_agents_machines_keep_a_failed_install_and_i_installs_it_without_starting_a_chat() {
    let mut view = view_at(160);
    let machine = |name: &str| KnownMachine {
        name: name.into(),
        state: MachineState::Online,
        home: Some("/srv".into()),
        projects: None,
        folders: true,
        addresses: Vec::new(),
    };
    view.machines = vec![machine("devbox"), machine("laptop")];
    for ws in view.model.workspace_order.clone() {
        view.machine_of.insert(ws, "devbox".into());
    }
    let claude = |installed: bool| termada_proto::Tool {
        agent: "claude".into(),
        name: "Claude Code".into(),
        installed,
        version: installed.then(|| "1.0.0".into()),
        by: None,
        latest: None,
        can_install: true,
        can_update: false,
        how: Some("npm".into()),
        why_not: None,
        installing: false,
    };
    view.tools.insert("devbox".into(), vec![claude(true)]);
    view.tools.insert("laptop".into(), vec![claude(false)]);
    view.install_failed.insert(
        ("laptop".into(), "claude".into()),
        "could not resolve host".into(),
    );
    control::dispatch(&mut view, AREA, Action::NewChat);
    let ctrl_a = KeyInput {
        mods: Mods::CTRL,
        ..KeyInput::press(KeyCode::Char('a'))
    };
    control::key(&mut view, AREA, ctrl_a);
    control::key(&mut view, AREA, KeyInput::press(KeyCode::Right));
    let screen = common::render(&view, AREA.width, AREA.height);
    for text in [
        "Claude Code on each machine",
        "ready",
        "install failed: could not resolve host",
        "i tries again",
    ] {
        assert!(screen.contains(text), "no {text}:\n{screen}");
    }
    control::key(&mut view, AREA, KeyInput::press(KeyCode::Down));
    assert_eq!(
        control::key(&mut view, AREA, KeyInput::press(KeyCode::Char('i'))),
        vec![Effect::NewChat(NewChatJob::Install {
            machine: "laptop".into(),
            agent: "claude".into(),
            then: Vec::new(),
        })]
    );
    let screen = common::render(&view, AREA.width, AREA.height);
    assert!(screen.contains("installing…"), "{screen}");
    assert!(!screen.contains("install failed"), "{screen}");
}

#[test]
fn folders_match_anywhere_best_first_and_tab_completes_them() {
    let mut view = view_at(160);
    let list = |view: &mut ClientView, names: &[&str]| {
        control::folders_listed(
            view,
            FolderList {
                machine: "here".into(),
                dir: "~/code/".into(),
                names: names.iter().map(|n| (*n).to_owned()).collect(),
                missing: false,
                repos: Vec::new(),
                unreadable: None,
            },
        );
    };
    let query = |view: &ClientView| match &view.overlay {
        Some(Overlay::NewChat(nc)) => nc.query.clone(),
        other => panic!("{other:?}"),
    };
    type_project(&mut view, "~/code/prod");
    list(
        &mut view,
        &[
            "proto-dev",
            "byproducts",
            "old-products",
            ".prod-cache",
            "products",
        ],
    );
    let screen = common::render(&view, AREA.width, AREA.height);
    let at = |text: &str| {
        screen
            .find(text)
            .unwrap_or_else(|| panic!("no {text}:\n{screen}"))
    };
    assert!(at(" products/") < at("old-products/"), "{screen}");
    assert!(at("old-products/") < at("byproducts/"), "{screen}");
    assert!(at("byproducts/") < at("proto-dev/"), "{screen}");
    assert!(at("proto-dev/") < at("+ Make"), "{screen}");
    assert!(!screen.contains(".prod-cache"), "{screen}");
    assert_eq!(
        control::key(&mut view, AREA, KeyInput::press(KeyCode::Tab)),
        vec![Effect::NewChat(NewChatJob::Folders {
            machine: "here".into(),
            dir: "~/code/products/".into(),
        })]
    );
    type_project(&mut view, "~/code/no");
    list(&mut view, &["notes-a", "notes-b"]);
    control::key(&mut view, AREA, KeyInput::press(KeyCode::Tab));
    assert_eq!(query(&view), "~/code/notes-");
}

#[test]
fn new_project_asks_its_name_and_makes_it_in_the_projects_folder() {
    let mut view = view_at(160);
    view.machines = vec![KnownMachine {
        name: "devbox".into(),
        state: MachineState::Online,
        home: Some("/srv".into()),
        projects: Some("/srv/code".into()),
        folders: true,
        addresses: Vec::new(),
    }];
    control::dispatch(&mut view, AREA, Action::NewChat);
    let screen = common::render(&view, AREA.width, AREA.height);
    assert!(screen.contains("+ New project"), "{screen}");
    for _ in 0..20 {
        let on_new = matches!(&view.overlay, Some(Overlay::NewChat(nc))
            if termada_tui::new_chat::rows(&view, nc).get(nc.cursor)
                == Some(&termada_tui::new_chat::Row::NewProject(0)));
        if on_new {
            break;
        }
        control::key(&mut view, AREA, KeyInput::press(KeyCode::Down));
    }
    assert_eq!(
        control::key(&mut view, AREA, KeyInput::press(KeyCode::Enter)),
        Vec::new()
    );
    assert!(view.prompt.is_some(), "Enter asks the name first");
    control::paste(&mut view, "billing".into());
    assert_eq!(
        control::key(&mut view, AREA, KeyInput::press(KeyCode::Enter)),
        vec![Effect::NewChat(NewChatJob::NewProject {
            machine: "devbox".into(),
            path: "~/code/billing".into(),
            argv: AgentKind::named("claude").unwrap().argv(),
            label: Some("billing".into()),
        })]
    );
}

#[test]
fn a_clone_goes_into_the_folder_typed_and_a_failed_one_keeps_its_url() {
    let mut view = view_at(160);
    let url = "https://example.com/team/billing.git";
    type_project(&mut view, url);
    view.machines = vec![KnownMachine {
        name: "devbox".into(),
        state: MachineState::Online,
        home: Some("/srv".into()),
        projects: Some("/srv/code".into()),
        folders: true,
        addresses: Vec::new(),
    }];
    assert_eq!(
        control::key(&mut view, AREA, KeyInput::press(KeyCode::Right)),
        Vec::new()
    );
    match &view.prompt {
        Some(termada_tui::view::Prompt::Text { text, .. }) => assert_eq!(text, "~/code/billing"),
        other => panic!("{other:?}"),
    }
    for _ in 0.."~/code/billing".len() {
        control::key(&mut view, AREA, KeyInput::press(KeyCode::Backspace));
    }
    control::paste(&mut view, "~/work/billing-api".into());
    let argv = AgentKind::named("claude").unwrap().argv();
    assert_eq!(
        control::key(&mut view, AREA, KeyInput::press(KeyCode::Enter)),
        vec![Effect::NewChat(NewChatJob::Clone {
            machine: "devbox".into(),
            url: url.into(),
            dest: "/srv/work/billing-api".into(),
            argv,
        })]
    );
    control::clone_failed(&mut view, "devbox", url, "could not resolve host".into());
    match &view.overlay {
        Some(Overlay::NewChat(nc)) => {
            assert_eq!(nc.query, url);
            assert_eq!(nc.machine.as_deref(), Some("devbox"));
        }
        other => panic!("{other:?}"),
    }
    let screen = common::render(&view, AREA.width, AREA.height);
    assert!(screen.contains("could not resolve host"), "{screen}");
}
