//! Who may connect and what a view-only device may do.

use super::*;

/// How long a revoked device's connection stays open, so the reply to a
/// device removing itself reaches it.
pub(crate) const REVOKE_GRACE: Duration = Duration::from_millis(500);

/// What a view-only device is told when it tries to change something.
pub(super) const VIEW_ONLY: &str =
    "this device is paired view-only; pair it again with full access to change things";

/// The paired device with key `fingerprint`, if this machine knows it.
pub(crate) async fn paired(hub: &Hub, fingerprint: &str) -> Option<Peer> {
    match hub.store.model().await {
        Ok(model) => model.peers.get(fingerprint).cloned(),
        Err(e) => {
            tracing::warn!(error = %e, "cannot read paired devices");
            None
        }
    }
}

/// Waits until the pairing of `fingerprint` is taken back: true then,
/// false when the events end. After missing events it asks the model, so
/// a revoke among them still counts.
pub(crate) async fn taken_back(
    hub: &Hub,
    events: &mut broadcast::Receiver<EventEnvelope>,
    fingerprint: &str,
) -> bool {
    loop {
        match events.recv().await {
            Ok(e) if matches!(&e.event, Event::PeerRevoked { fingerprint: f } if f == fingerprint) =>
            {
                return true;
            }
            Ok(_) => {}
            Err(broadcast::error::RecvError::Lagged(_)) => {
                if paired(hub, fingerprint).await.is_none() {
                    return true;
                }
            }
            Err(broadcast::error::RecvError::Closed) => return false,
        }
    }
}

/// Ends a device's connection when its pairing is taken back.
pub(super) async fn watch_revoke(
    hub: Hub,
    mut events: broadcast::Receiver<EventEnvelope>,
    fingerprint: String,
    out: mpsc::Sender<ServerMsg>,
    revoked: watch::Sender<bool>,
) {
    if taken_back(&hub, &mut events, &fingerprint).await {
        tokio::time::sleep(REVOKE_GRACE).await;
        let reason = "this machine took the pairing back".to_owned();
        let _ = out.send(ServerMsg::Refused { reason }).await;
        let _ = revoked.send(true);
    }
}

/// The answer sent in place of a reply of `len` bytes, too large for one
/// message; none for a message no client waits for.
pub(super) fn too_large(msg: &ServerMsg, len: usize) -> Option<ServerMsg> {
    let error = CommandError::Invalid {
        reason: format!(
            "the answer was {} MiB, more than one message carries",
            len >> 20
        ),
    };
    match msg {
        ServerMsg::Snapshot { .. } => Some(ServerMsg::Refused {
            reason: format!(
                "projects too large to load ({} MiB); chats are still running",
                len >> 20
            ),
        }),
        ServerMsg::Reply { id, .. } => Some(ServerMsg::Reply {
            id: *id,
            result: Err(error),
        }),
        ServerMsg::QueryResult { id, .. } => Some(ServerMsg::QueryResult {
            id: *id,
            result: Err(error),
        }),
        _ => None,
    }
}

pub(super) async fn refuse<W: AsyncWrite + Unpin>(
    writer: &mut W,
    reason: String,
) -> Result<(), FrameError> {
    write_frame_async(writer, &ServerMsg::Refused { reason }).await
}

/// The answer the view-only device `own` gets instead of acting on `msg`,
/// or `None` when it may send it. It may remove its own pairing.
pub(super) fn view_only_answer(msg: &ClientMsg, own: &str) -> Option<Option<ServerMsg>> {
    let refused = || CommandError::Invalid {
        reason: VIEW_ONLY.into(),
    };
    match msg {
        ClientMsg::Command {
            command: termada_proto::Command::PeerRevoke { peer },
            ..
        } if peer == own => None,
        ClientMsg::Command { id, .. } => Some(Some(ServerMsg::Reply {
            id: *id,
            result: Err(refused()),
        })),
        ClientMsg::Run { id, .. } => Some(Some(ServerMsg::Ran {
            id: *id,
            result: Err(VIEW_ONLY.into()),
        })),
        ClientMsg::Steer { id, .. } => Some(Some(ServerMsg::Steered {
            id: *id,
            clients: 0,
        })),
        ClientMsg::Prompt { id, .. } => Some(Some(ServerMsg::PromptResult {
            id: *id,
            answer: Err(VIEW_ONLY.into()),
        })),
        ClientMsg::PromptAnswer { .. } => Some(None),
        // The client shows it is view-only and does not send typing; any
        // that arrives is dropped, as is sizing or scrolling a pane other
        // people see.
        ClientMsg::Input { .. }
        | ClientMsg::ViewSize { .. }
        | ClientMsg::Scroll { .. }
        | ClientMsg::HostColors { .. } => Some(None),
        _ => None,
    }
}
