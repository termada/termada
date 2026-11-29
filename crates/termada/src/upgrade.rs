//! `termada upgrade`: run this machine's daemon from the installed binary
//! without ending any pane.
//!
//! Keepers hold every pane's terminal, so the daemon can be replaced under
//! them: the running daemon is asked to stop, a new one starts from this
//! binary and reconnects to the keepers, and terminal clients reconnect as
//! they do after a crash.

use std::fs::{File, TryLockError};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use termada_core::Paths;
use termada_proto::{Hello, Model, PaneId, PaneStatus, Query};
use termada_support::process::{self, Ending};

use crate::client::{Client, START_LIMIT};

/// How long the running daemon gets to stop.
const STOP_LIMIT: Duration = Duration::from_secs(10);
/// How long the new daemon gets to bring every pane back.
const RECOVER_LIMIT: Duration = Duration::from_secs(10);

/// Runs `termada upgrade`.
pub fn run() -> anyhow::Result<()> {
    let paths = Paths::resolve()?;
    let endpoint = crate::endpoint(&paths)?;
    let hello = Hello::cli("termada upgrade");
    let Some(old) = holder(&paths)? else {
        let client = start(&endpoint, &hello)?;
        drop(client);
        println!(
            "no daemon was running; started one (pid {})",
            holder(&paths)?.unwrap_or_default()
        );
        return Ok(());
    };
    let (before, was) = termada_tui::Conn::open(&paths.daemon_sock(), &hello)
        .ok()
        .map(|(conn, reader)| {
            let mut client = Client::from_parts(conn, reader);
            let was = client.server_build();
            (client.model().map(|m| running(&m)).unwrap_or_default(), was)
        })
        .unwrap_or_default();

    process::end(old, Ending::Ask)
        .with_context(|| format!("cannot stop the daemon (pid {old})"))?;
    let asked = Instant::now();
    while holder(&paths)?.is_some() {
        if asked.elapsed() > STOP_LIMIT {
            bail!(
                "the daemon (pid {old}) did not stop within {} s; it may still stop, then run `termada upgrade` again",
                STOP_LIMIT.as_secs()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    let mut client = start(&endpoint, &hello)?;
    let new = holder(&paths)?.unwrap_or_default();
    let kept = kept(&mut client, &before)?;
    println!(
        "daemon restarted (pid {old} → {new}); {kept} of {} panes kept running",
        before.len()
    );
    let now = client.server_build().unwrap_or_else(|| "unknown".into());
    println!(
        "{}",
        match was {
            Some(was) if was != now => format!("Termada {was} → {now}"),
            Some(_) => format!("Termada {now}, the same build as before"),
            None => format!("Termada {now}"),
        }
    );
    Ok(())
}

/// The pid of the daemon holding the lock, if one does.
fn holder(paths: &Paths) -> anyhow::Result<Option<u32>> {
    let path = paths.lock();
    let file = match File::options().read(true).open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("cannot open {}", path.display())),
    };
    match file.try_lock_shared() {
        Ok(()) => Ok(None),
        Err(TryLockError::WouldBlock) => {
            let named = paths.pid_file();
            std::fs::read_to_string(&named)
                .with_context(|| format!("cannot read {}", named.display()))?
                .trim()
                .parse()
                .map(Some)
                .with_context(|| format!("{} names no pid", named.display()))
        }
        Err(TryLockError::Error(e)) => {
            Err(e).with_context(|| format!("cannot check {}", path.display()))
        }
    }
}

/// Starts a daemon from this binary and connects to it.
fn start(endpoint: &termada_tui::Endpoint, hello: &Hello) -> anyhow::Result<Client> {
    let (conn, reader) = termada_tui::connect(endpoint, START_LIMIT, hello).with_context(|| {
        format!(
            "the new daemon did not start; its log is {}. The panes still run; `termada` starts a daemon",
            endpoint.log.display()
        )
    })?;
    Ok(Client::from_parts(conn, reader))
}

/// Each pane whose program runs or is starting, and the program's process
/// ID once known.
fn running(model: &Model) -> Vec<(PaneId, Option<u32>)> {
    model
        .panes
        .values()
        .filter_map(|p| match p.status {
            PaneStatus::Running { child_pid } => Some((p.id, Some(child_pid))),
            PaneStatus::Starting => Some((p.id, None)),
            _ => None,
        })
        .collect()
}

/// How many of `before` run the same program again once the new daemon
/// has taken its pane back (it answers for the pane's text), waiting at
/// most [`RECOVER_LIMIT`]. A pane that was starting counts once its program
/// runs. A pane that exited, or runs another program, is not waited for.
fn kept(client: &mut Client, before: &[(PaneId, Option<u32>)]) -> anyhow::Result<usize> {
    let started = Instant::now();
    let mut waiting = before.to_vec();
    let mut kept = 0;
    while !waiting.is_empty() && started.elapsed() < RECOVER_LIMIT {
        let model = client.model()?;
        let mut still = Vec::new();
        for (pane, pid) in waiting {
            match model.panes.get(&pane).map(|p| &p.status) {
                Some(PaneStatus::Running { child_pid }) if pid.is_none_or(|p| p == *child_pid) => {
                    let text = Query::PaneText {
                        pane,
                        scrollback: 0,
                    };
                    if client.query(text).is_ok() {
                        kept += 1;
                    } else {
                        still.push((pane, pid));
                    }
                }
                Some(PaneStatus::Starting) => still.push((pane, pid)),
                _ => {}
            }
        }
        waiting = still;
        if !waiting.is_empty() {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    Ok(kept)
}
