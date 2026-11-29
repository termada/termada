//! The few system calls the keeper and the daemon need on a PTY, wrapped so
//! no other crate needs `unsafe`.
//!
//! `send_fd` is adapted from Herdr's `src/server/handoff.rs` (`send_fd_batch`;
//! Copyright Herdr contributors, Apache-2.0; see NOTICE). Changed: it sends
//! one descriptor.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;

fn check(result: libc::c_int) -> io::Result<libc::c_int> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

/// Put a file descriptor in non-blocking mode.
pub fn set_nonblocking(fd: RawFd) -> io::Result<()> {
    // SAFETY: fcntl on a caller-provided descriptor; failure is reported, not UB.
    let flags = check(unsafe { libc::fcntl(fd, libc::F_GETFL) })?;
    // SAFETY: as above.
    check(unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) })?;
    Ok(())
}

/// Set a PTY's window size. Works on any copy of the master.
pub fn resize(master: RawFd, cols: u16, rows: u16) -> io::Result<()> {
    let size = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: TIOCSWINSZ reads a winsize we own for the duration of the call.
    check(unsafe { libc::ioctl(master, libc::TIOCSWINSZ, &size) })?;
    Ok(())
}

/// The process group in the PTY's foreground (the program the user sees).
pub fn foreground_pgid(master: RawFd) -> Option<u32> {
    // SAFETY: tcgetpgrp only reads terminal state for the descriptor.
    let pgid = unsafe { libc::tcgetpgrp(master) };
    u32::try_from(pgid).ok().filter(|p| *p > 0)
}

/// Send a signal to a whole process group.
pub(crate) fn kill_group(pgid: u32, signal: libc::c_int) {
    if let Ok(pgid) = libc::pid_t::try_from(pgid) {
        // SAFETY: kill has no memory effects; a stale group just fails with ESRCH.
        unsafe { libc::kill(-pgid, signal) };
    }
}

/// Reap `pid` if it has exited. Returns its exit code (128 + signal for a signal).
pub(crate) fn try_wait(pid: u32) -> Option<i32> {
    let mut status: libc::c_int = 0;
    let pid = libc::pid_t::try_from(pid).ok()?;
    // SAFETY: waitpid writes only to `status`, which we own.
    let result = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
    if result != pid {
        return None;
    }
    if libc::WIFEXITED(status) {
        Some(libc::WEXITSTATUS(status))
    } else if libc::WIFSIGNALED(status) {
        Some(128 + libc::WTERMSIG(status))
    } else {
        None
    }
}

/// Leave the spawner's session and process group.
pub fn new_session() -> io::Result<()> {
    // SAFETY: setsid has no memory effects.
    check(unsafe { libc::setsid() })?;
    Ok(())
}

/// Let a closed output end this program quietly, as it ends a
/// command-line tool whose output is piped to `head`, rather than fail a
/// write. For short commands only: a long-running one would end on any
/// closed socket.
pub fn end_on_closed_output() {
    // SAFETY: setting a signal disposition to SIG_DFL is always valid.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
}

/// Ignore the signals a terminal close or a dead daemon would send.
pub(crate) fn ignore_hangups() {
    for signal in [
        libc::SIGHUP,
        libc::SIGPIPE,
        libc::SIGINT,
        libc::SIGQUIT,
        libc::SIGTTOU,
        libc::SIGTTIN,
    ] {
        // SAFETY: setting a signal disposition to SIG_IGN is always valid.
        unsafe { libc::signal(signal, libc::SIG_IGN) };
    }
}

/// Everything the child needs, built before `fork` so the child allocates nothing.
pub(crate) struct ExecPlan {
    cwd: CString,
    argv: Vec<CString>,
    /// What the pane shows when the folder cannot be entered.
    no_cwd: Vec<u8>,
    /// What the pane shows when the program cannot be started.
    failure: Vec<u8>,
}

impl ExecPlan {
    pub(crate) fn new(cwd: &std::path::Path, argv: &[String]) -> io::Result<Self> {
        use std::os::unix::ffi::OsStrExt;
        let invalid = |what: &str| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{what} contains a NUL byte"),
            )
        };
        let cwd =
            CString::new(cwd.as_os_str().as_bytes()).map_err(|_| invalid("working directory"))?;
        let argv = argv
            .iter()
            .map(|a| CString::new(a.as_bytes()).map_err(|_| invalid("program argument")))
            .collect::<io::Result<Vec<_>>>()?;
        if argv.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "no program to run",
            ));
        }
        let no_cwd = format!("termada: cannot enter {}\r\n", cwd.to_string_lossy()).into_bytes();
        let failure = format!("termada: could not start {:?}\r\n", argv[0]).into_bytes();
        Ok(Self {
            cwd,
            argv,
            no_cwd,
            failure,
        })
    }
}

/// Start the program on a new PTY. Returns the master and the child's PID
/// once the program runs: until its exec, the child is a copy of the keeper
/// in the PTY's foreground, and a daemon that looked then would take the
/// program starting for a new program taking the pane.
pub(crate) fn fork_pty(plan: &ExecPlan, cols: u16, rows: u16) -> io::Result<(OwnedFd, u32)> {
    let mut ptrs: Vec<*const libc::c_char> = plan.argv.iter().map(|a| a.as_ptr()).collect();
    ptrs.push(std::ptr::null());
    let size = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // Both ends close on exec, so the read sees its end when the child
    // runs the program or exits without running it.
    let (mut started, started_tx) = io::pipe()?;
    let mut master: libc::c_int = -1;
    // SAFETY: forkpty writes the master descriptor into `master`; the null
    // pointers ask for no name and default terminal settings.
    let pid = unsafe {
        libc::forkpty(
            &mut master,
            std::ptr::null_mut(),
            // Mutable on macOS, const on Linux; a null mut fits both.
            std::ptr::null_mut(),
            &size as *const libc::winsize as *mut _,
        )
    };
    if pid < 0 {
        return Err(io::Error::last_os_error());
    }
    if pid == 0 {
        // Child: only async-signal-safe calls from here to exec.
        // SAFETY: every pointer was prepared before fork and outlives exec.
        unsafe {
            for signal in [
                libc::SIGHUP,
                libc::SIGPIPE,
                libc::SIGINT,
                libc::SIGQUIT,
                libc::SIGTTOU,
                libc::SIGTTIN,
            ] {
                libc::signal(signal, libc::SIG_DFL);
            }
            // A program run in another folder could change the wrong
            // files, so none runs.
            if libc::chdir(plan.cwd.as_ptr()) != 0 {
                libc::write(1, plan.no_cwd.as_ptr().cast(), plan.no_cwd.len());
                libc::_exit(126);
            }
            libc::execvp(ptrs[0], ptrs.as_ptr());
            libc::write(1, plan.failure.as_ptr().cast(), plan.failure.len());
            libc::_exit(127);
        }
    }
    // SAFETY: forkpty returned a fresh descriptor that nothing else owns.
    let master = unsafe { OwnedFd::from_raw_fd(master) };
    drop(started_tx);
    io::Read::read_to_end(&mut started, &mut Vec::new())?;
    // CLOEXEC so later children of the keeper never inherit the master.
    // SAFETY: fcntl on a descriptor we own.
    check(unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) })?;
    // Not negative: the error case returned above.
    Ok((master, pid.cast_unsigned()))
}

/// The bytes one descriptor takes in a control message.
#[expect(
    clippy::cast_possible_truncation,
    reason = "a descriptor is four bytes"
)]
const FD_LEN: u32 = std::mem::size_of::<RawFd>() as u32;

/// Send one descriptor over a Unix socket with one byte of payload.
pub(crate) fn send_fd(stream: &UnixStream, fd: RawFd) -> io::Result<()> {
    let mut byte = [b'F'];
    let mut iov = libc::iovec {
        iov_base: byte.as_mut_ptr().cast(),
        iov_len: 1,
    };
    // SAFETY: CMSG_SPACE is a pure size computation.
    let space = unsafe { libc::CMSG_SPACE(FD_LEN) } as usize;
    let mut control = vec![0u8; space];
    // SAFETY: zeroed msghdr is a valid empty header; fields are set below.
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = control.as_mut_ptr().cast();
    msg.msg_controllen = space as _;
    // SAFETY: the control buffer is CMSG_SPACE bytes for one descriptor, so the
    // first header and its data fit inside it.
    unsafe {
        let cmsg = libc::CMSG_FIRSTHDR(&msg);
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = libc::CMSG_LEN(FD_LEN) as _;
        std::ptr::write_unaligned(libc::CMSG_DATA(cmsg).cast::<RawFd>(), fd);
    }
    // SAFETY: msg points at buffers that live until the call returns.
    let sent = unsafe { libc::sendmsg(stream.as_raw_fd(), &msg, 0) };
    if sent < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Receive one descriptor sent by [`send_fd`].
pub(crate) fn recv_fd(stream: &UnixStream) -> io::Result<OwnedFd> {
    let mut byte = [0u8];
    let mut iov = libc::iovec {
        iov_base: byte.as_mut_ptr().cast(),
        iov_len: 1,
    };
    // SAFETY: pure size computation.
    let space = unsafe { libc::CMSG_SPACE(FD_LEN) } as usize;
    let mut control = vec![0u8; space];
    // SAFETY: zeroed msghdr is valid; fields set below.
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = control.as_mut_ptr().cast();
    msg.msg_controllen = space as _;
    #[cfg(target_os = "linux")]
    let flags = libc::MSG_CMSG_CLOEXEC;
    #[cfg(not(target_os = "linux"))]
    let flags = 0;
    // SAFETY: msg points at buffers that live until the call returns.
    let received = unsafe { libc::recvmsg(stream.as_raw_fd(), &mut msg, flags) };
    if received < 0 {
        return Err(io::Error::last_os_error());
    }
    let missing = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "keeper sent no terminal descriptor",
        )
    };
    // The control data did not fit: the kernel dropped what came with it.
    if received == 0 || msg.msg_flags & libc::MSG_CTRUNC != 0 {
        return Err(missing());
    }
    // SAFETY: the kernel filled at most `space` bytes of control data; we check
    // the header, and that it holds a whole descriptor, before reading it.
    unsafe {
        let cmsg = libc::CMSG_FIRSTHDR(&msg);
        if cmsg.is_null()
            || (*cmsg).cmsg_level != libc::SOL_SOCKET
            || (*cmsg).cmsg_type != libc::SCM_RIGHTS
            || ((*cmsg).cmsg_len as usize) < libc::CMSG_LEN(FD_LEN) as usize
        {
            return Err(missing());
        }
        let fd = std::ptr::read_unaligned(libc::CMSG_DATA(cmsg).cast::<RawFd>());
        let owned = OwnedFd::from_raw_fd(fd);
        #[cfg(not(target_os = "linux"))]
        check(libc::fcntl(
            owned.as_raw_fd(),
            libc::F_SETFD,
            libc::FD_CLOEXEC,
        ))?;
        Ok(owned)
    }
}

/// Wait until one of `fds` is readable or `timeout_ms` passes. Returns which are readable.
pub(crate) fn poll_readable(fds: &[RawFd], timeout_ms: i32) -> io::Result<Vec<bool>> {
    let watch: Vec<(RawFd, bool)> = fds.iter().map(|&fd| (fd, false)).collect();
    Ok(poll_io(&watch, timeout_ms)?
        .into_iter()
        .map(|r| r.readable)
        .collect())
}

/// The PTY's current size as (columns, rows).
pub fn window_size(master: RawFd) -> io::Result<(u16, u16)> {
    let mut size = libc::winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: TIOCGWINSZ writes into a winsize we own for the duration of the call.
    check(unsafe { libc::ioctl(master, libc::TIOCGWINSZ, &mut size) })?;
    Ok((size.ws_col, size.ws_row))
}

/// Readiness of one descriptor after [`poll_io`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Ready {
    /// Data, end of file, or an error is waiting.
    pub readable: bool,
    /// A write will not block.
    pub writable: bool,
}

/// Waits until any descriptor is ready or `timeout_ms` passes (-1 waits
/// forever). Each entry is a descriptor and whether to watch for writability.
pub fn poll_io(fds: &[(RawFd, bool)], timeout_ms: i32) -> io::Result<Vec<Ready>> {
    let mut pollfds: Vec<libc::pollfd> = fds
        .iter()
        .map(|&(fd, write)| libc::pollfd {
            fd,
            events: if write {
                libc::POLLIN | libc::POLLOUT
            } else {
                libc::POLLIN
            },
            revents: 0,
        })
        .collect();
    // SAFETY: pollfds is a valid array of the given length.
    let result = unsafe {
        libc::poll(
            pollfds.as_mut_ptr(),
            pollfds.len() as libc::nfds_t,
            timeout_ms,
        )
    };
    if result < 0 {
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            return Ok(vec![Ready::default(); fds.len()]);
        }
        return Err(err);
    }
    Ok(pollfds
        .iter()
        .map(|p| Ready {
            readable: p.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0,
            writable: p.revents & libc::POLLOUT != 0,
        })
        .collect())
}

/// Read once from a descriptor without taking ownership.
pub(crate) fn read_some(fd: RawFd, buf: &mut [u8]) -> io::Result<usize> {
    // SAFETY: buf is valid for writes of its length.
    let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
    // Negative only on failure, with the reason in errno.
    usize::try_from(n).map_err(|_| io::Error::last_os_error())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn the_pty_comes_back_once_its_program_runs() {
        let argv = ["sleep".to_owned(), "5".to_owned()];
        let plan = ExecPlan::new(std::path::Path::new("/"), &argv).unwrap();
        let (master, child) = fork_pty(&plan, 80, 24).unwrap();
        let leader = foreground_pgid(master.as_raw_fd()).and_then(termada_agents::leader_name);
        kill_group(child, libc::SIGKILL);
        assert_eq!(leader.as_deref(), Some("sleep"));
    }
}
