//! Tunnels: a paired device opens a dev server running here in its own
//! browser. Each Termada Link stream that starts with `ClientMsg::Tunnel`
//! carries one TCP connection to a port a pane's programs listen on;
//! nothing listens on the network for it.

use std::net::SocketAddr;

use termada_proto::{PaneId, Peer, Scope, ServerMsg, write_frame_async};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::hub::Hub;

/// Connects the stream to `port` of `pane` for the paired device `peer`,
/// when it has full scope and a program in the pane listens there; else
/// says why.
pub async fn serve<R, W>(
    hub: Hub,
    peer: Peer,
    pane: PaneId,
    port: u16,
    mut reader: R,
    mut writer: W,
) where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let connected = match open(&hub, &peer, pane, port).await {
        Ok(tcp) => tcp,
        Err(reason) => {
            let _ = write_frame_async(&mut writer, &ServerMsg::Refused { reason }).await;
            let _ = writer.shutdown().await;
            return;
        }
    };
    if write_frame_async(&mut writer, &ServerMsg::Tunneled)
        .await
        .is_err()
    {
        return;
    }
    let (mut from_tcp, mut to_tcp) = connected.into_split();
    let up = async {
        let _ = tokio::io::copy(&mut reader, &mut to_tcp).await;
        let _ = to_tcp.shutdown().await;
    };
    let down = async {
        let _ = tokio::io::copy(&mut from_tcp, &mut writer).await;
        let _ = writer.shutdown().await;
    };
    tokio::join!(up, down);
}

/// The TCP connection to `port`, checked against what the pane's programs
/// listen on now.
async fn open(hub: &Hub, peer: &Peer, pane: PaneId, port: u16) -> Result<TcpStream, String> {
    if peer.scope == Scope::View {
        return Err(
            "this device is paired to look only; pair it again with full access to open a pane's ports"
                .into(),
        );
    }
    let model = hub.store.model().await.map_err(|e| e.to_string())?;
    let bound =
        tokio::task::spawn_blocking(move || crate::processes::listening_on(&model, pane, port))
            .await
            .map_err(|e| format!("the port check failed ({e})"))??;
    let address = SocketAddr::new(crate::processes::reach(bound), port);
    TcpStream::connect(address)
        .await
        .map_err(|e| format!("cannot reach port {port} here: {e}"))
}
