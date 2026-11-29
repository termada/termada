//! The daemon's side of a keeper on Unix: starting one, and taking over its
//! pane by receiving a duplicate of the PTY master.

use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::{
    HEADER_LEN, KeeperSpec, MAGIC, MSG_ACK, MSG_ADOPTED, MSG_CLOSE, MSG_EXIT, RING_BYTES, sys,
};

/// Start a keeper for `spec` from the `termada` executable at `exe`, and wait
/// until it listens. The keeper leaves this process's session, so killing
/// this process or its group does not reach it. Returns the keeper's PID.
pub fn spawn_detached(exe: &Path, spec: &KeeperSpec) -> io::Result<u32> {
    let mut command = Command::new(exe);
    if let Some(vars) = &spec.base_env {
        command
            .env_clear()
            .envs(vars.iter().map(|(name, value)| (name, value)));
    }
    let mut child = command
        .args(spec.to_args())
        .envs(spec.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        // Where it says why it could not start.
        .stderr(Stdio::piped())
        .spawn()?;
    let pid = child.id();
    let deadline = Instant::now() + Duration::from_secs(2);
    let started = loop {
        // The keeper takes this probe for a daemon's offer that is never
        // confirmed, so it withdraws the offer and keeps its buffer.
        if UnixStream::connect(&spec.socket).is_ok() {
            break Ok(pid);
        }
        if child.try_wait()?.is_some() {
            let mut why = String::new();
            if let Some(mut stderr) = child.stderr.take() {
                stderr.read_to_string(&mut why)?;
            }
            return Err(io::Error::other(format!(
                "the keeper for {} could not start: {}",
                spec.pane,
                why.trim()
            )));
        }
        if Instant::now() >= deadline {
            break Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "the keeper for {} did not start listening on {} within 2 s",
                    spec.pane,
                    spec.socket.display()
                ),
            ));
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    drop(child.stderr.take());
    // Reap the keeper whenever it exits, so it never lingers as a zombie of ours.
    std::thread::Builder::new()
        .name(format!("reap-keeper-{pid}"))
        .spawn(move || {
            let _ = child.wait();
        })?;
    started
}

/// What a daemon receives when it adopts a keeper.
#[derive(Debug)]
pub struct Adopted {
    /// A duplicate of the PTY master.
    pub master: OwnedFd,
    /// The program's PID.
    pub child_pid: u32,
    /// The keeper's PID.
    pub keeper_pid: u32,
    /// Output the keeper read while no daemon held the pane.
    pub buffered: Vec<u8>,
    /// Output dropped because the ring was full.
    pub dropped_bytes: u64,
    /// The program's exit code, if it already exited.
    pub exited: Option<i32>,
}

impl Adopted {
    /// The pane's columns and rows.
    pub fn window_size(&self) -> io::Result<(u16, u16)> {
        sys::window_size(self.master.as_raw_fd())
    }
}

/// What a pane's descriptors are called on this system.
pub type Handle = RawFd;
/// The daemon's end of a pane's bytes.
pub type Master = std::fs::File;
/// The end of a pane thread's wake-up channel it waits on.
pub type WakeReader = io::PipeReader;
/// The end of a pane thread's wake-up channel others write to.
pub type WakeWriter = io::PipeWriter;

/// A descriptor's handle, for polling.
pub fn handle_of(fd: &impl AsRawFd) -> Handle {
    fd.as_raw_fd()
}

/// A channel that wakes a pane thread out of [`sys::poll_io`].
pub fn wake_pair() -> io::Result<(WakeReader, WakeWriter)> {
    let (reader, writer) = io::pipe()?;
    sys::set_nonblocking(reader.as_raw_fd())?;
    sys::set_nonblocking(writer.as_raw_fd())?;
    Ok((reader, writer))
}

/// Changes the pane's size on its terminal.
pub fn resize(master: Handle, _link: Option<&KeeperLink>, cols: u16, rows: u16) -> io::Result<()> {
    sys::resize(master, cols, rows)
}

/// The open connection to an adopted keeper.
#[derive(Debug)]
pub struct KeeperLink {
    stream: UnixStream,
}

impl KeeperLink {
    /// The connection's handle, for polling alongside the master.
    pub fn handle(&self) -> Handle {
        self.stream.as_raw_fd()
    }

    /// Block until the keeper reports the program's exit code.
    pub fn wait_exit(&mut self) -> io::Result<i32> {
        let mut tag = [0u8; 1];
        self.stream.read_exact(&mut tag)?;
        self.exit_after_tag(tag[0])
    }

    /// Read the keeper's message when the link is readable: `Ok(Some(code))`
    /// for an exit report, `Err` with `UnexpectedEof` if the keeper vanished.
    pub fn read_exit(&mut self) -> io::Result<Option<i32>> {
        let mut tag = [0u8; 1];
        match self.stream.read(&mut tag)? {
            0 => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "keeper closed the link",
            )),
            _ => self.exit_after_tag(tag[0]).map(Some),
        }
    }

    fn exit_after_tag(&mut self, tag: u8) -> io::Result<i32> {
        if tag != MSG_EXIT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unexpected keeper message {tag}"),
            ));
        }
        let mut code = [0u8; 4];
        self.stream.read_exact(&mut code)?;
        Ok(i32::from_le_bytes(code))
    }

    /// Tell the keeper its exit was collected, so it can exit.
    pub fn ack_exit(mut self) -> io::Result<()> {
        self.stream.write_all(&[MSG_ACK])
    }

    /// Ask the keeper to end the program and exit.
    pub fn close_pane(&self) -> io::Result<()> {
        (&self.stream).write_all(&[MSG_CLOSE])
    }
}

/// Connect to the keeper listening on `socket` and take over its pane.
pub fn adopt(socket: &Path) -> io::Result<(Adopted, KeeperLink)> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut header = [0u8; HEADER_LEN];
    stream.read_exact(&mut header)?;
    if &header[0..4] != MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a Termada keeper",
        ));
    }
    let field = |range: std::ops::Range<usize>| -> [u8; 8] {
        let mut out = [0u8; 8];
        out[..range.len()].copy_from_slice(&header[range]);
        out
    };
    let version = u16::from_le_bytes([header[4], header[5]]);
    if version == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "keeper sent protocol version 0",
        ));
    }
    let flags = u16::from_le_bytes([header[6], header[7]]);
    let exit_code = i32::from_le_bytes([header[8], header[9], header[10], header[11]]);
    let child_pid = u32::from_le_bytes([header[12], header[13], header[14], header[15]]);
    let keeper_pid = u32::from_le_bytes([header[16], header[17], header[18], header[19]]);
    let dropped_bytes = u64::from_le_bytes(field(20..28));
    let buffered_len =
        u32::from_le_bytes([header[28], header[29], header[30], header[31]]) as usize;
    if buffered_len > RING_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "keeper announced more output than its ring holds",
        ));
    }
    let mut buffered = vec![0u8; buffered_len];
    stream.read_exact(&mut buffered)?;
    let master = sys::recv_fd(&stream)?;
    stream.write_all(&[MSG_ADOPTED])?;
    stream.set_read_timeout(None)?;
    let adopted = Adopted {
        master,
        child_pid,
        keeper_pid,
        buffered,
        dropped_bytes,
        exited: (flags & 1 == 1).then_some(exit_code),
    };
    Ok((adopted, KeeperLink { stream }))
}
