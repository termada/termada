//! Actions on the window itself: its views, menus and settings.

use crate::control::*;

/// Runs an action `dispatch` routes here.
pub(in crate::control) fn run(view: &mut ClientView, area: Rect, action: Action) -> Vec<Effect> {
    let focused = view.focused();
    let ws = view.workspace;
    let pane_rects = |view: &ClientView| {
        let r = draw::regions(view, area);
        draw::pane_rects(view, r.panes)
    };
    match action {
        Action::SaveNotSaving => return saving::ask(view),
        Action::Detach => {
            let mut effects = undo::flush(view);
            effects.push(Effect::Quit);
            return effects;
        }
        Action::ToggleSidebar => {
            if !view.docks {
                return dispatch(view, area, Action::OpenNavigator);
            }
            view.show_sidebar(!view.sidebar);
        }
        Action::ToggleTabBar => view.tab_bar = !view.tab_bar,
        Action::ToggleHideWorking => {
            let working = crate::navigator::Section::Working;
            if !view.nav.toggled.remove(&working) {
                view.nav.toggled.insert(working);
            }
            // Said, since nothing moves while no agent is working.
            view.tell(if view.nav.toggled.contains(&working) {
                "Working agents hidden"
            } else {
                "Working agents shown"
            });
        }
        Action::Help => settings::open_keys(view),
        Action::ReloadConfig => return vec![Effect::ReloadConfig],
        Action::Update => return vec![Effect::Update],
        Action::NextLayout => return vec![Effect::NextLayout],
        Action::ResetLayout => return vec![Effect::ResetLayout],
        Action::NextStackView => return vec![Effect::NextStackView],
        Action::ToggleMouseCapture => {
            view.mouse_capture = !view.mouse_capture;
            return vec![Effect::MouseCapture];
        }
        Action::CopyMode => {
            let rects = pane_rects(view);
            if let Some((pane, rect)) =
                focused.and_then(|f| rects.into_iter().find(|(p, _)| *p == f))
            {
                return vec![Effect::Query(
                    Query::PaneText {
                        pane,
                        scrollback: u32::MAX,
                    },
                    QueryFor::CopyMode {
                        pane,
                        height: rect.height,
                        at: None,
                    },
                )];
            }
        }
        Action::GlobalMenu => {
            view.overlay = Some(Overlay::Menu {
                target: MenuTarget::Global,
                at: Position::new(area.x + 1, area.y + 1),
                cursor: vec![0],
            });
        }
        Action::SwitchMode => {
            if let Some(pane) = focused
                && let Some(key) = view
                    .model
                    .session_in(pane)
                    .and_then(|s| s.agent.as_deref())
                    .and_then(termada_agents::mode_key)
            {
                return vec![Effect::Input(pane, InputEvent::Key(key))];
            }
        }
        Action::EditScrollback => {
            if let Some(pane) = focused {
                return vec![Effect::Query(
                    Query::PaneText {
                        pane,
                        scrollback: u32::MAX,
                    },
                    QueryFor::EditScrollback { pane },
                )];
            }
        }
        Action::RunCommand(index) => return custom::run_command(view, index),
        Action::RunProjectAction(index) => return custom::run_project_action(view, index),
        Action::PluginAction(index, source) => return plugin_action(view, index, source),
        Action::CommandPalette => {
            view.overlay = Some(Overlay::Palette {
                query: String::new(),
                cursor: 0,
            });
        }
        Action::Settings => settings::open(view),
        Action::Plugins => plugins::open(view),
        Action::SearchWorkspace if ws.is_none() => {}
        Action::SearchWorkspace | Action::SearchAll => {
            let workspace = ws.filter(|_| action == Action::SearchWorkspace);
            view.prompt = Some(Prompt::Text {
                target: TextTarget::Search(workspace),
                text: String::new(),
                at: None,
            });
        }
        // `dispatch` names every action, so none is lost here.
        _ => {}
    }
    Vec::new()
}
