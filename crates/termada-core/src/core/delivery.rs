//! Typing messages and answers into the agents they are for.

use super::*;

impl Core {
    /// Takes out of delivery the sent comments and waiting messages that
    /// can never be typed, and pastes each parcel that can be typed now as
    /// one prompt, then presses Enter. A parcel is recorded as typed before
    /// Enter, so the agent's report of the prompt always finds it typed.
    /// Nothing is retyped.
    pub(super) async fn deliver(&mut self) {
        let busy = self.delivering.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (interrupt_tx, interrupt_rx) = std::sync::mpsc::channel();
        let (wake_tx, wake_rx) = std::sync::mpsc::channel();
        let written = self
            .store
            .record_with(move |model, now| {
                let (all_ready, mut events) = crate::domain::deliveries(model, now);
                let mut claimed = HashSet::new();
                let mut to_send = Vec::new();
                for delivery in all_ready {
                    if busy.contains(&delivery.session) || !claimed.insert(delivery.session) {
                        continue;
                    }
                    // Claim the parcel durably BEFORE pasting so concurrent hook
                    // reports or inbox reads cannot double-deliver it in flight.
                    events.extend(crate::domain::typed(model, &delivery.parcel, now));
                    to_send.push(delivery);
                }
                let _ = ready_tx.send(to_send);
                let _ = interrupt_tx.send(crate::domain::interrupt_sessions(model));
                let _ = wake_tx.send(crate::domain::to_wake(model));
                events
            })
            .await;
        match written {
            Ok(written) => self.publish(written),
            Err(e) => {
                tracing::error!(error = %e, "deliveries not saved");
                return;
            }
        }
        for pane in wake_rx.try_recv().unwrap_or_default() {
            let env = self.before_restart(pane).await.unwrap_or_default();
            self.restart(CommandId::new(), pane, env).await;
        }
        let mut interrupted_panes = HashSet::new();
        for (msg_id, pane) in interrupt_rx.try_recv().unwrap_or_default() {
            if self.interrupted.insert(msg_id)
                && interrupted_panes.insert(pane)
                && let Some(handle) = self.runtime.panes.get(pane)
            {
                handle.send(PaneCmd::Interrupt);
            }
        }
        for delivery in ready_rx.try_recv().unwrap_or_default() {
            if !self.delivering.insert(delivery.session) {
                continue;
            }
            let handle = self.runtime.panes.get(delivery.pane);
            let (facts, store) = (self.facts_tx.clone(), self.store.clone());
            tokio::spawn(async move {
                let (session, parcel, mid_turn) =
                    (delivery.session, delivery.parcel, delivery.mid_turn);
                let sent = match &handle {
                    Some(handle) => match paste(handle, delivery.prompt).await {
                        Ok(()) => {
                            tokio::time::sleep(ENTER_DELAY).await;
                            submit(&store, handle, delivery.pane, session).await
                        }
                        Err(reason) => Err(reason),
                    },
                    None => Err("the pane is not running".to_owned()),
                };
                if let Err(reason) = sent {
                    let _ = facts.send(Fact::ParcelNotTyped {
                        session,
                        parcel,
                        reason,
                    });
                    return;
                }
                let _ = facts.send(Fact::ParcelEntered { session });
                if mid_turn {
                    let _ = facts.send(Fact::ParcelMidTurnDelivered { parcel });
                } else {
                    tokio::time::sleep(CONFIRM_WAIT).await;
                    let _ = facts.send(Fact::ParcelUnconfirmed { parcel });
                }
            });
        }
    }

    /// Registers a waiting integration, answering at once when its request
    /// is already over, and lets it go when its time is nearly up.
    pub(super) async fn hold(
        &mut self,
        request: RequestId,
        decision: oneshot::Sender<Option<Answer>>,
    ) {
        let found = match self.store.model().await {
            Ok(model) => model.requests.get(&request).cloned(),
            Err(e) => {
                tracing::error!(error = %e, "held request: model unreadable");
                None
            }
        };
        let Some(r) = found else {
            let _ = decision.send(None);
            return;
        };
        if !r.status.is_open() {
            let answer = r
                .resolution
                .filter(|x| x.status == RequestStatus::Answered)
                .and_then(|x| x.answer);
            let _ = decision.send(answer);
            return;
        }
        self.waiters.insert(request, decision);
        let facts = self.facts_tx.clone();
        let wait_ms = r.hold_until_ms.map_or(0, |until| until - now_ms()).max(0);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(wait_ms.unsigned_abs())).await;
            let _ = facts.send(Fact::Unhold { request });
        });
    }

    /// Types the answer `request` is being answered with into its pane, and
    /// answers the command once typed, or with why it was not.
    pub(super) async fn type_answer(
        &mut self,
        request: RequestId,
        typed: Result<ReplyBody, CommandError>,
        reply: Reply,
    ) {
        let found = self
            .store
            .model()
            .await
            .ok()
            .and_then(|m| m.requests.get(&request).cloned());
        let Some(r) = found else {
            let _ = reply.send(typed);
            return;
        };
        let answer = r.resolution.as_ref().and_then(|x| x.answer.clone());
        let prompt = r
            .agent
            .as_deref()
            .and_then(|a| termada_agents::prompt_for(a, r.kind));
        let (Some(prompt), Some(answer)) = (prompt, answer) else {
            let agent = r.agent.as_deref().unwrap_or("this agent");
            let reason = format!("Termada cannot type answers for {agent}; answer in the terminal");
            match self.fail_typing(request, &reason).await {
                Ok(written) => self.publish(written),
                Err(e) => tracing::error!(error = %e, "failed answer not saved"),
            }
            let _ = reply.send(Err(CommandError::Invalid { reason }));
            return;
        };
        let handle = self.runtime.panes.get(r.pane);
        let facts = self.facts_tx.clone();
        let store = self.store.clone();
        tokio::spawn(async move {
            let (done, checked) = oneshot::channel();
            let sent = handle.as_ref().is_some_and(|h| {
                h.send(PaneCmd::TypeAnswer {
                    prompt: prompt.clone(),
                    request: Box::new(r),
                    answer,
                    reply: done,
                })
            });
            let outcome = match tokio::time::timeout(TYPE_LIMIT, checked).await {
                Ok(Ok(outcome)) if sent => outcome.map_err(|m| m.to_string()),
                _ => Err("the pane is not running".to_owned()),
            };
            let (Ok(()), Some(handle)) = (&outcome, handle) else {
                let detail = outcome.err().unwrap_or_default();
                let _ = facts.send(Fact::TypingFailed {
                    request,
                    reason: format!(
                        "the pane does not show this prompt ({detail}); answer in the terminal"
                    ),
                    reply,
                });
                return;
            };
            let _ = reply.send(typed);
            let took = confirmed(&store, &handle, request, &prompt).await;
            if let Some(took) = took {
                let _ = facts.send(Fact::Typed { request, took });
            }
        });
    }

    pub(super) async fn fail_typing(
        &mut self,
        request: RequestId,
        reason: &str,
    ) -> Result<Vec<EventEnvelope>, crate::store::StoreError> {
        let reason = reason.to_owned();
        self.store
            .record_with(move |model, _| crate::domain::answer_failed(model, request, &reason))
            .await
    }
}
