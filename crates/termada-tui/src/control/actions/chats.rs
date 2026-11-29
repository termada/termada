//! Actions on workspaces, projects, machines and worktrees.

use crate::control::*;

/// Runs an action `dispatch` routes here.
pub(in crate::control) fn run(view: &mut ClientView, action: Action) -> Vec<Effect> {
    let ws = view.workspace;
    match action {
        Action::NewWorkspace => {
            if !view.config.config.ui.prompt_new_workspace_name {
                return vec![new_workspace(view, None)];
            }
            view.prompt = Some(Prompt::Text {
                target: TextTarget::NewWorkspace,
                text: String::new(),
                at: None,
            });
        }
        Action::RenameWorkspace => {
            if let Some(ws) = ws.and_then(|w| view.model.workspaces.get(&w)) {
                view.prompt = Some(Prompt::Text {
                    target: TextTarget::Workspace(ws.id),
                    text: ws.label.clone(),
                    at: None,
                });
            }
        }
        Action::CloseWorkspace => {
            if let Some(ws) = ws.and_then(|w| view.model.workspaces.get(&w)) {
                let panes = ws
                    .tabs
                    .iter()
                    .filter_map(|t| view.model.tabs.get(t))
                    .map(|t| t.layout.panes().len())
                    .sum::<usize>();
                if !view.config.config.ui.confirm_close {
                    return confirmed(Confirmed::CloseWorkspace(ws.id));
                }
                view.prompt = Some(Prompt::Confirm {
                    question: format!("close project {} and its {panes} pane(s)?", ws.label),
                    on_yes: Confirmed::CloseWorkspace(ws.id),
                });
            }
        }
        Action::NewChat | Action::CloneProject => return new_chat::open(view, ""),
        Action::AddProject => return new_chat::open(view, "~/"),
        Action::NewChatIn(on) => return new_chat::start_in(view, on, None),
        Action::NewChatInOn(on, machine) => return new_chat::start_in(view, on, Some(machine)),
        Action::AddMachine => return new_chat::open_add(view),
        Action::CopyPath => {
            if let Some(w) = ws.and_then(|w| view.model.workspaces.get(&w)) {
                let path = w.cwd.display().to_string();
                view.tell(format!("copied {path}"));
                return vec![Effect::Clipboard(path)];
            }
        }
        Action::Narrow(narrow) => navigator::narrow(view, narrow),
        Action::TryMachine(index) => return vec![Effect::TryMachine(index)],
        Action::FoldMachine(on) => {
            if let Some(name) = view.machine_of.get(&on).cloned()
                && !view.nav.machines_toggled.remove(&name)
            {
                view.nav.machines_toggled.insert(name);
            }
        }
        Action::NewWorktree => {
            if let Some(ws) = ws {
                view.prompt = Some(Prompt::Text {
                    target: TextTarget::NewWorktree(ws),
                    text: String::new(),
                    at: None,
                });
            }
        }
        Action::RemoveWorktree => {
            if let Some(ws) = ws.and_then(|w| view.model.workspaces.get(&w)) {
                view.prompt = Some(Prompt::Confirm {
                    question: format!(
                        "close project {} and remove its checkout {}? (the branch stays)",
                        ws.label,
                        ws.cwd.display()
                    ),
                    on_yes: Confirmed::RemoveWorktree(ws.id),
                });
            }
        }
        Action::WorkspacePicker => {
            let at = ws
                .and_then(|w| view.model.workspace_order.iter().position(|x| *x == w))
                .unwrap_or(0);
            view.overlay = Some(Overlay::Picker(at));
        }
        Action::NavigateWorkspace(step) => {
            let order = &view.model.workspace_order;
            if let Some(next) = ws
                .and_then(|w| order.iter().position(|x| *x == w))
                .and_then(|i| step_index(i, order.len(), step))
                .and_then(|i| order.get(i).copied())
            {
                view.show_workspace(next);
            }
        }
        Action::SwitchWorkspace(n) => {
            if let Some(next) = usize::from(n)
                .checked_sub(1)
                .and_then(|i| view.model.workspace_order.get(i).copied())
            {
                view.show_workspace(next);
            }
        }
        Action::ShowProject(ws) => view.show_workspace(ws),
        Action::PlaceWorkspace(index) => {
            if let Some(id) = ws {
                return command(Command::WorkspaceMove { id, index }, After::Nothing);
            }
        }
        // `dispatch` names every action, so none is lost here.
        _ => {}
    }
    Vec::new()
}
