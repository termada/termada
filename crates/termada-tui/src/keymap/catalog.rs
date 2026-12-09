//! Every named action and its default keys.

use super::*;

/// Every named action with its default keys, which are Herdr's so a Herdr
/// `[keys]` carries over, in the order help lists them. Several
/// names may share an action; the first names it. `navigate_*` keys without
/// `prefix+` work after the prefix (and in the navigator).
pub(super) const NAMED: &[(&str, Action, &[&str])] = {
    use Action as A;
    use Direction::{Down, Left, Right, Up};
    use Step::{Next, Previous};
    &[
        ("help", A::Help, &["prefix+?"]),
        ("settings", A::Settings, &["prefix+s"]),
        (
            "command_palette",
            A::CommandPalette,
            &["prefix+:", "shift+cmd+p"],
        ),
        ("new_chat", A::NewChat, &["prefix+a", "cmd+n"]),
        ("new_workspace", A::NewWorkspace, &["prefix+shift+n"]),
        ("add_project", A::AddProject, &["shift+cmd+n"]),
        ("new_worktree", A::NewWorktree, &["prefix+shift+g"]),
        ("remove_worktree", A::RemoveWorktree, &[]),
        ("rename_workspace", A::RenameWorkspace, &["prefix+shift+w"]),
        ("close_workspace", A::CloseWorkspace, &["prefix+shift+d"]),
        ("workspace_picker", A::WorkspacePicker, &["prefix+w"]),
        ("goto", A::OpenNavigator, &["prefix+g", "cmd+p"]),
        ("search_agents", A::SearchAgents, &["prefix+/"]),
        ("previous_workspace", A::NavigateWorkspace(Previous), &[]),
        ("next_workspace", A::NavigateWorkspace(Next), &[]),
        (
            "navigate_workspace_up",
            A::NavigateWorkspace(Previous),
            &["prefix+shift+up"],
        ),
        (
            "navigate_workspace_down",
            A::NavigateWorkspace(Next),
            &["prefix+shift+down"],
        ),
        ("detach", A::Detach, &["prefix+q"]),
        ("forget_window", A::Forget, &[]),
        ("reload_config", A::ReloadConfig, &["prefix+shift+r"]),
        ("update", A::Update, &[]),
        ("next_layout", A::NextLayout, &["prefix+shift+a"]),
        ("reset_layout", A::ResetLayout, &["prefix+shift+z"]),
        ("next_stack_view", A::NextStackView, &[]),
        (
            "open_notification_target",
            A::OpenNotificationTarget,
            &["prefix+o"],
        ),
        ("notifications", A::Bell, &["prefix+i"]),
        ("chat_card", A::ChatCard, &["prefix+shift+c"]),
        ("previous_agent", A::PreviousAgent, &["prefix+up", "cmd+up"]),
        ("next_agent", A::NextAgent, &["prefix+down", "cmd+down"]),
        ("new_tab", A::NewTab, &["prefix+c", "cmd+t"]),
        ("rename_tab", A::RenameTab, &["prefix+shift+t"]),
        ("previous_tab", A::PreviousTab, &["prefix+p", "shift+cmd+["]),
        ("next_tab", A::NextTab, &["prefix+n", "shift+cmd+]"]),
        ("move_tab_previous", A::MoveTab(Previous), &[]),
        ("move_tab_next", A::MoveTab(Next), &[]),
        ("close_tab", A::CloseTab, &["prefix+shift+x", "alt+cmd+w"]),
        ("rename_pane", A::RenamePane, &["prefix+shift+p"]),
        ("edit_scrollback", A::EditScrollback, &["prefix+e"]),
        ("clear_pane", A::ClearPane, &[]),
        ("copy_mode", A::CopyMode, &["prefix+["]),
        ("diff_panel", A::DiffPanel, &["prefix+d"]),
        (
            "focus_pane_left",
            A::FocusPane(Left),
            &["prefix+h", "alt+cmd+left"],
        ),
        (
            "focus_pane_down",
            A::FocusPane(Down),
            &["prefix+j", "alt+cmd+down"],
        ),
        (
            "focus_pane_up",
            A::FocusPane(Up),
            &["prefix+k", "alt+cmd+up"],
        ),
        (
            "focus_pane_right",
            A::FocusPane(Right),
            &["prefix+l", "alt+cmd+right"],
        ),
        ("navigate_pane_left", A::FocusPane(Left), &["h", "left"]),
        ("navigate_pane_down", A::FocusPane(Down), &["j"]),
        ("navigate_pane_up", A::FocusPane(Up), &["k"]),
        ("navigate_pane_right", A::FocusPane(Right), &["l", "right"]),
        (
            "swap_pane_left",
            A::SwapPane(Left),
            &["prefix+shift+h", "shift+cmd+left"],
        ),
        (
            "swap_pane_down",
            A::SwapPane(Down),
            &["prefix+shift+j", "shift+cmd+down"],
        ),
        (
            "swap_pane_up",
            A::SwapPane(Up),
            &["prefix+shift+k", "shift+cmd+up"],
        ),
        (
            "swap_pane_right",
            A::SwapPane(Right),
            &["prefix+shift+l", "shift+cmd+right"],
        ),
        (
            "cycle_pane_next",
            A::CyclePane(Next),
            &["prefix+tab", "cmd+]"],
        ),
        (
            "cycle_pane_previous",
            A::CyclePane(Previous),
            &["prefix+shift+tab", "cmd+["],
        ),
        ("last_pane", A::LastPane, &[]),
        ("split_vertical", A::SplitVertical, &["prefix+v", "cmd+d"]),
        (
            "split_horizontal",
            A::SplitHorizontal,
            &["prefix+minus", "shift+cmd+d"],
        ),
        ("new_pane", A::NewPane, &["prefix+enter", "cmd+enter"]),
        ("new_pane_with", A::NewPaneWith, &["cmd+a"]),
        ("flip_split", A::FlipSplit, &["cmd+j"]),
        ("pane_wider", A::SizePane(Sizing::Wider), &[]),
        ("pane_narrower", A::SizePane(Sizing::Narrower), &[]),
        ("pane_taller", A::SizePane(Sizing::Taller), &[]),
        ("pane_shorter", A::SizePane(Sizing::Shorter), &[]),
        ("close_pane", A::ClosePane, &["prefix+x", "cmd+w"]),
        (
            "move_pane_to_new_tab",
            A::MovePane(MoveTarget::NewTab),
            &["prefix+m"],
        ),
        ("move_pane", A::MovePanePicker, &["prefix+shift+m"]),
        ("zoom", A::Zoom, &["prefix+z", "shift+cmd+enter"]),
        ("resize_mode", A::ResizeMode, &["prefix+r"]),
        ("resize_pane_left", A::ResizePane(Left), &["ctrl+cmd+left"]),
        ("resize_pane_down", A::ResizePane(Down), &["ctrl+cmd+down"]),
        ("resize_pane_up", A::ResizePane(Up), &["ctrl+cmd+up"]),
        (
            "resize_pane_right",
            A::ResizePane(Right),
            &["ctrl+cmd+right"],
        ),
        ("arrange", A::Arrange, &["cmd+k"]),
        ("even_out", A::EvenOut, &["ctrl+cmd+="]),
        ("toggle_sidebar", A::ToggleSidebar, &["prefix+b", "cmd+b"]),
        ("toggle_tab_bar", A::ToggleTabBar, &[]),
        ("toggle_hide_working", A::ToggleHideWorking, &[]),
        ("toggle_mouse_capture", A::ToggleMouseCapture, &[]),
        ("pin_session", A::PinSession, &[]),
        ("settle_session", A::SettleSession, &[]),
        ("pin_pane_size", A::PinPaneSize, &[]),
        ("detach_worker", A::DetachWorker, &[]),
        ("global_menu", A::GlobalMenu, &[]),
        ("tab_picker", A::TabPicker, &[]),
        ("briefing", A::Briefing, &[]),
        ("search_workspace", A::SearchWorkspace, &["cmd+f"]),
        ("search_all", A::SearchAll, &["shift+cmd+f"]),
        ("undo", A::Undo, &["prefix+u", "cmd+z"]),
    ]
};

/// A tiling window manager's layout on Alt, since a Linux desktop keeps
/// Super. On a Mac these reach Termada only when the terminal treats
/// Option as Alt; otherwise Option types characters, and cmd does the same.
pub(super) const ALT_KEYS: &[(&str, &[&str])] = &[
    ("new_chat", &["alt+n"]),
    ("previous_agent", &["alt+["]),
    ("next_agent", &["alt+]"]),
    ("new_pane", &["alt+enter"]),
    ("new_pane_with", &["alt+a"]),
    ("flip_split", &["alt+j"]),
    ("focus_pane_left", &["alt+left"]),
    ("focus_pane_down", &["alt+down"]),
    ("focus_pane_up", &["alt+up"]),
    ("focus_pane_right", &["alt+right"]),
    ("swap_pane_left", &["alt+shift+left"]),
    ("swap_pane_down", &["alt+shift+down"]),
    ("swap_pane_up", &["alt+shift+up"]),
    ("swap_pane_right", &["alt+shift+right"]),
    ("pane_wider", &["alt+="]),
    ("pane_narrower", &["alt+minus"]),
    // Shift with = or - reaches Termada as either key, by terminal.
    ("pane_taller", &["alt+shift+=", "alt+plus"]),
    ("pane_shorter", &["alt+shift+minus", "alt+_"]),
    ("zoom", &["alt+f"]),
    ("close_pane", &["alt+w"]),
    ("switch_tab", &["alt+1..9"]),
];

/// `name`'s default keys: its own, then its Alt ones.
pub(super) fn default_keys(name: &str, keys: &[&'static str]) -> Vec<&'static str> {
    let alt = ALT_KEYS
        .iter()
        .filter(|(n, _)| *n == name)
        .flat_map(|(_, keys)| keys.iter().copied());
    keys.iter().copied().chain(alt).collect()
}

/// Makes the action for key N.
pub(super) type Numbered = fn(u8) -> Action;

/// Actions bound by number: the binding names the modifiers (`"prefix"`,
/// `"ctrl"`, or `"prefix+1..9"`) and keys 1 to 9 follow.
pub(super) const INDEXED: &[(&str, Numbered, &[&str])] = &[
    (
        "switch_tab",
        Action::SwitchTab,
        &["prefix+1..9", "cmd+1..9"],
    ),
    ("switch_workspace", Action::SwitchWorkspace, &[]),
    ("focus_agent", Action::FocusAgent, &[]),
];

/// The Keys page's groups, each by the first config name in it; the names
/// after it, in table order, are in it too, up to the next group's.
pub(super) const GROUPS: &[(&str, &str)] = &[
    ("help", "General"),
    ("new_chat", "Chats and projects"),
    ("detach", "Window"),
    ("open_notification_target", "Agents"),
    ("new_tab", "Tabs"),
    ("rename_pane", "Pane"),
    ("focus_pane_left", "Moving between panes"),
    ("split_vertical", "Splitting and sizing"),
    ("toggle_sidebar", "Show and hide"),
    ("search_workspace", "Search and undo"),
    ("switch_tab", "By number"),
];

/// The group of config name `name`: the last one started at or before it.
pub(super) fn group_of(name: &str) -> &'static str {
    let order = NAMED
        .iter()
        .map(|(n, _, _)| *n)
        .chain(INDEXED.iter().map(|(n, _, _)| *n));
    let mut group = GROUPS[0].1;
    for n in order {
        if let Some((_, title)) = GROUPS.iter().find(|(first, _)| *first == n) {
            group = title;
        }
        if n == name {
            break;
        }
    }
    group
}

/// Every action with a config name, in the order help lists them (with
/// repeats).
pub(crate) fn named_actions() -> impl Iterator<Item = Action> {
    NAMED.iter().map(|(_, action, _)| *action)
}
