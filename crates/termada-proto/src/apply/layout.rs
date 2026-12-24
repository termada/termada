//! How events change the window's shape: workspaces, tabs and panes.

use super::*;

impl Model {
    /// Applies an event `Model::apply` routes here.
    pub(super) fn apply_layout(&mut self, event: &Event) {
        match event {
            Event::WorkspaceCreated { workspace } => {
                self.workspace_order.push(workspace.id);
                self.workspaces.insert(workspace.id, workspace.clone());
            }
            Event::WorkspaceRenamed { id, label } => {
                if let Some(ws) = self.workspaces.get_mut(id) {
                    ws.label.clone_from(label);
                }
            }
            Event::WorkspaceClosed { id } => {
                self.git.remove(id);
                self.workspaces.remove(id);
                self.workspace_order.retain(|w| w != id);
            }
            Event::TabCreated { tab } => {
                if let Some(ws) = self.workspaces.get_mut(&tab.workspace) {
                    ws.tabs.push(tab.id);
                }
                self.tabs.insert(tab.id, tab.clone());
            }
            Event::TabRenamed { id, label } => {
                if let Some(t) = self.tabs.get_mut(id) {
                    t.label.clone_from(label);
                }
            }
            Event::TabClosed { id } => {
                if let Some(t) = self.tabs.remove(id)
                    && let Some(ws) = self.workspaces.get_mut(&t.workspace)
                {
                    ws.tabs.retain(|x| x != id);
                }
            }
            Event::LayoutChanged { tab, layout } => {
                if let Some(t) = self.tabs.get_mut(tab) {
                    t.layout = layout.clone();
                }
            }
            Event::PaneMoved { pane, tab } => {
                if let Some(p) = self.panes.get_mut(pane) {
                    p.tab = *tab;
                }
            }
            Event::TabMoved {
                tab,
                workspace,
                index,
            } => {
                let Some(t) = self.tabs.get_mut(tab) else {
                    return;
                };
                let from = std::mem::replace(&mut t.workspace, *workspace);
                if let Some(ws) = self.workspaces.get_mut(&from) {
                    ws.tabs.retain(|x| x != tab);
                }
                if let Some(ws) = self.workspaces.get_mut(workspace) {
                    insert_at(&mut ws.tabs, *tab, *index);
                }
            }
            Event::WorkspacesReordered { order } => {
                // Workspaces made or closed since keep their places.
                let mut placed: Vec<crate::WorkspaceId> = order
                    .iter()
                    .filter(|w| self.workspace_order.contains(w))
                    .copied()
                    .collect();
                placed.extend(self.workspace_order.iter().filter(|w| !order.contains(w)));
                self.workspace_order = placed;
            }
            Event::WorkspaceMoved { id, index } => {
                if self.workspace_order.contains(id) {
                    self.workspace_order.retain(|w| w != id);
                    insert_at(&mut self.workspace_order, *id, *index);
                }
            }
            Event::PaneCreated { pane, session } => {
                self.panes.insert(pane.id, pane.clone());
                self.sessions.insert(session.id, session.clone());
            }
            Event::PaneStarted { pane, child_pid } => {
                // A start report can arrive after a fast exit; it never revives a pane.
                if let Some(p) = self.panes.get_mut(pane)
                    && !matches!(p.status, PaneStatus::Exited { .. })
                {
                    p.status = PaneStatus::Running {
                        child_pid: *child_pid,
                    };
                }
            }
            Event::PaneExited { pane, code, reason } => {
                if let Some(p) = self.panes.get_mut(pane) {
                    p.status = PaneStatus::Exited {
                        code: *code,
                        reason: *reason,
                    };
                    // Its subagents ended with it.
                    if let Some(s) = self.sessions.get_mut(&p.session) {
                        s.subagents.clear();
                    }
                }
            }
            Event::PaneRestarted { pane, argv, .. } => {
                if let Some(p) = self.panes.get_mut(pane) {
                    p.argv.clone_from(argv);
                    p.status = PaneStatus::Starting;
                    // The program starts over: what it was doing no longer
                    // holds, but the conversation it resumes does.
                    if let Some(s) = self.sessions.get_mut(&p.session) {
                        s.activity = AgentState::Unknown;
                        s.pending = None;
                        s.state_source = StateSource::None;
                        s.report_source = None;
                        s.finished_unseen = false;
                        s.not_saving = false;
                        s.saving_turned_on = false;
                        s.asleep = false;
                        s.wakes_itself = None;
                    }
                }
            }
            Event::PaneClosed { pane } => {
                self.pane_git.remove(pane);
                if let Some(p) = self.panes.remove(pane) {
                    self.sessions.remove(&p.session);
                }
            }
            Event::PaneRenamed { pane, label } => {
                if let Some(p) = self.panes.get_mut(pane) {
                    p.label.clone_from(label);
                }
            }
            Event::PaneRightClick { pane, to_program } => {
                if let Some(p) = self.panes.get_mut(pane) {
                    p.right_click_to_program = *to_program;
                }
            }
            Event::PaneLimited { pane, scopes } => {
                if let Some(p) = self.panes.get_mut(pane) {
                    p.scopes.clone_from(scopes);
                }
            }
            Event::PaneLed { pane, lead } => {
                if let Some(p) = self.panes.get_mut(pane) {
                    p.lead = Some(lead.clone());
                }
            }
            Event::PaneUnled { pane } => {
                if let Some(p) = self.panes.get_mut(pane) {
                    p.lead = None;
                }
            }
            Event::PanePrWatched { pane, watch } => {
                if let Some(p) = self.panes.get_mut(pane) {
                    p.watches_pr = *watch;
                }
            }
            Event::PaneSizePinned { pane, size } => {
                if let Some(p) = self.panes.get_mut(pane) {
                    p.pinned_size = *size;
                }
            }
            Event::PaneCwdChanged { pane, cwd } => {
                if let Some(p) = self.panes.get_mut(pane) {
                    p.cwd.clone_from(cwd);
                }
            }
            Event::WorkspaceTokens { id, tokens } => {
                if let Some(ws) = self.workspaces.get_mut(id) {
                    ws.tokens.clone_from(tokens);
                }
            }
            Event::WorkspaceGit { id, git } => match git {
                Some(git) if self.workspaces.contains_key(id) => {
                    self.git.insert(*id, git.clone());
                }
                _ => {
                    self.git.remove(id);
                }
            },
            Event::PaneGit { pane, branch } => match branch {
                Some(branch) if self.panes.contains_key(pane) => {
                    self.pane_git.insert(*pane, branch.clone());
                }
                _ => {
                    self.pane_git.remove(pane);
                }
            },
            // `Model::apply` names every event, so none is lost here.
            _ => {}
        }
    }
}
