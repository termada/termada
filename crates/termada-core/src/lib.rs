//! Termada's daemon: one per machine. It owns every fact in a SQLite event
//! log and serves every client over one socket.

mod archive;
mod attachments;
mod catalog;
mod chat;
mod checkpoints;
mod clipboard;
mod connect_offer;
mod conversations;
mod core;
mod detection;
mod device_store;
mod domain;
pub mod fetch;
mod files;
mod free;
mod git_watch;
mod held;
mod history;
mod hub;
mod jobs;
mod json_schema;
mod keys;
mod link;
mod link_keys;
mod naming;
mod notice_command;
mod osc;
mod pane_actor;
mod panes;
pub mod paths;
mod plugin_listings;
mod processes;
pub mod program_resume;
mod pull_request;
mod recovery;
pub mod release;
mod reports;
mod restart;
mod review;
mod saving;
pub mod scope;
mod screen_sync;
mod shell_integration;
mod split;
pub mod status;
pub mod store;
mod sweep;
mod timers;
mod tools;
mod tunnel;
mod update;
mod uploads;

/// The answer when the daemon cannot read its own state.
pub(crate) fn unreadable(e: &StoreError) -> termada_proto::CommandError {
    termada_proto::CommandError::Invalid {
        reason: format!("the daemon could not read its state ({e})"),
    }
}

/// Runs file and process work that blocks off the async threads; `Err`
/// when it fails or its thread panicked.
pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| format!("a worker thread failed ({e})"))?
}

/// Runs `bin`'s `command` with `args`: what it printed, or else the last
/// thing it said on failing.
pub(crate) fn run_cli(
    bin: &std::path::Path,
    command: &str,
    args: &[String],
    env: termada_agents::Environment,
) -> Result<String, String> {
    let out = std::process::Command::new(bin)
        .arg(command)
        .args(args)
        .envs(env)
        .output()
        .map_err(|e| format!("cannot run {}: {e}", bin.display()))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    Err(said
        .lines()
        .rev()
        .map(|l| l.trim().trim_start_matches("Error: "))
        .find(|l| !l.is_empty())
        .unwrap_or("it failed")
        .to_owned())
}

use std::fs::{self, File, TryLockError};
use std::io::{self, Read, Seek, Write};
use std::sync::Arc;

use crate::store::{Store, StoreError};
use termada_support::local;

pub use jobs::make_worktree;
pub use panes::SHIM_DIR_VAR;
pub use paths::{Paths, PathsError};
pub(crate) use termada_proto::now_ms;

/// Why the daemon could not run.
#[derive(Debug, thiserror::Error)]
pub enum DaemonError {
    /// Another daemon holds the lock.
    #[error("the Termada daemon is already running, pid {pid}; attach with `termada`")]
    AlreadyRunning {
        /// The running daemon's process ID, as it recorded it.
        pid: String,
    },
    /// The folders could not be prepared.
    #[error(transparent)]
    Paths(#[from] PathsError),
    /// The database could not be opened.
    #[error("cannot open the database: {0}")]
    Store(#[from] StoreError),
    /// The core or the database writer stopped while running.
    #[error("{0}; start the daemon again")]
    Failed(&'static str),
    /// A socket or the lock file failed.
    #[error("{what}: {source}")]
    Io {
        /// What was being done.
        what: String,
        /// The cause.
        source: io::Error,
    },
}

fn io_err(what: impl Into<String>) -> impl FnOnce(io::Error) -> DaemonError {
    let what = what.into();
    move |source| DaemonError::Io { what, source }
}

/// Runs the daemon until the system asks it to stop. Once it holds the lock it
/// listens on the API socket and hands that listener to `serve_api` on a
/// thread of its own.
pub async fn run_daemon(
    paths: Paths,
    serve_api: impl FnOnce(local::Listener) + Send + 'static,
) -> Result<(), DaemonError> {
    paths.create()?;
    let (_lock, previous_daemon) = take_lock(&paths)?;
    archive::clear_unpacked(&paths);
    let catalog = Arc::new(catalog::Catalog::new(
        paths.state.join("catalog"),
        termada_config::manifests_dir(),
    ));
    catalog.load();
    let releases = Arc::new(release::Releases::default());
    let machine = paths
        .machine_id()
        .map_err(io_err("cannot create data/machine-id"))?;
    tracing::info!(machine, "machine ID");
    let (store, _model, seq) =
        Store::open(&paths.db(), domain::decide, termada_proto::Model::apply)?;
    tracing::info!(seq, db = %paths.db().display(), "store open");

    let sock = paths.daemon_sock();
    // We hold the lock, so any socket file left here is stale.
    let _ = fs::remove_file(&sock);
    let listener =
        local::bind_async(&sock).map_err(io_err(format!("cannot listen on {}", sock.display())))?;

    let pane_sock = paths.pane_sock();
    let _ = fs::remove_file(&pane_sock);
    let reports = local::bind_async(&pane_sock)
        .map_err(io_err(format!("cannot listen on {}", pane_sock.display())))?;

    let api_sock = paths.api_sock();
    let _ = fs::remove_file(&api_sock);
    let api = local::bind(&api_sock)
        .map_err(io_err(format!("cannot listen on {}", api_sock.display())))?;
    std::thread::Builder::new()
        .name("termada-api".into())
        .spawn(move || serve_api(api))
        .map_err(io_err("cannot start the API thread"))?;

    let bin = std::env::current_exe().map_err(io_err("cannot find the termada binary"))?;
    let panes = panes::Panes::default();
    let (facts, observed) = tokio::sync::mpsc::unbounded_channel();
    let (pr_verify_tx, pr_verify_rx) = tokio::sync::mpsc::unbounded_channel();
    let checkpoints = checkpoints::spawn(paths.objects(), facts.clone())
        .map_err(io_err("cannot start the checkpoint worker"))?;
    let runtime = core::Runtime {
        paths: Arc::new(paths.clone()),
        bin,
        panes: panes.clone(),
        checkpoints,
        pr_verify: pr_verify_tx,
        carried: panes::Carried::default(),
        ending: panes::Ending::default(),
        saving: saving::Saving::new(paths.saving()),
    };
    let (core, mut core_task) =
        core::spawn(store.clone(), runtime.clone(), (facts.clone(), observed));
    let hub = hub::Hub {
        core,
        store: store.clone(),
        panes,
        views: Default::default(),
        steer: tokio::sync::broadcast::channel(hub::STEER_BACKLOG).0,
        objects: paths.objects(),
        attached: held::Held::default(),
        machine: termada_proto::MachineInfo {
            id: machine,
            name: termada_config::host_name(),
            home: std::env::var_os("HOME").map(std::path::PathBuf::from),
            projects: None,
            shell: std::env::var("SHELL").ok().filter(|s| !s.is_empty()),
            build: Some(termada_proto::BUILD.to_owned()),
            built_s: termada_proto::built_s(),
            target: Some(termada_proto::target()),
        },
        paths: Arc::new(paths.clone()),
        link: link::Link::new(&paths, runtime.bin.clone()),
        catalog: catalog.clone(),
        releases: releases.clone(),
        statuses: Arc::default(),
        chats: Arc::new(chat::Chats::kept_in(paths.state.join("transcripts.cbor"))),
        clipboard: Arc::new(clipboard::Relay::default()),
        binary: Arc::new(update::Binary::at(runtime.bin.clone())),
        shown: Arc::default(),
        installs: Arc::default(),
        prompts: Arc::default(),
    };
    // Read before any client can open a pane.
    let found = recovery::found(&store, &runtime).await;
    // A save the daemon stopped in the middle of leaves saving on.
    if let Ok(model) = store.model().await {
        runtime.saving.put_back(&model);
    }
    tokio::spawn(link::run(hub.link.clone(), hub.clone()));
    tokio::spawn(clipboard::run(hub.clipboard.clone()));
    git_watch::spawn(store.clone(), hub.core.clone());
    let (recovery_tx, recovery_rx) = tokio::sync::oneshot::channel();
    pull_request::spawn_refresher(
        store.clone(),
        hub.core.clone(),
        hub.chats.clone(),
        pr_verify_rx,
        recovery_rx,
    );
    tokio::spawn(reports::serve(reports, facts.clone()));
    catalog.spawn();
    releases.spawn();
    timers::start(&facts);
    tokio::spawn(notice_command::watch(hub.core.clone(), store.clone()));
    tokio::spawn(naming::watch(
        hub.core.clone(),
        store.clone(),
        facts.clone(),
        paths.asking(),
    ));
    tokio::spawn(conversations::keep_reading(
        hub.chats.clone(),
        store.clone(),
    ));
    if let Some(found) = found {
        tokio::spawn(async move {
            recovery::recover(found, runtime, facts, previous_daemon).await;
            let _ = recovery_tx.send(());
        });
    } else {
        let _ = recovery_tx.send(());
    }
    let stop = stop_asked().map_err(io_err("cannot watch for a request to stop"))?;
    tokio::pin!(stop);
    tracing::info!(socket = %sock.display(), "daemon ready");
    // A failed core or store ends the daemon, so the next client starts a
    // working one, rather than leaving one that fails every command.
    let failed = loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(stream) => { tokio::spawn(hub::serve(hub.clone(), stream)); }
                Err(e) => tracing::warn!(error = %e, "accept failed"),
            },
            () = &mut stop => break None,
            _ = &mut core_task => break Some("the core stopped"),
            () = store.stopped() => break Some("the database writer stopped"),
        }
    };
    match failed {
        Some(what) => tracing::error!(
            what,
            "daemon stopping after a failure; panes keep running in their keepers"
        ),
        None => tracing::info!("daemon stopping; panes keep running in their keepers"),
    }
    if failed.is_none() {
        hub.panes.handoff(&paths).await;
    }
    hub.link.stop().await;
    let _ = fs::remove_file(&sock);
    let _ = fs::remove_file(&pane_sock);
    match failed {
        Some(what) => Err(DaemonError::Failed(what)),
        None => Ok(()),
    }
}

/// Finishes when the system asks the daemon to stop.
#[cfg(unix)]
fn stop_asked() -> io::Result<impl Future<Output = ()>> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate())?;
    let mut int = signal(SignalKind::interrupt())?;
    Ok(async move {
        tokio::select! {
            _ = term.recv() => {}
            _ = int.recv() => {}
        }
    })
}

/// Finishes when the system asks the daemon to stop.
#[cfg(windows)]
fn stop_asked() -> io::Result<impl Future<Output = ()>> {
    use tokio::signal::windows::{ctrl_break, ctrl_c, ctrl_close, ctrl_shutdown};
    let mut interrupt = ctrl_c()?;
    let mut brk = ctrl_break()?;
    let mut close = ctrl_close()?;
    let mut shutdown = ctrl_shutdown()?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = brk.recv() => {}
            _ = close.recv() => {}
            _ = shutdown.recv() => {}
        }
    })
}

/// Takes the one-daemon lock and records our pid in it.
fn take_lock(paths: &Paths) -> Result<(File, Option<u32>), DaemonError> {
    let path = paths.lock();
    let mut file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(io_err(format!("cannot open {}", path.display())))?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            let pid = fs::read_to_string(paths.pid_file()).unwrap_or_default();
            return Err(DaemonError::AlreadyRunning {
                pid: pid.trim().to_owned(),
            });
        }
        Err(TryLockError::Error(e)) => {
            return Err(io_err(format!("cannot lock {}", path.display()))(e));
        }
    }
    // Capture the previous owner under the lock. An intervening older daemon
    // can leave a stale screen for the same keeper at the same size.
    let mut owner = String::new();
    let previous = match Read::take(&mut file, 16).read_to_string(&mut owner) {
        Ok(_) => owner.trim().parse().ok(),
        Err(error) => {
            tracing::warn!(%error, "previous daemon ID unavailable for screen recovery");
            None
        }
    };
    file.set_len(0)
        .and_then(|()| file.rewind())
        .and_then(|()| write!(file, "{}", std::process::id()))
        .map_err(io_err(format!("cannot write {}", path.display())))?;
    #[cfg(windows)]
    fs::write(paths.pid_file(), std::process::id().to_string()).map_err(io_err(format!(
        "cannot write {}",
        paths.pid_file().display()
    )))?;
    Ok((file, previous))
}
