//! Actions on tabs and panes.

use crate::control::*;

/// Runs an action `dispatch` routes here.
pub(in crate::control) fn run(view: &mut ClientView, area: Rect, action: Action) -> Vec<Effect> {
    let focused = view.focused();
    let ws = view.workspace;
    let tab = view.tab().map(|t| t.id);
    let pane_rects = |view: &ClientView| {
        let r = draw::regions(view, area);
        draw::pane_rects(view, r.panes)
    };
    match action {
        Action::NewTab => match ws {
            Some(workspace) if view.config.config.ui.prompt_new_tab_name => {
                view.prompt = Some(Prompt::Text {
                    target: TextTarget::NewTab(workspace),
                    text: String::new(),
                    at: None,
                });
            }
            Some(workspace) => return vec![new_tab(view, workspace, None)],
            None => {}
        },
        Action::RenameTab => {
            if let Some(t) = view.tab() {
                view.prompt = Some(Prompt::Text {
                    target: TextTarget::Tab(t.id),
                    text: t.label.clone().unwrap_or_default(),
                    at: None,
                });
            }
        }
        Action::PreviousTab | Action::NextTab | Action::SwitchTab(_) => {
            let tabs: Vec<_> = view.tabs().iter().map(|t| t.id).collect();
            let at = tab.and_then(|t| tabs.iter().position(|x| *x == t));
            let target = match action {
                Action::SwitchTab(n) => usize::from(n).checked_sub(1),
                Action::NextTab => at.and_then(|i| step_index(i, tabs.len(), Step::Next)),
                _ => at.and_then(|i| step_index(i, tabs.len(), Step::Previous)),
            };
            if let Some(t) = target.and_then(|i| tabs.get(i)) {
                view.show_tab(*t);
            }
        }
        Action::CloseTab => {
            if let Some(t) = view.tab() {
                let n = t.layout.panes().len();
                view.prompt = Some(Prompt::Confirm {
                    question: format!("close this tab and its {n} pane(s)?"),
                    on_yes: Confirmed::CloseTab(t.id),
                });
            }
        }
        Action::RenamePane => {
            if let Some(p) = focused.and_then(|p| view.model.panes.get(&p)) {
                view.prompt = Some(Prompt::Text {
                    target: TextTarget::Pane(p.id),
                    text: p.label.clone().unwrap_or_default(),
                    at: None,
                });
            }
        }
        Action::FocusPane(dir) => {
            let rects = pane_rects(view);
            if let (Some(from), Some(t)) = (focused, tab)
                && let Some(to) = layout::neighbour(&rects, from, dir)
            {
                view.set_focus(t, to);
            }
        }
        Action::SwapPane(dir) => {
            let rects = pane_rects(view);
            if let Some(from) = focused
                && let Some(to) = layout::neighbour(&rects, from, dir)
            {
                return command(Command::PaneSwap { a: from, b: to }, After::Nothing);
            }
        }
        Action::CyclePane(step) => {
            if let (Some(t), Some(from)) = (view.tab(), focused) {
                let panes = t.layout.panes();
                let id = t.id;
                if let Some(to) = panes
                    .iter()
                    .position(|p| *p == from)
                    .and_then(|i| step_index(i, panes.len(), step))
                    .and_then(|i| panes.get(i).copied())
                {
                    view.set_focus(id, to);
                }
            }
        }
        Action::SplitVertical | Action::SplitHorizontal => {
            let direction = if action == Action::SplitVertical {
                SplitDirection::SideBySide
            } else {
                SplitDirection::Stacked
            };
            return chooser::split(view, direction, Vec::new());
        }
        Action::NewPane => {
            if let Some(direction) = longer_side(&pane_rects(view), focused) {
                return chooser::split(view, direction, Vec::new());
            }
        }
        Action::NewPaneWith => {
            if let Some(direction) = longer_side(&pane_rects(view), focused) {
                chooser::open(view, direction);
            }
        }
        Action::FlipSplit => {
            if let Some(pane) = focused {
                return command(Command::PaneFlip { pane }, After::Nothing);
            }
        }
        Action::SizePane(sizing) => {
            if let (Some(pane), Some(t)) = (focused, view.tab()) {
                let (axis, grow) = match sizing {
                    Sizing::Wider => (SplitDirection::SideBySide, true),
                    Sizing::Narrower => (SplitDirection::SideBySide, false),
                    Sizing::Taller => (SplitDirection::Stacked, true),
                    Sizing::Shorter => (SplitDirection::Stacked, false),
                };
                if let Some(first) = layout::first_side(&t.layout, pane, axis) {
                    // The divider is after a pane on the first side, so
                    // moving it on grows that pane.
                    let toward = match (axis, first == grow) {
                        (SplitDirection::SideBySide, true) => Direction::Right,
                        (SplitDirection::SideBySide, false) => Direction::Left,
                        (SplitDirection::Stacked, true) => Direction::Down,
                        (SplitDirection::Stacked, false) => Direction::Up,
                    };
                    return command(
                        Command::PaneResize {
                            pane,
                            toward,
                            step_permille: RESIZE_STEP,
                        },
                        After::Nothing,
                    );
                }
            }
        }
        Action::ClosePane | Action::EndChat => {
            if let Some(p) = focused.and_then(|p| view.model.panes.get(&p)) {
                if matches!(p.status, PaneStatus::Exited { .. }) {
                    return command(Command::PaneClose { pane: p.id }, After::Nothing);
                }
                let pane = p.id;
                let label = view.pane_label(pane);
                // A chat beside others only leaves this screen: it keeps
                // running in a tab of its own and stays in the sidebar.
                if action == Action::ClosePane && chat_beside_others(view, pane) {
                    view.zoomed = false;
                    view.tell(format!("{label} moved to its own tab, still running"));
                    return command(
                        Command::PaneMove {
                            pane,
                            to: MoveTarget::NewTab,
                        },
                        After::Nothing,
                    );
                }
                // A chat alone on its screen gives way to another one.
                if action == Action::ClosePane
                    && let Some(to) = screen_after_close(view, pane)
                {
                    view.zoomed = false;
                    view.reveal(to);
                    view.tell(format!("{label} keeps running, in the sidebar"));
                    return Vec::new();
                }
                let question = if view
                    .model
                    .session_in(pane)
                    .is_some_and(|s| s.agent.is_some())
                {
                    format!("end chat {label}? its agent stops")
                } else {
                    format!("close pane {label}?")
                };
                view.prompt = Some(Prompt::Confirm {
                    question,
                    on_yes: Confirmed::ClosePane(pane),
                });
            }
        }
        Action::Zoom => view.zoomed = !view.zoomed && focused.is_some(),
        Action::ResizeMode => view.keys = PrefixState::Resize,
        Action::Arrange => view.keys = PrefixState::Arrange,
        Action::EvenOut => {
            if let Some(tab) = tab {
                return command(Command::TabEven { tab }, After::Nothing);
            }
        }
        Action::ResizePane(toward) => {
            if let Some(pane) = focused {
                return command(
                    Command::PaneResize {
                        pane,
                        toward,
                        step_permille: RESIZE_STEP,
                    },
                    After::Nothing,
                );
            }
        }
        Action::TabPicker => {
            let at = tab
                .and_then(|t| view.tabs().iter().position(|x| x.id == t))
                .unwrap_or(0);
            view.overlay = Some(Overlay::TabPicker(at));
        }
        Action::MovePanePicker => {
            view.overlay = Some(Overlay::Palette {
                query: MOVE_PICKER_QUERY.into(),
                cursor: 0,
            });
        }
        Action::LastPane => {
            if let Some(t) = tab
                && let Some(to) = view.last_focus.get(&t).copied()
            {
                view.set_focus(t, to);
            }
        }
        Action::MoveTab(step) => {
            let tabs: Vec<_> = view.tabs().iter().map(|t| t.id).collect();
            if let (Some(workspace), Some(t)) = (ws, tab)
                && let Some(i) = tabs.iter().position(|x| *x == t)
            {
                let to = match step {
                    Step::Next => Some(i + 1).filter(|to| *to < tabs.len()),
                    Step::Previous => i.checked_sub(1),
                };
                if let Some(index) = to.and_then(|to| u32::try_from(to).ok()) {
                    return command(
                        Command::TabMove {
                            tab: t,
                            workspace,
                            index,
                        },
                        After::Nothing,
                    );
                }
            }
        }
        Action::MoveTabTo(workspace) => {
            if let Some(t) = tab {
                return command(
                    Command::TabMove {
                        tab: t,
                        workspace,
                        index: u32::MAX,
                    },
                    After::Nothing,
                );
            }
        }
        Action::JoinTab(into) => {
            if let Some(t) = tab {
                return command(Command::TabJoin { tab: t, into }, After::Nothing);
            }
        }
        Action::MovePane(to) => {
            if let Some(pane) = focused {
                view.zoomed = false;
                return command(Command::PaneMove { pane, to }, After::Reveal);
            }
        }
        Action::OpenBeside(chat, onto) => return move_beside(view, chat, onto, Direction::Right),
        Action::SwapWith(other) => {
            if let Some(pane) = focused.filter(|f| *f != other) {
                return command(Command::PaneSwap { a: pane, b: other }, After::Nothing);
            }
        }
        Action::PlaceTab(index) => {
            if let (Some(workspace), Some(t)) = (ws, tab) {
                return command(
                    Command::TabMove {
                        tab: t,
                        workspace,
                        index,
                    },
                    After::Nothing,
                );
            }
        }
        Action::ClearPane => {
            if let Some(pane) = focused {
                return command(Command::PaneClear { pane }, After::Nothing);
            }
        }
        Action::PinPaneSize => {
            // Pins the terminal at the size it has now; again unpins.
            if let Some(p) = focused.and_then(|p| view.model.panes.get(&p))
                && let Some(screen) = view.screens.get(&p.id)
            {
                let pane = p.id;
                let pinned = match p.pinned_size {
                    Some(_) => None,
                    None => Some(screen.size),
                };
                view.tell(match pinned {
                    Some(s) => format!("pane size pinned at {}×{}", s.cols, s.rows),
                    None => "pane size follows the window again".into(),
                });
                return command(Command::PaneSize { pane, pinned }, After::Nothing);
            }
        }
        Action::DetachWorker => {
            if let Some((pane, led)) = focused
                .and_then(|p| view.model.panes.get(&p))
                .map(|p| (p.id, p.lead.is_some()))
            {
                if led {
                    view.tell("detached from lead");
                    return command(Command::PaneUnlead { pane }, After::Nothing);
                }
                view.tell("not a worker");
            }
        }
        // `dispatch` names every action, so none is lost here.
        _ => {}
    }
    Vec::new()
}
