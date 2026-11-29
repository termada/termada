//! The keeper on Windows.
//!
//! A pseudo console cannot be handed to another process, so the keeper stays
//! in the middle: it holds the console and relays it to the daemon over a
//! second local connection. The first connection carries the same messages
//! as on Unix, plus resizes.

mod console;

use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::os::windows::io::{AsRawSocket, RawSocket};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use termada_support::local;
use windows_sys::Win32::Networking::WinSock::{
    FIONBIO, POLLERR, POLLHUP, POLLRDNORM, POLLWRNORM, SOCKET, WSAPOLLFD, WSAPoll, ioctlsocket,
};
use windows_sys::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS,
};

use self::console::Console;
use crate::ring::Ring;
use crate::{
    HEADER_LEN, KeeperSpec, MAGIC, MSG_ACK, MSG_ADOPTED, MSG_CLOSE, MSG_EXIT, RING_BYTES, header,
};

/// Daemon to keeper: four bytes of columns and rows follow.
const MSG_RESIZE: u8 = b'R';
/// The first byte of a connection that takes over the pane.
const KIND_LINK: u8 = b'L';
/// The first byte of the connection that carries the pane's bytes.
const KIND_DATA: u8 = b'D';
/// The keeper's answer once it holds the data connection.
const DATA_READY: u8 = b'K';

/// How long a finished program's output is held for a daemon that never returns.
const HOLD_AFTER_EXIT: Duration = Duration::from_secs(24 * 60 * 60);
/// How long a closed pane's program gets before it is ended.
const CLOSE_GRACE: Duration = Duration::from_secs(2);
/// How long the console's last output gets to arrive after its program ends.
const DRAIN_LIMIT: Duration = Duration::from_secs(2);
/// How often the keeper checks on its program.
const TICK: Duration = Duration::from_millis(100);
/// How long one step of taking over a pane may take.
const HANDSHAKE_LIMIT: Duration = Duration::from_secs(2);
/// Allows for an antivirus scan of a newly installed binary.
const START_LIMIT: Duration = Duration::from_secs(15);

pub type Handle = RawSocket;
pub type Master = TcpStream;
pub type WakeReader = TcpStream;
pub type WakeWriter = TcpStream;

pub fn handle_of(stream: &impl AsRawSocket) -> Handle {
    stream.as_raw_socket()
}

pub fn wake_pair() -> io::Result<(WakeReader, WakeWriter)> {
    let (reader, writer) = local::pair()?;
    reader.set_nonblocking(true)?;
    writer.set_nonblocking(true)?;
    Ok((reader, writer))
}

fn socket(fd: Handle) -> SOCKET {
    SOCKET::try_from(fd).unwrap_or(SOCKET::MAX)
}

/// What [`poll_io`] found on one connection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Ready {
    pub readable: bool,
    pub writable: bool,
}

/// Waits until any connection is ready or `timeout_ms` passes (-1 waits
/// forever). Each entry is a connection and whether to watch for writing.
pub fn poll_io(fds: &[(Handle, bool)], timeout_ms: i32) -> io::Result<Vec<Ready>> {
    let mut polled: Vec<WSAPOLLFD> = fds
        .iter()
        .map(|&(fd, write)| WSAPOLLFD {
            fd: socket(fd),
            events: if write {
                POLLRDNORM | POLLWRNORM
            } else {
                POLLRDNORM
            },
            revents: 0,
        })
        .collect();
    let count = u32::try_from(polled.len()).unwrap_or(u32::MAX);
    // SAFETY: `polled` is a valid array of `count` entries.
    if unsafe { WSAPoll(polled.as_mut_ptr(), count, timeout_ms) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(polled
        .iter()
        .map(|p| Ready {
            readable: p.revents & (POLLRDNORM | POLLHUP | POLLERR) != 0,
            writable: p.revents & POLLWRNORM != 0,
        })
        .collect())
}

pub fn set_nonblocking(fd: Handle) -> io::Result<()> {
    let mut on = 1u32;
    // SAFETY: `on` is valid for this request.
    if unsafe { ioctlsocket(socket(fd), FIONBIO, &raw mut on) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn resize(_master: Handle, link: Option<&KeeperLink>, cols: u16, rows: u16) -> io::Result<()> {
    let Some(link) = link else {
        return Ok(());
    };
    let mut message = [MSG_RESIZE, 0, 0, 0, 0];
    message[1..3].copy_from_slice(&cols.to_le_bytes());
    message[3..5].copy_from_slice(&rows.to_le_bytes());
    (&link.stream).write_all(&message)
}

/// Windows processes need no new session to outlive their parent.
pub fn new_session() -> io::Result<()> {
    Ok(())
}

/// Windows raises no signal for a closed pipe.
pub fn end_on_closed_output() {}

/// Starts a keeper for `spec` from the `termada` executable at `exe` and
/// waits until it listens. It runs apart from this process, so ending this
/// process does not reach it. Returns the keeper's PID.
pub fn spawn_detached(exe: &Path, spec: &KeeperSpec) -> io::Result<u32> {
    let flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    let command = |flags| {
        let mut command = Command::new(exe);
        if let Some(vars) = &spec.base_env {
            command
                .env_clear()
                .envs(vars.iter().map(|(name, value)| (name, value)));
        }
        command
            .args(spec.to_args())
            .envs(spec.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(flags);
        command
    };
    // A job that forbids leaving it still allows a plain detached process.
    let mut child = command(flags | CREATE_BREAKAWAY_FROM_JOB)
        .spawn()
        .or_else(|_| command(flags).spawn())?;
    let pid = child.id();
    let deadline = Instant::now() + START_LIMIT;
    loop {
        // The keeper reads no kind from this probe and forgets it.
        if local::connect(&spec.socket).is_ok() {
            return Ok(pid);
        }
        if let Some(status) = child.try_wait()? {
            return Err(io::Error::other(format!(
                "the keeper for {} could not start ({status})",
                spec.pane
            )));
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "the keeper for {} did not start listening on {} within {} s",
                    spec.pane,
                    spec.socket.display(),
                    START_LIMIT.as_secs()
                ),
            ));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// What a daemon receives when it adopts a keeper.
#[derive(Debug)]
pub struct Adopted {
    pub master: Master,
    pub child_pid: u32,
    pub keeper_pid: u32,
    pub buffered: Vec<u8>,
    pub dropped_bytes: u64,
    pub exited: Option<i32>,
    size: (u16, u16),
}

impl Adopted {
    pub fn window_size(&self) -> io::Result<(u16, u16)> {
        Ok(self.size)
    }
}

/// The open connection to an adopted keeper.
#[derive(Debug)]
pub struct KeeperLink {
    stream: TcpStream,
}

impl KeeperLink {
    pub fn handle(&self) -> Handle {
        self.stream.as_raw_socket()
    }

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

    pub fn ack_exit(mut self) -> io::Result<()> {
        self.stream.write_all(&[MSG_ACK])
    }

    pub fn close_pane(&self) -> io::Result<()> {
        (&self.stream).write_all(&[MSG_CLOSE])
    }
}

pub fn adopt(socket: &Path) -> io::Result<(Adopted, KeeperLink)> {
    let mut stream = local::connect(socket)?;
    stream.set_read_timeout(Some(HANDSHAKE_LIMIT))?;
    stream.write_all(&[KIND_LINK])?;
    let mut head = [0u8; HEADER_LEN];
    stream.read_exact(&mut head)?;
    if &head[0..4] != MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a Termada keeper",
        ));
    }
    if u16::from_le_bytes([head[4], head[5]]) == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "keeper sent protocol version 0",
        ));
    }
    let word = |at: usize| u32::from_le_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
    let flags = u16::from_le_bytes([head[6], head[7]]);
    let exit_code = word(8).cast_signed();
    let (child_pid, keeper_pid) = (word(12), word(16));
    let dropped_bytes = u64::from(word(20)) | (u64::from(word(24)) << 32);
    let buffered_len = word(28) as usize;
    if buffered_len > RING_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "keeper announced more output than its ring holds",
        ));
    }
    let mut buffered = vec![0u8; buffered_len];
    stream.read_exact(&mut buffered)?;
    let mut size = [0u8; 4];
    stream.read_exact(&mut size)?;
    let mut master = local::connect(socket)?;
    master.set_read_timeout(Some(HANDSHAKE_LIMIT))?;
    master.write_all(&[KIND_DATA])?;
    let mut ready = [0u8; 1];
    master.read_exact(&mut ready)?;
    if ready[0] != DATA_READY {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the keeper refused the pane's connection",
        ));
    }
    master.set_read_timeout(None)?;
    stream.write_all(&[MSG_ADOPTED])?;
    stream.set_read_timeout(None)?;
    let adopted = Adopted {
        master,
        child_pid,
        keeper_pid,
        buffered,
        dropped_bytes,
        exited: (flags & 1 == 1).then_some(exit_code),
        size: (
            u16::from_le_bytes([size[0], size[1]]),
            u16::from_le_bytes([size[2], size[3]]),
        ),
    };
    Ok((adopted, KeeperLink { stream }))
}

/// Run a keeper for `spec`. Never returns: exits 0 when its job is done, or
/// 1 if it could not start.
pub fn run_keeper(spec: KeeperSpec) -> ! {
    let code = match start(&spec) {
        Ok(keeper) => {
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

/// An offer of the pane to a connecting daemon, not yet confirmed.
struct Offer {
    link: TcpStream,
    data: Option<TcpStream>,
    /// The ring's contents and dropped count, sent with the offer and put
    /// back if it is withdrawn.
    sent: Vec<u8>,
    dropped: u64,
    told_exit: bool,
}

struct State {
    ring: Ring,
    link: Option<TcpStream>,
    data: Option<TcpStream>,
    offer: Option<Offer>,
    size: (u16, u16),
    exit_code: Option<i32>,
    exited_at: Option<Instant>,
    closing_since: Option<Instant>,
    output_ended: bool,
}

struct Keeper {
    console: Arc<Console>,
    input: Arc<File>,
    state: Arc<Mutex<State>>,
}

fn bind(path: &Path) -> io::Result<local::Listener> {
    if path.exists() {
        if local::connect(path).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "another keeper owns this socket",
            ));
        }
        std::fs::remove_file(path)?;
    }
    local::bind(path)
}

fn start(spec: &KeeperSpec) -> io::Result<Keeper> {
    let listener = bind(&spec.socket)?;
    let started = Console::start(&spec.cwd, &spec.argv, spec.cols, spec.rows)?;
    let keeper = Keeper {
        console: Arc::new(started.console),
        input: Arc::new(started.input),
        state: Arc::new(Mutex::new(State {
            ring: Ring::new(RING_BYTES),
            link: None,
            data: None,
            offer: None,
            size: (spec.cols, spec.rows),
            exit_code: None,
            exited_at: None,
            closing_since: None,
            output_ended: false,
        })),
    };
    let state = Arc::clone(&keeper.state);
    std::thread::Builder::new()
        .name("keeper-output".into())
        .spawn(move || relay_output(started.output, &state))?;
    let shared = keeper.shared();
    std::thread::Builder::new()
        .name("keeper-accept".into())
        .spawn(move || {
            while let Ok(stream) = listener.accept() {
                shared.connected(stream);
            }
        })?;
    Ok(keeper)
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn relay_output(mut output: File, state: &Mutex<State>) {
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = match output.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        // Outside the lock, so a slow daemon cannot stall the other threads.
        let target = lock(state).data.as_ref().and_then(|d| d.try_clone().ok());
        let sent = target.is_some_and(|mut data| data.write_all(&buf[..n]).is_ok());
        if !sent {
            let mut state = lock(state);
            state.data = None;
            state.ring.push(&buf[..n]);
        }
    }
    let mut state = lock(state);
    state.output_ended = true;
    if let Some(data) = &state.data {
        let _ = data.shutdown(Shutdown::Write);
    }
    state.data = None;
}

#[derive(Clone)]
struct Shared {
    console: Arc<Console>,
    input: Arc<File>,
    state: Arc<Mutex<State>>,
}

impl Shared {
    fn connected(&self, mut stream: TcpStream) {
        if stream.set_read_timeout(Some(HANDSHAKE_LIMIT)).is_err() {
            return;
        }
        let mut kind = [0u8; 1];
        if stream.read_exact(&mut kind).is_err() {
            return;
        }
        match kind[0] {
            KIND_LINK => {
                let shared = self.clone();
                let _ = std::thread::Builder::new()
                    .name("keeper-link".into())
                    .spawn(move || shared.serve_link(stream));
            }
            KIND_DATA => self.hold_data(stream),
            _ => {}
        }
    }

    fn hold_data(&self, mut stream: TcpStream) {
        let mut state = lock(&self.state);
        let Some(offer) = &mut state.offer else {
            return;
        };
        if stream.set_read_timeout(None).is_ok() && stream.write_all(&[DATA_READY]).is_ok() {
            offer.data = Some(stream);
        }
    }

    fn serve_link(&self, link: TcpStream) {
        let Ok(mut reader) = link.try_clone() else {
            return;
        };
        if self.offer(link).is_err() {
            self.withdraw(&reader);
            return;
        }
        let _ = reader.set_read_timeout(None);
        let mut tag = [0u8; 1];
        loop {
            if !matches!(reader.read(&mut tag), Ok(1)) {
                break;
            }
            match tag[0] {
                MSG_ADOPTED => {
                    if !self.adopted(&reader) {
                        break;
                    }
                }
                MSG_ACK => {
                    let mut state = lock(&self.state);
                    if state.exit_code.is_some() {
                        state.closing_since = Some(Instant::now());
                    }
                }
                MSG_CLOSE => {
                    lock(&self.state).closing_since = Some(Instant::now());
                    self.console.close();
                }
                MSG_RESIZE => {
                    let mut size = [0u8; 4];
                    if reader.read_exact(&mut size).is_err() {
                        break;
                    }
                    let cols = u16::from_le_bytes([size[0], size[1]]);
                    let rows = u16::from_le_bytes([size[2], size[3]]);
                    lock(&self.state).size = (cols, rows);
                    let _ = self.console.resize(cols, rows);
                }
                _ => {}
            }
        }
        self.withdraw(&reader);
        self.link_ended(&reader);
    }

    fn offer(&self, link: TcpStream) -> io::Result<()> {
        let mut state = lock(&self.state);
        if let Some(old) = state.offer.take() {
            put_back(&mut state, old);
        }
        let sent = state.ring.contents();
        let dropped = state.ring.dropped();
        link.set_write_timeout(Some(HANDSHAKE_LIMIT))?;
        let mut stream = &link;
        stream.write_all(&header(
            state.exit_code,
            self.console.pid(),
            dropped,
            sent.len(),
        ))?;
        stream.write_all(&sent)?;
        let (cols, rows) = state.size;
        stream.write_all(&cols.to_le_bytes())?;
        stream.write_all(&rows.to_le_bytes())?;
        link.set_write_timeout(None)?;
        state.ring.clear();
        let told_exit = state.exit_code.is_some();
        state.offer = Some(Offer {
            link,
            data: None,
            sent,
            dropped,
            told_exit,
        });
        Ok(())
    }

    fn adopted(&self, link: &TcpStream) -> bool {
        let mut state = lock(&self.state);
        let matches = state
            .offer
            .as_ref()
            .is_some_and(|o| same_peer(&o.link, link));
        if !matches {
            return false;
        }
        let Some(offer) = state.offer.take() else {
            return false;
        };
        let Some(mut data) = offer.data else {
            put_back(
                &mut state,
                Offer {
                    data: None,
                    ..offer
                },
            );
            return false;
        };
        let later = state.ring.contents();
        if data.write_all(&later).is_err() {
            state.ring.clear();
            state.ring.push(&offer.sent);
            state.ring.push(&later);
            return false;
        }
        state.ring.clear();
        let mut link_out = offer.link;
        if let Some(code) = state.exit_code.filter(|_| !offer.told_exit) {
            let mut message = vec![MSG_EXIT];
            message.extend_from_slice(&code.to_le_bytes());
            if link_out.write_all(&message).is_err() {
                return false;
            }
        }
        if let Some(old) = state.link.replace(link_out) {
            let _ = old.shutdown(Shutdown::Both);
        }
        if let Some(old) = state.data.take() {
            let _ = old.shutdown(Shutdown::Both);
        }
        if state.output_ended {
            let _ = data.shutdown(Shutdown::Write);
        } else if let Ok(copy) = data.try_clone() {
            state.data = Some(copy);
        }
        drop(state);
        let input = Arc::clone(&self.input);
        let _ = std::thread::Builder::new()
            .name("keeper-input".into())
            .spawn(move || relay_input(data, &input));
        true
    }

    fn withdraw(&self, link: &TcpStream) {
        let mut state = lock(&self.state);
        if state
            .offer
            .as_ref()
            .is_some_and(|o| same_peer(&o.link, link))
            && let Some(offer) = state.offer.take()
        {
            put_back(&mut state, offer);
        }
    }

    fn link_ended(&self, link: &TcpStream) {
        let mut state = lock(&self.state);
        if state.link.as_ref().is_some_and(|l| same_peer(l, link)) {
            state.link = None;
            state.data = None;
        }
    }
}

fn same_peer(a: &TcpStream, b: &TcpStream) -> bool {
    matches!((a.peer_addr(), b.peer_addr()), (Ok(x), Ok(y)) if x == y)
}

fn put_back(state: &mut State, offer: Offer) {
    let later = state.ring.contents();
    state.ring.restore(&offer.sent, offer.dropped);
    state.ring.push(&later);
}

fn relay_input(mut data: TcpStream, input: &File) {
    let mut buf = [0u8; 16 * 1024];
    let mut input = input;
    loop {
        let n = match data.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        if input.write_all(&buf[..n]).is_err() {
            return;
        }
    }
}

impl Keeper {
    fn shared(&self) -> Shared {
        Shared {
            console: Arc::clone(&self.console),
            input: Arc::clone(&self.input),
            state: Arc::clone(&self.state),
        }
    }

    fn run(&self) {
        loop {
            self.check_program();
            if self.done() {
                self.console.close();
                return;
            }
            std::thread::sleep(TICK);
        }
    }

    /// Notices the program's exit: closes the console so its last output
    /// arrives, then tells the daemon.
    fn check_program(&self) {
        {
            let state = lock(&self.state);
            if let Some(since) = state.closing_since
                && state.exit_code.is_none()
                && since.elapsed() > CLOSE_GRACE
            {
                self.console.kill();
            }
            if state.exit_code.is_some() {
                return;
            }
        }
        let Some(code) = self.console.exit_code() else {
            return;
        };
        self.console.close();
        let deadline = Instant::now() + DRAIN_LIMIT;
        while !lock(&self.state).output_ended && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut state = lock(&self.state);
        state.exit_code = Some(code);
        state.exited_at = Some(Instant::now());
        if let Some(link) = &state.link {
            let mut message = vec![MSG_EXIT];
            message.extend_from_slice(&code.to_le_bytes());
            let mut link = link;
            if link.write_all(&message).is_err() {
                state.link = None;
            }
        }
    }

    fn done(&self) -> bool {
        let state = lock(&self.state);
        let Some(exited_at) = state.exited_at else {
            return false;
        };
        state.closing_since.is_some()
            || (state.link.is_none() && exited_at.elapsed() > HOLD_AFTER_EXIT)
    }
}
