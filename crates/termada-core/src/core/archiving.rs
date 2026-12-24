//! Moving finished sessions to the archive and back.

use super::*;

impl Core {
    /// Records a restore the checkpoint worker finished, and answers it.
    pub(super) async fn on_restored(
        &mut self,
        job: crate::domain::RestoreJob,
        outcome: Result<Option<Checkpoint>, String>,
        reply: Reply,
    ) -> Option<Recorded> {
        match outcome {
            Ok(point) => {
                let written = self
                    .store
                    .record_with(move |model, now| crate::domain::restored(model, &job, point, now))
                    .await;
                let _ = reply.send(match &written {
                    Ok(_) => Ok(ReplyBody::Done),
                    Err(e) => Err(CommandError::Invalid {
                        reason: format!("the files were written but not recorded ({e})"),
                    }),
                });
                Some(written)
            }
            Err(reason) => {
                let _ = reply.send(Err(CommandError::Invalid { reason }));
                None
            }
        }
    }

    /// Records a session the archive worker bundled, and answers the archive;
    /// a bundle the record refuses is discarded.
    pub(super) async fn on_archived(
        &mut self,
        session: SessionId,
        archived: Result<Box<termada_proto::ArchivedSession>, String>,
        reply: Reply,
    ) -> Option<Recorded> {
        self.archiving.remove(&session);
        let archived = match archived {
            Ok(archived) => archived,
            Err(reason) => {
                let _ = reply.send(Err(CommandError::Invalid { reason }));
                return None;
            }
        };
        let bundle = archived.entry.bundle.clone();
        let (refused_tx, refused) = std::sync::mpsc::channel();
        let written = self
            .store
            .record_with(move |model, now| {
                crate::domain::archived(model, *archived, now).unwrap_or_else(|e| {
                    let _ = refused_tx.send(e);
                    Vec::new()
                })
            })
            .await;
        let refused = refused.try_recv();
        if written.is_err() || refused.is_ok() {
            self.discard_bundle(&bundle).await;
        }
        let _ = reply.send(match (&written, refused) {
            (Err(e), _) => Err(CommandError::Invalid {
                reason: format!(
                    "the bundle was written but not recorded ({e}); archive the session again"
                ),
            }),
            (Ok(_), Ok(refused)) => Err(refused),
            (Ok(_), Err(_)) => {
                let _ = self.facts_tx.send(Fact::Uploads);
                Ok(ReplyBody::Done)
            }
        });
        Some(written)
    }

    /// Records the agent files a free removed, and answers it with the counts.
    pub(super) async fn on_freed(
        &mut self,
        sessions: Vec<SessionId>,
        removed: Vec<(SessionId, u32, u64)>,
        refused: Vec<termada_proto::FreeRefusal>,
        reply: Reply,
    ) -> Recorded {
        for session in &sessions {
            self.archiving.remove(session);
        }
        let counts = removed.clone();
        let written = self
            .store
            .record_with(move |model, now| crate::domain::freed(model, &counts, now))
            .await;
        let freed: Vec<_> = removed.iter().filter(|(_, files, _)| *files > 0).collect();
        let _ = reply.send(match &written {
            Ok(_) => Ok(ReplyBody::Freed {
                sessions: u32::try_from(freed.len()).unwrap_or(u32::MAX),
                files: freed.iter().map(|(_, files, _)| files).sum(),
                bytes: freed.iter().map(|(_, _, bytes)| bytes).sum(),
                refused,
            }),
            Err(e) => Err(CommandError::Invalid {
                reason: format!(
                    "the files were removed but not recorded ({e}); unarchive still puts them back"
                ),
            }),
        });
        written
    }

    /// Records an archive upload, and on failure tries again later.
    pub(super) async fn on_upload_done(
        &mut self,
        session: SessionId,
        store: String,
        sha256: String,
        outcome: Result<(), String>,
    ) -> Recorded {
        let key = (session, store.clone());
        self.uploading.remove(&key);
        match &outcome {
            Ok(()) => {
                self.upload_failures.remove(&key);
                // A checked copy may let a local bundle go.
                let _ = self.facts_tx.send(Fact::Sweep { auto: false });
            }
            Err(reason) => {
                tracing::warn!(%session, store, reason, "archive upload failed");
                let failures = self.upload_failures.get(&key).map_or(1, |(n, _)| n + 1);
                let wait = crate::uploads::retry_after(failures);
                self.upload_failures
                    .insert(key, (failures, std::time::Instant::now() + wait));
                let facts = self.facts_tx.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(wait).await;
                    let _ = facts.send(Fact::Uploads);
                });
            }
        }
        self.store
            .record_with(move |model, now| {
                crate::domain::upload_done(model, session, &store, &sha256, outcome, now)
            })
            .await
    }

    /// Records a session whose files came back, and answers the unarchive.
    pub(super) async fn on_unarchived(
        &mut self,
        session: SessionId,
        outcome: Result<Vec<String>, String>,
        reply: Reply,
    ) -> Option<Recorded> {
        self.archiving.remove(&session);
        let notes = match outcome {
            Ok(notes) => notes,
            Err(reason) => {
                let _ = reply.send(Err(CommandError::Invalid { reason }));
                return None;
            }
        };
        let (answer_tx, answer) = std::sync::mpsc::channel();
        let written = self
            .store
            .record_with(move |model, now| {
                match crate::domain::unarchived(model, session, notes, now) {
                    Ok(d) => {
                        let _ = answer_tx.send(Ok(d.reply));
                        d.events
                    }
                    Err(e) => {
                        let _ = answer_tx.send(Err(e));
                        Vec::new()
                    }
                }
            })
            .await;
        let _ = reply.send(match (&written, answer.try_recv()) {
            (Err(e), _) => Err(CommandError::Invalid {
                reason: format!(
                    "the files are back but the session was not recorded ({e}); unarchive it again"
                ),
            }),
            (Ok(_), Ok(answer)) => answer,
            (Ok(_), Err(_)) => Err(CommandError::Invalid {
                reason: "the session was not recorded; unarchive it again".into(),
            }),
        });
        Some(written)
    }

    /// Drops checkpoints past their age (`by_age`) or, over the size cap,
    /// the oldest quarter, then has the worker repack. Over the cap with
    /// nothing left to drop, it stops: the worker would only report the
    /// same size again.
    pub(super) async fn prune(
        &mut self,
        by_age: bool,
    ) -> Result<Vec<EventEnvelope>, crate::store::StoreError> {
        let review = panes::settings().review;
        let days = review.checkpoint_days;
        let (dropped_tx, dropped) = std::sync::mpsc::channel();
        let written = self
            .store
            .record_with(move |model, now| {
                let events = if by_age {
                    crate::domain::prune_by_age(model, now, days)
                } else {
                    crate::domain::prune_for_size(model)
                };
                let gone: Vec<Checkpoint> = events
                    .iter()
                    .flat_map(|e| match e {
                        Event::CheckpointsPruned { turns } => turns.clone(),
                        _ => Vec::new(),
                    })
                    .filter_map(|id| model.turns.get(&id))
                    .flat_map(crate::domain::turn_checkpoints)
                    .collect();
                let _ = dropped_tx.send(gone);
                events
            })
            .await;
        let dropped = dropped.try_recv().unwrap_or_default();
        if !by_age && dropped.is_empty() {
            tracing::warn!("checkpoints are over the size cap and none can be dropped");
            return written;
        }
        // File times run on a coarser clock than this one, so a second
        // early: an object written just after the model was read stays.
        let read = std::time::SystemTime::now() - Duration::from_secs(1);
        match self.store.model().await {
            Ok(model) => {
                let job = Job::Repack {
                    queue: self.runtime.checkpoints.clone(),
                    read,
                    kept: crate::domain::checkpoints_of(&model),
                    dropped,
                    cap_bytes: review.checkpoint_max_mb.saturating_mul(1024 * 1024),
                };
                if self.runtime.checkpoints.send(job).is_err() {
                    tracing::warn!("the checkpoint worker is not running; nothing repacked");
                }
            }
            Err(e) => tracing::error!(error = %e, "checkpoints not repacked: model unreadable"),
        }
        written
    }

    /// Sends an accepted restore or undo to the checkpoint worker, which
    /// writes the files in order with captures; the reply waits for it.
    pub(super) async fn restore(&mut self, command: &Command, reply: Reply) {
        let job = match self.store.model().await {
            Ok(model) => crate::domain::restore_job(&model, command),
            Err(_) => None,
        };
        let Some(job) = job else {
            let _ = reply.send(Err(CommandError::Invalid {
                reason: "this turn can no longer be restored".into(),
            }));
            return;
        };
        let (done, written) = oneshot::channel();
        let sent = self
            .runtime
            .checkpoints
            .send(Job::Restore {
                job: job.clone(),
                done,
            })
            .is_ok();
        let facts = self.facts_tx.clone();
        tokio::spawn(async move {
            let outcome = match tokio::time::timeout(RESTORE_LIMIT, written).await {
                Ok(Ok(outcome)) if sent => outcome,
                Err(_) => Err("the restore took too long; check the files".to_owned()),
                _ => Err("the checkpoint worker is not running".to_owned()),
            };
            let _ = facts.send(Fact::Restored {
                job,
                outcome,
                reply,
            });
        });
    }

    /// Runs an accepted [`Command::ProcessStop`] off the core: the pane must
    /// list `pid` as one of its commands now, so no other process can be
    /// named.
    pub(super) async fn stop_process(&mut self, pane: PaneId, pid: u32, reply: Reply) {
        let agent = self.runtime.panes.get(pane).and_then(|h| h.agent_pid());
        let model = match self.store.model().await {
            Ok(model) => model,
            Err(e) => {
                let _ = reply.send(Err(crate::unreadable(&e)));
                return;
            }
        };
        tokio::spawn(async move {
            let result = tokio::task::spawn_blocking(move || {
                crate::processes::stop(&model, pane, agent, pid)
            })
            .await
            .unwrap_or_else(|e| {
                Err(CommandError::Invalid {
                    reason: format!("the process worker failed ({e})"),
                })
            });
            let _ = reply.send(result.map(|()| ReplyBody::Done));
        });
    }

    /// Runs an accepted [`Command::GitStage`] off the core, one git write
    /// at a time so two quick presses do not race for the index lock.
    pub(super) async fn stage(&mut self, command: Command, reply: Reply) {
        let Command::GitStage {
            pane,
            paths,
            stage,
            place,
        } = command
        else {
            return;
        };
        let dir = match self.store.model().await {
            Ok(model) => {
                crate::review::looked_at(&model, pane, place.as_deref()).map(|(dir, _)| dir)
            }
            Err(e) => Err(crate::unreadable(&e)),
        };
        let lock = self.git_writes.clone();
        tokio::spawn(async move {
            let _held = lock.lock().await;
            let result = match dir {
                Ok(dir) => {
                    tokio::task::spawn_blocking(move || crate::review::stage(&dir, &paths, stage))
                        .await
                        .unwrap_or_else(|e| {
                            Err(CommandError::Invalid {
                                reason: format!("the git worker failed ({e})"),
                            })
                        })
                }
                Err(e) => Err(e),
            };
            let _ = reply.send(result);
        });
    }

    /// Starts each upload archived bundles still need that is not running
    /// or waiting to be tried again; they take the upload slot in turn.
    pub(super) async fn start_uploads(&mut self) {
        let model = match self.store.model().await {
            Ok(model) => model,
            Err(e) => {
                tracing::warn!(error = %e, "cannot read the model to start uploads");
                return;
            }
        };
        let now = std::time::Instant::now();
        for (session, store) in model.pending_uploads() {
            let key = (session, store.clone());
            let later = self
                .upload_failures
                .get(&key)
                .is_some_and(|(_, next)| *next > now);
            if later || self.uploading.contains(&key) {
                continue;
            }
            let Some(archived) = model.archived.get(&session).cloned() else {
                continue;
            };
            self.uploading.insert(key);
            let (facts, slot) = (self.facts_tx.clone(), self.upload_slot.clone());
            tokio::spawn(async move {
                let Ok(_turn) = slot.acquire_owned().await else {
                    return;
                };
                let outcome = crate::uploads::upload(&archived, &store, &facts).await;
                let _ = facts.send(Fact::UploadDone {
                    session,
                    store,
                    sha256: archived.entry.sha256,
                    outcome,
                });
            });
        }
    }

    /// Runs the archive sweep off the core: removes the local bundles the
    /// rules no longer keep, then records them, and with `auto` finds the
    /// sessions due to be archived on their own (idle for their days, or
    /// their pull request merged), which go through the archive command.
    pub(super) async fn sweep(&mut self, auto: bool) {
        let model = match self.store.model().await {
            Ok(model) => model,
            Err(e) => {
                tracing::warn!(error = %e, "cannot read the model for the archive sweep");
                return;
            }
        };
        let busy = self.archiving.clone();
        let facts = self.facts_tx.clone();
        tokio::spawn(async move {
            let found = tokio::task::spawn_blocking(move || {
                let settings = crate::panes::settings();
                let home = std::env::var_os("HOME")
                    .map(std::path::PathBuf::from)
                    .unwrap_or_default();
                let removed = remove_bundles(&model, &settings.archive, &home, &busy);
                let due = if auto && model.archive_key_saved {
                    due_sessions(&model, &settings.archive, &home, &busy)
                } else {
                    Vec::new()
                };
                (removed, due)
            })
            .await;
            let (removed, due) = match found {
                Ok(found) => found,
                Err(e) => {
                    tracing::warn!(error = %e, "the archive sweep failed");
                    return;
                }
            };
            if !removed.is_empty() {
                let _ = facts.send(Fact::BundlesRemoved(removed));
            }
            if !due.is_empty() {
                let _ = facts.send(Fact::AutoArchive(due));
            }
        });
    }

    /// Removes a bundle written for an archive that was not recorded (the
    /// session closed or changed meanwhile), unless a record holds it.
    pub(super) async fn discard_bundle(&self, bundle: &std::path::Path) {
        let held = self.store.model().await.map_or(true, |m| {
            m.archived.values().any(|a| a.entry.bundle == bundle)
        });
        if !held && let Err(e) = std::fs::remove_file(bundle) {
            tracing::warn!(bundle = %bundle.display(), error = %e, "unrecorded bundle not removed");
        }
    }

    /// Marks `session` busy with an archive or unarchive and reads the
    /// model for the work; `None`, with `reply` answered, when the session
    /// is busy already or the model cannot be read.
    pub(super) async fn start_archiving(
        &mut self,
        session: SessionId,
        reply: Reply,
    ) -> Option<(Arc<termada_proto::Model>, Reply)> {
        if !self.archiving.insert(session) {
            let _ = reply.send(Err(CommandError::Invalid {
                reason: "this session is being archived or unarchived already".into(),
            }));
            return None;
        }
        match self.store.model().await {
            Ok(model) => Some((model, reply)),
            Err(e) => {
                self.archiving.remove(&session);
                let _ = reply.send(Err(crate::unreadable(&e)));
                None
            }
        }
    }

    /// Runs accepted archive work off the core: the key commands read or
    /// make the archive key; an archive writes the bundle, and the core
    /// records it when [`Fact::Archived`] comes back.
    pub(super) async fn archive(&mut self, command: Command, reply: Reply) {
        let facts = self.facts_tx.clone();
        match command {
            Command::ArchiveKeyCreate => {
                tokio::spawn(async move {
                    let made = tokio::task::spawn_blocking(crate::archive::key_or_new).await;
                    let _ = reply.send(match made {
                        Ok(Ok(id)) => Ok(ReplyBody::RecoveryKey(
                            termada_archive::keys::recovery_key(&id),
                        )),
                        Ok(Err(reason)) => Err(CommandError::Invalid { reason }),
                        Err(e) => Err(worker_failed(&e)),
                    });
                });
            }
            Command::ArchiveKeySaved => {
                tokio::spawn(async move {
                    match tokio::task::spawn_blocking(crate::archive::key).await {
                        Ok(Ok(_)) => {
                            let _ = facts.send(Fact::KeySaved { reply });
                        }
                        Ok(Err(reason)) => {
                            let _ = reply.send(Err(CommandError::Invalid { reason }));
                        }
                        Err(e) => {
                            let _ = reply.send(Err(worker_failed(&e)));
                        }
                    }
                });
            }
            Command::SessionUnarchive { session } => {
                let Some((model, reply)) = self.start_archiving(session, reply).await else {
                    return;
                };
                let paths = self.runtime.paths.clone();
                tokio::spawn(async move {
                    // A bundle no longer here comes back from a store first,
                    // a fork's base before the fork.
                    let mut notes = Vec::new();
                    let mut fetched = Ok(());
                    if let Some(archived) = model.archived.get(&session) {
                        let base = crate::archive::base_of(archived, &model.archived);
                        for bundle in base.into_iter().chain([archived]) {
                            match crate::uploads::ensure_local(bundle).await {
                                Ok(note) => notes.extend(note),
                                Err(reason) => {
                                    fetched = Err(reason);
                                    break;
                                }
                            }
                        }
                    }
                    let outcome = match fetched {
                        Err(reason) => Err(reason),
                        Ok(()) => tokio::task::spawn_blocking(move || {
                            let archived = model
                                .archived
                                .get(&session)
                                .ok_or_else(|| format!("session {session} is not archived"))?;
                            let identity = crate::archive::key()?;
                            let history_home = termada_agents::archive::history_home();
                            crate::archive::restore(
                                archived,
                                &model.archived,
                                &paths,
                                &identity,
                                history_home.as_deref(),
                            )
                            .map(|restored| notes.into_iter().chain(restored).collect())
                        })
                        .await
                        .unwrap_or_else(|e| Err(worker_failed(&e).to_string())),
                    };
                    let _ = facts.send(Fact::Unarchived {
                        session,
                        outcome,
                        reply,
                    });
                });
            }
            Command::ArchiveFree { sessions } => {
                let mut refused = Vec::new();
                let mut only = std::collections::BTreeSet::new();
                for session in sessions {
                    if self.archiving.insert(session) {
                        only.insert(session);
                    } else {
                        refused.push(termada_proto::FreeRefusal {
                            session,
                            title: None,
                            reason: "it is being archived or unarchived".into(),
                        });
                    }
                }
                let model = match self.store.model().await {
                    Ok(model) => model,
                    Err(e) => {
                        for session in &only {
                            self.archiving.remove(session);
                        }
                        let _ = reply.send(Err(crate::unreadable(&e)));
                        return;
                    }
                };
                tokio::spawn(async move {
                    let sessions: Vec<SessionId> = only.iter().copied().collect();
                    let failed = sessions.clone();
                    let (removed, more) =
                        tokio::task::spawn_blocking(move || crate::free::free_now(&model, &only))
                            .await
                            .unwrap_or_else(|e| {
                                let reason = worker_failed(&e).to_string();
                                let refused = failed
                                    .into_iter()
                                    .map(|session| termada_proto::FreeRefusal {
                                        session,
                                        title: None,
                                        reason: reason.clone(),
                                    })
                                    .collect();
                                (Vec::new(), refused)
                            });
                    refused.extend(more);
                    let _ = facts.send(Fact::Freed {
                        sessions,
                        removed,
                        refused,
                        reply,
                    });
                });
            }
            Command::SessionArchive { session } => {
                let Some((model, reply)) = self.start_archiving(session, reply).await else {
                    return;
                };
                let paths = self.runtime.paths.clone();
                tokio::spawn(async move {
                    let built = tokio::task::spawn_blocking(move || {
                        let identity = crate::archive::key()?;
                        let settings = crate::panes::settings();
                        crate::archive::build(
                            &model,
                            session,
                            &paths,
                            &identity,
                            now_ms(),
                            &settings.archive,
                        )
                        .map(Box::new)
                    })
                    .await
                    .unwrap_or_else(|e| Err(worker_failed(&e).to_string()));
                    let _ = facts.send(Fact::Archived {
                        session,
                        archived: built,
                        reply,
                    });
                });
            }
            _ => {}
        }
    }
}
