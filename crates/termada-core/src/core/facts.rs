//! Reacts to what happened outside any command: an agent reported, a job
//! finished, or a program ended.

use super::*;

impl Core {
    pub(super) async fn fact(&mut self, fact: Fact) {
        let written = match fact {
            Fact::Hold { request, decision } => {
                self.hold(request, decision).await;
                return;
            }
            Fact::Unhold { request } => {
                let written = self
                    .store
                    .record_with(move |model, now| crate::domain::release(model, request, now))
                    .await;
                if let Some(waiter) = self.waiters.remove(&request) {
                    // Already over without this release: tell the waiter so.
                    let _ = waiter.send(None);
                }
                written
            }
            Fact::TypingFailed {
                request,
                reason,
                reply,
            } => {
                let written = self.fail_typing(request, &reason).await;
                let _ = reply.send(Err(CommandError::Invalid { reason }));
                written
            }
            Fact::Deliver => {
                self.deliver().await;
                return;
            }
            Fact::ParcelEntered { session } => {
                // Until Enter, a second parcel would join the first in the
                // agent's input. Once Enter is sent, drain any parcel that
                // arrived while this paste was in flight.
                self.delivering.remove(&session);
                self.deliver().await;
                return;
            }
            Fact::ParcelMidTurnDelivered { parcel } => {
                self.store
                    .record_with(move |model, now| {
                        crate::domain::mid_turn_delivered(model, &parcel, now)
                    })
                    .await
            }
            Fact::ParcelNotTyped {
                session,
                parcel,
                reason,
            } => {
                self.delivering.remove(&session);
                self.store
                    .record_with(move |model, now| {
                        crate::domain::not_typed(model, &parcel, &reason, now)
                    })
                    .await
            }
            Fact::ParcelUnconfirmed { parcel } => {
                self.store
                    .record_with(move |model, now| crate::domain::unconfirmed(model, &parcel, now))
                    .await
            }
            Fact::Restored {
                job,
                outcome,
                reply,
            } => {
                let Some(written) = self.on_restored(job, outcome, reply).await else {
                    return;
                };
                written
            }
            Fact::Archived {
                session,
                archived,
                reply,
            } => {
                let Some(written) = self.on_archived(session, archived, reply).await else {
                    return;
                };
                written
            }
            Fact::Uploads => {
                self.start_uploads().await;
                return;
            }
            Fact::Sweep { auto } => {
                self.sweep(auto).await;
                return;
            }
            Fact::Heard { pane } => {
                self.heard.insert(pane, crate::now_ms());
                self.store
                    .record_with(move |model, _| crate::domain::heard(model, pane))
                    .await
            }
            Fact::Named { session, title } => {
                self.store
                    .record_with(move |model, _| crate::domain::named(model, session, title))
                    .await
            }
            Fact::QuietSweep => {
                self.sleep_idle().await;
                let minutes = crate::panes::settings().ui.quiet_after_minutes;
                let after_ms = (minutes > 0).then(|| i64::from(minutes) * 60_000);
                let (heard, started_ms) = (self.heard.clone(), self.started_ms);
                self.store
                    .record_with(move |model, now| {
                        crate::domain::quiet(model, &heard, started_ms, now, after_ms)
                    })
                    .await
            }
            Fact::Freed {
                sessions,
                removed,
                refused,
                reply,
            } => self.on_freed(sessions, removed, refused, reply).await,
            Fact::AutoArchive(sessions) => {
                for session in sessions {
                    let (reply, answer) = oneshot::channel();
                    self.execute(Execute {
                        id: CommandId::new(),
                        command: Command::SessionArchive { session },
                        reply,
                        scopes: Vec::new(),
                    })
                    .await;
                    tokio::spawn(async move {
                        match answer.await {
                            Ok(Ok(_)) => tracing::info!(%session, "archived on its own"),
                            Ok(Err(e)) => {
                                tracing::warn!(%session, error = %e, "not archived on its own");
                            }
                            Err(_) => {}
                        }
                    });
                }
                return;
            }
            Fact::BundlesRemoved(sessions) => {
                self.store
                    .record_with(move |model, now| {
                        crate::domain::bundles_removed(model, &sessions, now)
                    })
                    .await
            }
            Fact::UploadDone {
                session,
                store,
                sha256,
                outcome,
            } => self.on_upload_done(session, store, sha256, outcome).await,
            Fact::Unarchived {
                session,
                outcome,
                reply,
            } => {
                let Some(written) = self.on_unarchived(session, outcome, reply).await else {
                    return;
                };
                written
            }
            Fact::KeySaved { reply } => {
                let written = self
                    .store
                    .record_with(|model, _| {
                        if model.archive_key_saved {
                            Vec::new()
                        } else {
                            vec![Event::ArchiveKeySaved]
                        }
                    })
                    .await;
                let _ = reply.send(match &written {
                    Ok(_) => Ok(ReplyBody::Done),
                    Err(e) => Err(CommandError::Invalid {
                        reason: format!("the daemon could not save this change ({e})"),
                    }),
                });
                written
            }
            Fact::Prune => {
                if let Err(e) = self.store.retain().await {
                    tracing::warn!(error = %e, "old events not removed");
                }
                self.prune(true).await
            }
            Fact::OverCap => self.prune(false).await,
            Fact::Typed { request, took } => {
                self.store
                    .record_with(move |model, now| {
                        crate::domain::confirm(model, request, took, now)
                    })
                    .await
            }
            Fact::Events(events) => {
                self.store
                    .record_with(move |model, now| {
                        crate::domain::close_exited_temporary(model, events, now)
                    })
                    .await
            }
            Fact::Resume { pane, event } => {
                self.store
                    .record_with(move |model, _| {
                        let waits = model.panes.get(&pane).is_some_and(Pane::waits_to_resume);
                        if waits { vec![*event] } else { Vec::new() }
                    })
                    .await
            }
            Fact::Asked { by, events } => {
                self.store
                    .record_asked(by, move |model, now| {
                        crate::domain::close_exited_temporary(model, events, now)
                    })
                    .await
            }
            Fact::Observed(obs) => {
                let shown = if obs.new_occupant || obs.blocker.is_none() {
                    self.dialogs.remove(&obs.pane).and_then(|d| d.request())
                } else {
                    None
                };
                // A prompt can briefly leave just its title during redraw.
                // Keep its original request until it actually closes.
                if let Some(blocker) = obs.blocker
                    && let std::collections::hash_map::Entry::Vacant(slot) =
                        self.dialogs.entry(obs.pane)
                {
                    match self.store.model().await {
                        Ok(model) => {
                            if let Some(dialog) =
                                crate::domain::Dialog::visible(&model, obs.pane, blocker)
                            {
                                slot.insert(dialog);
                            }
                        }
                        Err(e) => tracing::warn!(error = %e, "cannot identify the open dialog"),
                    }
                }
                self.store
                    .record_with(move |model, now| crate::domain::observe(model, &obs, shown, now))
                    .await
            }
            Fact::Shells { pane, shells } => {
                self.store
                    .record_with(move |model, now| {
                        crate::domain::background_shells(model, pane, shells, now)
                    })
                    .await
            }
            // Not for a program Termada ended to start another.
            Fact::OpenShell { pane, why } => {
                if self.runtime.ending.has(pane) {
                    return;
                }
                self.store
                    .record_with(move |model, now| crate::domain::open_shell(model, pane, why, now))
                    .await
            }
            Fact::NotSaving { pane } => {
                self.store
                    .record_with(move |model, _| crate::domain::not_saving(model, pane))
                    .await
            }
            // Answered once its effects are done; dropped unanswered when
            // it was not saved.
            Fact::Saving { session, recorded } => {
                let written = self
                    .store
                    .record_with(move |model, _| crate::domain::saving(model, session))
                    .await;
                match written {
                    Ok(written) => {
                        self.after_commit(&written).await;
                        self.publish(written);
                        let _ = recorded.send(());
                    }
                    Err(e) => tracing::error!(error = %e, "saving not recorded"),
                }
                return;
            }
            Fact::Reported { report, ack } => {
                self.on_reported(report, ack).await;
                return;
            }
            Fact::Hook { first, tail, ack } => {
                let _ = ack.send(self.on_hook(first, tail).await);
                return;
            }
        };
        self.finish_fact(written).await;
    }

    pub(super) async fn finish_fact(&mut self, written: Recorded) {
        match written {
            Ok(written) => {
                self.after_commit(&written).await;
                self.publish(written);
            }
            Err(e) => tracing::error!(error = %e, "observed events not saved"),
        }
    }
}
