//! Termada Link on the machine: invitations, and the QUIC listener
//! that serves paired devices with their scope.
//!
//! The listener runs only while a device is paired or an invitation is
//! open, so a machine that never pairs opens no port.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use termada_config::Listen;
use termada_link::{
    ALPN_PAIR, ALPN_SESSION, CLOSE_NO_INVITATION, CLOSE_NOT_PAIRED, CLOSE_REVOKED, Identity,
    Invitation, LinkError, Offer, PairAnswer, accept_pairing, peer_fingerprint,
};
use termada_proto::{Command, CommandId, Event, JobDone, Peer, Scope};
use tokio::sync::{Notify, broadcast, watch};

use crate::hub::{self, Hub};
use crate::link_keys;
use crate::screen_sync::Datagrams;

/// How often the listener checks whether an invitation ran out.
const RECHECK: Duration = Duration::from_secs(15);
/// How long a pairing exchange may take.
const PAIRING_LIMIT: Duration = Duration::from_secs(30);
/// How long an invite waits for the listener to bind.
const BIND_WAIT: Duration = Duration::from_secs(5);
/// How long a stopping daemon waits for devices to hear it close.
const STOP_WAIT: Duration = Duration::from_millis(500);

/// What the listener is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listening {
    /// Not listening: nothing is paired and no invitation is open.
    Off,
    /// Listening on this UDP port.
    On(u16),
    /// It could not listen, and why.
    Failed(String),
}

/// Invitations and the listener's state, shared by the hub and the
/// listener task.
#[derive(Debug, Clone)]
pub struct Link {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    invitation: Mutex<Option<Invitation>>,
    changed: Notify,
    listening: watch::Sender<Listening>,
    /// `data/link`: this machine's key.
    dir: PathBuf,
    /// `state/link/port`: the port in use, for `termada doctor`.
    port_file: PathBuf,
    /// The state folder, which keeps the machines this one paired with.
    state: PathBuf,
    /// The binary paired devices' ssh keys run (`gate --link`).
    bin: PathBuf,
    /// The endpoint while listening, so stopping the daemon can close it.
    endpoint: Mutex<Option<quinn::Endpoint>>,
}

impl Link {
    /// The machine's Link state, keeping its key under `paths.data/link`.
    pub fn new(paths: &crate::Paths, bin: PathBuf) -> Self {
        Self {
            inner: Arc::new(Inner {
                invitation: Mutex::new(None),
                changed: Notify::new(),
                listening: watch::channel(Listening::Off).0,
                dir: paths.data.join("link"),
                port_file: paths.state.join("link/port"),
                state: paths.state.clone(),
                bin,
                endpoint: Mutex::new(None),
            }),
        }
    }

    fn invitation(&self) -> std::sync::MutexGuard<'_, Option<Invitation>> {
        self.inner
            .invitation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Tells every connected device the daemon is stopping, so each
    /// reconnects at once instead of waiting out the idle timeout.
    pub async fn stop(&self) {
        let endpoint = self
            .inner
            .endpoint
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(endpoint) = endpoint {
            endpoint.close(0u32.into(), b"the machine's daemon is restarting");
            let _ = tokio::time::timeout(STOP_WAIT, endpoint.wait_idle()).await;
        }
    }

    fn open_invitation(&self) -> Option<Invitation> {
        self.invitation().clone().filter(|i| i.open(Instant::now()))
    }

    /// Opens an invitation (replacing any open one) once the listener is
    /// up, and says how to use it.
    pub async fn invite(&self, view: bool) -> Result<JobDone, String> {
        if !crate::panes::settings().link.enabled {
            return Err("Termada Link is off on this machine ([link] enabled = false)".into());
        }
        let invitation = Invitation::new(view).map_err(|e| e.to_string())?;
        let shown = invitation.shown();
        *self.invitation() = Some(invitation);
        // A failure from an earlier try says nothing about this one: the
        // listener tries again on the notice below.
        self.inner.listening.send_if_modified(|l| {
            let failed = matches!(l, Listening::Failed(_));
            if failed {
                *l = Listening::Off;
            }
            failed
        });
        self.inner.changed.notify_one();
        let mut listening = self.inner.listening.subscribe();
        let state = tokio::time::timeout(
            BIND_WAIT,
            listening.wait_for(|l| !matches!(l, Listening::Off)),
        )
        .await
        .map_err(|_| "Termada Link did not start listening; see the daemon log".to_owned())?
        .map_err(|_| "the daemon is stopping".to_owned())?
        .clone();
        match state {
            Listening::On(port) => Ok(JobDone::Invited {
                code: shown,
                port,
                until_ms: crate::now_ms()
                    + i64::try_from(termada_link::OPEN_FOR.as_millis()).unwrap_or(i64::MAX),
            }),
            Listening::Failed(reason) => {
                *self.invitation() = None;
                Err(reason)
            }
            Listening::Off => Err("Termada Link stopped listening".into()),
        }
    }
}

/// Runs the listener whenever it is wanted, until the daemon stops.
pub async fn run(link: Link, hub: Hub) {
    let identity = match Identity::load_or_create(&link.inner.dir) {
        Ok(i) => i,
        Err(e) => {
            tracing::warn!(error = %e, "Termada Link cannot start");
            link.inner
                .listening
                .send_replace(Listening::Failed(e.to_string()));
            return;
        }
    };
    tokio::spawn(forget_revoked(hub.clone()));
    loop {
        if wanted(&link, &hub).await {
            listen(&link, &hub, &identity).await;
        } else {
            link.inner.listening.send_replace(Listening::Off);
            let _ = std::fs::remove_file(&link.inner.port_file);
            wait_for_change(&link, &hub).await;
        }
    }
}

/// Whether the listener should run: Link is on, and a device is paired or
/// an invitation is open.
async fn wanted(link: &Link, hub: &Hub) -> bool {
    if !crate::panes::settings().link.enabled {
        return false;
    }
    if link.open_invitation().is_some() {
        return true;
    }
    hub.store
        .model()
        .await
        .is_ok_and(|model| !model.peers.is_empty())
}

/// Waits for a pairing, a revoke, an invitation, or the next recheck.
async fn wait_for_change(link: &Link, hub: &Hub) {
    let mut events = hub.core.subscribe();
    tokio::select! {
        () = link.inner.changed.notified() => {}
        () = peer_change(&mut events) => {}
        () = tokio::time::sleep(RECHECK) => {}
    }
}

async fn peer_change(events: &mut broadcast::Receiver<termada_proto::EventEnvelope>) {
    loop {
        match events.recv().await {
            Ok(e)
                if matches!(
                    e.event,
                    Event::PeerPaired { .. } | Event::PeerRevoked { .. }
                ) =>
            {
                return;
            }
            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
        }
    }
}

/// Listens until the listener is no longer wanted.
async fn listen(link: &Link, hub: &Hub, identity: &Identity) {
    let settings = crate::panes::settings().link;
    let endpoint = match bind(identity, settings.port) {
        Ok(e) => e,
        Err(reason) => {
            tracing::warn!(%reason, "Termada Link cannot listen");
            link.inner.listening.send_replace(Listening::Failed(reason));
            wait_for_change(link, hub).await;
            return;
        }
    };
    let port = endpoint.local_addr().map_or(settings.port, |a| a.port());
    *link
        .inner
        .endpoint
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(endpoint.clone());
    write_port(&link.inner.port_file, port);
    link.inner.listening.send_replace(Listening::On(port));
    tracing::info!(port, listen = ?settings.listen, "Termada Link listening");
    let fingerprint = identity.fingerprint();
    loop {
        tokio::select! {
            incoming = endpoint.accept() => {
                let Some(incoming) = incoming else { break };
                // Read for each connection, so narrowing `listen` applies
                // at once.
                let listen = crate::panes::settings().link.listen;
                if allowed(listen, incoming.remote_address().ip()) {
                    tokio::spawn(connection(incoming, link.clone(), hub.clone(), fingerprint.clone()));
                } else {
                    incoming.ignore();
                }
            }
            () = wait_for_change(link, hub) => {
                if wanted(link, hub).await {
                    continue;
                }
                // A device just revoked hears why before its connection
                // ends. An invitation opened meanwhile keeps the listener:
                // either it saw On and is checked here after Off, or it
                // waits for the listener to start again.
                tokio::time::sleep(hub::REVOKE_GRACE * 3).await;
                link.inner.listening.send_replace(Listening::Off);
                if !wanted(link, hub).await {
                    break;
                }
                link.inner.listening.send_replace(Listening::On(port));
            }
        }
    }
    link.inner
        .endpoint
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    endpoint.close(0u32.into(), b"stopped");
    // The port is free only once every connection has drained.
    let _ = tokio::time::timeout(BIND_WAIT, endpoint.wait_idle()).await;
    tracing::info!("Termada Link stopped listening");
}

/// Binds the port on every address, IPv6 and IPv4 where the system allows.
fn bind(identity: &Identity, port: u16) -> Result<quinn::Endpoint, String> {
    let config = termada_link::server_config(identity).map_err(|e| e.to_string())?;
    let any6 = SocketAddr::from((Ipv6Addr::UNSPECIFIED, port));
    let any4 = SocketAddr::from((Ipv4Addr::UNSPECIFIED, port));
    quinn::Endpoint::server(config.clone(), any6)
        .or_else(|_| quinn::Endpoint::server(config, any4))
        .map_err(|e| format!("cannot listen on UDP {port}: {e} (set [link] port to another port)"))
}

fn write_port(file: &std::path::Path, port: u16) {
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(file, format!("{port}\n")) {
        tracing::debug!(error = %e, "cannot record the Link port");
    }
}

/// Whether a packet from `ip` may reach the listener under `[link] listen`.
fn allowed(listen: Listen, ip: IpAddr) -> bool {
    let ip = match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        v4 => v4,
    };
    let tailnet = match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            a == 100 && (64..128).contains(&b)
        }
        IpAddr::V6(v6) => v6.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    };
    let lan = match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_unique_local() || v6.is_unicast_link_local(),
    };
    match listen {
        Listen::All => true,
        Listen::Tailnet => tailnet || ip.is_loopback(),
        Listen::Lan => tailnet || lan || ip.is_loopback(),
    }
}

/// One QUIC connection: a session from a paired device, or a pairing.
async fn connection(incoming: quinn::Incoming, link: Link, hub: Hub, own: String) {
    let conn = match incoming.await {
        Ok(c) => c,
        Err(e) => {
            tracing::debug!(error = %e, "Link handshake failed");
            return;
        }
    };
    let alpn = conn
        .handshake_data()
        .and_then(|d| d.downcast::<quinn::crypto::rustls::HandshakeData>().ok())
        .and_then(|d| d.protocol);
    match alpn.as_deref() {
        Some(ALPN_SESSION) => session(conn, hub).await,
        Some(ALPN_PAIR) => pairing(conn, link, hub, own).await,
        _ => conn.close(CLOSE_NOT_PAIRED.into(), b""),
    }
}

/// Serves each stream of a paired device's connection, and ends the
/// connection when its pairing is taken back.
async fn session(conn: quinn::Connection, hub: Hub) {
    let Some(fingerprint) = peer_fingerprint(&conn) else {
        conn.close(CLOSE_NOT_PAIRED.into(), b"");
        return;
    };
    let mut events = hub.core.subscribe();
    if hub::paired(&hub, &fingerprint).await.is_none() {
        conn.close(CLOSE_NOT_PAIRED.into(), b"");
        return;
    }
    // Screens go as datagrams to the connection's first stream, the one a
    // terminal client opens.
    let datagrams = Datagrams::new(conn.clone());
    tokio::spawn(datagrams.clone().read_acks());
    let mut first = Some(datagrams);
    let revoke = hub::taken_back(&hub, &mut events, &fingerprint);
    tokio::pin!(revoke);
    loop {
        tokio::select! {
            streams = conn.accept_bi() => match streams {
                Ok((send, recv)) => {
                    let peer = Some(fingerprint.clone());
                    tokio::spawn(hub::serve_stream(hub.clone(), recv, send, peer, first.take()));
                }
                Err(_) => return,
            },
            gone = &mut revoke => {
                if gone {
                    // The hub tells the device why after the same grace;
                    // closing waits for that message to go out.
                    tokio::time::sleep(hub::REVOKE_GRACE * 3).await;
                    conn.close(CLOSE_REVOKED.into(), b"");
                }
                return;
            }
        }
    }
}

/// Answers a device that claims to hold the open invitation's code.
async fn pairing(conn: quinn::Connection, link: Link, hub: Hub, own: String) {
    let Some(invitation) = link.open_invitation() else {
        conn.close(CLOSE_NO_INVITATION.into(), b"");
        return;
    };
    let offer = Offer {
        name: hub.machine.name.clone(),
        machine_id: hub.machine.id.clone(),
    };
    let proven = tokio::time::timeout(
        PAIRING_LIMIT,
        accept_pairing(&conn, &own, &invitation.code, &offer),
    )
    .await;
    let proven = match proven {
        Ok(Ok(p)) => p,
        Ok(Err(LinkError::Pairing(reason))) => {
            wrong_code(&link, &invitation.code);
            tracing::info!(%reason, "pairing refused");
            return;
        }
        Ok(Err(e)) => {
            tracing::debug!(error = %e, "pairing ended");
            return;
        }
        Err(_) => return,
    };
    // One use: whichever pairing finishes first takes it.
    let taken = {
        let mut open = link.invitation();
        if open.as_ref().is_some_and(|i| i.code == invitation.code) {
            open.take()
        } else {
            None
        }
    };
    let answer = match taken {
        Some(_) => {
            let from = conn.remote_address().ip();
            keep(&link, &hub, &proven.request, invitation.view, from).await
        }
        None => Err("the invitation was used or withdrawn; ask for a new code".into()),
    };
    if let Err(e) = proven.answer(answer).await {
        tracing::debug!(error = %e, "pairing answer not delivered");
    }
    // Only now may the listener stop, if nothing ended up paired.
    link.inner.changed.notify_one();
}

/// Counts a wrong proof; the fifth withdraws the invitation.
fn wrong_code(link: &Link, code: &str) {
    let mut open = link.invitation();
    if let Some(i) = open.as_mut().filter(|i| i.code == code) {
        i.wrong += 1;
        if i.wrong >= termada_link::WRONG_TRIES {
            tracing::warn!("five wrong pairing codes; the invitation is withdrawn");
            *open = None;
        }
    }
}

/// Records the device and its ssh key, and says what it was granted. A
/// device given full access that asks to be paired both ways is kept as a
/// machine of this one's too, reached at `from` on the port it named.
async fn keep(
    link: &Link,
    hub: &Hub,
    request: &termada_link::Request,
    view: bool,
    from: std::net::IpAddr,
) -> Result<PairAnswer, String> {
    let user = std::env::var("USER").unwrap_or_default();
    let host_keys = tokio::task::spawn_blocking(link_keys::host_keys)
        .await
        .unwrap_or_default();
    if !termada_link::usable_answer(&hub.machine.name, &user, &host_keys) {
        return Err(format!(
            "{} cannot pair: its host name, USER or an ssh host key is not usable",
            hub.machine.name
        ));
    }
    if let Some(back) = request.back.as_ref().filter(|_| !view) {
        let state = link.inner.state.clone();
        let known = tokio::task::spawn_blocking(move || termada_link::paired::load(&state))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        if termada_link::paired::name_taken(&known, &request.name, &back.machine_id) {
            return Err(format!(
                "this machine already reaches another machine named {}: pair under \
                 another name with --name",
                request.name
            ));
        }
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if let (Some(key), Some(home)) = (request.ssh_key.clone(), home.clone()) {
        let file = link_keys::authorized_keys(&home);
        let (bin, owner, fp, name) = (
            link.inner.bin.clone(),
            hub.machine.id.clone(),
            request.fingerprint.clone(),
            request.name.clone(),
        );
        tokio::task::spawn_blocking(move || link_keys::add(&file, &bin, &owner, &fp, &key, &name))
            .await
            .map_err(|e| e.to_string())??;
    }
    let peer = Peer {
        fingerprint: request.fingerprint.clone(),
        name: request.name.clone(),
        scope: if view { Scope::View } else { Scope::Full },
        ssh_key: request.ssh_key.clone(),
        paired_ms: crate::now_ms(),
    };
    if let Err(e) = hub
        .core
        .execute(CommandId::new(), Command::PeerPair { peer })
        .await
    {
        // Not paired: its ssh key, added above, goes again.
        keys_to_paired(hub).await;
        return Err(e.to_string());
    }
    let back = match request.back.clone().filter(|_| !view) {
        Some(back) => {
            let machine = termada_link::paired::Machine {
                name: request.name.clone(),
                machine_id: back.machine_id,
                fingerprint: request.fingerprint.clone(),
                addresses: vec![std::net::SocketAddr::new(from.to_canonical(), back.port)],
                user: String::new(),
                view: false,
                ssh: false,
                paired_ms: crate::now_ms(),
            };
            let state = link.inner.state.clone();
            let kept =
                tokio::task::spawn_blocking(move || termada_link::paired::keep(&state, machine))
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r.map_err(|e| e.to_string()));
            if let Err(e) = &kept {
                tracing::warn!(error = %e, device = %request.name, "device not kept as a machine");
            }
            kept.is_ok()
        }
        None => false,
    };
    tracing::info!(device = %request.name, view, back, "device paired");
    Ok(PairAnswer {
        view,
        user,
        host_keys,
        back,
    })
}

/// Removes the ssh keys in `authorized_keys` of devices no longer paired.
async fn keys_to_paired(hub: &Hub) {
    let (Some(home), Ok(model)) = (
        std::env::var_os("HOME").map(PathBuf::from),
        hub.store.model().await,
    ) else {
        return;
    };
    let file = link_keys::authorized_keys(&home);
    let paired: Vec<String> = model.peers.keys().cloned().collect();
    let owner = hub.machine.id.clone();
    let kept = tokio::task::spawn_blocking(move || link_keys::retain(&file, &owner, &paired)).await;
    if let Ok(Err(e)) = kept {
        tracing::warn!(error = %e, "cannot remove an unpaired device's ssh key");
    }
}

/// Keeps `authorized_keys` to the paired devices: at start, and after each
/// revoke (or missed events).
async fn forget_revoked(hub: Hub) {
    let mut events = hub.core.subscribe();
    loop {
        keys_to_paired(&hub).await;
        loop {
            match events.recv().await {
                Ok(e) if matches!(e.event, Event::PeerRevoked { .. }) => break,
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => break,
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    }
}
