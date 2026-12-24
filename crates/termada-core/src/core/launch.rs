//! Starting, restarting and resuming the programs in panes.

use super::*;

/// The most agents put to sleep at once.
const SLEEPS_AT_ONCE: usize = 4;

impl Core {
    /// Resumes agents an import created waiting, one at a time, as after a
    /// reboot. The wait is in the log, so a daemon that stops meanwhile
    /// resumes the rest when it starts.
    pub(super) async fn resume_imported(&self, written: &[EventEnvelope]) {
        let waiting: Vec<PaneId> = written
            .iter()
            .filter_map(|env| match &env.event {
                Event::PaneCreated { pane, .. } if pane.status != PaneStatus::Starting => {
                    Some(pane.id)
                }
                _ => None,
            })
            .collect();
        if waiting.is_empty() {
            return;
        }
        let model = match self.store.model().await {
            Ok(m) => m,
            Err(e) => {
                tracing::error!(error = %e, "imported agents not resumed: model unreadable");
                return;
            }
        };
        self.resume(model, &waiting);
    }

    /// Resumes those of `panes` that wait to, one at a time, off the core.
    fn resume(&self, model: Arc<termada_proto::Model>, panes: &[PaneId]) {
        let resumes = crate::recovery::resumes_of(&model, panes);
        let facts = self.facts_tx.clone();
        tokio::spawn(async move { crate::recovery::stagger(&model, resumes, &facts).await });
    }

    /// Gives an agent started on a conversation by `agent start` that
    /// conversation once its session runs that agent, through the report
    /// path its integration uses.
    pub(super) fn launched_sessions(
        &mut self,
        written: &[EventEnvelope],
        model: &termada_proto::Model,
    ) {
        let now = std::time::Instant::now();
        self.launched.retain(|_, (_, until)| *until > now);
        for env in written {
            let (pane, agent) = match &env.event {
                Event::SessionAgentChanged { session, agent, .. } => {
                    match model.sessions.get(session) {
                        Some(s) => (s.pane, agent.as_deref()),
                        None => continue,
                    }
                }
                Event::PaneRestarted { pane, .. }
                | Event::PaneExited { pane, .. }
                | Event::PaneClosed { pane, .. } => (*pane, None),
                _ => continue,
            };
            let Some((id, _)) = self.launched.remove(&pane) else {
                continue;
            };
            let Some(agent) = agent
                .filter(|a| termada_agents::can(a, termada_proto::Ability::SilentUntilFirstTurn))
            else {
                continue;
            };
            let (ack, _) = oneshot::channel();
            let report = termada_proto::PaneReport {
                pane,
                source: "termada:start".to_owned(),
                seq: u64::try_from(crate::now_ms()).unwrap_or_default(),
                body: termada_proto::ReportBody::AgentSession {
                    agent: agent.to_owned(),
                    agent_session_id: id,
                    agent_session_path: None,
                    session_start_source: Some("resume".to_owned()),
                    resume_argv: None,
                },
                unplaced: None,
            };
            let _ = self.facts_tx.send(Fact::Reported {
                report: Box::new(report),
                ack,
            });
        }
    }

    /// The environment `pane`'s agent runs with, read while it still
    /// runs so its replacement starts from it; or why restarting it would
    /// lose its conversation.
    pub(super) async fn before_restart(
        &self,
        pane: PaneId,
    ) -> Result<Option<Environment>, &'static str> {
        let read = self
            .runtime
            .panes
            .get(pane)
            .and_then(|handle| handle.agent_pid())
            .and_then(termada_agents::environ);
        let model = self.store.model().await.ok();
        let session = model.as_ref().and_then(|m| m.session_in(pane));
        let waits =
            |m: &Arc<termada_proto::Model>| m.panes.get(&pane).is_some_and(Pane::waits_to_resume);
        if model.as_ref().is_some_and(waits) {
            return Ok(crate::restart::agent_env(None, session));
        }
        crate::restart::start_env(read, session)
    }

    /// Starts `pane`'s program again off the core, from `env` when
    /// given: an agent resumes its own conversation, anything else runs
    /// its command again. A pane waiting to resume resumes as after a
    /// reboot.
    pub(super) async fn restart(&self, asked: CommandId, pane: PaneId, env: Option<Environment>) {
        let Ok(model) = self.store.model().await else {
            return;
        };
        if model.panes.get(&pane).is_some_and(Pane::waits_to_resume) {
            if let Some(env) = env {
                self.runtime.carried.keep(pane, env);
            }
            self.resume(model, &[pane]);
            return;
        }
        let saved = |s: &termada_proto::Session| {
            crate::chat::saved(s, crate::restart::var_in(env.as_ref()))
        };
        let Some(program) = crate::restart::program(&model, pane, saved) else {
            return;
        };
        tokio::spawn(crate::restart::restart(
            self.runtime.clone(),
            self.store.clone(),
            self.facts_tx.clone(),
            asked,
            pane,
            program,
            env,
        ));
    }

    /// Gets `pane`'s agent saving its conversation off the core, then
    /// answers `reply`.
    pub(super) fn save(&self, asked: CommandId, pane: PaneId, reply: Reply) {
        let job = crate::saving::save(
            self.runtime.clone(),
            self.store.clone(),
            self.facts_tx.clone(),
            asked,
            pane,
        );
        tokio::spawn(async move {
            let done = job.await;
            let _ = reply.send(
                done.map(|()| ReplyBody::Done)
                    .map_err(|reason| CommandError::Invalid { reason }),
            );
        });
    }

    /// Puts `pane`'s idle agent to sleep off the core, then answers `reply`.
    pub(super) fn sleep(&self, asked: CommandId, pane: PaneId, reply: Reply) {
        let job = crate::restart::sleep(
            self.runtime.clone(),
            self.store.clone(),
            self.facts_tx.clone(),
            asked,
            pane,
        );
        tokio::spawn(async move {
            let done = job.await;
            let _ = reply.send(
                done.map(|()| ReplyBody::Done)
                    .map_err(|reason| CommandError::Invalid { reason }),
            );
        });
    }

    /// Puts the longest idle agents to sleep, a few at a time: each check
    /// reads every process in the pane. One that must stay awake is tried
    /// again only after the idle time passes once more.
    pub(super) async fn sleep_idle(&mut self) {
        let after_ms = i64::from(panes::settings().session.sleep_after_minutes) * 60_000;
        if after_ms == 0 {
            return;
        }
        let Ok(model) = self.store.model().await else {
            return;
        };
        let now = now_ms();
        self.kept_awake
            .retain(|pane, at| model.panes.contains_key(pane) && now - *at < after_ms);
        let due: Vec<PaneId> = crate::domain::due_to_sleep(&model, now, after_ms)
            .into_iter()
            .filter(|p| !self.kept_awake.contains_key(p) && !self.runtime.panes.shown(*p))
            .take(SLEEPS_AT_ONCE)
            .collect();
        for pane in due {
            self.kept_awake.insert(pane, now);
            let (reply, answer) = oneshot::channel();
            self.sleep(CommandId::new(), pane, reply);
            tokio::spawn(async move {
                match answer.await {
                    Ok(Ok(_)) => tracing::info!(%pane, "an idle agent sleeps"),
                    Ok(Err(why)) => tracing::info!(%pane, %why, "an idle agent stays awake"),
                    Err(_) => {}
                }
            });
        }
    }

    /// Gives `pane`'s agent its own copy of its thread off the core, then
    /// answers `reply`.
    pub(super) fn split(
        &self,
        asked: CommandId,
        pane: PaneId,
        thread: Option<String>,
        reply: Reply,
    ) {
        let job = crate::split::split(
            self.runtime.clone(),
            self.store.clone(),
            self.facts_tx.clone(),
            asked,
            pane,
            thread,
        );
        tokio::spawn(async move {
            let done = job.await;
            let _ = reply.send(
                done.map(|_| ReplyBody::Done)
                    .map_err(|reason| CommandError::Invalid { reason }),
            );
        });
    }

    /// Takes back the saving setting once no agent needs it.
    pub(super) async fn put_back_saving(&self) {
        if let Ok(model) = self.store.model().await {
            self.runtime.saving.put_back(&model);
        }
    }

    /// Starts `pane`'s program, then types `typed` into it: an agent's
    /// command into the pane's login shell.
    pub(super) async fn start_pane(&self, pane: PaneId, typed: Option<Vec<String>>) {
        let Ok(model) = self.store.model().await else {
            return;
        };
        let Some(p) = model.panes.get(&pane) else {
            return;
        };
        let resume = typed.map(|argv| PaneCmd::Resume {
            agent: model
                .sessions
                .get(&p.session)
                .and_then(|s| s.agent.as_deref())
                .and_then(termada_agents::agent),
            command: termada_agents::resume::shell_command(&argv),
        });
        let Some(workspace) = model.workspace_of(pane) else {
            return;
        };
        let pinned = p.pinned_size;
        // A pane started again (a restart, or a viewer after an upgrade)
        // keeps its size until a window gives it one; a new pane starts at
        // `[server]`'s headless size.
        let kept = self
            .runtime
            .panes
            .get(pane)
            .map(|old| old.screen.borrow().size);
        let launch = Launch {
            pane: p.clone(),
            workspace,
            tab: p.tab,
            env: self.runtime.carried.take(pane),
        };
        let runtime = self.runtime.clone();
        let facts = self.facts_tx.clone();
        let store = self.store.clone();
        tokio::spawn(async move {
            let started = {
                let (runtime, facts) = (runtime.clone(), facts.clone());
                tokio::task::spawn_blocking(move || {
                    let settings = panes::settings();
                    let size = kept.unwrap_or(Size {
                        cols: settings.server.headless_cols,
                        rows: settings.server.headless_rows,
                    });
                    panes::start(
                        &runtime.paths,
                        &runtime.bin,
                        &launch,
                        size,
                        facts,
                        &settings,
                    )
                })
                .await
            };
            let error = match started {
                Ok(Ok((handle, child_pid))) => {
                    // The pane may have been closed while its keeper started.
                    // Registering before checking leaves no gap: a close that
                    // commits later finds the handle, and one that committed
                    // earlier shows in the model.
                    if pinned.is_some() {
                        handle.send(PaneCmd::Pin(pinned));
                    }
                    if let Some(resume) = resume {
                        handle.send(resume);
                    }
                    runtime.panes.insert(pane, handle);
                    let still_open = store
                        .model()
                        .await
                        .is_ok_and(|m| m.panes.contains_key(&pane));
                    if still_open {
                        let _ =
                            facts.send(Fact::Events(vec![Event::PaneStarted { pane, child_pid }]));
                    } else if let Some(handle) = runtime.panes.remove(pane) {
                        handle.send(PaneCmd::Close);
                    }
                    return;
                }
                Ok(Err(e)) => e.to_string(),
                Err(e) => e.to_string(),
            };
            tracing::error!(%pane, %error, "pane did not start");
            runtime.panes.start_failed(pane);
            let _ = facts.send(Fact::Events(vec![Event::PaneExited {
                pane,
                code: None,
                reason: ExitReason::SpawnFailed,
            }]));
        });
    }
}
