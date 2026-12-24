//! Right-click menus and drag-and-drop as plain lists of actions, so a menu
//! item or a drop does exactly what its key does. Pure.

use termada_proto::attention::{Attention, rank};
use termada_proto::{Direction, MoveTarget, PaneId, Session, SessionId, TabId, WorkspaceId};

use crate::action::{Action, GroupAction, Snooze};
use crate::navigator::Section;
use crate::view::ClientView;

/// What a menu acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuTarget {
    /// A workspace heading.
    Workspace(WorkspaceId),
    /// A tab chip.
    Tab(TabId),
    /// A pane, or its session's row.
    Pane(PaneId),
    /// An archived session's row.
    Archived(SessionId),
    /// A group's heading in the inbox.
    Group(termada_proto::GroupId),
    /// Actions that need no pane: the sidebar's ⋯, or the palette.
    Global,
    /// A machine's heading, by its place in the window's machines.
    Machine(usize),
    /// The tab line beside the tabs.
    TabBar,
    /// The sidebar's filter: which agents, machine, and project show.
    Filter,
    /// The PR Preview split merge-method dropdown (`▾`).
    PrMergeMethods(PaneId),
    /// The PR Preview overflow actions menu (`⋯`).
    PrActions(PaneId),
}

/// One menu line: an action, or a submenu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItem {
    /// What it says.
    pub label: String,
    /// What choosing it runs, unless it opens a submenu.
    pub action: Option<Action>,
    /// Items it opens.
    pub submenu: Vec<MenuItem>,
    /// The key that does the same, when bound.
    pub key_hint: Option<String>,
    /// True when it closes or removes something; drawn in the error colour.
    pub danger: bool,
}

impl MenuItem {
    /// True for a line dividing groups of items, which nothing chooses.
    pub fn is_separator(&self) -> bool {
        self.label.is_empty() && self.action.is_none() && self.submenu.is_empty()
    }
}

/// The line between two groups of items.
const SEPARATOR: MenuItem = MenuItem {
    label: String::new(),
    action: None,
    submenu: Vec::new(),
    key_hint: None,
    danger: false,
};

fn leaf(view: &ClientView, label: &str, action: Action) -> MenuItem {
    MenuItem {
        label: label.into(),
        action: Some(action),
        submenu: Vec::new(),
        key_hint: hint(view, action),
        danger: false,
    }
}

/// The key a menu shows for `action`: on a Mac, a cmd key when one is
/// bound, as the Mac writes it (`⌘D`); else the first key.
fn hint(view: &ClientView, action: Action) -> Option<String> {
    let keys = view.keymap.keys_for(action);
    keys.iter()
        .filter(|_| view.mac_keys)
        .find_map(|key| crate::keymap::mac_name(key))
        .or_else(|| keys.into_iter().next())
}

/// An item that closes or removes something.
fn risky(view: &ClientView, label: &str, action: Action) -> MenuItem {
    MenuItem {
        danger: true,
        ..leaf(view, label, action)
    }
}

/// A submenu item, or nothing when it would be empty.
fn submenu(label: &str, items: Vec<MenuItem>) -> Option<MenuItem> {
    (!items.is_empty()).then(|| MenuItem {
        label: format!("{label} ›"),
        action: None,
        submenu: items,
        key_hint: None,
        danger: false,
    })
}

/// The items that are there, without separators at either end or two in
/// a row.
fn tidy(items: impl IntoIterator<Item = Option<MenuItem>>) -> Vec<MenuItem> {
    let mut out: Vec<MenuItem> = Vec::new();
    for item in items.into_iter().flatten() {
        let after_separator = out.last().is_none_or(MenuItem::is_separator);
        if !(item.is_separator() && after_separator) {
            out.push(item);
        }
    }
    if out.last().is_some_and(MenuItem::is_separator) {
        out.pop();
    }
    out
}

/// The item `from` steps to, down or up, past separators and round the
/// ends.
pub fn step(items: &[MenuItem], from: usize, down: bool) -> usize {
    let len = items.len().max(1);
    (1..=len)
        .map(|k| {
            if down {
                (from + k) % len
            } else {
                (from + len - k % len) % len
            }
        })
        .find(|i| !items.get(*i).is_some_and(MenuItem::is_separator))
        .unwrap_or(from)
}

/// Other workspaces as menu items running `make`: those on `except`'s
/// machine, since panes and tabs cannot move between machines.
pub(crate) fn other_workspaces(
    view: &ClientView,
    except: Option<WorkspaceId>,
    make: impl Fn(WorkspaceId) -> Action,
) -> Vec<MenuItem> {
    let machine = except.and_then(|ws| view.machine_of.get(&ws));
    view.model
        .workspace_order
        .iter()
        .filter(|w| Some(**w) != except)
        .filter(|w| machine.is_none() || view.machine_of.get(*w) == machine)
        .filter_map(|w| view.model.workspaces.get(w))
        .map(|w| leaf(view, &w.label, make(w.id)))
        .collect()
}

/// A workspace's other tabs as menu items running `make`.
pub(crate) fn other_tabs(
    view: &ClientView,
    workspace: WorkspaceId,
    except: TabId,
    make: impl Fn(TabId) -> Action,
) -> Vec<MenuItem> {
    let Some(ws) = view.model.workspaces.get(&workspace) else {
        return Vec::new();
    };
    ws.tabs
        .iter()
        .enumerate()
        .filter(|(_, t)| **t != except)
        .filter_map(|(i, t)| {
            let tab = view.model.tabs.get(t)?;
            let name = tab.label.clone().unwrap_or_else(|| {
                tab.layout
                    .panes()
                    .first()
                    .map(|p| view.pane_label(*p))
                    .unwrap_or_default()
            });
            Some(leaf(view, &format!("{} {name}", i + 1), make(*t)))
        })
        .collect()
}

/// The menu for `target`: its name first, then arranging, then state, and
/// the items that close or remove something last.
pub fn items(view: &ClientView, target: MenuTarget) -> Vec<MenuItem> {
    match target {
        MenuTarget::Machine(index) => {
            let Some(machine) = view.machines.get(index) else {
                return Vec::new();
            };
            // A machine the window has not reached shows no projects yet:
            // its menu still offers to try it now.
            let ws = crate::navigator::machine_workspace(view, &machine.name);
            let trying = machine.state.retryable();
            tidy([
                trying.then(|| leaf(view, "Try now", Action::TryMachine(index))),
                trying.then_some(SEPARATOR),
                ws.map(|_| leaf(view, "Add project…", Action::AddProject)),
                ws.map(|_| leaf(view, "Clone repository…", Action::CloneProject)),
                view.can_add_machines
                    .then(|| leaf(view, "Add machine…", Action::AddMachine)),
            ])
        }
        MenuTarget::Group(id) => group_items(view, id),
        MenuTarget::Workspace(ws) => {
            // From the daemon the workspace is on, as its folder may not be
            // on this machine.
            let linked = view.model.git.get(&ws).is_some_and(|git| git.linked);
            // Every machine it can start on: its checkout there, or a
            // copy cloned there.
            let head = crate::projects::head_of(view, ws);
            let elsewhere: Vec<MenuItem> = view
                .machines
                .iter()
                .enumerate()
                .filter(|_| view.machines.len() > 1)
                .filter_map(|(i, m)| {
                    let label = match crate::projects::place_on(view, head, m) {
                        crate::projects::Place::Open(_) => m.name.clone(),
                        crate::projects::Place::Clone { .. } => {
                            format!("{} (copy it there)", m.name)
                        }
                        crate::projects::Place::Not(_) => return None,
                    };
                    Some(leaf(view, &label, Action::NewChatInOn(head, i)))
                })
                .collect();
            // Its actions from `[projects]`, which run in it once it shows.
            let run: Vec<MenuItem> = crate::control::custom::project_actions(view, ws)
                .1
                .iter()
                .zip(0u16..)
                .map(|(a, i)| leaf(view, &a.name, Action::RunProjectAction(i)))
                .collect();
            tidy([
                Some(leaf(view, "New chat", Action::NewChatIn(ws))),
                submenu("New chat on", elsewhere),
                submenu("Run", run),
                Some(leaf(view, "New worktree…", Action::NewWorktree)),
                Some(SEPARATOR),
                Some(leaf(view, "Rename…", Action::RenameWorkspace)),
                Some(leaf(view, "Copy path", Action::CopyPath)),
                Some(SEPARATOR),
                linked.then(|| risky(view, "Remove worktree", Action::RemoveWorktree)),
                Some(risky(view, "Close project", Action::CloseWorkspace)),
            ])
        }
        MenuTarget::Tab(tab) => {
            let Some(ws) = view.model.tabs.get(&tab).map(|t| t.workspace) else {
                return Vec::new();
            };
            tidy([
                Some(leaf(view, "Rename…", Action::RenameTab)),
                Some(leaf(view, "New tab", Action::NewTab)),
                Some(SEPARATOR),
                submenu(
                    "Move to project",
                    other_workspaces(view, Some(ws), Action::MoveTabTo),
                ),
                submenu("Join into tab", other_tabs(view, ws, tab, Action::JoinTab)),
                Some(SEPARATOR),
                Some(risky(view, "Close tab", Action::CloseTab)),
            ])
        }
        MenuTarget::TabBar => tidy([
            Some(leaf(view, "New tab", Action::NewTab)),
            Some(leaf(view, "Go to tab…", Action::TabPicker)),
        ]),
        MenuTarget::Pane(pane) => pane_items(view, pane),
        MenuTarget::Filter => filter_items(view),
        MenuTarget::PrMergeMethods(pane) => pr_merge_method_items(view, pane),
        MenuTarget::PrActions(pane) => pr_action_items(view, pane),
        MenuTarget::Archived(session) => tidy([
            Some(leaf(view, "Unarchive", Action::UnarchiveSession(session))),
            Some(SEPARATOR),
            Some(risky(
                view,
                "Delete record",
                Action::DeleteArchived(session),
            )),
        ]),
        MenuTarget::Global => tidy([
            Some(leaf(view, "Settings", Action::Settings)),
            Some(leaf(view, "Keybinds", Action::Help)),
            Some(leaf(view, "All commands", Action::CommandPalette)),
            Some(leaf(view, "Reload config", Action::ReloadConfig)),
            Some(leaf(
                view,
                if view.tab_bar {
                    "Hide tabs"
                } else {
                    "Show tabs"
                },
                Action::ToggleTabBar,
            )),
            Some(SEPARATOR),
            Some(leaf(view, "Detach", Action::Detach)),
            Some(leaf(view, "Quit and forget window", Action::Forget)),
        ]),
    }
}

/// The filter menu: which agents show, with their counts; the machine,
/// when several show; and the project. A check marks each choice in use.
fn filter_items(view: &ClientView) -> Vec<MenuItem> {
    use crate::navigator::{Narrow, filter_counts, only_machine, only_project};
    use termada_proto::attention::Filter;
    let pick = |on: bool, label: String, narrow: Narrow| MenuItem {
        label: format!("{} {label}", if on { "✓" } else { " " }),
        action: Some(Action::Narrow(narrow)),
        submenu: Vec::new(),
        key_hint: None,
        danger: false,
    };
    let [all, needs, working] = filter_counts(view, view.now_ms);
    let agents = [
        (Filter::All, format!("All agents {all}")),
        (Filter::NeedsYou, format!("Needs you {needs}")),
        (Filter::Working, format!("Working {working}")),
    ]
    .map(|(f, label)| Some(pick(view.nav.filter == f, label, Narrow::Agents(f))));
    // Each machine by its first workspace, in the spaces order.
    let mut machines: Vec<(&String, WorkspaceId)> = Vec::new();
    for ws in &view.model.workspace_order {
        if let Some(m) = view.machine_of.get(ws)
            && !machines.iter().any(|(n, _)| *n == m)
        {
            machines.push((m, *ws));
        }
    }
    let machine = only_machine(view);
    let machine_items: Vec<Option<MenuItem>> = if machines.len() > 1 {
        std::iter::once(pick(
            machine.is_none(),
            "All machines".into(),
            Narrow::Machine(None),
        ))
        .chain(machines.iter().map(|(name, ws)| {
            pick(
                machine == Some(*name),
                (*name).clone(),
                Narrow::Machine(Some(*ws)),
            )
        }))
        .map(Some)
        .collect()
    } else {
        Vec::new()
    };
    let project = only_project(view);
    let projects: Vec<MenuItem> = std::iter::once(pick(
        project.is_none(),
        "All projects".into(),
        Narrow::Project(None),
    ))
    .chain(crate::projects::families(view).iter().filter_map(|family| {
        let w = view.model.workspaces.get(family.first()?)?;
        let label = match view.machine_of.get(&w.id) {
            Some(m) => format!("{} · {m}", w.label),
            None => w.label.clone(),
        };
        let on = project.is_some_and(|p| family.contains(&p));
        Some(pick(on, label, Narrow::Project(Some(w.id))))
    }))
    .collect();
    let project_label = project
        .and_then(|p| view.model.workspaces.get(&p))
        .map_or("Project".into(), |w| format!("Project: {}", w.label));
    tidy(
        agents
            .into_iter()
            .chain([Some(SEPARATOR)])
            .chain(machine_items)
            .chain([Some(SEPARATOR), submenu(&project_label, projects)]),
    )
}

/// `items` with `prefix` before each label, to tell tabs from projects in
/// one list.
fn named(prefix: &str, items: Vec<MenuItem>) -> impl Iterator<Item = Option<MenuItem>> {
    items.into_iter().map(move |i| {
        Some(MenuItem {
            label: format!("{prefix} {}", i.label),
            ..i
        })
    })
}

/// Where a pane can go: a new or other tab, a new or other project, or
/// the focused pane's place.
fn move_items(view: &ClientView, pane: PaneId) -> Vec<MenuItem> {
    let Some(p) = view.model.panes.get(&pane) else {
        return Vec::new();
    };
    let ws = view.model.tabs.get(&p.tab).map(|t| t.workspace);
    let alone = view
        .model
        .tabs
        .get(&p.tab)
        .is_some_and(|t| t.layout.panes().len() == 1);
    let focused = view.focused().filter(|f| {
        *f != pane
            && view
                .tab()
                .is_some_and(|t| t.layout.contains(*f) && t.id == p.tab)
    });
    let tabs = ws
        .map(|ws| other_tabs(view, ws, p.tab, |t| Action::MovePane(MoveTarget::Tab(t))))
        .unwrap_or_default();
    let projects = other_workspaces(view, ws, |w| Action::MovePane(MoveTarget::Workspace(w)));
    let mut out =
        vec![(!alone).then(|| leaf(view, "New tab", Action::MovePane(MoveTarget::NewTab)))];
    out.extend(named("Tab", tabs));
    out.push(Some(SEPARATOR));
    out.push(Some(leaf(
        view,
        "New project here",
        Action::MovePane(MoveTarget::NewWorkspace),
    )));
    out.extend(named("Project", projects));
    out.push(Some(SEPARATOR));
    out.push(focused.map(|f| leaf(view, "Swap with focused pane", Action::SwapWith(f))));
    tidy(out)
}

/// The groups chat `session` can go in, and the way out of its own.
fn join_items(view: &ClientView, session: &Session) -> Vec<MenuItem> {
    let own = session.group.as_ref().map(|g| g.id);
    let mut out = vec![Some(leaf(
        view,
        "New group…",
        Action::Group(GroupAction::New),
    ))];
    out.extend(
        crate::navigator::groups(view)
            .into_iter()
            .filter(|g| Some(g.id) != own)
            .map(|g| Some(leaf(view, &g.name, Action::Group(GroupAction::Join(g.id))))),
    );
    out.push(Some(SEPARATOR));
    out.push(own.map(|_| leaf(view, "Take out of group", Action::Group(GroupAction::Leave))));
    tidy(out)
}

/// What a group's heading offers: each acts on all its chats.
fn group_items(view: &ClientView, id: termada_proto::GroupId) -> Vec<MenuItem> {
    let act = |label: &str, change| Some(leaf(view, label, Action::Group(change)));
    let all = |of: fn(&Session) -> bool| crate::navigator::group_chats(view, id).all(of);
    let snoozed =
        crate::navigator::group_chats(view, id).all(|s| rank(s, view.now_ms) == Attention::Snoozed);
    tidy([
        act("Rename group…", GroupAction::Rename(id)),
        Some(SEPARATOR),
        act(
            if all(|s| s.pinned) {
                "Unpin all"
            } else {
                "Pin all to top"
            },
            GroupAction::Pin(id),
        ),
        act("Settle all", GroupAction::Settle(id)),
        if snoozed {
            act("End snooze", GroupAction::Snooze(id, Snooze::Off))
        } else {
            act(
                "Snooze all until needed",
                GroupAction::Snooze(id, Snooze::UntilNeeded),
            )
        },
        Some(SEPARATOR),
        act("Ungroup", GroupAction::Ungroup(id)),
    ])
}

fn pane_items(view: &ClientView, pane: PaneId) -> Vec<MenuItem> {
    let Some(p) = view.model.panes.get(&pane) else {
        return Vec::new();
    };
    let session = view.model.session_in(pane).filter(|s| s.agent.is_some());
    let snoozed = session.is_some_and(|s| rank(s, view.now_ms) == Attention::Snoozed);
    let pinned = session.is_some_and(|s| s.pinned);
    let settled = session.is_some_and(|s| s.settled);
    let zoomed = view.zoomed && view.focused() == Some(pane);
    let split = view
        .model
        .tabs
        .get(&p.tab)
        .is_some_and(|t| t.layout.panes().len() > 1);
    let off_screen = crate::control::closes_off_screen(view, pane);
    // A chat of this project on another screen can join the one shown.
    let open_beside = session.and(view.focused()).filter(|f| {
        let tab = |p: &PaneId| view.model.panes.get(p).map(|p| p.tab);
        let ws = |p: &PaneId| {
            tab(p)
                .and_then(|t| view.model.tabs.get(&t))
                .map(|t| t.workspace)
        };
        tab(f) != Some(p.tab) && ws(f).is_some() && ws(f) == ws(&pane)
    });
    let snooze = session.and_then(|_| {
        if snoozed {
            Some(leaf(view, "End snooze", Action::SnoozeSession(Snooze::Off)))
        } else {
            submenu(
                "Snooze",
                vec![
                    leaf(view, "For 1 hour", Action::SnoozeSession(Snooze::Hour)),
                    leaf(
                        view,
                        "Until it needs you",
                        Action::SnoozeSession(Snooze::UntilNeeded),
                    ),
                ],
            )
        }
    });
    let agent = session.and_then(|s| {
        let kind = s.agent.as_deref()?;
        submenu(
            "Agent",
            tidy([
                termada_agents::mode_key(kind)
                    .map(|_| leaf(view, "Switch mode", Action::SwitchMode)),
                s.agent_session_id
                    .as_deref()
                    .and_then(|id| termada_agents::resume::fork_argv(kind, id))
                    .map(|_| leaf(view, "Fork", Action::ForkSession)),
                termada_agents::resume::fresh_argv(kind)
                    .map(|_| leaf(view, "Start fresh", Action::StartFresh)),
            ]),
        )
    });
    let hand_off = session
        .filter(|s| crate::new_chat::can_hand_off(view, s))
        .map(|_| leaf(view, "Hand off to…", Action::HandOff));
    // The last turn's files back as they were, or again as it left them.
    let undo = session
        .and_then(|s| view.model.turns_of(s.id).first().copied())
        .filter(|t| t.ended_ms.is_some() || t.restored.is_some())
        .map(|t| {
            let verb = if t.restored.is_some() { "Redo" } else { "Undo" };
            leaf(view, &format!("{verb} turn {}", t.number), Action::UndoTurn)
        });
    let terminal = submenu(
        "Terminal",
        vec![
            leaf(view, "Clear", Action::ClearPane),
            leaf(view, "Copy mode", Action::CopyMode),
            leaf(view, "Edit scrollback", Action::EditScrollback),
            leaf(
                view,
                if p.pinned_size.is_some() {
                    "Stop keeping this size"
                } else {
                    "Keep this size"
                },
                Action::PinPaneSize,
            ),
        ],
    );
    // The plugin actions for a pane, and for its selected text while it
    // has some.
    let selected = crate::plugin_actions::selected_text(view).is_some_and(|(p, _)| p == pane);
    let plugins = submenu(
        "Plugins",
        crate::plugin_actions::offered(view)
            .iter()
            .zip(0u16..)
            .filter(|(o, _)| {
                use termada_proto::plugin::PluginActionContext as C;
                o.offered_in(C::Pane) || selected && o.offered_in(C::Selection)
            })
            .map(|(o, i)| {
                leaf(
                    view,
                    &o.action.title,
                    Action::PluginAction(i, crate::plugin_actions::Source::PaneMenu),
                )
            })
            .collect(),
    );
    // The sidebar lists a worktree's chats under its project, so what is
    // done to the worktree itself is here.
    let worktree = view
        .model
        .workspace_of(pane)
        .filter(|ws| view.model.git.get(ws).is_some_and(|git| git.linked))
        .and_then(|ws| {
            submenu(
                "Worktree",
                vec![
                    leaf(view, "New chat", Action::NewChatIn(ws)),
                    leaf(view, "Copy path", Action::CopyPath),
                    risky(view, "Remove worktree", Action::RemoveWorktree),
                    risky(view, "Close worktree", Action::CloseWorkspace),
                ],
            )
        });
    tidy([
        Some(leaf(view, "Rename…", Action::RenamePane)),
        Some(leaf(view, "Rename project…", Action::RenameWorkspace)),
        open_beside.map(|onto| leaf(view, "Open beside", Action::OpenBeside(pane, onto))),
        Some(SEPARATOR),
        Some(leaf(view, "Split right", Action::SplitVertical)),
        Some(leaf(view, "Split down", Action::SplitHorizontal)),
        Some(leaf(view, "New pane with…", Action::NewPaneWith)),
        split.then(|| leaf(view, "Flip split", Action::FlipSplit)),
        Some(leaf(
            view,
            if zoomed { "Unzoom" } else { "Zoom" },
            Action::Zoom,
        )),
        submenu("Move to", move_items(view, pane)),
        worktree,
        Some(SEPARATOR),
        session.map(|_| {
            leaf(
                view,
                if pinned { "Unpin" } else { "Pin to top" },
                Action::PinSession,
            )
        }),
        session.map(|_| {
            leaf(
                view,
                if settled { "Unsettle" } else { "Settle" },
                Action::SettleSession,
            )
        }),
        snooze,
        session.and_then(|s| submenu("Group", join_items(view, s))),
        p.lead
            .is_some()
            .then(|| leaf(view, "Detach from lead", Action::DetachWorker)),
        undo,
        hand_off,
        agent,
        terminal,
        plugins,
        Some(SEPARATOR),
        session.map(|_| risky(view, "Archive", Action::ArchiveSession)),
        // A chat that cannot leave the screen running has End chat alone.
        if off_screen {
            Some(leaf(view, "Close (keeps running)", Action::ClosePane))
        } else {
            session
                .is_none()
                .then(|| risky(view, "Close", Action::ClosePane))
        },
        session.map(|_| risky(view, "End chat", Action::EndChat)),
    ])
}

/// Points focus at `target`, so the action that follows acts on it.
pub fn point_at(view: &mut ClientView, target: MenuTarget) {
    match target {
        MenuTarget::Workspace(ws) => view.show_workspace(ws),
        MenuTarget::Tab(tab) => view.show_tab(tab),
        MenuTarget::Pane(pane) => view.reveal(pane),
        // Add project opens on the machine the focused workspace is on.
        MenuTarget::Machine(index) => {
            if let Some(ws) = view
                .machines
                .get(index)
                .and_then(|m| crate::navigator::machine_workspace(view, &m.name))
            {
                view.show_workspace(ws);
            }
        }
        MenuTarget::Archived(_)
        | MenuTarget::Group(_)
        | MenuTarget::Global
        | MenuTarget::TabBar
        | MenuTarget::Filter
        | MenuTarget::PrMergeMethods(_)
        | MenuTarget::PrActions(_) => {}
    }
}

/// Menu items for the PR Preview split merge-method dropdown (`▾`).
fn pr_merge_method_items(view: &ClientView, pane: PaneId) -> Vec<MenuItem> {
    let Some(panel) = view.panel().filter(|p| p.pane == pane) else {
        return Vec::new();
    };
    let Some(pr) = crate::draw::panel::pr::current_reply(view, panel).and_then(|r| r.pr.as_ref())
    else {
        return Vec::new();
    };
    let selected = crate::panel::selected_merge_method(pr, view.last_pr_merge_method);
    let mut items: Vec<Option<MenuItem>> = crate::panel::allowed_methods(pr)
        .into_iter()
        .map(|method| {
            let mark = if method == selected { "✓" } else { " " };
            Some(leaf(
                view,
                &format!("{mark} {}", method.label()),
                Action::PrSetMergeMethod(method),
            ))
        })
        .collect();
    if pr.auto_merge.is_some() {
        items.push(Some(SEPARATOR));
        items.push(Some(leaf(
            view,
            "Disable auto-merge",
            Action::PrLifecycle(termada_proto::PrLifecycleAction::DisableAutoMerge),
        )));
    } else if pr.auto_merge_allowed {
        items.push(Some(SEPARATOR));
        items.push(Some(leaf(view, "Enable auto-merge…", Action::PrAutoMerge)));
    }
    tidy(items)
}

/// Menu items for the PR Preview overflow actions button (`⋯`).
fn pr_action_items(view: &ClientView, pane: PaneId) -> Vec<MenuItem> {
    use termada_proto::PrLifecycleAction as A;
    let Some(panel) = view.panel().filter(|p| p.pane == pane) else {
        return Vec::new();
    };
    let Some(pr) = crate::draw::panel::pr::current_reply(view, panel).and_then(|r| r.pr.as_ref())
    else {
        return Vec::new();
    };
    let open = pr.state == "OPEN";
    let conflicting = pr.mergeable.as_deref() == Some("CONFLICTING");
    let behind = pr.merge_state.as_deref() == Some("BEHIND");
    let has_agent = crate::draw::panel::pr::pane_has_agent(view, pane);
    let is_branch_pr = view
        .facts
        .get(&pane)
        .and_then(|facts| facts.pull_request.reply.as_ref())
        .and_then(|r| r.pr.as_ref())
        .is_some_and(|bpr| crate::draw::panel::pr::same_pr_url(&bpr.url, &pr.url));
    let tracked = !is_branch_pr
        && view.model.session_in(pane).is_some_and(|s| {
            s.prs
                .iter()
                .any(|known| crate::draw::panel::pr::same_pr_url(&known.url, &pr.url))
        });
    tidy([
        (open && pr.draft).then(|| leaf(view, "Ready for review", Action::PrLifecycle(A::Ready))),
        (open && !pr.draft).then(|| {
            leaf(
                view,
                "Convert to draft",
                Action::PrLifecycle(A::ConvertToDraft),
            )
        }),
        (open && behind).then(|| leaf(view, "Update branch", Action::PrLifecycle(A::UpdateBranch))),
        (open && pr.auto_merge.is_some()).then(|| {
            leaf(
                view,
                "Disable auto-merge",
                Action::PrLifecycle(A::DisableAutoMerge),
            )
        }),
        (open && pr.auto_merge.is_none() && pr.auto_merge_allowed && !pr.draft && !conflicting)
            .then(|| leaf(view, "Enable auto-merge…", Action::PrAutoMerge)),
        (open && conflicting && has_agent).then(|| {
            leaf(
                view,
                "Ask agent to resolve conflicts",
                Action::PrResolveConflicts,
            )
        }),
        Some(SEPARATOR),
        Some(leaf(view, "Copy pull request URL", Action::PrCopyUrl)),
        Some(leaf(view, "Open on GitHub ↗", Action::PrOpenBrowser)),
        Some(SEPARATOR),
        tracked.then(|| leaf(view, "Remove from chat", Action::PrRemoveFromChat)),
        open.then(|| risky(view, "Close pull request", Action::PrLifecycle(A::Close))),
        (pr.state == "CLOSED")
            .then(|| leaf(view, "Reopen pull request", Action::PrLifecycle(A::Reopen))),
    ])
}

/// What a drag picked up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragSource {
    /// A session row, by its pane.
    Session(PaneId),
    /// A tab chip.
    Tab(TabId),
    /// A workspace heading.
    Workspace(WorkspaceId),
}

impl DragSource {
    /// The menu target the same thing has, for pointing focus at it.
    pub fn target(self) -> MenuTarget {
        match self {
            Self::Session(p) => MenuTarget::Pane(p),
            Self::Tab(t) => MenuTarget::Tab(t),
            Self::Workspace(w) => MenuTarget::Workspace(w),
        }
    }
}

/// Where a drag was released.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropTarget {
    /// A tab chip.
    Tab(TabId),
    /// A workspace heading.
    Workspace(WorkspaceId),
    /// The `+` at the end of the tab line.
    NewTab,
    /// A section's heading.
    Section(Section),
    /// A group's heading, or one of its chats.
    Group(termada_proto::GroupId),
    /// A shown pane, and the edge whose fifth of it the mouse is in;
    /// `None` is the middle. See [`pane_drop`].
    Pane {
        /// The pane under the mouse.
        pane: PaneId,
        /// Its edge the mouse is near.
        side: Option<Direction>,
    },
}

/// What dropping a pane on another does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneDrop {
    /// The two trade places.
    Swap,
    /// The dropped pane goes beside the other, on this side.
    Beside(Direction),
}

/// What dropping `pane` on `onto`, near its `side`, does: an edge puts it
/// beside `onto` there; the middle trades places in one tab and puts a
/// pane from another tab on the right. `None` when it is `onto`.
pub fn pane_drop(
    view: &ClientView,
    pane: PaneId,
    onto: PaneId,
    side: Option<Direction>,
) -> Option<PaneDrop> {
    let tab = |p| view.model.panes.get(&p).map(|p| p.tab);
    (pane != onto).then(|| match side {
        Some(side) => PaneDrop::Beside(side),
        None if tab(pane) == tab(onto) => PaneDrop::Swap,
        None => PaneDrop::Beside(Direction::Right),
    })
}

/// Where `x` sits in `list`, as a protocol index.
fn index_of<T: PartialEq>(list: &[T], x: T) -> Option<u32> {
    list.iter()
        .position(|y| *y == x)
        .and_then(|i| u32::try_from(i).ok())
}

/// What dropping `from` onto `onto` does, if anything; it runs after focus
/// points at `from`. A pane dropped on a pane moves without taking focus
/// there first; see [`pane_drop`].
pub fn drop_action(view: &ClientView, from: DragSource, onto: DropTarget) -> Option<Action> {
    match (from, onto) {
        (DragSource::Session(pane), DropTarget::Tab(tab)) => {
            let own = view.model.panes.get(&pane)?.tab;
            (own != tab).then_some(Action::MovePane(MoveTarget::Tab(tab)))
        }
        (DragSource::Session(_), DropTarget::Workspace(ws)) => {
            Some(Action::MovePane(MoveTarget::Workspace(ws)))
        }
        (DragSource::Session(_), DropTarget::NewTab) => Some(Action::MovePane(MoveTarget::NewTab)),
        // Onto Settled settles the chat; a settled one onto Idle comes back.
        (DragSource::Session(pane), DropTarget::Section(section)) => {
            let settled = view.model.session_in(pane)?.settled;
            let wanted = match section {
                Section::Settled => true,
                Section::Active => false,
                _ => return None,
            };
            (settled != wanted).then_some(Action::SettleSession)
        }
        (DragSource::Session(pane), DropTarget::Group(id)) => {
            let own = view.model.session_in(pane)?.group.as_ref().map(|g| g.id);
            (own != Some(id)).then_some(Action::Group(GroupAction::Join(id)))
        }
        (DragSource::Tab(tab), DropTarget::Tab(other)) if tab != other => {
            let ws = view.model.tabs.get(&tab)?.workspace;
            let tabs = &view.model.workspaces.get(&ws)?.tabs;
            index_of(tabs, other).map(Action::PlaceTab)
        }
        (DragSource::Tab(tab), DropTarget::Workspace(ws)) => {
            (view.model.tabs.get(&tab)?.workspace != ws).then_some(Action::MoveTabTo(ws))
        }
        (DragSource::Workspace(ws), DropTarget::Workspace(other)) if ws != other => {
            index_of(&view.model.workspace_order, other).map(Action::PlaceWorkspace)
        }
        _ => None,
    }
}
