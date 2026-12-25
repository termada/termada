//! The keeper process's main loop.

use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::{Duration, Instant};

use crate::ring::Ring;
use crate::{KeeperSpec, MSG_ACK, MSG_ADOPTED, MSG_CLOSE, MSG_EXIT, RING_BYTES, header, sys};

/// How long a finished program's output is held for a daemon that never returns.
const HOLD_AFTER_EXIT: Duration = Duration::from_secs(24 * 60 * 60);
/// How long a closed pane's program gets after SIGHUP before SIGKILL.
const CLOSE_GRACE: Duration = Duration::from_secs(2);
/// Poll interval; also the latency of noticing the program's exit.
const TICK_MS: i32 = 100;

/// Run a keeper for `spec`. Never returns: exits 0 when its job is done, or
/// 1 with the reason on stderr if it could not start.
pub fn run_keeper(spec: KeeperSpec) -> ! {
    let code = match Keeper::start(&spec) {
        Ok(mut keeper) => {
            keeper.run();
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    };
    let _ = std::fs::remove_file(&spec.socket);
    std::process::exit(code);
}

struct Keeper {
    listener: UnixListener,
    master: OwnedFd,
    child: u32,
    ring: Ring,
    link: Option<UnixStream>,
    /// A daemon sent the handshake but not yet `MSG_ADOPTED`, and whether
    /// the handshake already reported the exit.
    pending: Option<(UnixStream, bool)>,
    exit_code: Option<i32>,
    exited_at: Option<Instant>,
    master_eof: bool,
    closing_since: Option<Instant>,
}

fn bind(path: &std::path::Path) -> io::Result<UnixListener> {
    if path.exists() {
        if UnixStream::connect(path).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "another keeper owns this socket",
            ));
        }
        std::fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

impl Keeper {
    fn start(spec: &KeeperSpec) -> io::Result<Self> {
        sys::new_session()?;
        sys::ignore_hangups();
        // A pane is worth more than where its memory may go.
        #[cfg(target_os = "linux")]
        let _ = crate::memory::leave_daemon();
        let listener = bind(&spec.socket)?;
        let plan = sys::ExecPlan::new(&spec.cwd, &spec.argv)?;
        let (master, child) = sys::fork_pty(&plan, spec.cols, spec.rows)?;
        sys::set_nonblocking(master.as_raw_fd())?;
        Ok(Self {
            listener,
            master,
            child,
            ring: Ring::new(RING_BYTES),
            link: None,
            pending: None,
            exit_code: None,
            exited_at: None,
            master_eof: false,
            closing_since: None,
        })
    }

    fn run(&mut self) {
        loop {
            self.reap();
            if self.done() {
                return;
            }
            // While a daemon is taking over, it reads the PTY, not the keeper.
            let read_master = self.link.is_none() && self.pending.is_none() && !self.master_eof;
            let mut fds = vec![self.listener.as_raw_fd()];
            let mut push = |fd: Option<RawFd>| {
                fd.map(|fd| {
                    fds.push(fd);
                    fds.len() - 1
                })
            };
            let master_at = push(read_master.then(|| self.master.as_raw_fd()));
            let link_at = push(self.link.as_ref().map(AsRawFd::as_raw_fd));
            let pending_at = push(self.pending.as_ref().map(|(s, _)| s.as_raw_fd()));
            let Ok(ready) = sys::poll_readable(&fds, TICK_MS) else {
                return;
            };
            let ready = |at: Option<usize>| at.is_some_and(|i| ready[i]);
            // A new connection changes which descriptors this keeper reads,
            // so the other results are stale.
            if ready(Some(0)) && self.accept() {
                continue;
            }
            if ready(master_at) {
                self.drain_master();
            }
            if ready(link_at) {
                self.read_link();
            }
            if ready(pending_at) {
                self.read_pending();
            }
        }
    }

    /// True when the keeper has nothing left to do.
    fn done(&self) -> bool {
        let Some(exited_at) = self.exited_at else {
            return false;
        };
        // A closed pane needs no collection; an abandoned finished pane is held a day.
        self.closing_since.is_some()
            || (self.link.is_none() && exited_at.elapsed() > HOLD_AFTER_EXIT)
    }

    fn reap(&mut self) {
        if let Some(since) = self.closing_since
            && self.exit_code.is_none()
            && since.elapsed() > CLOSE_GRACE
        {
            sys::kill_group(self.child, libc::SIGKILL);
        }
        if self.exit_code.is_some() {
            return;
        }
        if let Some(code) = sys::try_wait(self.child) {
            self.exit_code = Some(code);
            self.exited_at = Some(Instant::now());
            if let Some(link) = &mut self.link {
                let mut msg = vec![MSG_EXIT];
                msg.extend_from_slice(&code.to_le_bytes());
                if link.write_all(&msg).is_err() {
                    self.link = None;
                }
            }
        }
    }

    /// Offers the PTY to a connecting daemon; true when the offer was sent.
    /// The daemon takes over once it confirms (`read_pending`).
    fn accept(&mut self) -> bool {
        let Ok((stream, _)) = self.listener.accept() else {
            return false;
        };
        // While no daemon holds the pane, read everything the PTY has before handing over.
        if self.link.is_none() && self.pending.is_none() {
            self.drain_master();
        }
        if self.handshake(&stream).is_err() {
            return false;
        }
        // A newer offer replaces one never confirmed.
        self.pending = Some((stream, self.exit_code.is_some()));
        true
    }

    /// The pending daemon's confirmation: it replaces any old daemon (live
    /// upgrade, or a hung daemon) and the buffered output it was sent is
    /// dropped. Anything else withdraws the offer and keeps the buffer.
    fn read_pending(&mut self) {
        let Some((mut stream, told_exit)) = self.pending.take() else {
            return;
        };
        let mut byte = [0u8; 1];
        if !matches!(stream.read(&mut byte), Ok(1) if byte[0] == MSG_ADOPTED) {
            return;
        }
        self.ring.clear();
        // An exit while the offer was pending went to no one.
        if let Some(code) = self.exit_code.filter(|_| !told_exit) {
            let mut msg = vec![MSG_EXIT];
            msg.extend_from_slice(&code.to_le_bytes());
            if stream.write_all(&msg).is_err() {
                return;
            }
        }
        self.link = Some(stream);
    }

    fn handshake(&self, mut stream: &UnixStream) -> io::Result<()> {
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        let buffered = self.ring.contents();
        stream.write_all(&header(
            self.exit_code,
            self.child,
            self.ring.dropped(),
            buffered.len(),
        ))?;
        stream.write_all(&buffered)?;
        sys::send_fd(stream, self.master.as_raw_fd())?;
        stream.set_write_timeout(None)?;
        Ok(())
    }

    fn drain_master(&mut self) {
        let mut buf = [0u8; 64 * 1024];
        loop {
            match sys::read_some(self.master.as_raw_fd(), &mut buf) {
                Ok(0) => {
                    self.master_eof = true;
                    return;
                }
                Ok(n) => self.ring.push(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                // EIO: every slave descriptor is closed; the program is gone.
                Err(_) => {
                    self.master_eof = true;
                    return;
                }
            }
        }
    }

    fn read_link(&mut self) {
        let Some(link) = &mut self.link else { return };
        let mut byte = [0u8; 1];
        match link.read(&mut byte) {
            Ok(0) | Err(_) => self.link = None,
            Ok(_) if byte[0] == MSG_ACK && self.exit_code.is_some() => {
                // The daemon collected the exit: release everything.
                self.closing_since = Some(Instant::now());
            }
            Ok(_) if byte[0] == MSG_CLOSE => {
                self.closing_since = Some(Instant::now());
                // Hang up the program and whatever job it has in the foreground,
                // as closing a terminal window would.
                if let Some(foreground) = sys::foreground_pgid(self.master.as_raw_fd()) {
                    sys::kill_group(foreground, libc::SIGHUP);
                }
                // Once reaped, the child's ID may name another process group.
                if self.exit_code.is_none() {
                    sys::kill_group(self.child, libc::SIGHUP);
                }
            }
            Ok(_) => {}
        }
    }
}
