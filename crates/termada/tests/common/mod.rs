//! Test helpers: a real daemon under a throwaway `TERMADA_HOME`, and a
//! blocking protocol client.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::Write as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Process, Output, Stdio};
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process, kill_process_group};

use termada_proto::{
    ClientKind, ClientMsg, Command, CommandError, CommandId, Hello, InputEvent, KeyCode, KeyInput,
    Model, PROTOCOL_MAJOR, PROTOCOL_MINOR, PaneId, Query, QueryReply, ReplyBody, Row, ServerMsg,
    Size, read_frame, write_frame,
};

pub mod agent;
pub mod archive;

pub const BIN: &str = env!("CARGO_BIN_EXE_termada");

/// Runs git in `dir` with a test identity and no global config; returns
/// what it printed.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = Process::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

/// A temporary folder for a Termada home. It sits in `/tmp` rather than the
/// system's temporary folder, which on macOS is too deep for the sockets
/// under it.
pub fn home() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("t")
        .tempdir_in("/tmp")
        .unwrap()
}

/// Runs `termada` against the daemon under `home`, with agent folders kept
/// there too.
pub fn termada(home: &Path, args: &[&str]) -> Output {
    termada_process(home, args).output().unwrap()
}

/// [`termada`] with `input` on stdin.
pub fn termada_with_input(home: &Path, args: &[&str], input: &str) -> Output {
    let mut child = termada_process(home, args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

/// The folders a test process searches besides its own. Never the
/// developer's `PATH`, where the agents they use are installed: a daemon
/// asks every agent it finds for its version, which starts it.
pub const SYSTEM_PATH: [&str; 5] = [
    "/usr/local/bin",
    "/opt/homebrew/bin",
    "/usr/bin",
    "/bin",
    // macOS keeps `lsof` here.
    "/usr/sbin",
];

/// The `PATH` for a test process under `home`: `first`, then on macOS
/// the stand-ins of [`no_desktop`], then the system's folders.
fn test_path(home: &Path, first: Option<&Path>) -> std::ffi::OsString {
    let standins = cfg!(target_os = "macos").then(|| no_desktop(home));
    let folders = first
        .map(Path::to_path_buf)
        .into_iter()
        .chain(standins)
        .chain(SYSTEM_PATH.iter().map(PathBuf::from));
    std::env::join_paths(folders).unwrap()
}

/// A folder under `home` of stand-ins that do nothing for the programs
/// Termada reaches the desktop with on macOS: the clipboard tools and the
/// opener. Linux tests drop the session's display variables instead;
/// macOS has none, so these keep a test off this desktop's clipboard and
/// from opening an app or a browser tab on it.
fn no_desktop(home: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let dir = home.join("no-desktop");
    std::fs::create_dir_all(&dir).unwrap();
    for tool in ["pbcopy", "pbpaste", "osascript", "open"] {
        let path = dir.join(tool);
        if !path.exists() {
            std::fs::write(&path, "#!/bin/sh\nexit 1\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    dir
}

/// A `termada` command against the daemon under `home`, not yet run.
pub fn termada_process(home: &Path, args: &[&str]) -> Process {
    let mut p = Process::new(BIN);
    p.args(args)
        .env("TERMADA_HOME", home)
        .env("PATH", test_path(home, None))
        // Never the real Herdr: tests must not reach its panes.
        .env("HERDR_SOCKET_PATH", home.join("no-herdr.sock"))
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_STATE_HOME")
        .env("CLAUDE_CONFIG_DIR", home.join("claude"))
        .env("CODEX_HOME", home.join("codex"))
        // AWS profiles are read from `home/.aws`, never the user's own.
        .env_remove("AWS_SHARED_CREDENTIALS_FILE")
        .env_remove("AWS_CONFIG_FILE")
        .env_remove("AWS_PROFILE");
    in_own_home(&mut p, home);
    p
}

/// Gives `p`, and the panes it starts, `home` as the home folder and a
/// plain `sh` as the shell. Without it a pane runs the developer's login
/// shell, which reads their startup files and keeps the test's commands in
/// their history, and Termada looks up agent folders in their home.
fn in_own_home(p: &mut Process, home: &Path) {
    p.env("HOME", home)
        .env("SHELL", "/bin/sh")
        .env("ENV", "/dev/null");
}

/// The output of a command that must succeed.
pub fn ok(out: Output) -> String {
    assert!(
        out.status.success(),
        "exit {:?}\nstdout: {}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// Launches the binary once in this test process, untimed. For a while
/// after a build, macOS can take seconds over a test process's first
/// launch of it; a test that times a launch calls this first, so it times
/// the binary and not the system.
pub fn warm_up() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let out = Process::new(BIN).arg("--version").output().unwrap();
        assert!(out.status.success(), "{out:?}");
    });
}

/// Runs `termada` with the report environment of `pane`, as a hook in that
/// pane would.
pub fn pane_cmd(sock: &Path, pane: &str, args: &[&str]) -> Process {
    let mut p = Process::new(BIN);
    p.args(args)
        .env_clear()
        .env("TERMADA_ENV", "1")
        .env("TERMADA_SOCKET_PATH", sock)
        .env("TERMADA_PANE_ID", pane)
        .stdin(Stdio::null());
    p
}

/// A daemon process with its own home folder. Dropping it kills the daemon
/// and every keeper it started.
pub struct Daemon {
    pub home: tempfile::TempDir,
    child: Option<Child>,
    /// Folders put before the inherited `PATH`, such as one holding a fake
    /// `gh`.
    path_first: Option<PathBuf>,
    /// Variables set on the daemon on top of the inherited ones.
    env: Vec<(String, String)>,
}

impl Daemon {
    pub fn start() -> Self {
        Self::start_with(|_| {})
    }

    /// Starts a daemon after `prepare` fills its home folder.
    pub fn start_with(prepare: impl FnOnce(&Path)) -> Self {
        let home = home();
        prepare(home.path());
        let mut d = Self {
            home,
            child: None,
            path_first: None,
            env: Vec::new(),
        };
        d.restart();
        d
    }

    /// Starts a daemon with `env` set on top of the inherited variables,
    /// as when it is started from inside another program's pane.
    pub fn start_with_env(env: &[(&str, &str)]) -> Self {
        let mut d = Self {
            home: home(),
            child: None,
            path_first: None,
            env: env
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        };
        d.restart();
        d
    }

    /// Starts a daemon for the Termada Link tests after `prepare` fills
    /// its home folder: it pairs as user `u`, never the developer's login.
    pub fn start_for_pairing(prepare: impl FnOnce(&Path)) -> Self {
        let home = home();
        prepare(home.path());
        let mut d = Self {
            home,
            child: None,
            path_first: None,
            env: vec![("USER".into(), "u".into())],
        };
        d.restart();
        d
    }

    /// Starts a daemon whose `PATH` looks in `first` before the inherited
    /// folders, so the programs it runs can be fakes.
    pub fn start_with_path(first: &Path) -> Self {
        let mut d = Self {
            home: home(),
            child: None,
            path_first: Some(first.to_path_buf()),
            env: Vec::new(),
        };
        d.restart();
        d
    }

    pub fn path(&self) -> &Path {
        self.home.path()
    }

    pub fn sock(&self) -> PathBuf {
        self.path().join("run/daemon.sock")
    }

    pub fn keepers(&self) -> PathBuf {
        self.path().join("run/keepers")
    }

    /// Starts a daemon process without waiting for it.
    pub fn spawn(&self) -> Child {
        let log = File::options()
            .create(true)
            .append(true)
            .open(self.path().join("daemon-stderr.log"))
            .unwrap();
        let mut p = Process::new(BIN);
        in_own_home(&mut p, self.path());
        // Agent folders the daemon reads stay in the temporary home.
        p.arg("daemon")
            .env("TERMADA_HOME", self.path())
            // Never the real Herdr: its socket, and the folder a pane looks in
            // once the keeper drops HERDR_*, stay in the test home.
            .env("HERDR_SOCKET_PATH", self.path().join("no-herdr.sock"))
            .env("XDG_CONFIG_HOME", self.path().join("xdg"))
            .env("CLAUDE_CONFIG_DIR", self.path().join("claude"))
            .env("CODEX_HOME", self.path().join("codex"))
            // AWS profiles come from the temporary home, never the user's.
            .env(
                "AWS_SHARED_CREDENTIALS_FILE",
                self.path().join(".aws/credentials"),
            )
            .env("AWS_CONFIG_FILE", self.path().join(".aws/config"))
            .env_remove("AWS_PROFILE")
            // Never this desktop's clipboard.
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DISPLAY")
            .env("PATH", test_path(self.path(), self.path_first.as_deref()))
            .envs(self.env.iter().map(|(k, v)| (k, v)));
        p.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap()
    }

    pub fn restart(&mut self) {
        assert!(self.child.is_none(), "daemon already running");
        self.child = Some(self.spawn());
        let deadline = Instant::now() + Duration::from_secs(10);
        while !answers_hello(&self.sock()) {
            assert!(
                Instant::now() < deadline,
                "daemon did not start: {}",
                self.log()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Stops the daemon and starts it again with `env` set on top of what
    /// it had, such as a `PATH` that finds a stand-in tool first.
    pub fn restart_with_env(&mut self, env: &[(&str, &str)]) {
        self.stop();
        self.env
            .extend(env.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
        self.restart();
    }

    pub fn pid(&self) -> u32 {
        self.child.as_ref().unwrap().id()
    }

    /// Stops the daemon as `kill` does (SIGTERM) and waits for it to end.
    pub fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = Process::new("kill")
                .args(["-TERM", &c.id().to_string()])
                .status();
            c.wait().ok();
        }
    }

    pub fn kill9(&mut self) {
        if let Some(mut c) = self.child.take() {
            c.kill().ok();
            c.wait().ok();
        }
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(self.path().join("daemon-stderr.log")).unwrap_or_default()
    }

    pub fn connect(&self) -> Client {
        Client::connect(&self.sock())
    }
}

/// Whether a daemon answers a hello on `sock`. A bare connect is not
/// enough: after `kill9`, a child the old daemon forked but had not yet
/// exec'd still holds its listening socket for a moment, and connections
/// queued there are reset when that child execs.
fn answers_hello(sock: &Path) -> bool {
    let Ok(mut stream) = UnixStream::connect(sock) else {
        return false;
    };
    let hello = ClientMsg::Hello(Hello {
        major: PROTOCOL_MAJOR,
        minor: PROTOCOL_MINOR,
        client: ClientKind::Cli,
        name: "test-probe".into(),
        machine: None,
        view_only: false,
        link_peer: None,
        away: false,
        acting_for: None,
    });
    stream
        .set_read_timeout(Some(Duration::from_secs(1)))
        .is_ok()
        && write_frame(&mut stream, &hello).is_ok()
        && matches!(read_frame(&mut stream), Ok(ServerMsg::Hello(_)))
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let status = self.child.as_mut().map(|c| c.try_wait());
            eprintln!("daemon status {status:?}; log:\n{}", self.log());
        }
        self.kill9();
        // A keeper may still be starting when the daemon dies; look twice, then
        // match any straggler by its socket folder.
        for _ in 0..2 {
            kill_keepers(&self.keepers());
            std::thread::sleep(Duration::from_millis(150));
        }
        let pattern = format!("--socket {}", self.keepers().display());
        let _ = Process::new("pkill")
            .args(["-9", "-f", "--", &pattern])
            .status();
    }
}

/// Ends every keeper under `dir` and its program, whether or not a daemon runs.
pub fn kill_keepers(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if let Ok((adopted, link)) = termada_keeper::adopt(&entry.path()) {
            let _ = link.close_pane();
            // Signalled directly: procps 3.3's `kill -9 -<pgid>` sends to
            // group 0, the caller's own, which under nextest is the test.
            let pid = |raw: u32| i32::try_from(raw).ok().and_then(Pid::from_raw);
            if let Some(group) = pid(adopted.child_pid) {
                let _ = kill_process_group(group, Signal::KILL);
            }
            if let Some(keeper) = pid(adopted.keeper_pid) {
                let _ = kill_process(keeper, Signal::KILL);
            }
        }
    }
}

/// What a client has drawn for one pane, built from frames.
#[derive(Debug, Clone, Default)]
pub struct Screen {
    pub size: Size,
    pub rows: Vec<Row>,
    pub exited: Option<i32>,
    pub alt_screen: bool,
}

impl Screen {
    /// Row `y` as text, spacer cells skipped, trailing blanks trimmed.
    pub fn line(&self, y: usize) -> String {
        self.rows
            .get(y)
            .map(|r| {
                r.iter()
                    .filter(|c| c.width > 0)
                    .map(|c| {
                        if c.text.is_empty() {
                            " "
                        } else {
                            c.text.as_str()
                        }
                    })
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .unwrap_or_default()
    }

    pub fn lines(&self) -> Vec<String> {
        (0..self.rows.len()).map(|y| self.line(y)).collect()
    }

    /// Whether any line contains `text`, read on into the next line from a
    /// row filled to its last column, as a terminal wraps a long line: a
    /// command typed after a long prompt.
    pub fn shows(&self, text: &str) -> bool {
        let lines = self.lines();
        lines.iter().enumerate().any(|(y, l)| {
            let full = self.rows[y]
                .last()
                .is_some_and(|c| !c.text.trim().is_empty());
            l.contains(text)
                || (full
                    && lines
                        .get(y + 1)
                        .is_some_and(|next| (l.clone() + next).contains(text)))
        })
    }

    /// The sidebar's current workspace: the row that carries its close
    /// mark `×`, read as the state mark and then the label.
    pub fn current_workspace(&self) -> Option<String> {
        self.lines().iter().find_map(|l| {
            let row = l.split('│').next()?.trim_end().strip_suffix('×')?.trim();
            row.split_once(' ')
                .map(|(_, label)| label.trim().to_owned())
        })
    }

    pub fn has_line(&self, text: &str) -> bool {
        self.lines().iter().any(|l| l == text)
    }

    pub fn dump(&self) -> String {
        format!(
            "{}x{}\n{}",
            self.size.cols,
            self.size.rows,
            self.lines().join("\n")
        )
    }
}

/// A blocking protocol client.
pub struct Client {
    stream: UnixStream,
    backlog: VecDeque<ServerMsg>,
    pub screens: HashMap<PaneId, Screen>,
}

impl Client {
    pub fn connect(sock: &Path) -> Self {
        let stream = UnixStream::connect(sock).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        Self {
            stream,
            backlog: VecDeque::new(),
            screens: HashMap::new(),
        }
    }

    /// Connects and completes the hello exchange.
    pub fn ready(sock: &Path) -> Self {
        Self::ready_as(sock, ClientKind::Cli)
    }

    /// Connects as `kind` and completes the hello exchange.
    pub fn ready_as(sock: &Path, kind: ClientKind) -> Self {
        let mut c = Self::connect(sock);
        c.send(&ClientMsg::Hello(Hello {
            major: PROTOCOL_MAJOR,
            minor: PROTOCOL_MINOR,
            client: kind,
            name: "test".into(),
            machine: None,
            view_only: false,
            link_peer: None,
            away: false,
            acting_for: None,
        }));
        match c.recv() {
            ServerMsg::Hello(_) => c,
            other => panic!("expected hello, got {other:?}"),
        }
    }

    pub fn send(&mut self, msg: &ClientMsg) {
        write_frame(&mut self.stream, msg).unwrap();
    }

    /// The next message, from the backlog first.
    pub fn recv(&mut self) -> ServerMsg {
        if let Some(m) = self.backlog.pop_front() {
            return m;
        }
        read_frame(&mut self.stream).unwrap()
    }

    /// Sends a command and waits for its reply, keeping other messages.
    pub fn command(&mut self, command: Command) -> Result<ReplyBody, CommandError> {
        let id = CommandId::new();
        self.send(&ClientMsg::Command { id, command });
        loop {
            let msg: ServerMsg = read_frame(&mut self.stream).unwrap();
            match msg {
                ServerMsg::Reply { id: got, result } if got == id => return result,
                other => self.backlog.push_back(other),
            }
        }
    }

    /// Sends a command whose reply may take longer than a read waits, and
    /// waits up to `limit` for it, keeping other messages.
    pub fn command_within(
        &mut self,
        command: Command,
        limit: Duration,
    ) -> Result<ReplyBody, CommandError> {
        let id = CommandId::new();
        self.send(&ClientMsg::Command { id, command });
        let deadline = Instant::now() + limit;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "no reply within {limit:?}");
            self.stream.set_read_timeout(Some(left)).unwrap();
            match read_frame::<_, ServerMsg>(&mut self.stream) {
                Ok(ServerMsg::Reply { id: got, result }) if got == id => return result,
                Ok(other) => self.backlog.push_back(other),
                Err(e) if is_timeout(&e) => {}
                Err(e) => panic!("connection failed: {e}"),
            }
        }
    }

    /// Sends a query and waits for its answer, keeping other messages.
    pub fn query(&mut self, query: Query) -> Result<QueryReply, CommandError> {
        let id = CommandId::new();
        self.send(&ClientMsg::Query { id, query });
        loop {
            let msg: ServerMsg = read_frame(&mut self.stream).unwrap();
            match msg {
                ServerMsg::QueryResult { id: got, result } if got == id => return result,
                other => self.backlog.push_back(other),
            }
        }
    }

    /// A pane's text with up to `scrollback` lines of history.
    pub fn pane_text(&mut self, pane: PaneId, scrollback: u32) -> String {
        match self.query(Query::PaneText { pane, scrollback }).unwrap() {
            QueryReply::Text(text) => text,
            other => panic!("expected text, got {other:?}"),
        }
    }

    pub fn attach(&mut self, pane: PaneId, view: Size) {
        self.send(&ClientMsg::Attach { pane, view });
    }

    pub fn key(&mut self, pane: PaneId, view: Size, key: KeyInput) {
        self.send(&ClientMsg::Input {
            pane,
            view,
            input: InputEvent::Key(key),
        });
    }

    /// Types `text` key by key; a newline is Enter.
    pub fn type_text(&mut self, pane: PaneId, view: Size, text: &str) {
        for c in text.chars() {
            let code = if c == '\n' {
                KeyCode::Enter
            } else {
                KeyCode::Char(c)
            };
            self.key(pane, view, KeyInput::press(code));
        }
    }

    fn apply(&mut self, msg: ServerMsg) {
        if let ServerMsg::Frame(f) = msg {
            let screen = self.screens.entry(f.pane).or_default();
            if f.full || screen.size != f.size {
                screen.size = f.size;
                screen.rows = vec![Row::new(); usize::from(f.size.rows)];
            }
            for (y, row) in f.rows {
                if let Some(slot) = screen.rows.get_mut(usize::from(y)) {
                    *slot = row;
                }
            }
            screen.exited = f.exited;
            screen.alt_screen = f.alt_screen;
        }
    }

    /// Reads frames until `pane`'s screen satisfies `pred`, or panics.
    pub fn wait_screen(
        &mut self,
        pane: PaneId,
        timeout: Duration,
        pred: impl Fn(&Screen) -> bool,
    ) -> Screen {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(s) = self.screens.get(&pane)
                && pred(s)
            {
                return s.clone();
            }
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(
                !left.is_zero(),
                "timed out; screen was:\n{}",
                self.screens
                    .get(&pane)
                    .map(Screen::dump)
                    .unwrap_or_default()
            );
            self.stream
                .set_read_timeout(Some(left.max(Duration::from_millis(5))))
                .unwrap();
            match read_frame::<_, ServerMsg>(&mut self.stream) {
                Ok(msg) => self.apply(msg),
                Err(e) if is_timeout(&e) => {}
                Err(e) => panic!("connection failed: {e}"),
            }
        }
    }

    /// Reads and applies whatever arrives within `period`.
    pub fn drain(&mut self, period: Duration) {
        let deadline = Instant::now() + period;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            self.stream.set_read_timeout(Some(left)).unwrap();
            match read_frame::<_, ServerMsg>(&mut self.stream) {
                Ok(msg) => self.apply(msg),
                Err(e) if is_timeout(&e) => return,
                Err(e) => panic!("connection failed: {e}"),
            }
        }
    }

    /// Asks for the model until `pred` holds, or panics.
    pub fn wait_model(&mut self, timeout: Duration, pred: impl Fn(&Model) -> bool) -> Model {
        let deadline = Instant::now() + timeout;
        loop {
            let id = CommandId::new();
            self.send(&ClientMsg::Query {
                id,
                query: termada_proto::Query::Model,
            });
            let model = loop {
                match read_frame::<_, ServerMsg>(&mut self.stream).unwrap() {
                    ServerMsg::QueryResult {
                        id: got,
                        result: Ok(termada_proto::QueryReply::Model { model, .. }),
                    } if got == id => break model,
                    other => self.apply(other),
                }
            };
            if pred(&model) {
                return model;
            }
            assert!(Instant::now() < deadline, "model never matched: {model:#?}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Subscribes from the start and returns the snapshot.
    pub fn snapshot(&mut self) -> (u64, Model) {
        self.send(&ClientMsg::Subscribe { from_seq: None });
        loop {
            match self.recv() {
                ServerMsg::Snapshot { seq, model } => return (seq, model),
                ServerMsg::Event(_) => {}
                other => panic!("expected snapshot, got {other:?}"),
            }
        }
    }
}

fn is_timeout(e: &termada_proto::FrameError) -> bool {
    matches!(e, termada_proto::FrameError::Io(io)
        if matches!(io.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut))
}

/// Opens a workspace running `argv` and returns its first pane.
pub fn open(c: &mut Client, cwd: &Path, argv: &[&str]) -> PaneId {
    let reply = c
        .command(Command::WorkspaceNew {
            label: Some("t".into()),
            cwd: cwd.to_path_buf(),
            argv: argv.iter().map(|a| (*a).to_owned()).collect(),
        })
        .unwrap();
    match reply {
        ReplyBody::Workspace { pane, .. } => pane,
        other => panic!("workspace reply expected, got {other:?}"),
    }
}

pub const SMALL: Size = Size { cols: 80, rows: 24 };
pub const BIG: Size = Size {
    cols: 200,
    rows: 50,
};

/// A program that sits in its pane for a minute under one name: the
/// stand-in for an agent that reports through its hooks. Not run by a
/// shell, which may hand over to it after Termada first looks at the pane;
/// that reads as a new program taking the pane, which clears what the
/// hooks reported.
pub const STAND_IN: &[&str] = &["sleep", "60"];

/// A command that runs a quiet program in `cwd`.
pub fn sleeper_workspace(label: &str, cwd: &Path) -> Command {
    Command::WorkspaceNew {
        label: Some(label.into()),
        cwd: cwd.to_path_buf(),
        argv: STAND_IN.iter().map(|a| (*a).to_owned()).collect(),
    }
}

/// Calls the MCP tool `name` with `arguments` from outside any pane, as
/// `termada mcp` serves it; returns the tool's text and whether it is an
/// error.
pub fn mcp_tool(home: &Path, name: &str, arguments: serde_json::Value) -> (String, bool) {
    let call = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    });
    let out = termada_with_input(home, &["mcp"], &format!("{call}\n"));
    let reply: serde_json::Value =
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"));
    let result = &reply["result"];
    (
        result["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        result["isError"] == true,
    )
}

/// Runs the Claude hook in `pane` with `payload`, as Claude Code would;
/// returns what it printed.
pub fn claude_hook(d: &Daemon, pane: PaneId, payload: &serde_json::Value) -> String {
    let mut child = Process::new(BIN)
        .args(["pane", "hook", "claude"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("TERMADA_ENV", "1")
        .env("TERMADA_SOCKET_PATH", d.path().join("run/pane.sock"))
        .env("TERMADA_PANE_ID", pane.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

/// The home of a daemon a client in a test pane starts. Dropping it kills
/// that daemon and its keepers.
pub struct InnerHome(pub tempfile::TempDir);

impl InnerHome {
    /// A home whose windows start on the Attention order, which lists
    /// workspaces in their own section, for tests that read that list.
    pub fn listing_workspaces() -> Self {
        let home = Self(home());
        std::fs::write(
            home.path().join("config.toml"),
            "[ui]\nagent_panel_sort = \"priority\"\n",
        )
        .unwrap();
        home
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }

    pub fn pid(&self) -> Option<String> {
        std::fs::read_to_string(self.path().join("run/daemon.lock"))
            .ok()
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty())
    }

    pub fn kill_daemon(&self) {
        if let Some(pid) = self.pid() {
            let _ = Process::new("kill").args(["-9", &pid]).status();
        }
    }

    pub fn keepers(&self) -> PathBuf {
        self.path().join("run/keepers")
    }
}

impl Drop for InnerHome {
    fn drop(&mut self) {
        self.kill_daemon();
        for _ in 0..2 {
            kill_keepers(&self.keepers());
            std::thread::sleep(Duration::from_millis(150));
        }
        let pattern = format!("--socket {}", self.keepers().display());
        let _ = Process::new("pkill")
            .args(["-9", "-f", "--", &pattern])
            .status();
    }
}
