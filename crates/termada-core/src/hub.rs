//! Client connections: the hello exchange, commands, queries, and
//! subscriptions that replay from the log without gaps.

mod admission;
mod answers;
mod event_stream;
mod queries;

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::store::{Store, StoreError};
use termada_proto::{
    ClientKind, ClientMsg, CommandError, Event, EventEnvelope, FLOAT_MINOR, FrameError, Hello,
    NOTIFY_MINOR, PROMPT_MINOR, PROTOCOL_MAJOR, PROTOCOL_MINOR, PaneId, PaneStatus, Query,
    QueryReply, RELOAD_MINOR, ServerMsg, Size, Steer, UNZOOM_MINOR, UiPromptAnswer, VIEW_MINOR,
    read_frame_async, write_frame_async,
};
use termada_proto::{InputEvent, Peer, Scope, WorkspaceId};
use termada_support::local::{self, AsyncStream};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Semaphore, broadcast, mpsc, oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};

use crate::core::CoreHandle;
use crate::pane_actor::{ConnId, PaneCmd, PaneHandle};
use crate::panes::Panes;
use crate::screen_sync::{self, Datagrams};
pub(crate) use admission::{REVOKE_GRACE, paired, taken_back};
use admission::{refuse, too_large, view_only_answer, watch_revoke};
use answers::answer;
use event_stream::stream_events;
use queries::{ask, ask_text, blocking, read_model, search_text};

/// How long a new connection may take to say hello.
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
/// Messages queued for one client before its senders wait.
const OUTBOX: usize = 256;
/// How long the PR tab waits on `gh` in all before giving up.
pub(crate) const GH_LIMIT: Duration = Duration::from_secs(15);

/// How many colour questions of one connection run at once.
const COLOUR_QUERIES: usize = 4;
/// How long an attach waits for a just-created pane's keeper to start.
const PANE_START_WAIT: Duration = Duration::from_secs(10);
/// Script requests kept for a terminal client that is slow to read them.
pub const STEER_BACKLOG: usize = 16;

static NEXT_CONN: AtomicU64 = AtomicU64::new(1);
static NEXT_PROMPT: AtomicU64 = AtomicU64::new(1);

/// Pending scriptable UI prompts (`termada prompt`), keyed by daemon-assigned ID.
pub type PendingPrompts = Arc<std::sync::Mutex<HashMap<u64, oneshot::Sender<UiPromptAnswer>>>>;

/// Removes a pending prompt entry if the waiting caller disconnects first.
struct PromptGuard {
    prompts: PendingPrompts,
    id: u64,
}

impl Drop for PromptGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.prompts.lock() {
            map.remove(&self.id);
        }
    }
}

/// What every connection shares.
#[derive(Debug, Clone)]
pub struct Hub {
    /// Reads go straight to the store.
    pub store: Store,
    /// Writes go through the core.
    pub core: CoreHandle,
    /// Running panes.
    pub panes: Panes,
    /// Script requests for terminal clients, which each subscribe.
    pub steer: broadcast::Sender<Steer>,
    /// Where checkpoints are kept, for review diffs.
    pub objects: std::path::PathBuf,
    /// This machine, named in the hello.
    pub machine: termada_proto::MachineInfo,
    /// Where machine work keeps its files.
    pub paths: Arc<crate::Paths>,
    /// Termada Link invitations and listener.
    pub link: crate::link::Link,
    /// The detection rules' catalog.
    pub catalog: Arc<crate::catalog::Catalog>,
    /// The newest published release.
    pub releases: Arc<crate::release::Releases>,
    /// The tab row's values worked out here.
    pub statuses: Arc<crate::status::Statuses>,
    /// Agents' transcripts read so far, for their chats' messages.
    pub chats: Arc<crate::chat::Chats>,
    /// Sends what programs here copy to a window on another machine.
    pub clipboard: Arc<crate::clipboard::Relay>,
    /// The binary this daemon started from, to switch to a newer one.
    pub binary: Arc<crate::update::Binary>,
    /// What the window that reported last shows.
    pub shown: Arc<std::sync::Mutex<termada_proto::Shown>>,
    /// Each plugin view's newest state, for windows that open later.
    pub views: Arc<std::sync::Mutex<BTreeMap<String, termada_proto::plugin_view::PluginView>>>,
    /// The paired devices with a window attached here, by fingerprint.
    pub attached: crate::held::Held,
    /// The agent installs running here.
    pub installs: Arc<crate::tools::Installs>,
    /// Scriptable UI prompts waiting for an attached window to answer.
    pub prompts: PendingPrompts,
}

/// Serves one client on the local socket until it disconnects.
pub async fn serve(hub: Hub, stream: AsyncStream) {
    let caller = local::async_peer_pid(&stream);
    let (reader, writer) = stream.into_split();
    serve_any(hub, reader, writer, None, None, caller).await;
}

/// Serves one client until it disconnects. `peer` is the paired device a
/// Termada Link connection proved it is; a local client may also name one
/// (`termada gate --link`). Either way the device's scope applies, and its
/// connection ends when its pairing is taken back. `datagrams` is the Link
/// connection's datagram side, which then carries the screens.
pub async fn serve_stream<R, W>(
    hub: Hub,
    reader: R,
    writer: W,
    peer: Option<String>,
    datagrams: Option<Datagrams>,
) where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    serve_any(hub, reader, writer, peer, datagrams, None).await;
}

/// [`serve_stream`], for a connection from local process `local` when
/// it is known: scoped control then applies to whom it speaks for.
async fn serve_any<R, W>(
    hub: Hub,
    mut reader: R,
    mut writer: W,
    peer: Option<String>,
    datagrams: Option<Datagrams>,
    local: Option<u32>,
) where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let hello = match tokio::time::timeout(HELLO_TIMEOUT, read_frame_async(&mut reader)).await {
        Ok(Ok(ClientMsg::Hello(h))) => h,
        // Only a paired device's Termada Link stream carries a tunnel or a
        // store request.
        Ok(Ok(first @ (ClientMsg::Tunnel { .. } | ClientMsg::Store(_)))) => {
            let found = match &peer {
                Some(fingerprint) => paired(&hub, fingerprint).await,
                None => None,
            };
            match (found, first) {
                (Some(p), ClientMsg::Tunnel { pane, port }) => {
                    crate::tunnel::serve(hub, p, pane, port, reader, writer).await;
                }
                (Some(p), ClientMsg::Store(ask)) => {
                    let data = hub.paths.data.clone();
                    crate::device_store::serve(data, p, ask, reader, writer).await;
                }
                _ => {
                    let reason = "only a device paired over Termada Link may open a pane's ports or keep archives here";
                    let _ = refuse(&mut writer, reason.into()).await;
                }
            }
            return;
        }
        Ok(Ok(_)) => {
            let _ = refuse(&mut writer, "say hello first".into()).await;
            return;
        }
        Ok(Err(e)) => {
            if !e.is_closed() {
                tracing::debug!(error = %e, "bad first frame");
            }
            return;
        }
        Err(_) => return,
    };
    if hello.major != PROTOCOL_MAJOR {
        let reason = format!(
            "this client speaks protocol {}.{}, but the daemon speaks {}.{}; \
             use the same Termada version for both (restart the daemon after upgrading)",
            hello.major, hello.minor, PROTOCOL_MAJOR, PROTOCOL_MINOR
        );
        let _ = refuse(&mut writer, reason).await;
        return;
    }
    // Subscribed before the model is read, so a revoke in between is seen.
    let events = hub.core.subscribe();
    let peer = match peer.or_else(|| hello.link_peer.clone()) {
        None => None,
        Some(fingerprint) => match paired(&hub, &fingerprint).await {
            Some(p) => Some(p),
            None => {
                let reason = "this machine does not know this device; pair again".to_owned();
                let _ = refuse(&mut writer, reason).await;
                return;
            }
        },
    };
    let view_only = peer
        .as_ref()
        .filter(|p| p.scope == Scope::View)
        .map(|p| p.fingerprint.clone());
    // A paired device's connection is no local process's.
    let identity = match local.filter(|_| peer.is_none()) {
        Some(pid) => {
            let (paths, caller) = (hub.paths.clone(), hello.acting_for.clone());
            tokio::task::spawn_blocking(move || {
                crate::scope::identify(&paths, pid, caller.as_ref())
            })
            .await
            .ok()
            .flatten()
        }
        None => None,
    };
    tracing::debug!(
        client = ?hello.client,
        name = %hello.name,
        peer = peer.as_ref().map(|p| p.name.as_str()),
        view_only = view_only.is_some(),
        caller = ?identity,
        "client connected"
    );
    let _attached = peer
        .as_ref()
        .filter(|_| hello.client == ClientKind::Tui)
        .map(|p| hub.attached.enter(p.fingerprint.clone()));
    // Subscribed before the hello answer, so a script that runs once the
    // client is connected reaches it.
    let steering = (hello.client == ClientKind::Tui).then(|| hub.steer.subscribe());

    let (out, mut outbox) = mpsc::channel::<ServerMsg>(OUTBOX);
    let writer_task = tokio::spawn(async move {
        while let Some(msg) = outbox.recv().await {
            let sent = match write_frame_async(&mut writer, &msg).await {
                // Nothing was written: answer with why instead.
                Err(FrameError::TooLarge { len }) => match too_large(&msg, len) {
                    Some(answer) => write_frame_async(&mut writer, &answer).await,
                    None => {
                        tracing::warn!(len, "a message too large to send was dropped");
                        Ok(())
                    }
                },
                sent => sent,
            };
            if sent.is_err() {
                break;
            }
        }
    });
    let minor = hello.minor;
    let views = published_views(&hub, minor);
    let forward =
        steering.map(|steering| tokio::spawn(forward_steers(steering, views, minor, out.clone())));
    let (revoked_tx, mut revoked) = watch::channel(false);
    let guard = peer.as_ref().map(|p| {
        tokio::spawn(watch_revoke(
            hub.clone(),
            events,
            p.fingerprint.clone(),
            out.clone(),
            revoked_tx,
        ))
    });
    // A paired device's screen is on another machine; so is that of a
    // client that says so.
    let away = peer.is_some() || hello.away;
    let mut machine = hub.machine.clone();
    if let (Some(home), Ok(model)) = (&machine.home, hub.store.model().await) {
        let folders = model.workspaces.values().map(|ws| ws.cwd.as_path());
        machine.projects = projects_folder(folders, home);
    }
    let hello = Hello::daemon("termada")
        .on(machine)
        .view_only(view_only.is_some());
    if out.send(ServerMsg::Hello(hello)).await.is_ok() {
        read_loop(
            &hub,
            &mut reader,
            &out,
            away,
            view_only.as_deref(),
            identity.as_ref(),
            datagrams.as_ref(),
            &mut revoked,
        )
        .await;
    }
    for task in forward.into_iter().chain(guard) {
        task.abort();
    }
    drop(out);
    let _ = writer_task.await;
}

/// Passes script requests to one terminal client of protocol `minor`,
/// leaving out the ones it cannot read.
async fn forward_steers(
    mut steering: broadcast::Receiver<Steer>,
    views: Vec<Steer>,
    minor: u16,
    out: mpsc::Sender<ServerMsg>,
) {
    for view in views {
        if out.send(ServerMsg::Steer(view)).await.is_err() {
            return;
        }
    }
    loop {
        match steering.recv().await {
            Ok(Steer::PluginView { .. } | Steer::Shot { .. }) if minor < VIEW_MINOR => {}
            Ok(Steer::Notify { .. }) if minor < NOTIFY_MINOR => {}
            Ok(Steer::ReloadConfig) if minor < RELOAD_MINOR => {}
            Ok(Steer::Prompt { .. }) if minor < PROMPT_MINOR => {}
            Ok(steer) => {
                // Older windows are shown the pane instead.
                let steer = match steer {
                    Steer::FloatPane { pane, .. } if minor < FLOAT_MINOR => Steer::FocusPane(pane),
                    Steer::UnzoomPane(pane) if minor < UNZOOM_MINOR => Steer::FocusPane(pane),
                    steer => steer,
                };
                if out.send(ServerMsg::Steer(steer)).await.is_err() {
                    return;
                }
            }
            Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => return,
        }
    }
}

/// The plugin views a client of protocol `minor` opens with.
fn published_views(hub: &Hub, minor: u16) -> Vec<Steer> {
    if minor < VIEW_MINOR {
        return Vec::new();
    }
    hub.views
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .map(|(key, view)| Steer::PluginView {
            key: key.clone(),
            view: Some(view.clone()),
        })
        .collect()
}

fn remember_view(hub: &Hub, steer: &Steer) {
    if let Steer::PluginView { key, view } = steer {
        let mut views = hub
            .views
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match view {
            Some(view) => views.insert(key.clone(), view.clone()),
            None => views.remove(key),
        };
    }
}

async fn read_loop<R: AsyncRead + Unpin>(
    hub: &Hub,
    reader: &mut R,
    out: &mpsc::Sender<ServerMsg>,
    away: bool,
    view_only: Option<&str>,
    identity: Option<&crate::scope::Identity>,
    datagrams: Option<&Datagrams>,
    revoked: &mut watch::Receiver<bool>,
) {
    let conn: ConnId = NEXT_CONN.fetch_add(1, Ordering::Relaxed);
    let mut subscription: Option<JoinHandle<()>> = None;
    let mut watching: HashMap<PaneId, JoinHandle<()>> = HashMap::new();
    // Each question is answered on its own, so a slow one (a big file's
    // colours, `gh`) does not hold up a diff or a listing asked after it.
    // Colours come asked for many files at once and take turns, a few at a
    // time. Questions still running when the connection ends are dropped.
    // Replies and query answers still on their way to this client.
    let mut answering: JoinSet<()> = JoinSet::new();
    let colours = Arc::new(Semaphore::new(COLOUR_QUERIES));
    loop {
        let read = tokio::select! {
            read = read_frame_async::<_, ClientMsg>(reader) => read,
            // With no device to watch the sender is gone at once; that is
            // not a revoke.
            Ok(_) = revoked.wait_for(|r| *r) => break,
        };
        let msg = match read {
            Ok(m) => m,
            Err(e) => {
                if !e.is_closed() {
                    tracing::debug!(error = %e, "client sent a bad frame");
                }
                break;
            }
        };
        if let Some(own) = view_only
            && let Some(answer) = view_only_answer(&msg, own)
        {
            if let Some(answer) = answer
                && out.send(answer).await.is_err()
            {
                break;
            }
            continue;
        }
        match msg {
            // A tunnel or a store request starts a stream of its own; here it
            // means nothing.
            ClientMsg::Hello(_) | ClientMsg::Tunnel { .. } | ClientMsg::Store(_) => {}
            ClientMsg::HostColors { text, background } => {
                hub.panes.set_host_colors(text, background);
            }
            ClientMsg::Shown(shown) => {
                if let Ok(mut now) = hub.shown.lock() {
                    *now = shown;
                }
            }
            ClientMsg::Ping => {
                if out.send(ServerMsg::Pong).await.is_err() {
                    break;
                }
            }
            // Queued here, so commands keep their order; the reply is
            // awaited apart, so a slow command does not hold this client's
            // keys and pings.
            ClientMsg::Command { id, command } => {
                let scopes = match scoped(hub, identity).await {
                    Ok(None) => Vec::new(),
                    Ok(Some((model, scopes))) => {
                        match crate::domain::scope::check(&model, &scopes, &command) {
                            Ok(()) => scopes,
                            Err(e) => {
                                let refused = ServerMsg::Reply { id, result: Err(e) };
                                if out.send(refused).await.is_err() {
                                    break;
                                }
                                continue;
                            }
                        }
                    }
                    Err(reason) => {
                        let result = Err(CommandError::Invalid { reason });
                        if out.send(ServerMsg::Reply { id, result }).await.is_err() {
                            break;
                        }
                        continue;
                    }
                };
                let reply = hub.core.submit_within(id, command, scopes).await;
                while answering.try_join_next().is_some() {}
                let out = out.clone();
                answering.spawn(async move {
                    let result = reply.await;
                    let _ = out.send(ServerMsg::Reply { id, result }).await;
                });
            }
            ClientMsg::Query { id, query } => {
                while answering.try_join_next().is_some() {}
                let (hub, out, colours) = (hub.clone(), out.clone(), colours.clone());
                answering.spawn(async move {
                    let _turn = match query {
                        Query::Highlight { .. } => colours.acquire_owned().await.ok(),
                        _ => None,
                    };
                    let result = answer(&hub, query).await;
                    let _ = out.send(ServerMsg::QueryResult { id, result }).await;
                });
            }
            ClientMsg::Subscribe { from_seq } => {
                if let Some(old) = subscription.take() {
                    old.abort();
                }
                // Subscribe to live events before reading the log, so nothing
                // written in between is missed.
                let live = hub.core.subscribe();
                subscription = Some(tokio::spawn(stream_events(
                    hub.store.clone(),
                    live,
                    from_seq,
                    out.clone(),
                )));
            }
            ClientMsg::Attach { pane, view } => {
                if let Some(old) = watching.remove(&pane) {
                    old.abort();
                }
                let view = view_only.is_none().then_some(view);
                let task = tokio::spawn(watch_pane(
                    hub.panes.clone(),
                    conn,
                    pane,
                    view,
                    out.clone(),
                    datagrams.cloned(),
                ));
                watching.insert(pane, task);
            }
            ClientMsg::Detach { pane } => {
                if let Some(task) = watching.remove(&pane) {
                    task.abort();
                }
                if let Some(h) = hub.panes.get(pane) {
                    h.send(PaneCmd::Detach { from: conn });
                }
            }
            ClientMsg::ViewSize { pane, view } => {
                if let Some(h) = hub.panes.get(pane) {
                    h.send(PaneCmd::ViewSize { from: conn, view });
                }
            }
            ClientMsg::Scroll { pane, lines } => {
                if let Some(h) = hub.panes.get(pane) {
                    h.send(PaneCmd::Scroll(lines));
                }
            }
            ClientMsg::Run { id, job } => {
                let refused = match scoped(hub, identity).await {
                    Ok(None) => None,
                    Ok(Some((model, scopes))) => {
                        crate::domain::scope::check_job(&model, &scopes, &job)
                            .err()
                            .map(|e| e.to_string())
                    }
                    Err(reason) => Some(reason),
                };
                if let Some(reason) = refused {
                    if out
                        .send(ServerMsg::Ran {
                            id,
                            result: Err(reason),
                        })
                        .await
                        .is_err()
                    {
                        break;
                    }
                    continue;
                }
                // Clones and checkouts take a while; input keeps flowing.
                let (hub, out) = (hub.clone(), out.clone());
                tokio::spawn(async move {
                    let result = crate::jobs::run(hub, job).await;
                    let _ = out.send(ServerMsg::Ran { id, result }).await;
                });
            }
            ClientMsg::Steer { id, steer } => {
                remember_view(hub, &steer);
                // Sending fails only when no terminal client is subscribed.
                let reached = hub.steer.send(steer).unwrap_or(0);
                let clients = u32::try_from(reached).unwrap_or(u32::MAX);
                if out.send(ServerMsg::Steered { id, clients }).await.is_err() {
                    break;
                }
            }
            ClientMsg::Prompt { id, prompt } => {
                let server_id = NEXT_PROMPT.fetch_add(1, Ordering::Relaxed);
                let (tx, rx) = oneshot::channel();
                {
                    let mut map = hub
                        .prompts
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    map.insert(server_id, tx);
                }
                let reached = hub
                    .steer
                    .send(Steer::Prompt {
                        id: server_id,
                        prompt,
                    })
                    .unwrap_or(0);
                if reached == 0 {
                    hub.prompts
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(&server_id);
                    let reply = ServerMsg::PromptResult {
                        id,
                        answer: Err(
                            "no terminal client is attached; run `termada` to attach one".into(),
                        ),
                    };
                    if out.send(reply).await.is_err() {
                        break;
                    }
                    continue;
                }
                while answering.try_join_next().is_some() {}
                let prompts = hub.prompts.clone();
                let out = out.clone();
                answering.spawn(async move {
                    let _guard = PromptGuard {
                        prompts,
                        id: server_id,
                    };
                    let answer = rx
                        .await
                        .map_err(|_| "prompt cancelled before an answer arrived".into());
                    let _ = out.send(ServerMsg::PromptResult { id, answer }).await;
                });
            }
            ClientMsg::PromptAnswer { id, answer } => {
                let tx = hub
                    .prompts
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&id);
                if let Some(tx) = tx {
                    let _ = tx.send(answer);
                }
            }
            ClientMsg::Input { pane, view, input } => {
                // Typing outside a scoped caller's panes is dropped, as a
                // view-only device's is.
                if identity.is_some() {
                    match scoped(hub, identity).await {
                        Ok(None) => {}
                        Ok(Some((model, scopes)))
                            if !crate::domain::scope::outside(&model, &scopes, pane) => {}
                        Ok(Some(_)) | Err(_) => continue,
                    }
                }
                // Focus comes and goes without anyone typing.
                if !matches!(input, InputEvent::Focus(_)) {
                    hub.clipboard.typed(pane, away.then_some(out));
                }
                let cmd = PaneCmd::Input {
                    from: conn,
                    view,
                    input,
                };
                match hub.panes.get(pane) {
                    Some(h) => {
                        h.send(cmd);
                    }
                    // A pane still starting gets it once it runs.
                    None if starting(hub, pane).await => hub.panes.send_or_hold(pane, cmd),
                    None => {}
                }
            }
        }
    }
    if let Some(task) = subscription {
        task.abort();
    }
    for (pane, task) in watching {
        task.abort();
        if let Some(h) = hub.panes.get(pane) {
            h.send(PaneCmd::Detach { from: conn });
        }
    }
}

/// The model and the scopes `identity` is in, when it is in any; why the
/// model could not be read.
async fn scoped(
    hub: &Hub,
    identity: Option<&crate::scope::Identity>,
) -> Result<
    Option<(
        Arc<termada_proto::Model>,
        Vec<termada_proto::scope::ScopeRoot>,
    )>,
    String,
> {
    let Some(who) = identity else {
        return Ok(None);
    };
    let model = hub.store.model().await.map_err(|e| e.to_string())?;
    let scopes = crate::scope::scopes(&model, who);
    Ok((!scopes.is_empty()).then_some((model, scopes)))
}

/// True when the model has `pane` with its keeper starting or running, so
/// its thread is on the way.
async fn starting(hub: &Hub, pane: PaneId) -> bool {
    hub.store.model_at().await.is_ok_and(|(model, _)| {
        model.panes.get(&pane).is_some_and(|p| {
            matches!(
                p.status,
                termada_proto::PaneStatus::Starting | termada_proto::PaneStatus::Running { .. }
            )
        })
    })
}

/// Waits for a pane's thread, which starts shortly after the pane is created.
async fn pane_handle(panes: &Panes, pane: PaneId) -> Option<PaneHandle> {
    let deadline = tokio::time::Instant::now() + PANE_START_WAIT;
    loop {
        if let Some(h) = panes.get(pane) {
            return Some(h);
        }
        if tokio::time::Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Sends one pane's frames to one client: on its stream, or as datagrams
/// to a linked device. `view` is the size the client offers the pane; a
/// view-only device offers none. A pane started again in place, as when
/// an agent goes live, gets a new thread; the client follows it there.
async fn watch_pane(
    panes: Panes,
    conn: ConnId,
    pane: PaneId,
    view: Option<Size>,
    out: mpsc::Sender<ServerMsg>,
    datagrams: Option<Datagrams>,
) {
    let Some(mut handle) = pane_handle(&panes, pane).await else {
        return;
    };
    loop {
        if let Some(view) = view {
            handle.send(PaneCmd::Attach { from: conn, view });
        }
        let frames = async {
            match datagrams.clone() {
                Some(link) => screen_sync::datagrams(handle.clone(), pane, link, out.clone()).await,
                None => screen_sync::stream(handle.clone(), pane, out.clone()).await,
            }
        };
        tokio::select! {
            () = frames => return,
            () = replaced(&panes, pane, &handle) => {}
        }
        let Some(next) = pane_handle(&panes, pane).await else {
            return;
        };
        handle = next;
    }
}

/// Returns once `handle` is no longer the pane's thread: the pane started
/// again with a new one, or closed.
async fn replaced(panes: &Panes, pane: PaneId, handle: &PaneHandle) {
    loop {
        tokio::time::sleep(REPLACED_CHECK).await;
        if !panes.get(pane).is_some_and(|h| h.same(handle)) {
            return;
        }
    }
}

/// How often a watched pane is checked for a new thread.
const REPLACED_CHECK: Duration = Duration::from_millis(200);

/// The folder under `home` that holds most of the projects at `folders`,
/// when two or more share one; else the first of the usual ones that is
/// there. Hidden folders, such as where Termada keeps worktrees, never
/// count.
fn projects_folder<'a>(
    folders: impl Iterator<Item = &'a std::path::Path>,
    home: &std::path::Path,
) -> Option<std::path::PathBuf> {
    let mut held: BTreeMap<&std::path::Path, usize> = BTreeMap::new();
    for folder in folders {
        let Some(parent) = folder.parent() else {
            continue;
        };
        let Ok(under) = parent.strip_prefix(home) else {
            continue;
        };
        let hidden = under
            .components()
            .any(|c| c.as_os_str().to_string_lossy().starts_with('.'));
        if !hidden && parent != home {
            *held.entry(parent).or_default() += 1;
        }
    }
    let most = held
        .into_iter()
        .filter(|(_, n)| *n >= 2)
        .max_by_key(|(_, n)| *n)
        .map(|(folder, _)| folder.to_path_buf());
    most.or_else(|| {
        ["code", "projects", "src", "dev", "Developer"]
            .iter()
            .map(|name| home.join(name))
            .find(|folder| folder.is_dir())
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::path::{Path, PathBuf};

    use super::projects_folder;

    #[test]
    fn the_projects_folder_holds_most_projects_and_never_worktrees() {
        let home = tempfile::tempdir().unwrap();
        let at = |rel: &str| home.path().join(rel);
        let folders: Vec<PathBuf> = [
            "work/api",
            "work/web",
            "work/docs",
            ".termada/worktrees/api/one",
            ".termada/worktrees/api/two",
            ".termada/worktrees/api/three",
            "notes",
        ]
        .iter()
        .map(|rel| at(rel))
        .collect();
        let found = projects_folder(folders.iter().map(PathBuf::as_path), home.path());
        assert_eq!(found, Some(at("work")));
        // With no folder holding two, the usual one that is there.
        std::fs::create_dir(at("code")).unwrap();
        let alone = [at("work/api")];
        let found = projects_folder(alone.iter().map(PathBuf::as_path), home.path());
        assert_eq!(found, Some(at("code")));
        assert_eq!(
            projects_folder(std::iter::empty::<&Path>(), &at("nowhere")),
            None
        );
    }
}
