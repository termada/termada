//! The device side of tunnels: a local port that reaches a port a pane's
//! programs listen on, through the link. Each local TCP connection
//! becomes its own bulk stream that starts with `ClientMsg::Tunnel`.
//! Listeners bind loopback only and end with the link.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use termada_proto::{ClientMsg, PaneId, ServerMsg, read_frame_async, write_frame_async};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

/// How long a forward may take to answer.
const ANSWER: Duration = Duration::from_secs(15);

/// One request to forward a port.
#[derive(Debug)]
pub(crate) struct Ask {
    pane: PaneId,
    port: u16,
    reply: std::sync::mpsc::Sender<Result<SocketAddr, String>>,
}

/// Asks a link to forward ports; cheap to clone.
#[derive(Debug, Clone)]
pub struct Tunnels {
    asks: mpsc::UnboundedSender<Ask>,
}

impl Tunnels {
    pub(crate) fn new() -> (Self, mpsc::UnboundedReceiver<Ask>) {
        let (asks, rx) = mpsc::unbounded_channel();
        (Self { asks }, rx)
    }

    /// The local address that reaches `port` of `pane` on the machine:
    /// the same port number when it is free here. Blocks until the machine
    /// agrees or says why not.
    pub fn forward(&self, pane: PaneId, port: u16) -> Result<SocketAddr, String> {
        let (reply, answer) = std::sync::mpsc::channel();
        self.asks
            .send(Ask { pane, port, reply })
            .map_err(|_| "the link to the machine has ended".to_owned())?;
        answer
            .recv_timeout(ANSWER)
            .map_err(|_| "the machine did not answer about the port".to_owned())?
    }
}

/// Answers forward requests for the connection until the asking side
/// goes; listeners already open stay until the link ends.
pub(crate) async fn serve(conn: quinn::Connection, mut asks: mpsc::UnboundedReceiver<Ask>) {
    let mut open: HashMap<(PaneId, u16), SocketAddr> = HashMap::new();
    while let Some(ask) = asks.recv().await {
        let key = (ask.pane, ask.port);
        let result = match open.get(&key) {
            Some(address) => Ok(*address),
            None => listen(&conn, ask.pane, ask.port).await,
        };
        if let Ok(address) = result {
            open.insert(key, address);
        }
        let _ = ask.reply.send(result);
    }
}

/// Checks once that the machine opens `port`, then listens here for
/// connections to carry there.
async fn listen(conn: &quinn::Connection, pane: PaneId, port: u16) -> Result<SocketAddr, String> {
    // The first stream only asks, so the person hears why at once.
    drop(open_stream(conn, pane, port).await?);
    let listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await {
        Ok(l) => l,
        Err(_) => TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|e| format!("cannot listen on this device: {e}"))?,
    };
    let address = listener
        .local_addr()
        .map_err(|e| format!("cannot listen on this device: {e}"))?;
    let conn = conn.clone();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let conn = conn.clone();
            tokio::spawn(async move {
                if let Ok(stream) = open_stream(&conn, pane, port).await {
                    carry(tcp, stream).await;
                }
            });
        }
    });
    Ok(address)
}

/// A stream the machine has connected to `port`.
async fn open_stream(
    conn: &quinn::Connection,
    pane: PaneId,
    port: u16,
) -> Result<(quinn::SendStream, quinn::RecvStream), String> {
    let (mut send, mut recv) = conn
        .open_bi()
        .await
        .map_err(|e| format!("the link to the machine has ended: {e}"))?;
    write_frame_async(&mut send, &ClientMsg::Tunnel { pane, port })
        .await
        .map_err(|e| format!("cannot ask the machine: {e}"))?;
    match read_frame_async::<_, ServerMsg>(&mut recv).await {
        Ok(ServerMsg::Tunneled) => Ok((send, recv)),
        Ok(ServerMsg::Refused { reason }) => Err(reason),
        Ok(other) => Err(format!("the machine answered {other:?}")),
        Err(e) => Err(format!("the machine did not open the port: {e}")),
    }
}

/// Copies both ways between the local connection and the stream.
async fn carry(tcp: TcpStream, (mut send, mut recv): (quinn::SendStream, quinn::RecvStream)) {
    let (mut from_tcp, mut to_tcp) = tcp.into_split();
    let up = async {
        let _ = tokio::io::copy(&mut from_tcp, &mut send).await;
        let _ = send.finish();
    };
    let down = async {
        let _ = tokio::io::copy(&mut recv, &mut to_tcp).await;
        let _ = to_tcp.shutdown().await;
    };
    tokio::join!(up, down);
}
