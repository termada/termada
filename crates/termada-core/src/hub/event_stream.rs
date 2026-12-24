//! Streams events to a subscribed client.

use super::*;

/// Sends a snapshot or the missed events, then live events, with no gap.
pub(super) async fn stream_events(
    store: Store,
    mut live: broadcast::Receiver<EventEnvelope>,
    from_seq: Option<u64>,
    minor: u16,
    out: mpsc::Sender<ServerMsg>,
) {
    let Some(mut last) = catch_up(&store, from_seq, minor, &out).await else {
        return;
    };
    loop {
        let next = match live.recv().await {
            Ok(env) if env.seq <= last => continue,
            Ok(env) if env.seq == last + 1 && reads(minor, &env.event) => {
                send_events(vec![env], &mut last, &out)
                    .await
                    .then_some(last)
            }
            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {
                catch_up(&store, Some(last), minor, &out).await
            }
            Err(broadcast::error::RecvError::Closed) => return,
        };
        match next {
            Some(seq) => last = seq,
            None => return,
        }
    }
}

/// Sends what a client that saw events up to `from` lacks, and returns
/// the seq it has then; `None` when the stream must end. A client with
/// nothing, ahead of the log (it saw another database), behind the
/// retention or too old for an event it lacks gets a snapshot. A store
/// that cannot be read is reported.
pub(super) async fn catch_up(
    store: &Store,
    from: Option<u64>,
    minor: u16,
    out: &mpsc::Sender<ServerMsg>,
) -> Option<u64> {
    let (model, head) = match store.model_at().await {
        Ok(at) => at,
        Err(e) => return lost(e, out).await,
    };
    if let Some(mut last) = from.filter(|seq| *seq <= head) {
        match store.events_after(last).await {
            Ok(events) if events.iter().all(|env| reads(minor, &env.event)) => {
                return send_events(events, &mut last, out).await.then_some(last);
            }
            Ok(_) | Err(StoreError::Pruned { .. }) => {}
            Err(e) => return lost(e, out).await,
        }
    }
    let snapshot = ServerMsg::Snapshot {
        seq: head,
        model: model_for(minor, model),
    };
    out.send(snapshot).await.is_ok().then_some(head)
}

/// Whether a client of protocol `minor` knows `event`; one that does not
/// gets a snapshot in its place.
fn reads(minor: u16, event: &Event) -> bool {
    minor
        >= match event {
            Event::TurnChangesUnavailable { .. } => termada_proto::TURN_CHANGES_MINOR,
            Event::SessionGrouped { .. } => termada_proto::GROUP_MINOR,
            Event::SessionSlept { .. } | Event::SessionWakesItself { .. } => {
                termada_proto::SLEEP_MINOR
            }
            _ => 0,
        }
}

/// The model as a client of protocol `minor` reads it.
pub(super) fn model_for(minor: u16, model: Arc<termada_proto::Model>) -> termada_proto::Model {
    let model = Arc::unwrap_or_clone(model);
    if minor < termada_proto::TURN_FILES_MINOR {
        return model;
    }
    model.for_client()
}

/// Ends a client's event stream on a store error, telling it why.
pub(super) async fn lost(e: StoreError, out: &mpsc::Sender<ServerMsg>) -> Option<u64> {
    tracing::warn!(error = %e, "an event stream ended");
    let reason = format!("the daemon could not read its event log ({e}); start the daemon again");
    let _ = out.send(ServerMsg::Refused { reason }).await;
    None
}

/// Sends `events` in order, moving `last` along. False when the client is
/// gone.
pub(super) async fn send_events(
    events: Vec<EventEnvelope>,
    last: &mut u64,
    out: &mpsc::Sender<ServerMsg>,
) -> bool {
    for env in events {
        *last = env.seq;
        if out.send(ServerMsg::Event(env)).await.is_err() {
            return false;
        }
    }
    true
}
