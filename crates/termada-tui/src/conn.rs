//! The connection to a daemon: on this machine through its socket (started
//! when none answers), on a paired machine over Termada Link (QUIC, else
//! ssh with the link's own key), or on another machine through `ssh <host>
//! termada gate`. Hello, then reconnect with backoff.

mod reconnect;
mod starting;
mod target;

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

pub use reconnect::{plain_reason, spawn_reconnect};
use starting::not_running;
pub(crate) use starting::reap;
pub use starting::{autostart, connect, connect_socket};
pub use target::{Endpoint, LinkMachine, LinkSsh, Remote, Target};
use termada_proto::{
    ClientMsg, FrameError, Hello, ServerMsg, encode_frame, read_frame, write_frame,
};

/// The reading side of a connection.
pub struct Reader {
    inner: Box<dyn Read + Send>,
    heard: Heard,
}

impl Reader {
    fn new(inner: impl Read + Send + 'static) -> Self {
        Self {
            inner: Box::new(inner),
            heard: Heard::now(),
        }
    }

    /// When this connection last brought bytes, kept current by whichever
    /// thread reads it.
    pub fn heard(&self) -> Heard {
        self.heard.clone()
    }
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.heard.mark();
        }
        Ok(n)
    }
}

/// When bytes last arrived on a connection. Bytes, not whole messages, so a
/// large message crawling over a slow link still counts as contact.
#[derive(Debug, Clone)]
pub struct Heard(Arc<AtomicU64>);

/// The clock `Heard` counts from.
static HEARD_CLOCK: LazyLock<Instant> = LazyLock::new(Instant::now);

fn heard_clock_ms() -> u64 {
    u64::try_from(HEARD_CLOCK.elapsed().as_millis()).unwrap_or(u64::MAX)
}

impl Heard {
    /// Heard from just now.
    pub fn now() -> Self {
        Self(Arc::new(AtomicU64::new(heard_clock_ms())))
    }

    fn mark(&self) {
        self.0.store(heard_clock_ms(), Ordering::Relaxed);
    }

    /// How long since bytes last arrived.
    pub fn quiet(&self) -> Duration {
        Duration::from_millis(heard_clock_ms().saturating_sub(self.0.load(Ordering::Relaxed)))
    }
}

impl std::fmt::Debug for Reader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Reader")
    }
}

/// What the main loop hears about.
#[derive(Debug)]
pub enum AppEvent {
    /// The host terminal went away without a deliberate quit.
    TerminalClosed,
    /// The terminal's answer about one of its colours, such as
    /// `11;rgb:1212/1212/1212`.
    HostColor(String),
    /// Whether the terminal shows Kitty graphics.
    HostGraphics(bool),
    /// A message from the daemon on connection `.0`.
    Server(u64, Box<ServerMsg>),
    /// Connection `.0` dropped.
    Disconnected(u64),
    /// Connection `.0` sent a message this client cannot read, such as one
    /// from a newer daemon; the connection is dropped. `.1` says why.
    Unreadable(u64, String),
    /// Machine `.0` has a new connection, with the stream to read from.
    Connected(usize, Conn, Reader),
    /// Termada Link answers again while machine `.0`'s connection is on
    /// ssh: the client moves to it.
    MovedBack(usize, Conn, Reader),
    /// Machine `.0` refused this device for good (its pairing was taken
    /// back); no more tries.
    Ended(usize, String),
    /// A machine could not be reached; trying again after the delay.
    Unreachable {
        /// Which machine.
        machine: usize,
        /// Why, in ssh's words where it gave any.
        reason: String,
        /// When the next try starts.
        retry_in: Duration,
    },
    /// A host terminal event.
    Term(crossterm::event::Event),
    /// A status-line notice's time is up; cleared if it is still shown.
    ToastExpired(String),
    /// The user clicked a system notification about this pane.
    NoticeClicked(termada_proto::PaneId),
    /// Archive store work finished.
    StorageDone(crate::control::StorageDone),
    /// Pairing with a machine from New chat finished, or why it failed.
    MachineAdded(Result<(), String>),
    /// The machines to offer to add were looked for.
    MachinesFound {
        /// The hosts `~/.ssh/config` names.
        ssh_hosts: Vec<String>,
        /// The other machines on the tailnet.
        peers: Vec<termada_link::tailnet::Peer>,
    },
    /// A tunnel to a far pane's port opened, and this is the page to open
    /// through it, or it could not.
    Forwarded(Result<String, String>),
    /// The clipboard was read for an image paste into `pane`, which
    /// `input` asked for.
    ClipboardImage {
        pane: termada_proto::PaneId,
        /// The key or empty paste that asked.
        input: termada_proto::InputEvent,
        /// What the clipboard held.
        found: termada_link::clipboard::Found,
    },
}

/// Why the daemon could not be reached.
#[derive(Debug, thiserror::Error)]
pub enum ConnError {
    /// The socket did not answer.
    #[error("cannot reach the daemon at {path}: {source}")]
    Io {
        /// The socket.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The daemon refused this client.
    #[error("the daemon refused this client: {0}")]
    Refused(String),
    /// The daemon did not start in time.
    #[error("the daemon did not start within {0:?}; see {1}")]
    NoDaemon(Duration, String),
    /// ssh to the other machine failed or Termada there did not answer.
    #[error("{host} unreachable: {reason}")]
    Remote {
        /// The machine.
        host: String,
        /// ssh's last line, or what went wrong.
        reason: String,
    },
}

impl ConnError {
    /// Why, without naming the machine.
    pub fn reason(&self) -> String {
        match self {
            Self::Remote { reason, .. } | Self::Refused(reason) => reason.clone(),
            other => other.to_string(),
        }
    }
}

/// How long the other side may take to answer the hello.
const HELLO_WAIT: Duration = Duration::from_secs(15);

/// How a connection reaches its daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// The local socket.
    Socket,
    /// ssh and `termada gate`.
    Ssh,
    /// Termada Link (QUIC).
    Link,
}

/// Messages waiting to be sent before a connection counts as stalled:
/// far more than typing or resizing queues on a working link.
const SEND_QUEUE: usize = 1024;

static NEXT_CONN: AtomicU64 = AtomicU64::new(1);

enum Outgoing {
    Frame(Vec<u8>),
    FinishLink(termada_support::local::Stream),
}

/// The writing side of a daemon connection.
pub struct Conn {
    /// Frames for the writer thread, which sends them in order.
    outbox: mpsc::SyncSender<Outgoing>,
    /// The daemon's hello, naming its machine.
    pub server: Hello,
    /// How it reaches the daemon.
    pub via: Via,
    /// Tells this connection's messages from an older one's.
    pub id: u64,
    /// What carries the connection; ended with it.
    carrier: Option<Carrier>,
    /// Forwards the machine's ports here, over Termada Link only.
    tunnels: Option<termada_link::Tunnels>,
}

impl std::fmt::Debug for Conn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Conn")
            .field("id", &self.id)
            .field("via", &self.via)
            .field("server", &self.server)
            .finish_non_exhaustive()
    }
}

/// What carries a connection.
enum Carrier {
    /// A socket to the daemon, or to the Termada Link bridge. Shutting it
    /// down ends the reader's copy too, which a close alone leaves waiting,
    /// and so the bridge and the link behind it.
    Socket(termada_support::local::Stream),
    /// The ssh process carrying a remote connection.
    Ssh(Child),
}

#[cfg(test)]
impl Conn {
    /// A connection to nothing, from a daemon speaking protocol `minor`.
    pub(crate) fn speaking(minor: u16) -> Self {
        let (outbox, _) = mpsc::sync_channel(1);
        let mut server = hello();
        server.minor = minor;
        Self {
            outbox,
            server,
            via: Via::Socket,
            id: 0,
            carrier: None,
            tunnels: None,
        }
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        match &mut self.carrier {
            Some(Carrier::Socket(socket)) => {
                let _ = socket.shutdown(std::net::Shutdown::Both);
            }
            Some(Carrier::Ssh(child)) => {
                let _ = child.kill();
                let _ = child.wait();
            }
            None => {}
        }
    }
}

impl Conn {
    /// Connects to the socket at `sock` and says `hello`. Returns the
    /// connection and a stream to read.
    pub fn open(sock: &Path, hello: &Hello) -> Result<(Self, Reader), ConnError> {
        let io_err = |source| ConnError::Io {
            path: sock.to_path_buf(),
            source,
        };
        let stream = termada_support::local::connect(sock).map_err(io_err)?;
        Self::over(stream, hello, Via::Socket).map_err(|e| match e {
            Handshake::Refused(reason) => ConnError::Refused(reason),
            Handshake::Failed(why) => io_err(io::Error::other(why)),
        })
    }

    fn over(
        stream: termada_support::local::Stream,
        hello: &Hello,
        via: Via,
    ) -> Result<(Self, Reader), Handshake> {
        let reader = stream
            .try_clone()
            .map_err(|e| Handshake::Failed(e.to_string()))?;
        let (server, reader) = handshake(&mut &stream, Reader::new(reader), hello)?;
        let carrier = stream
            .try_clone()
            .map_err(|e| Handshake::Failed(e.to_string()))?;
        Ok((
            Self::new(
                Box::new(stream),
                server,
                via,
                Some(Carrier::Socket(carrier)),
            ),
            reader,
        ))
    }

    fn new(
        mut writer: Box<dyn Write + Send>,
        server: Hello,
        via: Via,
        carrier: Option<Carrier>,
    ) -> Self {
        let (outbox, frames) = mpsc::sync_channel(SEND_QUEUE);
        // A stalled link holds this thread, never the window. It ends when
        // a write fails or the connection is dropped; if it cannot start,
        // the first send fails and the connection counts as lost.
        let _ = std::thread::Builder::new()
            .name("termada-send".into())
            .spawn(move || {
                for outgoing in frames {
                    match outgoing {
                        Outgoing::Frame(frame) => {
                            if writer
                                .write_all(&frame)
                                .and_then(|()| writer.flush())
                                .is_err()
                            {
                                return;
                            }
                        }
                        Outgoing::FinishLink(socket) => {
                            let _ = socket.shutdown(std::net::Shutdown::Write);
                            return;
                        }
                    }
                }
            });
        Self {
            outbox,
            server,
            via,
            id: NEXT_CONN.fetch_add(1, Ordering::Relaxed),
            carrier,
            tunnels: None,
        }
    }

    /// Forwards the machine's ports to this device: only over Termada
    /// Link, not ssh.
    pub fn tunnels(&self) -> Option<&termada_link::Tunnels> {
        self.tunnels.as_ref()
    }

    /// Reaches a paired machine over Termada Link and says `hello`.
    pub fn open_link(machine: &LinkMachine, hello: &Hello) -> Result<(Self, Reader), ConnError> {
        let failed = |reason: String| ConnError::Remote {
            host: machine.name.clone(),
            reason,
        };
        let identity = termada_link::Identity::load_or_create(&machine.identity)
            .map_err(|e| failed(e.to_string()))?;
        let connected = termada_link::connect_blocking(
            identity,
            machine.fingerprint.clone(),
            machine.name.clone(),
            machine.addresses.clone(),
        )
        .map_err(|e| failed(e.to_string()))?;
        let ended = connected.ended;
        let (mut conn, reader) =
            Self::over(connected.stream, hello, Via::Link).map_err(|e| match e {
                Handshake::Refused(reason) => ConnError::Refused(reason),
                Handshake::Failed(why) => failed(ended.get().cloned().unwrap_or(why)),
            })?;
        conn.tunnels = Some(connected.tunnels);
        Ok((conn, reader))
    }

    /// Reaches a paired machine over Termada Link, or over ssh with the
    /// link's key when no QUIC handshake completes (UDP blocked). A machine
    /// that refuses this device is not tried over ssh: its key is gone too.
    pub fn open_link_or_ssh(
        machine: &LinkMachine,
        hello: &Hello,
    ) -> Result<(Self, Reader), ConnError> {
        match Self::open_link(machine, hello) {
            Ok(found) => Ok(found),
            Err(ConnError::Remote { reason, .. }) if refused_device(&reason) => {
                Err(ConnError::Refused(reason))
            }
            Err(link_error) => match machine.fallback() {
                Some(remote) => Self::open_remote(&remote, hello).map_err(|e| match e {
                    ConnError::Remote { reason, .. } => ConnError::Remote {
                        host: machine.name.clone(),
                        reason: format!("{}; over ssh: {reason}", link_error.reason()),
                    },
                    other => other,
                }),
                None => Err(link_error),
            },
        }
    }

    /// Runs `ssh <host> <termada gate>` and says `hello` through it.
    pub fn open_remote(remote: &Remote, hello: &Hello) -> Result<(Self, Reader), ConnError> {
        let failed = |reason: String| ConnError::Remote {
            host: remote.host.clone(),
            reason,
        };
        let program = ssh_program();
        let mut child = Command::new(&program)
            .args(&remote.options)
            .args(keepalive(&program, remote))
            .args([
                "-T",
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=10",
                "--",
                &remote.host,
                &remote.command(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| failed(format!("cannot run ssh: {e}")))?;
        let said = Arc::new(Mutex::new(Vec::<String>::new()));
        let stderr_done = child.stderr.take().map(|stderr| {
            let said = Arc::clone(&said);
            std::thread::Builder::new()
                .name("ssh-stderr".into())
                .spawn(move || {
                    for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                        let line = line.trim().to_owned();
                        if !line.is_empty()
                            && let Ok(mut said) = said.lock()
                        {
                            said.push(line);
                        }
                    }
                })
        });
        let stderr_done = match stderr_done.transpose() {
            Ok(done) => done,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(failed(format!("cannot start reading ssh's errors: {e}")));
            }
        };
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            return Err(failed("ssh has no pipes".into()));
        };
        match handshake(&mut stdin, Reader::new(stdout), hello) {
            Ok((server, reader)) => Ok((
                Self::new(Box::new(stdin), server, Via::Ssh, Some(Carrier::Ssh(child))),
                reader,
            )),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(done) = stderr_done {
                    let _ = done.join();
                }
                let said = said
                    .lock()
                    .map(|lines| why_remote_failed(&remote.host, &lines))
                    .unwrap_or_default();
                Err(match e {
                    Handshake::Refused(reason) => ConnError::Refused(reason),
                    Handshake::Failed(why) if said.is_empty() => failed(why),
                    Handshake::Failed(_) => failed(said),
                })
            }
        }
    }

    /// Finish the Link stream after queued input. The reader stays open
    /// until the machine releases this window's attachments.
    pub(crate) fn finish_link(&self) -> bool {
        let Some(Carrier::Socket(socket)) = &self.carrier else {
            return false;
        };
        self.via == Via::Link
            && socket
                .try_clone()
                .is_ok_and(|stream| self.outbox.try_send(Outgoing::FinishLink(stream)).is_ok())
    }

    /// Queues `msg` for the writer thread. Fails once the connection has
    /// closed, or when it has stopped taking messages for so long that
    /// `SEND_QUEUE` are waiting.
    pub fn send(&self, msg: &ClientMsg) -> io::Result<()> {
        let frame = encode_frame(msg).map_err(|e| io::Error::other(e.to_string()))?;
        self.outbox
            .try_send(Outgoing::Frame(frame))
            .map_err(|e| match e {
                mpsc::TrySendError::Full(_) => io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the connection stopped taking messages",
                ),
                mpsc::TrySendError::Disconnected(_) => {
                    io::Error::new(io::ErrorKind::BrokenPipe, "the connection closed")
                }
            })
    }
}

/// The line that says why ssh or the other side failed: an `error` line if
/// there is one (a program's usage help follows it), else the last line.
/// A Termada there too old to have `gate` is named as such.
fn why_remote_failed(host: &str, lines: &[String]) -> String {
    if lines
        .iter()
        .any(|l| l.contains("unrecognized subcommand") && l.contains("gate"))
    {
        return format!("Termada on {host} is older than this one; install the same version there");
    }
    lines
        .iter()
        .find(|l| l.to_lowercase().starts_with("error"))
        .or_else(|| lines.last())
        .cloned()
        .unwrap_or_default()
}

/// True when the machine said it does not know this device.
fn refused_device(reason: &str) -> bool {
    reason.contains("does not know this device") || reason.contains("took the pairing back")
}

/// The program run for ssh: `TERMADA_SSH` if set (tests point it at a
/// stand-in), else `ssh`.
/// The keepalive options for reaching `remote`, so a dead connection is
/// noticed within a minute: none when the user's ssh config sets its own,
/// which then wins, or with `[remote] manage_ssh_config = false`.
fn keepalive(program: &str, remote: &Remote) -> &'static [&'static str] {
    let managed = termada_config::current().map_or(true, |l| l.config.remote.manage_ssh_config);
    if !managed {
        return &[];
    }
    let own = Command::new(program)
        .args(&remote.options)
        .args(["-G", "--", &remote.host])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|out| {
            String::from_utf8_lossy(&out.stdout).lines().any(|l| {
                l.strip_prefix("serveraliveinterval ")
                    .is_some_and(|v| v != "0")
            })
        });
    if own {
        &[]
    } else {
        &[
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=3",
        ]
    }
}

fn ssh_program() -> String {
    std::env::var("TERMADA_SSH")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "ssh".into())
}

enum Handshake {
    Refused(String),
    Failed(String),
}

/// Says `hello` on `writer` and waits up to [`HELLO_WAIT`] for the answer
/// on `reader`, which is handed back for the reading thread.
fn handshake(
    mut writer: &mut dyn Write,
    reader: Reader,
    hello: &Hello,
) -> Result<(Hello, Reader), Handshake> {
    write_frame(&mut writer, &ClientMsg::Hello(hello.clone()))
        .map_err(|e| Handshake::Failed(e.to_string()))?;
    writer
        .flush()
        .map_err(|e| Handshake::Failed(e.to_string()))?;
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("hello-reader".into())
        .spawn(move || {
            let mut reader = reader;
            let first = read_frame::<_, ServerMsg>(&mut reader);
            let _ = tx.send((first, reader));
        })
        .map_err(|e| Handshake::Failed(format!("cannot start reading the answer: {e}")))?;
    let (first, reader) = rx
        .recv_timeout(HELLO_WAIT)
        .map_err(|_| Handshake::Failed(format!("no answer within {HELLO_WAIT:?}")))?;
    match first {
        Ok(ServerMsg::Hello(server)) => Ok((server, reader)),
        Ok(ServerMsg::Refused { reason }) => Err(Handshake::Refused(reason)),
        Ok(other) => Err(Handshake::Refused(format!(
            "unexpected first message {other:?}"
        ))),
        Err(e) if e.is_closed() => Err(Handshake::Failed("the connection closed".into())),
        Err(e) => Err(Handshake::Failed(e.to_string())),
    }
}

/// This terminal's hello. Under ssh or mosh the screen is on another machine.
pub fn hello() -> Hello {
    Hello::tui("termada").away(under_ssh())
}

/// True when this terminal runs under ssh or mosh, so its screen is on
/// another machine.
pub fn under_ssh() -> bool {
    std::env::var_os("SSH_CONNECTION").is_some()
}

/// The hello for another machine: this screen is away from it.
pub fn remote_hello() -> Hello {
    Hello::tui("termada").away(true)
}

/// Forwards connection `id`'s messages to the main loop until it drops.
/// Fails only when the thread cannot start.
pub fn spawn_reader(mut stream: Reader, id: u64, tx: Sender<AppEvent>) -> io::Result<()> {
    std::thread::Builder::new()
        .name("daemon-reader".into())
        .spawn(move || {
            loop {
                match read_frame::<_, ServerMsg>(&mut stream) {
                    Ok(msg) => {
                        if tx.send(AppEvent::Server(id, Box::new(msg))).is_err() {
                            return;
                        }
                    }
                    // The whole frame was read, so the next one is intact:
                    // skip this one rather than reconnect and be sent it again.
                    Err(FrameError::Decode(reason)) => {
                        if tx.send(AppEvent::Unreadable(id, reason)).is_err() {
                            return;
                        }
                    }
                    Err(_) => {
                        let _ = tx.send(AppEvent::Disconnected(id));
                        return;
                    }
                }
            }
        })
        .map(drop)
}

/// How often a client on ssh tries Termada Link again.
const MOVE_BACK_EVERY: Duration = Duration::from_secs(60);

/// While connection `id` (on ssh) is machine `index`'s current one, tries
/// Termada Link every minute and hands the main loop the first that
/// answers. Fails only when the thread cannot start.
pub fn spawn_move_back(
    machine: LinkMachine,
    index: usize,
    id: u64,
    current: Arc<AtomicU64>,
    tx: Sender<AppEvent>,
) -> io::Result<()> {
    std::thread::Builder::new()
        .name("move-back".into())
        .spawn(move || {
            loop {
                std::thread::sleep(MOVE_BACK_EVERY);
                if current.load(Ordering::Relaxed) != id {
                    return;
                }
                if let Ok((conn, reader)) = Conn::open_link(&machine, &remote_hello()) {
                    let _ = tx.send(AppEvent::MovedBack(index, conn, reader));
                    return;
                }
            }
        })
        .map(drop)
}

#[cfg(test)]
mod tests {
    use super::{AppEvent, Conn, Reader, Via, hello, spawn_reader};
    use std::sync::mpsc;
    use std::time::Duration;

    /// A link that takes nothing, as one does when the network stalls.
    struct Stalled(mpsc::Receiver<()>);

    impl std::io::Write for Stalled {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            let _ = self.0.recv();
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Regression: sending wrote to the connection on the window's thread,
    /// so a stalled link froze the whole window until it timed out.
    #[test]
    fn sending_on_a_stalled_link_does_not_wait() {
        let (_release, stall) = mpsc::channel();
        let conn = Conn::new(Box::new(Stalled(stall)), hello(), Via::Link, None);
        let (done, sent) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(conn.send(&termada_proto::ClientMsg::Ping).is_ok());
        });
        assert_eq!(sent.recv_timeout(Duration::from_secs(2)), Ok(true));
    }

    #[test]
    fn a_message_this_client_cannot_read_is_named() {
        let frame = termada_proto::encode_frame(&"MessageFromANewerDaemon").expect("frame");
        let (tx, rx) = mpsc::channel();
        spawn_reader(Reader::new(std::io::Cursor::new(frame)), 7, tx).unwrap();
        match rx.recv_timeout(Duration::from_secs(5)).expect("an event") {
            AppEvent::Unreadable(7, reason) => assert!(!reason.is_empty()),
            other => panic!("expected Unreadable, got {other:?}"),
        }
    }

    #[test]
    fn a_message_this_client_cannot_read_does_not_end_the_connection() {
        let mut bytes = termada_proto::encode_frame(&"MessageFromANewerDaemon").expect("frame");
        let readable = termada_proto::ServerMsg::Refused {
            reason: "after".into(),
        };
        bytes.extend(termada_proto::encode_frame(&readable).expect("frame"));
        let (tx, rx) = mpsc::channel();
        spawn_reader(Reader::new(std::io::Cursor::new(bytes)), 7, tx).unwrap();
        let next = |what: &str| rx.recv_timeout(Duration::from_secs(5)).expect(what);
        assert!(matches!(next("the skip"), AppEvent::Unreadable(7, _)));
        match next("the next message") {
            AppEvent::Server(7, msg) => {
                assert!(matches!(*msg, termada_proto::ServerMsg::Refused { .. }));
            }
            other => panic!("expected the next message, got {other:?}"),
        }
    }
}
