//! Each turn's checkpoints, and the edits made while it runs.

use super::*;

impl Core {
    /// Sends the checkpoint worker a capture for each turn that started or
    /// ended: at the start, of the folders [`crate::domain::start_dirs`]
    /// names; at the end, of every place the turn has.
    pub(super) async fn checkpoint_turns(&self, written: &[EventEnvelope]) {
        let edges: Vec<(TurnId, bool)> = written
            .iter()
            .filter_map(|env| match &env.event {
                Event::TurnStarted { turn } => Some((turn.id, true)),
                Event::TurnEnded { turn, .. } => Some((*turn, false)),
                _ => None,
            })
            .collect();
        if edges.is_empty() {
            return;
        }
        let model = match self.store.model().await {
            Ok(m) => m,
            Err(e) => {
                tracing::error!(error = %e, "turns not checkpointed: model unreadable");
                return;
            }
        };
        for (id, started) in edges {
            let Some(turn) = model.turns.get(&id) else {
                continue;
            };
            let job = if started {
                Job::Start {
                    turn: id,
                    dirs: crate::domain::start_dirs(&model, turn),
                }
            } else {
                Job::End {
                    turn: id,
                    places: turn.places.clone(),
                    authored: turn.authored.clone(),
                }
            };
            if self.runtime.checkpoints.send(job).is_err() {
                tracing::error!(turn = %id, "checkpoint worker stopped");
                let _ = self
                    .facts_tx
                    .send(Fact::Events(vec![Event::TurnChangesUnavailable {
                        turn: id,
                    }]));
            }
        }
    }

    /// Asks the checkpoint worker to capture each worktree `edits` reach
    /// that their turn has no place in yet. An agent about to write waits
    /// for the capture, at most [`EDIT_WAIT`], so it comes before the
    /// write: the answer to its report, `answer`, is held until then.
    /// Returns the answer when nothing is held.
    pub(super) fn watch_edits(
        &self,
        edits: crate::domain::Edits,
        ack: oneshot::Sender<ReportAck>,
        answer: ReportAck,
    ) -> Option<(oneshot::Sender<ReportAck>, ReportAck)> {
        let mut dirs: Vec<PathBuf> = edits
            .paths
            .iter()
            .filter_map(|p| p.ancestors().find(|d| d.is_dir()))
            .filter_map(termada_review::git::top_of)
            .filter(|top| !edits.known.contains(top))
            .collect();
        dirs.sort();
        dirs.dedup();
        if dirs.is_empty() {
            return Some((ack, answer));
        }
        let (done, captured) = oneshot::channel();
        let job = Job::Watch {
            turn: edits.turn,
            dirs,
            done: edits.waits.then_some(done),
        };
        if self.runtime.checkpoints.send(job).is_err() {
            tracing::error!(turn = %edits.turn, "checkpoint worker stopped");
            return Some((ack, answer));
        }
        if !edits.waits {
            return Some((ack, answer));
        }
        let (turn, facts) = (edits.turn, self.facts_tx.clone());
        tokio::spawn(async move {
            if tokio::time::timeout(EDIT_WAIT, captured).await.is_err() {
                // The start may now hold part of the edit.
                tracing::warn!(%turn, "a worktree capture took too long; the edit goes ahead");
                let _ = facts.send(Fact::Events(vec![Event::TurnChangesUnavailable { turn }]));
            }
            let _ = ack.send(answer);
        });
        None
    }
}
