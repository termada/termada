//! Reconnects after a lost connection.

use super::*;

/// Reconnects in the background and hands the new connection to the main
/// loop. This machine: backoff 100 ms to 2 s, starting the daemon when none
/// answers. Another machine: at once, then 1 s doubling to 30 s, reporting
/// each failure; a word on `wake` tries it again at once, and dropping
/// its sender ends the tries. Fails only when the thread cannot start.
pub fn spawn_reconnect(
    endpoint: Endpoint,
    target: Target,
    index: usize,
    tx: Sender<AppEvent>,
    wake: Receiver<()>,
) -> io::Result<()> {
    std::thread::Builder::new()
        .name("reconnect".into())
        .spawn(move || match target {
            Target::Local => reconnect_local(&endpoint, index, &tx),
            Target::Remote(remote) => {
                reconnect_remote(index, &tx, &wake, || {
                    Conn::open_remote(&remote, &remote_hello())
                });
            }
            Target::Link(machine) => {
                reconnect_remote(index, &tx, &wake, || {
                    Conn::open_link_or_ssh(&machine, &remote_hello())
                });
            }
        })
        .map(drop)
}

pub(super) fn reconnect_local(endpoint: &Endpoint, index: usize, tx: &Sender<AppEvent>) {
    let mut delay = Duration::from_millis(100);
    let mut last_start: Option<Instant> = None;
    loop {
        std::thread::sleep(delay);
        match Conn::open(&endpoint.sock, &hello()) {
            Ok((conn, reader)) => {
                let _ = tx.send(AppEvent::Connected(index, conn, reader));
                return;
            }
            Err(ConnError::Io { source, .. }) if not_running(&source) => {
                if last_start.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
                    last_start = Some(Instant::now());
                    if let Err(e) = autostart(endpoint) {
                        let reason = format!("cannot start it ({e})");
                        if !unreachable(tx, index, reason, delay) {
                            return;
                        }
                    }
                }
            }
            Err(e) => {
                if !unreachable(tx, index, e.reason(), delay) {
                    return;
                }
            }
        }
        delay = (delay * 2).min(Duration::from_secs(2));
    }
}

/// Tells the main loop machine `index` could not be reached and why;
/// false once the loop is gone.
pub(super) fn unreachable(
    tx: &Sender<AppEvent>,
    index: usize,
    reason: String,
    retry_in: Duration,
) -> bool {
    tx.send(AppEvent::Unreachable {
        machine: index,
        reason,
        retry_in,
    })
    .is_ok()
}

/// The first wait after a failed try on another machine.
pub(super) const REMOTE_FIRST_RETRY: Duration = Duration::from_secs(1);

/// The longest wait between tries on another machine.
pub(super) const REMOTE_LONGEST_RETRY: Duration = Duration::from_secs(30);

pub(super) fn reconnect_remote(
    index: usize,
    tx: &Sender<AppEvent>,
    wake: &Receiver<()>,
    mut open: impl FnMut() -> Result<(Conn, Reader), ConnError>,
) {
    let mut delay = REMOTE_FIRST_RETRY;
    loop {
        match open() {
            Ok((conn, reader)) => {
                let _ = tx.send(AppEvent::Connected(index, conn, reader));
                return;
            }
            Err(ConnError::Refused(reason)) if refused_device(&reason) => {
                let _ = tx.send(AppEvent::Ended(index, reason));
                return;
            }
            Err(e) => {
                if !unreachable(tx, index, e.reason(), delay) {
                    return;
                }
            }
        }
        match wake.recv_timeout(delay) {
            // Asked to try now: the waits start short again.
            Ok(()) => delay = REMOTE_FIRST_RETRY,
            Err(RecvTimeoutError::Timeout) => delay = (delay * 2).min(REMOTE_LONGEST_RETRY),
            // A newer try at this machine took over.
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Why another machine could not be reached, as the user is told: no
/// answer from it when nothing on the way answered; when its link did not
/// answer but ssh reached the computer, that Termada there does not;
/// else the reason as given.
pub fn plain_reason(reason: &str) -> String {
    const NO_ANSWER: [&str; 6] = [
        "timed out",
        "no answer on udp",
        "no route to host",
        "network is unreachable",
        "could not resolve",
        "name or service not known",
    ];
    let no_answer = |s: &str| {
        let s = s.to_lowercase();
        NO_ANSWER.iter().any(|n| s.contains(n))
    };
    match reason.split_once("; over ssh: ") {
        Some((_, ssh)) if no_answer(ssh) => "no answer from it".into(),
        Some((link, ssh)) if no_answer(link) => {
            format!(
                "it answers, but Termada there does not (ssh: {})",
                ssh.trim()
            )
        }
        None if no_answer(reason) => "no answer from it".into(),
        _ => reason.to_owned(),
    }
}
