//! Turns a named action into effects.

use super::*;

pub(super) fn new_tab(view: &ClientView, workspace: WorkspaceId, label: Option<String>) -> Effect {
    Effect::Command(
        Command::TabNew {
            workspace,
            cwd: Some(focused_cwd(view)),
            argv: vec![],
            label,
        },
        After::Reveal,
    )
}

/// The name of project `id`'s folder, the name it had when it was made.
pub(super) fn folder_name(view: &ClientView, id: WorkspaceId) -> Option<String> {
    let cwd = &view.model.workspaces.get(&id)?.cwd;
    Some(cwd.file_name()?.to_string_lossy().into_owned())
}

pub(super) fn new_workspace(view: &ClientView, label: Option<String>) -> Effect {
    Effect::Command(
        Command::WorkspaceNew {
            label,
            cwd: focused_cwd(view),
            argv: vec![],
        },
        After::Reveal,
    )
}

/// The focused pane's folder, else the client's own.
pub fn focused_cwd(view: &ClientView) -> PathBuf {
    view.focused()
        .and_then(|p| view.model.panes.get(&p))
        .map(|p| p.cwd.clone())
        .or_else(|| view.remote_home.clone())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| "/".into())
}

pub(super) fn command(command: Command, after: After) -> Vec<Effect> {
    vec![Effect::Command(command, after)]
}

/// Moves `pane` beside `onto`, on its `side`, and shows it there.
pub(super) fn move_beside(
    view: &mut ClientView,
    pane: PaneId,
    onto: PaneId,
    side: Direction,
) -> Vec<Effect> {
    let Some(tab) = view.model.panes.get(&onto).map(|p| p.tab) else {
        return Vec::new();
    };
    view.zoomed = false;
    command(
        Command::PaneMove {
            pane,
            to: MoveTarget::Beside { pane: onto, side },
        },
        After::RevealIn(tab),
    )
}

/// The pane to show when closing `pane` only takes it off the screen: a
/// chat alone on its screen, while tabs are hidden, gives way to another
/// screen of its project, else to the next chat in the sidebar's order.
/// `None` when it is not such a chat or nothing else is open.
pub fn screen_after_close(view: &ClientView, pane: PaneId) -> Option<PaneId> {
    let chat = view
        .model
        .session_in(pane)
        .is_some_and(|s| s.agent.is_some());
    let tab = view.model.panes.get(&pane).map(|p| p.tab)?;
    let t = view.model.tabs.get(&tab)?;
    if view.tab_bar || !chat || t.layout.panes().len() != 1 {
        return None;
    }
    let shown = |other: TabId| {
        let o = view.model.tabs.get(&other)?;
        view.last_focus
            .get(&other)
            .copied()
            .filter(|p| o.layout.contains(*p))
            .or_else(|| o.layout.panes().first().copied())
    };
    let siblings = &view.model.workspaces.get(&t.workspace)?.tabs;
    if let Some(at) = siblings.iter().position(|s| *s == tab) {
        let before = at.checked_sub(1).and_then(|i| siblings.get(i));
        if let Some(to) = before.or(siblings.get(at + 1)).and_then(|s| shown(*s)) {
            return Some(to);
        }
    }
    let agents = crate::navigator::agent_panes(view);
    let at = agents.iter().position(|p| *p == pane)?;
    agents
        .get(at + 1)
        .or_else(|| at.checked_sub(1).and_then(|i| agents.get(i)))
        .copied()
}

/// True when closing `pane` takes a chat off the screen and leaves it
/// running.
pub fn closes_off_screen(view: &ClientView, pane: PaneId) -> bool {
    chat_beside_others(view, pane) || screen_after_close(view, pane).is_some()
}

/// True when `pane` runs an agent and shares its tab with other panes, so
/// closing it can take it off this screen without ending the chat.
pub fn chat_beside_others(view: &ClientView, pane: PaneId) -> bool {
    let shares = view
        .model
        .panes
        .get(&pane)
        .and_then(|p| view.model.tabs.get(&p.tab))
        .is_some_and(|t| t.layout.panes().len() > 1);
    shares
        && view
            .model
            .session_in(pane)
            .is_some_and(|s| s.agent.is_some())
}

/// True while a notified pane still wants the user: its session needs
/// them, failed, or finished unseen, or its program ended.
pub(super) fn still_wanted(view: &ClientView, pane: PaneId) -> bool {
    let exited = view
        .model
        .panes
        .get(&pane)
        .is_some_and(|p| matches!(p.status, PaneStatus::Exited { .. }));
    exited
        || view.model.session_in(pane).is_some_and(|s| {
            matches!(
                rank(s, view.now_ms),
                Attention::NeedsYou | Attention::Failed | Attention::FinishedUnseen
            )
        })
}

/// Acts on a script's request (`termada pane focus` and the like).
pub fn steer(view: &mut ClientView, area: Rect, steer: Steer) -> Vec<Effect> {
    match steer {
        Steer::FocusPane(pane) => view.reveal(pane),
        Steer::ZoomPane(pane) => {
            view.reveal(pane);
            view.zoomed = view.focused() == Some(pane);
        }
        Steer::UnzoomPane(pane) => {
            view.reveal(pane);
            view.zoomed = false;
        }
        Steer::FloatPane {
            pane,
            width,
            height,
        } => {
            view.reveal(pane);
            view.floating = Some(crate::view::Floating {
                pane,
                width,
                height,
            });
        }
        Steer::FocusTab(tab) => view.show_tab(tab),
        Steer::FocusWorkspace(ws) => view.show_workspace(ws),
        Steer::Detach => return dispatch(view, area, Action::Detach),
        Steer::ReloadConfig => return vec![Effect::ReloadConfig],
        // The app shows it: notifying is not the view's.
        Steer::Notify { .. } => {}
        Steer::PluginView { .. } | Steer::Shot { .. } => {}
        Steer::Prompt { id, prompt } => return open_script_prompt(view, 0, id, prompt),
    }
    Vec::new()
}

/// Opens a scriptable native UI prompt (`termada prompt`) on `view`. If
/// another script prompt was already open, cancels the earlier one first.
pub fn open_script_prompt(
    view: &mut ClientView,
    machine: usize,
    id: u64,
    prompt: UiPrompt,
) -> Vec<Effect> {
    let mut effects = Vec::new();
    if let Some(Prompt::Script {
        id: prev_id,
        machine: prev_machine,
        ..
    }) = view.prompt.take()
    {
        effects.push(Effect::PromptAnswer {
            machine: prev_machine,
            id: prev_id,
            answer: UiPromptAnswer::Cancelled,
        });
    }
    let text = match &prompt.kind {
        UiPromptKind::Text { default } => default.clone().unwrap_or_default(),
        UiPromptKind::Confirm | UiPromptKind::Choice { .. } => String::new(),
    };
    view.prompt = Some(Prompt::Script {
        id,
        machine,
        title: prompt.title,
        message: prompt.message,
        kind: prompt.kind,
        text,
        cursor: 0,
    });
    effects
}

/// The way to split `pane` so both halves keep its shape: side by side
/// when it is at least twice as many columns as rows (a cell is about
/// twice as tall as it is wide), else stacked.
pub(super) fn longer_side(
    rects: &[(PaneId, Rect)],
    pane: Option<PaneId>,
) -> Option<SplitDirection> {
    let (_, rect) = rects.iter().find(|(p, _)| Some(*p) == pane)?;
    Some(if rect.width >= rect.height.saturating_mul(2) {
        SplitDirection::SideBySide
    } else {
        SplitDirection::Stacked
    })
}

/// Runs one action.
pub fn dispatch(view: &mut ClientView, area: Rect, action: Action) -> Vec<Effect> {
    match action {
        Action::NewWorkspace
        | Action::RenameWorkspace
        | Action::CloseWorkspace
        | Action::NewChat
        | Action::CloneProject
        | Action::AddProject
        | Action::NewChatIn(..)
        | Action::NewChatInOn(..)
        | Action::AddMachine
        | Action::CopyPath
        | Action::Narrow(..)
        | Action::TryMachine(..)
        | Action::FoldMachine(..)
        | Action::NewWorktree
        | Action::RemoveWorktree
        | Action::WorkspacePicker
        | Action::NavigateWorkspace(..)
        | Action::SwitchWorkspace(..)
        | Action::ShowProject(..)
        | Action::PlaceWorkspace(..) => actions::chats::run(view, action),
        Action::NewTab
        | Action::RenameTab
        | Action::PreviousTab
        | Action::NextTab
        | Action::SwitchTab(..)
        | Action::CloseTab
        | Action::RenamePane
        | Action::FocusPane(..)
        | Action::SwapPane(..)
        | Action::CyclePane(..)
        | Action::SplitVertical
        | Action::SplitHorizontal
        | Action::NewPane
        | Action::NewPaneWith
        | Action::FlipSplit
        | Action::SizePane(..)
        | Action::ClosePane
        | Action::EndChat
        | Action::Zoom
        | Action::ResizeMode
        | Action::Arrange
        | Action::EvenOut
        | Action::ResizePane(..)
        | Action::TabPicker
        | Action::MovePanePicker
        | Action::LastPane
        | Action::MoveTab(..)
        | Action::MoveTabTo(..)
        | Action::JoinTab(..)
        | Action::MovePane(..)
        | Action::OpenBeside(..)
        | Action::SwapWith(..)
        | Action::PlaceTab(..)
        | Action::ClearPane
        | Action::PinPaneSize
        | Action::DetachWorker => actions::layout::run(view, area, action),
        Action::Triage
        | Action::Forget
        | Action::Undo
        | Action::DeleteArchived(..)
        | Action::UndoTurn
        | Action::ForkSession
        | Action::StartFresh
        | Action::HandOff
        | Action::Bell
        | Action::ChatCard
        | Action::OpenNotificationTarget
        | Action::PreviousAgent
        | Action::NextAgent
        | Action::FocusAgent(..)
        | Action::PinSession
        | Action::SettleSession
        | Action::SnoozeSession(..)
        | Action::OpenNavigator
        | Action::SearchAgents
        | Action::ShowChat(..)
        | Action::Briefing
        | Action::DiffPanel
        | Action::ArchiveSession
        | Action::UnarchiveSession(..) => actions::sessions::run(view, area, action),
        Action::SaveNotSaving
        | Action::Detach
        | Action::ToggleSidebar
        | Action::ToggleTabBar
        | Action::ToggleHideWorking
        | Action::Help
        | Action::ReloadConfig
        | Action::Update
        | Action::NextLayout
        | Action::ResetLayout
        | Action::NextStackView
        | Action::ToggleMouseCapture
        | Action::CopyMode
        | Action::GlobalMenu
        | Action::SwitchMode
        | Action::EditScrollback
        | Action::RunCommand(..)
        | Action::RunProjectAction(..)
        | Action::PluginAction(..)
        | Action::CommandPalette
        | Action::Settings
        | Action::Plugins
        | Action::SearchWorkspace
        | Action::SearchAll => actions::window::run(view, area, action),
        Action::PrSetMergeMethod(..)
        | Action::PrAutoMerge
        | Action::PrLifecycle(..)
        | Action::PrCopyUrl
        | Action::PrOpenBrowser
        | Action::PrResolveConflicts
        | Action::PrRemoveFromChat => super::pr::dispatch_action(view, action),
    }
}

/// The index one step from `i` in a ring of `len`.
pub fn step_index(i: usize, len: usize, step: Step) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match step {
        Step::Next => (i + 1) % len,
        Step::Previous => (i + len - 1) % len,
    })
}

/// Runs offered plugin action `index` from a key binding.
pub(super) fn dispatch_plugin_action(view: &mut ClientView, index: u16) -> Vec<Effect> {
    plugin_action(view, index, crate::plugin_actions::Source::Key)
}

/// Runs offered plugin action `index` for the focused pane.
pub(super) fn plugin_action(
    view: &mut ClientView,
    index: u16,
    source: crate::plugin_actions::Source,
) -> Vec<Effect> {
    let run = crate::plugin_actions::run(view, index, source);
    view.held_selection = None;
    match run {
        Some(run) => vec![Effect::PluginAction(run)],
        None => {
            view.message = Some("that plugin action is no longer offered".into());
            Vec::new()
        }
    }
}
