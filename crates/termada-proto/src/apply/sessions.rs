//! How events change agents' sessions and what they report.

use super::*;

impl Model {
    /// Applies an event `Model::apply` routes here.
    pub(super) fn apply_sessions(&mut self, event: &Event) {
        match event {
            Event::InputAccepted { .. } => {}
            Event::SessionAgentChanged {
                session,
                agent,
                at_ms,
            } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    // A new occupant: nothing known about the previous agent
                    // applies, but the user's pin, group and snooze on the row stay.
                    let fresh = Session::new(s.id, s.pane, *at_ms);
                    *s = Session {
                        agent: agent.clone(),
                        title: s.title.take(),
                        pinned: s.pinned,
                        group: s.group.take(),
                        snoozed_until_ms: s.snoozed_until_ms,
                        pending: request_pending(&self.requests, *session),
                        // Naming the agent for the first time keeps what
                        // its reports already showed.
                        reports_turns: s.agent.is_none() && s.reports_turns,
                        ..fresh
                    };
                }
            }
            Event::SessionIdentified {
                session,
                agent_session_id,
                agent_session_path,
                resume_argv,
            } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    // A new conversation: the old one's plan no longer
                    // applies. A first identification keeps a plan that
                    // arrived before it.
                    if s.agent_session_id.is_some() && s.agent_session_id != *agent_session_id {
                        s.plan = None;
                        s.subagents.clear();
                        s.history.clear();
                    }
                    s.agent_session_id.clone_from(agent_session_id);
                    s.agent_session_path.clone_from(agent_session_path);
                    s.resume_argv.clone_from(resume_argv);
                }
            }
            Event::SessionActivity {
                session,
                state,
                source,
                report_source,
                at_ms,
            } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    if s.activity == AgentState::Working && *state == AgentState::Idle {
                        finish(s, *at_ms);
                    }
                    if *state == AgentState::Working {
                        s.finished_unseen = false;
                        s.held_finish_ms = None;
                    }
                    // The agent doing something new brings it back.
                    if s.activity != *state
                        && matches!(
                            state,
                            AgentState::Working | AgentState::Blocked | AgentState::Failed
                        )
                    {
                        s.settled = false;
                    }
                    if *state != AgentState::Blocked {
                        // An open request keeps the row waiting whatever the
                        // agent is doing meanwhile, such as a parallel tool.
                        s.pending = request_pending(&self.requests, *session);
                    }
                    s.activity = *state;
                    // A new state is a signal from the agent.
                    s.quiet_since_ms = None;
                    s.state_source = *source;
                    s.report_source.clone_from(report_source);
                    s.last_change_ms = *at_ms;
                }
            }
            Event::SessionPending {
                session,
                pending,
                at_ms,
            } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    s.pending.clone_from(pending);
                    s.settled &= pending.is_none();
                    s.last_change_ms = *at_ms;
                }
            }
            Event::SessionTurnFinished {
                session,
                summary,
                at_ms,
            } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    s.last_summary.clone_from(summary);
                    finish(s, *at_ms);
                    s.last_change_ms = *at_ms;
                }
            }
            Event::SessionTokens { session, tokens } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    s.tokens.clone_from(tokens);
                }
            }
            Event::SessionTitled { session, title } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    s.title.clone_from(title);
                }
            }
            Event::SessionBaseChosen { session, base } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    s.review_base.clone_from(base);
                }
            }
            Event::SessionGrouped { session, group } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    s.group.clone_from(group);
                }
            }
            Event::SessionSlept { session } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    s.asleep = true;
                }
            }
            Event::SessionWakesItself { session, wakes } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    s.wakes_itself = Some(*wakes);
                }
            }
            Event::SessionPinned { session, pinned } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    s.pinned = *pinned;
                }
            }
            Event::SessionSnoozed { session, until_ms } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    s.snoozed_until_ms = *until_ms;
                }
            }
            Event::SessionSettled { session, settled } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    s.settled = *settled;
                }
            }
            Event::SessionQuiet { session, since_ms } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    s.quiet_since_ms = *since_ms;
                }
            }
            Event::SessionModeChanged { session, mode } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    s.permission_mode.clone_from(mode);
                }
            }
            Event::SessionUsage { session, usage } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    s.usage = Some(usage.clone());
                }
            }
            Event::SessionSeen { session } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    s.finished_unseen = false;
                }
            }
            Event::SessionNoticed { session, text } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    s.notice = Some(match s.notice.take() {
                        Some(before) => format!("{before}\n\n{text}"),
                        None => text.clone(),
                    });
                }
            }
            Event::SubagentSeen { session, subagent } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    match s.subagents.iter_mut().find(|a| a.id == subagent.id) {
                        Some(known) => {
                            known.kind = subagent.kind.clone().or(known.kind.take());
                            known.worktree = subagent.worktree.clone().or(known.worktree.take());
                        }
                        None => s.subagents.push(subagent.clone()),
                    }
                }
            }
            Event::SubagentEnded { session, id } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    s.subagents.retain(|a| a.id != *id);
                    // The event carries no time; the last change is the
                    // nearest known.
                    let at = s.last_change_ms;
                    release_finish(s, at);
                }
            }
            Event::SessionNotSaving { session } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    s.not_saving = true;
                }
            }
            Event::SessionSaving { session } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    s.not_saving = false;
                    s.saving_turned_on = true;
                }
            }
            Event::SessionBackground {
                session,
                shells,
                at_ms,
            } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    s.background_shells = *shells;
                    s.last_change_ms = *at_ms;
                    release_finish(s, *at_ms);
                }
            }
            Event::SessionPlanned { session, plan } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    s.plan = Some(plan.clone());
                }
            }
            Event::SessionPrUpdated { session, pr } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    s.removed_prs.retain(|url| url != &pr.url);
                    match s.prs.iter_mut().find(|known| known.url == pr.url) {
                        Some(known) => known.merge_from(pr),
                        None => s.prs.push(pr.clone()),
                    }
                }
            }
            Event::SessionPrRedirected {
                session,
                from_url,
                pr,
            } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    if *from_url != pr.url {
                        s.prs.retain(|known| known.url != *from_url);
                    }
                    match s.prs.iter_mut().find(|known| known.url == pr.url) {
                        Some(known) => known.merge_from(pr),
                        None => s.prs.push((**pr).clone()),
                    }
                }
            }
            Event::SessionPrRemoved { session, url } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    s.prs.retain(|known| known.url != *url);
                    if !s.removed_prs.contains(url) {
                        s.removed_prs.push(url.clone());
                    }
                }
            }
            Event::SessionNoticeDelivered { session, .. } => {
                if let Some(s) = self.sessions.get_mut(session) {
                    s.notice = None;
                }
            }
            Event::SessionArchived { archived } => {
                self.archived.insert(archived.session.id, archived.clone());
            }
            Event::SessionUnarchived { session } => {
                self.archived.remove(session);
            }
            Event::AgentViewChanged { view } => self.agent_view.clone_from(view),
            // `Model::apply` names every event, so none is lost here.
            _ => {}
        }
    }
}
