//! Everything a key binding, click, or menu can do. One enum, so every input
//! path reaches the same behaviour (conceptual compression).

use termada_agents::detect::AgentId;
use termada_proto::{Direction, GroupId, MoveTarget, PaneId, SessionId, TabId, WorkspaceId};

use crate::view::ClientView;

/// Which way to move through panes or workspaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Forward.
    Next,
    /// Backward.
    Previous,
}

/// Which way the focused pane's size changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sizing {
    /// More columns.
    Wider,
    /// Fewer columns.
    Narrower,
    /// More rows.
    Taller,
    /// Fewer rows.
    Shorter,
}

/// A change to a group of chats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupAction {
    /// Name a new group for the focused chat.
    New,
    /// Put the focused chat in this one.
    Join(GroupId),
    /// Take the focused chat out of its group.
    Leave,
    /// Rename it.
    Rename(GroupId),
    /// Pin all its chats, or unpin them when all are pinned.
    Pin(GroupId),
    /// Settle all its chats.
    Settle(GroupId),
    /// Snooze all its chats, or end their snooze.
    Snooze(GroupId, Snooze),
    /// Take every chat out of it.
    Ungroup(GroupId),
}

/// How long a snooze lasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Snooze {
    /// One hour.
    Hour,
    /// Until the session needs you.
    UntilNeeded,
    /// End the snooze now.
    Off,
}

impl Snooze {
    /// When one started at `now_ms` ends, as a session keeps it.
    pub fn until(self, now_ms: i64) -> Option<i64> {
        const HOUR_MS: i64 = 3_600_000;
        match self {
            Self::Hour => Some(now_ms.saturating_add(HOUR_MS)),
            Self::UntilNeeded => Some(i64::MAX),
            Self::Off => None,
        }
    }
}

/// What a new chat runs: an agent Termada knows, or the login shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentKind {
    /// An agent, such as the one in `agent`'s manifest.
    Agent(AgentId),
    /// The login shell.
    Shell,
}

impl AgentKind {
    /// Its name in menus.
    pub fn label(self) -> String {
        match self {
            Self::Agent(agent) => termada_agents::detect::name(agent.as_str()),
            Self::Shell => "Shell".into(),
        }
    }

    /// Its name in saved settings.
    pub fn name(self) -> &'static str {
        match self {
            Self::Agent(agent) => agent.as_str(),
            Self::Shell => "shell",
        }
    }

    /// The kind saved as `name`.
    pub fn named(name: &str) -> Option<Self> {
        if name == "shell" {
            return Some(Self::Shell);
        }
        termada_agents::detect::agent(name).map(Self::Agent)
    }

    /// The command that starts it; empty for the login shell.
    pub fn argv(self) -> Vec<String> {
        match self {
            Self::Agent(agent) => termada_agents::resume::fresh_argv(agent.as_str())
                .unwrap_or_else(|| vec![termada_agents::detect::executable(agent).to_owned()]),
            Self::Shell => Vec::new(),
        }
    }
}

/// The agents the window's chats run, newest first, each once.
pub fn used_agents(view: &ClientView) -> Vec<AgentId> {
    let mut used: Vec<(i64, AgentId)> = view
        .model
        .sessions
        .values()
        .filter_map(|s| {
            let agent = termada_agents::detect::agent(s.agent.as_deref()?)?;
            Some((crate::navigator::changed_at(s), agent))
        })
        .collect();
    used.sort_by_key(|(at, agent)| (std::cmp::Reverse(*at), agent.as_str()));
    let mut seen = std::collections::HashSet::new();
    used.into_iter()
        .map(|(_, agent)| agent)
        .filter(|agent| seen.insert(*agent))
        .collect()
}

/// What a new chat on `machine` may run, the user's own agents first: the
/// agents the window's chats run, newest first, then the others installed
/// there, then those Termada can install there, each in catalog order,
/// then the login shell. While the machine has not said which agents it
/// has, the agents the chats run.
pub fn agent_choices(view: &ClientView, machine: Option<&str>) -> Vec<AgentKind> {
    let tools = machine.and_then(|m| view.tools.get(m));
    let offered = |agent: AgentId, installed: bool| {
        tools.is_none_or(|tools| {
            tools.iter().any(|t| {
                t.agent == agent.as_str() && (t.installed || (!installed && t.can_install))
            })
        })
    };
    let mut out: Vec<AgentKind> = Vec::new();
    let mut add = |kind: AgentKind| {
        let starts_bare = match kind {
            AgentKind::Agent(agent) => termada_agents::start_refusal(agent.as_str(), &[]).is_none(),
            AgentKind::Shell => true,
        };
        if starts_bare && !out.contains(&kind) {
            out.push(kind);
        }
    };
    used_agents(view)
        .into_iter()
        .filter(|agent| offered(*agent, false))
        .for_each(|agent| add(AgentKind::Agent(agent)));
    for installed in [true, false] {
        tools
            .into_iter()
            .flatten()
            .filter(|t| {
                if installed {
                    t.installed
                } else {
                    t.can_install
                }
            })
            .filter_map(|t| termada_agents::detect::agent(&t.agent))
            .for_each(|agent| add(AgentKind::Agent(agent)));
    }
    add(AgentKind::Shell);
    out
}

/// What a new chat on `machine` runs: the kind last picked when it is on
/// offer there, else the first on offer.
pub fn chosen_agent(view: &ClientView, machine: Option<&str>) -> AgentKind {
    let choices = agent_choices(view, machine);
    view.agent
        .filter(|kind| choices.contains(kind))
        .unwrap_or(choices[0])
}

/// A client action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Open a workspace in the focused pane's folder.
    NewWorkspace,
    /// Rename the current workspace.
    RenameWorkspace,
    /// Close the current workspace and its panes (asks first).
    CloseWorkspace,
    /// Choose a workspace from a list.
    WorkspacePicker,
    /// Move to the workspace above or below.
    NavigateWorkspace(Step),
    /// Leave the client; panes keep running.
    Detach,
    /// Leave the client and forget this window's view.
    Forget,
    /// Focus the next session that needs you.
    OpenNotificationTarget,
    /// Open or close the bell's list.
    Bell,
    /// Open or close the focused chat's card: its branch, pull request,
    /// git steps and running commands.
    ChatCard,
    /// Open a tab in the current workspace.
    NewTab,
    /// Rename the current tab.
    RenameTab,
    /// Previous tab.
    PreviousTab,
    /// Next tab.
    NextTab,
    /// Tab 1 to 9.
    SwitchTab(u8),
    /// Close the current tab (asks first).
    CloseTab,
    /// Rename the focused pane.
    RenamePane,
    /// Focus the pane in a direction.
    FocusPane(Direction),
    /// Swap the focused pane with its neighbour in a direction.
    SwapPane(Direction),
    /// Focus the next or previous pane in layout order.
    CyclePane(Step),
    /// Split the focused pane side by side.
    SplitVertical,
    /// Split the focused pane top and bottom.
    SplitHorizontal,
    /// Split the focused pane along its longer side, a shell in the new
    /// pane.
    NewPane,
    /// Split the focused pane along its longer side, asking what the new
    /// pane runs.
    NewPaneWith,
    /// Turn the split that holds the focused pane the other way.
    FlipSplit,
    /// Make the focused pane wider, narrower, taller, or shorter.
    SizePane(Sizing),
    /// Close the focused pane (asks first while its program runs). An
    /// agent's pane beside others moves to a tab of its own instead.
    ClosePane,
    /// Close the focused pane even when it is an agent's beside others,
    /// ending its chat (asks first).
    EndChat,
    /// Show only the focused pane, or undo that.
    Zoom,
    /// Enter resize mode: arrows or h/j/k/l move the divider.
    ResizeMode,
    /// Move the focused pane's divider.
    ResizePane(Direction),
    /// Enter arrange mode: arrows move the focused pane past its
    /// neighbour, shift and arrows move a divider, `=` evens out.
    Arrange,
    /// Size every split in the tab so its panes get equal shares.
    EvenOut,
    /// Show or hide the sidebar (Docked and Rail), or open the navigator
    /// (Header and Phone).
    ToggleSidebar,
    /// Show or hide the tab line.
    ToggleTabBar,
    /// Fold or unfold the Inbox's Working section, as a click on its
    /// heading does; the heading keeps their count.
    ToggleHideWorking,
    /// Show the key list.
    Help,
    /// Focus the pane that had focus before this one in the tab.
    LastPane,
    /// Focus the previous pane running an agent, in navigator order.
    PreviousAgent,
    /// Focus the next pane running an agent, in navigator order.
    NextAgent,
    /// Focus agent 1 to 9, in navigator order.
    FocusAgent(u8),
    /// Workspace 1 to 9.
    SwitchWorkspace(u8),
    /// Move the current tab one place left or right.
    MoveTab(Step),
    /// Clear the focused pane's screen and history.
    ClearPane,
    /// Open the focused pane's history in `$EDITOR`.
    EditScrollback,
    /// Select and copy text with the keyboard.
    CopyMode,
    /// Read the config file again.
    ReloadConfig,
    /// Switch every machine shown that has a newer Termada installed to
    /// it, keeping every pane.
    Update,
    /// Switch to the next layout in `layout.toml`.
    NextLayout,
    /// Go back to Termada's own window.
    ResetLayout,
    /// Show a layout stack's next view.
    NextStackView,
    /// Open the session navigator.
    OpenNavigator,
    /// Open the sidebar's search, ready to type.
    SearchAgents,
    /// Open the Settings page.
    Settings,
    /// The Plugins page.
    Plugins,
    /// What happened since the user last looked.
    Briefing,
    /// Find text in the shown workspace's panes, history included.
    SearchWorkspace,
    /// Find text in every pane on every machine, history included.
    SearchAll,
    /// Search every action by name.
    CommandPalette,
    /// The menu of actions that need no pane.
    GlobalMenu,
    /// Run custom command N from `[[keys.command]]`.
    RunCommand(u16),
    /// Run the shown project's action N from `[[projects."…".actions]]`.
    RunProjectAction(u16),
    /// Run the Nth action plugins offer, as [`crate::plugin_actions::offered`]
    /// lists them.
    PluginAction(u16, crate::plugin_actions::Source),
    /// Move the focused pane somewhere else; its program keeps running.
    MovePane(MoveTarget),
    /// Put the current tab's panes beside another tab's.
    JoinTab(TabId),
    /// Move the current tab to the end of another workspace.
    MoveTabTo(WorkspaceId),
    /// Pin the focused session to the top of its workspace, or unpin it.
    PinSession,
    /// Settle the focused session, or bring it back.
    SettleSession,
    /// Snooze the focused session, or end its snooze.
    SnoozeSession(Snooze),
    /// Change a group of chats, or the focused chat's.
    Group(GroupAction),
    /// Keep the focused pane's size when the window resizes, or stop.
    PinPaneSize,
    /// Detach the focused worker from its lead so it stops notifying it.
    DetachWorker,
    /// Let the host terminal handle the mouse, or take it back.
    ToggleMouseCapture,
    /// Choose a tab from a list.
    TabPicker,
    /// The palette, narrowed to where the focused pane can move.
    MovePanePicker,
    /// Swap the focused pane with this one.
    SwapWith(PaneId),
    /// Move the first pane, a chat, beside the second, the pane that was
    /// focused when its menu opened.
    OpenBeside(PaneId, PaneId),
    /// Show this chat, as a click on its row in the sidebar does.
    ShowChat(PaneId),
    /// Show this project, as a click on its row in the sidebar does.
    ShowProject(WorkspaceId),
    /// Put the current tab at this place among its workspace's tabs.
    PlaceTab(u32),
    /// Put the current workspace at this place in the workspace order.
    PlaceWorkspace(u32),
    /// Send the focused agent the key that cycles its permission mode.
    SwitchMode,
    /// Check out a branch of the current workspace's repository in a new
    /// folder and open it as a workspace (asks for the branch).
    NewWorktree,
    /// Close the current worktree workspace and remove its checkout (asks
    /// first).
    RemoveWorktree,
    /// Open the review panel beside the focused agent, focus it, or close
    /// it when it has focus.
    DiffPanel,
    /// Archive the focused pane's session, after asking; the recovery key
    /// comes first while it is not saved.
    ArchiveSession,
    /// Bring an archived session back in a new workspace.
    UnarchiveSession(SessionId),
    /// Take back the last archive, unpin, or snooze, within five seconds.
    Undo,
    /// Put the files the focused chat's last turn changed back as they
    /// were before it, after asking; once done, bring them back.
    UndoTurn,
    /// Continue a copy of the focused session's conversation in a new tab.
    ForkSession,
    /// Start the focused session's agent fresh in a new tab, same folder.
    StartFresh,
    /// Pick the agent that takes the focused chat over, in its own tab.
    HandOff,
    /// Delete an archived session's record, after asking; its bundle files
    /// stay.
    DeleteArchived(SessionId),
    /// Start a chat: pick a project, or a folder or git URL on a machine,
    /// and the agent.
    NewChat,
    /// A chat in this project with the agent New chat starts, on the
    /// machine it was last worked on.
    NewChatIn(WorkspaceId),
    /// A chat in this project on machine `.1` (by its place in the
    /// window's machines), cloning the project there first when it is not
    /// there yet.
    NewChatInOn(WorkspaceId, usize),
    /// Add a machine: one on the tailnet or in `~/.ssh/config`, or one
    /// showing a pairing code.
    AddMachine,
    /// New chat with a folder half typed (`~/`).
    AddProject,
    /// New chat, to paste a git URL into.
    CloneProject,
    /// Put the current workspace's folder on the clipboard.
    CopyPath,
    /// Try to reach this machine now, by its place in the window's
    /// machines, rather than wait for the next try.
    TryMachine(usize),
    /// Narrow the sidebar's list, as the filter menu does.
    Narrow(crate::navigator::Narrow),
    /// Get agents that save no transcript to save their conversations
    /// (asks first).
    SaveNotSaving,
    /// Start an agent beside the focused pane to find out with you what
    /// went wrong with it (`termada triage`).
    Triage,
    /// Pick the default merge method shown on the PR Preview primary button.
    PrSetMergeMethod(termada_proto::PrMergeMethod),
    /// Open the PR merge chooser pre-toggled to GitHub auto-merge.
    PrAutoMerge,
    /// Ask to confirm a pull request lifecycle action (`ready`, `draft`,
    /// `update-branch`, `disable-auto`, `close`, `reopen`).
    PrLifecycle(termada_proto::PrLifecycleAction),
    /// Copy the currently inspected pull request's URL to the clipboard.
    PrCopyUrl,
    /// Open the currently inspected pull request on GitHub.
    PrOpenBrowser,
    /// Ask the pane's agent to resolve merge conflicts on the current PR.
    PrResolveConflicts,
    /// Detach the currently inspected pull request from this session's list
    /// without changing anything on GitHub.
    PrRemoveFromChat,
}

impl Action {
    /// Actions the palette lists by name: every named action plus those
    /// only menus reach, without the palette itself. Numbered and
    /// per-target actions are listed by the palette from the view.
    pub fn palette_actions() -> Vec<Action> {
        let extra = [
            Self::SnoozeSession(Snooze::Hour),
            Self::SnoozeSession(Snooze::UntilNeeded),
            Self::SnoozeSession(Snooze::Off),
            Self::MovePane(MoveTarget::NewTab),
            Self::MovePane(MoveTarget::NewWorkspace),
            Self::Group(GroupAction::New),
            Self::Group(GroupAction::Leave),
            Self::ArchiveSession,
            Self::UndoTurn,
            Self::ForkSession,
            Self::StartFresh,
            Self::HandOff,
            Self::AddProject,
            Self::CloneProject,
            Self::AddMachine,
            Self::CopyPath,
            Self::Triage,
            Self::Plugins,
        ];
        let mut out = Vec::new();
        for action in crate::keymap::named_actions().chain(extra) {
            if action != Self::CommandPalette && !out.contains(&action) {
                out.push(action);
            }
        }
        out
    }

    /// What the action does, for help and the palette.
    pub fn title(&self) -> String {
        let dir = |d: &Direction| match d {
            Direction::Left => "left",
            Direction::Right => "right",
            Direction::Up => "up",
            Direction::Down => "down",
        };
        let step = |s: &Step| match s {
            Step::Next => "next",
            Step::Previous => "previous",
        };
        match self {
            Self::NewWorkspace => "New project".into(),
            Self::RenameWorkspace => "Rename project".into(),
            Self::CloseWorkspace => "Close project".into(),
            Self::WorkspacePicker => "Project list".into(),
            Self::NavigateWorkspace(s) => format!("Go to {} project", step(s)),
            Self::Detach => "Detach".into(),
            Self::Forget => "Quit and forget this window".into(),
            Self::OpenNotificationTarget => "Next session that needs you".into(),
            Self::Bell => "Notifications".into(),
            Self::ChatCard => "Chat card: branch, PR, commands".into(),
            Self::NewTab => "New tab".into(),
            Self::RenameTab => "Rename tab".into(),
            Self::PreviousTab => "Previous tab".into(),
            Self::NextTab => "Next tab".into(),
            Self::SwitchTab(n) => format!("Go to tab {n}"),
            Self::CloseTab => "Close tab".into(),
            Self::RenamePane => "Rename pane".into(),
            Self::FocusPane(d) => format!("Focus pane {}", dir(d)),
            Self::SwapPane(d) => format!("Swap pane {}", dir(d)),
            Self::CyclePane(s) => format!("Focus {} pane", step(s)),
            Self::SplitVertical => "Split side by side".into(),
            Self::SplitHorizontal => "Split stacked".into(),
            Self::NewPane => "New pane".into(),
            Self::NewPaneWith => "New pane with…".into(),
            Self::FlipSplit => "Flip split".into(),
            Self::SizePane(s) => match s {
                Sizing::Wider => "Make pane wider",
                Sizing::Narrower => "Make pane narrower",
                Sizing::Taller => "Make pane taller",
                Sizing::Shorter => "Make pane shorter",
            }
            .into(),
            Self::ClosePane => "Close pane".into(),
            Self::EndChat => "End chat".into(),
            Self::Zoom => "Zoom pane".into(),
            Self::ResizeMode => "Resize mode".into(),
            Self::ResizePane(d) => format!("Resize pane {}", dir(d)),
            Self::Arrange => "Arrange panes".into(),
            Self::EvenOut => "Even out panes".into(),
            Self::ToggleSidebar => "Show or hide sidebar".into(),
            Self::ToggleTabBar => "Show or hide tabs".into(),
            Self::ToggleHideWorking => "Show or hide working agents".into(),
            Self::Help => "Keys".into(),
            Self::LastPane => "Focus last pane".into(),
            Self::PreviousAgent => "Previous agent".into(),
            Self::NextAgent => "Next agent".into(),
            Self::FocusAgent(n) => format!("Go to agent {n}"),
            Self::SwitchWorkspace(n) => format!("Go to project {n}"),
            Self::MoveTab(s) => format!("Move tab to {}", step(s)),
            Self::ClearPane => "Clear pane".into(),
            Self::EditScrollback => "Edit history in $EDITOR".into(),
            Self::CopyMode => "Copy mode".into(),
            Self::ReloadConfig => "Reload config".into(),
            Self::Update => "Update Termada".into(),
            Self::NextLayout => "Next layout".into(),
            Self::ResetLayout => "Reset layout".into(),
            Self::NextStackView => "Next stack view".into(),
            Self::OpenNavigator => "Session navigator".into(),
            Self::SearchAgents => "Search agents".into(),
            Self::Settings => "Settings".into(),
            Self::Plugins => "Plugins".into(),
            Self::Briefing => "While you were away".into(),
            Self::SearchWorkspace => "Search this project's panes".into(),
            Self::SearchAll => "Search every pane".into(),
            Self::Undo => "Undo".into(),
            Self::UndoTurn => "Undo the chat's last turn".into(),
            Self::ForkSession => "Fork session".into(),
            Self::StartFresh => "Start fresh like this".into(),
            Self::HandOff => "Hand this chat to another agent".into(),
            Self::CommandPalette => "Command palette".into(),
            Self::GlobalMenu => "Menu".into(),
            Self::RunCommand(n) => format!("Custom command {}", n + 1),
            Self::RunProjectAction(n) => format!("Project action {}", n + 1),
            Self::PluginAction(n, _) => format!("Plugin action {}", n + 1),
            Self::MovePane(to) => match to {
                MoveTarget::NewTab => "Move pane to a new tab".into(),
                MoveTarget::NewWorkspace => "Move pane to a new project".into(),
                MoveTarget::Tab(t) => format!("Move pane to tab {t}"),
                MoveTarget::Workspace(w) => format!("Move pane to project {w}"),
                MoveTarget::Beside { pane, side } => {
                    let side = format!("{side:?}").to_lowercase();
                    format!("Move pane {side} of pane {pane}")
                }
            },
            Self::JoinTab(t) => format!("Join tab into {t}"),
            Self::MoveTabTo(w) => format!("Move tab to project {w}"),
            Self::PinSession => "Pin or unpin session".into(),
            Self::SettleSession => "Settle or unsettle session".into(),
            Self::Group(change) => match change {
                GroupAction::New => "Put session in a new group".into(),
                GroupAction::Leave => "Take session out of its group".into(),
                GroupAction::Join(g) => format!("Put session in {g}"),
                GroupAction::Rename(g) => format!("Rename {g}"),
                GroupAction::Pin(g) => format!("Pin or unpin {g}"),
                GroupAction::Settle(g) => format!("Settle {g}"),
                GroupAction::Snooze(g, _) => format!("Snooze {g}"),
                GroupAction::Ungroup(g) => format!("Ungroup {g}"),
            },
            Self::SnoozeSession(s) => match s {
                Snooze::Hour => "Snooze for an hour".into(),
                Snooze::UntilNeeded => "Snooze until needed".into(),
                Snooze::Off => "End snooze".into(),
            },
            Self::PinPaneSize => "Pin or unpin pane size".into(),
            Self::DetachWorker => "Detach worker from its lead".into(),
            Self::ToggleMouseCapture => "Mouse to the terminal, or back".into(),
            Self::TabPicker => "Tab list".into(),
            Self::MovePanePicker => "Move pane to…".into(),
            Self::SwapWith(p) => format!("Swap with pane {p}"),
            Self::OpenBeside(p, onto) => format!("Open pane {p} beside pane {onto}"),
            Self::ShowChat(p) => format!("Show the chat in pane {p}"),
            Self::ShowProject(w) => format!("Show project {w}"),
            Self::PlaceTab(i) => format!("Move tab to place {}", i + 1),
            Self::PlaceWorkspace(i) => format!("Move project to place {}", i + 1),
            Self::SwitchMode => "Switch the agent's permission mode".into(),
            Self::NewWorktree => "New worktree".into(),
            Self::RemoveWorktree => "Remove worktree".into(),
            Self::DiffPanel => "Review changes".into(),
            Self::ArchiveSession => "Archive session".into(),
            Self::UnarchiveSession(s) => format!("Unarchive session {s}"),
            Self::DeleteArchived(s) => format!("Delete archived session {s}"),
            Self::NewChat => "New chat…".into(),
            Self::NewChatIn(w) => format!("New chat in project {w}"),
            Self::NewChatInOn(w, m) => format!("New chat in project {w} on machine {}", m + 1),
            Self::AddMachine => "Add machine…".into(),
            Self::AddProject => "Add project…".into(),
            Self::CloneProject => "Clone repository…".into(),
            Self::CopyPath => "Copy the project's path".into(),
            Self::TryMachine(i) => format!("Try machine {i} now"),
            Self::Narrow(n) => format!("Filter the sidebar: {n:?}"),
            Self::SaveNotSaving => "Save the conversations agents aren't saving".into(),
            Self::Triage => "Find out what went wrong with this pane (triage)".into(),
            Self::PrSetMergeMethod(m) => m.label().into(),
            Self::PrAutoMerge => "Enable auto-merge".into(),
            Self::PrLifecycle(a) => a.label().into(),
            Self::PrCopyUrl => "Copy pull request URL".into(),
            Self::PrOpenBrowser => "Open pull request on GitHub".into(),
            Self::PrResolveConflicts => "Ask agent to resolve merge conflicts".into(),
            Self::PrRemoveFromChat => "Remove pull request from chat".into(),
        }
    }
}
