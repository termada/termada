//! The device side of a link: dial a machine over QUIC, and give the
//! synchronous terminal client an ordinary socket that carries the Termada
//! protocol: the control stream, with screen frames from datagrams joined in.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use termada_proto::{
    LinkDatagram, MAX_FRAME, ServerMsg, encode_frame, from_cbor, read_frame_bytes_async, to_cbor,
};
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use crate::sync::FrameFilter;
use crate::tunnel::Tunnels;
use crate::{ALPN_SESSION, Identity, LinkError, SERVER_NAME, client_config};

/// Messages waiting for the client to read them.
const TO_CLIENT: usize = 64;

/// No QUIC handshake in this long means UDP is blocked.
pub const HANDSHAKE: Duration = Duration::from_secs(2);

/// The close code a machine sends a key it does not know.
pub const CLOSE_NOT_PAIRED: u32 = 1;
/// The close code a machine sends when it takes a pairing back.
pub const CLOSE_REVOKED: u32 = 2;
/// The close code a machine sends a pairing when no invitation is open.
pub const CLOSE_NO_INVITATION: u32 = 3;

/// A link the terminal client reads and writes like a local socket.
#[derive(Debug)]
pub struct Connected {
    /// The client's end of the bridge.
    pub stream: termada_support::local::Stream,
    /// The address that answered.
    pub address: SocketAddr,
    /// Why the machine closed the link, set before the socket reads its
    /// end.
    pub ended: Arc<OnceLock<String>>,
    /// Forwards the machine's ports here while the link lasts.
    pub tunnels: Tunnels,
}

/// Dials `addresses` of `host` at once and keeps the first that completes
/// a handshake with the pinned key (`pin`, or any key while pairing).
pub async fn dial(
    identity: &Identity,
    pin: Option<&str>,
    alpn: &[u8],
    host: &str,
    addresses: &[SocketAddr],
) -> Result<(quinn::Endpoint, quinn::Connection), LinkError> {
    let config = client_config(identity, pin, alpn)?;
    let mut attempts = JoinSet::new();
    for &address in addresses {
        attempts.spawn(attempt(config.clone(), address));
    }
    let mut last = None;
    let first = tokio::time::timeout(HANDSHAKE, async {
        while let Some(done) = attempts.join_next().await {
            match done {
                Ok(Ok(found)) => return Some(found),
                Ok(Err(e)) => last = Some(e),
                Err(e) => last = Some(e.to_string()),
            }
        }
        None
    })
    .await;
    attempts.abort_all();
    match first {
        Ok(Some(found)) => Ok(found),
        Ok(None) => Err(LinkError::Connection(match last {
            Some(reason) => format!("cannot reach {host}: {reason}"),
            None => format!("no address known for {host}"),
        })),
        Err(_) => Err(LinkError::NoHandshake {
            host: host.to_owned(),
            port: addresses.first().map_or(crate::PORT, SocketAddr::port),
            seconds: HANDSHAKE.as_secs(),
        }),
    }
}

async fn attempt(
    config: quinn::ClientConfig,
    address: SocketAddr,
) -> Result<(quinn::Endpoint, quinn::Connection), String> {
    let local: SocketAddr = if address.is_ipv4() {
        (Ipv4Addr::UNSPECIFIED, 0).into()
    } else {
        (Ipv6Addr::UNSPECIFIED, 0).into()
    };
    let endpoint = quinn::Endpoint::client(local).map_err(|e| e.to_string())?;
    let conn = endpoint
        .connect_with(config, address, SERVER_NAME)
        .map_err(|e| e.to_string())?
        .await
        .map_err(|e| why_closed(&e))?;
    Ok((endpoint, conn))
}

/// Says why a connection ended in the words a person needs.
pub fn why_closed(error: &quinn::ConnectionError) -> String {
    match error {
        quinn::ConnectionError::ApplicationClosed(close) => match close.error_code.into_inner() {
            c if c == u64::from(CLOSE_NOT_PAIRED) => {
                "this machine does not know this device; pair again".into()
            }
            c if c == u64::from(CLOSE_REVOKED) => "this machine took the pairing back".into(),
            c if c == u64::from(CLOSE_NO_INVITATION) => {
                "no invitation is open there; run `termada machine invite` on it".into()
            }
            _ if close.reason.is_empty() => "the other side closed the connection".into(),
            _ => String::from_utf8_lossy(&close.reason).into_owned(),
        },
        quinn::ConnectionError::TimedOut => "no answer".into(),
        other => other.to_string(),
    }
}

/// Dials a paired machine and returns a socket the synchronous client uses
/// like the local daemon's. A thread runs the link until either side
/// closes.
pub fn connect_blocking(
    identity: Identity,
    pin: String,
    host: String,
    addresses: Vec<SocketAddr>,
) -> Result<Connected, LinkError> {
    let (ours, theirs) = termada_support::local::pair().map_err(|source| LinkError::Io {
        what: "cannot make a socket pair",
        path: "-".into(),
        source,
    })?;
    let (ready, answer) = std::sync::mpsc::channel();
    let ended = Arc::new(OnceLock::new());
    let why = Arc::clone(&ended);
    let (tunnels, asks) = Tunnels::new();
    std::thread::Builder::new()
        .name("termada-link".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(r) => r,
                Err(e) => {
                    let _ = ready.send(Err(LinkError::setup(e)));
                    return;
                }
            };
            runtime.block_on(async move {
                let found = dial(&identity, Some(&pin), ALPN_SESSION, &host, &addresses).await;
                let (endpoint, conn) = match found {
                    Ok(found) => found,
                    Err(e) => {
                        let _ = ready.send(Err(e));
                        return;
                    }
                };
                let streams = conn
                    .open_bi()
                    .await
                    .map_err(|e| LinkError::Connection(why_closed(&e)));
                let (send, recv) = match streams {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = ready.send(Err(e));
                        return;
                    }
                };
                let _ = ready.send(Ok(conn.remote_address()));
                let forwarding = tokio::spawn(crate::tunnel::serve(conn.clone(), asks));
                bridge(theirs, send, recv, &conn, &why).await;
                forwarding.abort();
                conn.close(0u32.into(), b"done");
                let _ = tokio::time::timeout(Duration::from_secs(1), endpoint.wait_idle()).await;
            });
        })
        .map_err(LinkError::setup)?;
    let address = answer
        .recv()
        .map_err(|_| LinkError::Setup("the link thread stopped".into()))??;
    Ok(Connected {
        stream: ours,
        address,
        ended,
        tunnels,
    })
}

/// Carries the protocol between the local socket and the machine until the
/// machine's side ends, or the client's side ends and the machine has had a
/// moment to finish. Screen frames that came as datagrams or on short
/// streams join the control stream's messages on the way to the client.
/// When the machine closes the connection, `ended` says why before the
/// local socket ends.
async fn bridge(
    local: termada_support::local::Stream,
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
    conn: &quinn::Connection,
    ended: &Arc<OnceLock<String>>,
) {
    let local = match local
        .set_nonblocking(true)
        .and_then(|()| termada_support::local::AsyncStream::from_std(local))
    {
        Ok(l) => l,
        Err(e) => {
            tracing::debug!(error = %e, "cannot bridge the link");
            return;
        }
    };
    let (mut local_read, mut local_write) = local.into_split();
    let (to_client, mut queue) = mpsc::channel::<Vec<u8>>(TO_CLIENT);
    let writer = tokio::spawn(async move {
        while let Some(bytes) = queue.recv().await {
            if local_write.write_all(&bytes).await.is_err() {
                break;
            }
        }
        let _ = local_write.shutdown().await;
    });
    let frames = tokio::spawn(frames(conn.clone(), to_client.clone()));
    let mut upstream = tokio::spawn(async move {
        let _ = tokio::io::copy(&mut local_read, &mut send).await;
        let _ = send.finish();
        let _ = send.stopped().await;
    });
    let (conn_down, ended) = (conn.clone(), Arc::clone(ended));
    let mut downstream = tokio::spawn(async move {
        while let Ok(bytes) = read_frame_bytes_async(&mut recv).await {
            if to_client.send(bytes).await.is_err() {
                break;
            }
        }
        if let Some(reason) = conn_down.close_reason() {
            let _ = ended.set(why_closed(&reason));
        }
    });
    // A finished task's handle must not be awaited again.
    let (up_done, down_done) = tokio::select! {
        _ = &mut downstream => (false, true),
        _ = &mut upstream => {
            let down = tokio::time::timeout(Duration::from_secs(5), &mut downstream).await;
            (true, down.is_ok())
        }
    };
    // The writer ends once every task that feeds it has.
    for (task, done) in [
        (upstream, up_done),
        (downstream, down_done),
        (frames, false),
    ] {
        if !done {
            task.abort();
            let _ = task.await;
        }
    }
    let _ = writer.await;
}

/// Passes on each screen frame the machine sends as a datagram or on a
/// short stream, newest only, and acknowledges it.
async fn frames(conn: quinn::Connection, to_client: mpsc::Sender<Vec<u8>>) {
    let mut filter = FrameFilter::default();
    let (streamed_tx, mut streamed) = mpsc::channel::<Vec<u8>>(TO_CLIENT);
    loop {
        let body = tokio::select! {
            datagram = conn.read_datagram() => match datagram {
                Ok(d) => d.to_vec(),
                Err(_) => return,
            },
            stream = conn.accept_uni() => {
                let Ok(mut stream) = stream else { return };
                let streamed_tx = streamed_tx.clone();
                tokio::spawn(async move {
                    if let Ok(body) = stream.read_to_end(MAX_FRAME).await {
                        let _ = streamed_tx.send(body).await;
                    }
                });
                continue;
            }
            Some(body) = streamed.recv() => body,
        };
        let frame = match from_cbor::<LinkDatagram>(&body) {
            Ok(LinkDatagram::Frame(frame)) => frame,
            Ok(LinkDatagram::Ack { .. }) => continue,
            Err(e) => {
                tracing::debug!(error = %e, "bad datagram from the machine");
                continue;
            }
        };
        if !filter.accept(&frame) {
            continue;
        }
        let (pane, number) = (frame.pane, frame.number);
        let Ok(bytes) = encode_frame(&ServerMsg::Frame(frame)) else {
            continue;
        };
        if to_client.send(bytes).await.is_err() {
            return;
        }
        if let Ok(ack) = to_cbor(&LinkDatagram::Ack { pane, number }) {
            let _ = conn.send_datagram(ack.into());
        }
    }
}
