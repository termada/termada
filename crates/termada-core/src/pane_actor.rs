//! One thread per pane. It owns the pane's Ghostty terminal,
//! reads the PTY master, writes input, and publishes the screen at most every
//! 16 ms. Reading only as fast as the terminal digests keeps memory bounded
//! under flood output: the PTY fills and the program waits.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{self, Read, Write};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use ghostty_vt::{
    CellColor, CellStyle, CellWide, ColorScheme, CursorVisualStyle, Dirty, FocusEvent, KeyEncoder,
    MODE_BRACKETED_PASTE, MODE_COLOR_SCHEME_REPORT, MODE_FOCUS_EVENT, MODE_SYNCHRONIZED_OUTPUT,
    RenderState, RgbColor, RowCells, RowIterator, Terminal,
};
use termada_agents::AgentId;
use termada_agents::prompts::{self, Mismatch, PromptSpec};
use termada_keeper::{Adopted, Handle, KeeperLink, Master, WakeReader, WakeWriter, handle_of};
use termada_proto::{
    Answer, Cell, Color, CommandId, CursorShape, CursorState, Event, ExitReason, ImageData,
    ImageFormat, ImagePlacement, InputEvent, KeyCode, KeyInput, KeyKind, Mods, PaneId, Request,
    Row, Size, Style, attr,
};
use tokio::sync::{broadcast, watch};

use crate::detection::{Detector, Observation, ScreenText};
use crate::keys;
use crate::osc::{self, OscTracker};
pub use messages::{Fact, Facts, PaneCmd, PaneScreen, PaneSignal};
use screen_text::{blank_rows, read_row, screen_span, screen_text};

mod exit;
mod handoff;
mod input;
mod messages;
mod output;
mod publish;
mod resume;
mod screen_text;
mod sizing;

/// Minimum time between two screen publications (60 per second).
const FRAME_INTERVAL: Duration = Duration::from_millis(16);
/// How long a pane's thread gets to answer a question, such as its text.
pub const ANSWER_WAIT: Duration = Duration::from_secs(2);
/// The most pixel bytes of one image sent in a message, under the
/// protocol's 16 MiB frame limit.
const IMAGE_BYTES: usize = 12 * 1024 * 1024;
/// Minimum time between two resizes from one owner dragging a window.
const RESIZE_DEBOUNCE: Duration = Duration::from_millis(150);
/// Longest an app may hold synchronized output before the screen is shown anyway.
const SYNC_HOLD_LIMIT: Duration = Duration::from_millis(500);
/// Most output read before the screen is published once.
const READ_BUDGET: usize = 1 << 20;
/// Most input queued for a program that is not reading it: one largest
/// frame, so any single paste fits while the queue is empty.
const OUTBOX_LIMIT: usize = termada_proto::MAX_FRAME;
/// How long to wait for the program's last output after it exits.
const EXIT_DRAIN: Duration = Duration::from_millis(300);
/// Cell size in pixels reported to apps that ask; no client has pixels yet.
const CELL_PX: (u32, u32) = (8, 16);
/// How long a re-adopted pane stays one column narrower, so full-screen and
/// busy TUI apps observe the width change past resize debouncers and redraw.
const REDRAW_NUDGE: Duration = Duration::from_millis(250);
/// Sent text waits until the user has not typed in the pane for this long,
/// so it never lands in the middle of their typing.
const TYPING_PAUSE: Duration = Duration::from_secs(2);
/// The longest output waits before it is saved to disk.
const SAVE_INTERVAL: Duration = Duration::from_secs(5);
/// Shown between saved output and the program that starts after a restart.
const SAVED_MARK: &str = "\r\n\x1b[2m── saved output from before the restart ──\x1b[0m\r\n";

/// Identifies one client connection, for size ownership.
pub type ConnId = u64;

/// A running pane: how to reach its thread and watch its screen.
#[derive(Debug, Clone)]
pub struct PaneHandle {
    tx: mpsc::Sender<PaneCmd>,
    wake: Arc<WakeWriter>,
    /// The latest screen.
    pub screen: watch::Receiver<Arc<PaneScreen>>,
    /// Bells and clipboard writes.
    pub signals: broadcast::Sender<PaneSignal>,
    /// The process of the agent in front, 0 for none.
    agent_pid: Arc<AtomicU32>,
}

impl PaneHandle {
    /// The process of the agent in front, as detection last saw it.
    pub fn agent_pid(&self) -> Option<u32> {
        Some(self.agent_pid.load(Ordering::Relaxed)).filter(|pid| *pid > 0)
    }

    /// True when both handles reach the same thread.
    pub fn same(&self, other: &PaneHandle) -> bool {
        Arc::ptr_eq(&self.wake, &other.wake)
    }

    /// Queues a command for the pane's thread. False if the thread has ended.
    pub fn send(&self, cmd: PaneCmd) -> bool {
        if self.tx.send(cmd).is_err() {
            return false;
        }
        // A full pipe already holds a wake-up, so a failed write is harmless.
        let _ = (&*self.wake).write(&[1]);
        true
    }
}

/// How a pane's thread begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    /// A new program: size the PTY to `Size`.
    Fresh(Size),
    /// A program that outlived a daemon: keep the PTY's size and restore
    /// its screen or ask the program to redraw.
    Recovered,
}

/// Where a pane's output is saved, and how much of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    /// The file.
    pub path: PathBuf,
    /// Lines kept, the screen included.
    pub lines: usize,
}

/// Where a pane keeps what its program set, for a daemon that adopts it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneFiles {
    /// The input modes it has on.
    pub modes: PathBuf,
    /// A one-use terminal frame left by a clean daemon shutdown.
    pub frame: PathBuf,
    /// The only daemon whose screen this pane may restore.
    pub previous_daemon: Option<u32>,
    /// Its token and the command it reported to resume with.
    pub resume: PathBuf,
    /// The command a restart has it run once, until it runs.
    pub run: PathBuf,
}

/// Starts the thread for an adopted pane. A fresh start with `saved`
/// output on disk shows that output first.
pub fn spawn(
    pane: PaneId,
    adopted: Adopted,
    link: KeeperLink,
    start: Start,
    facts: Facts,
    scrollback_bytes: usize,
    saved: Option<Saved>,
    files: Option<PaneFiles>,
) -> io::Result<PaneHandle> {
    let size = match start {
        Start::Fresh(size) => size,
        Start::Recovered => adopted
            .window_size()
            .ok()
            .filter(|(c, r)| *c > 1 && *r > 0)
            .map_or(crate::panes::DEFAULT_SIZE, |(cols, rows)| Size {
                cols,
                rows,
            }),
    };
    let (wake_rx, wake_tx) = termada_keeper::wake_pair()?;
    let (tx, rx) = mpsc::channel();
    let (screen_tx, screen) = watch::channel(Arc::new(PaneScreen::blank(size)));
    let (signals, _) = broadcast::channel(16);
    let agent_pid = Arc::new(AtomicU32::new(0));
    let handle = PaneHandle {
        tx,
        wake: Arc::new(wake_tx),
        screen,
        signals: signals.clone(),
        agent_pid: Arc::clone(&agent_pid),
    };
    let frame = files
        .as_ref()
        .and_then(|f| handoff::take(f, pane, &adopted, size, start, saved.as_ref()));
    let restored = frame.is_some();
    let history = saved
        .as_ref()
        .filter(|_| frame.as_ref().is_none_or(|f| f.alternate))
        .and_then(|saved| fs::read_to_string(&saved.path).ok())
        .filter(|text| !text.trim().is_empty())
        .map(|text| history_input(&text, start, size));
    // A program that outlived a daemon set its input modes long ago; a
    // new program has none, so modes kept for an earlier one go.
    let modes = files.as_ref().map(|f| f.modes.clone());
    let kept_modes = match (start, &modes) {
        (Start::Recovered, Some(path)) => match fs::read_to_string(path) {
            Ok(text) => Some(text.trim_end_matches('\n').to_owned()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => {
                tracing::warn!(%pane, error = %e, "input modes not read");
                None
            }
        },
        (Start::Fresh(_), Some(path)) => {
            remove_kept(pane, path, "input modes");
            None
        }
        (_, None) => None,
    };
    let resume = files
        .as_ref()
        .and_then(|f| resume::Resume::load(f, adopted.child_pid, start));
    let grid = Grid {
        frame,
        size,
        scrollback_bytes,
        history,
        modes: modes.map(|path| (path, kept_modes)),
        resume,
    };
    let mut actor = Actor::new(pane, adopted, link, grid, facts, screen_tx, signals)?;
    actor.saved = saved;
    actor.agent_pid = agent_pid;
    if start == Start::Recovered && !restored {
        actor.nudge();
    }
    std::thread::Builder::new()
        .name(format!("pane-{pane}"))
        .spawn(move || actor.run(rx, wake_rx))?;
    Ok(handle)
}

/// Saved output as terminal input. A program that outlived its daemon is
/// still drawing, and detection reads the view, so its old screen goes to
/// the scrollback.
fn history_input(text: &str, start: Start, size: Size) -> String {
    let lines = text.trim_end().replace('\n', "\r\n");
    match start {
        Start::Fresh(_) => lines,
        Start::Recovered => format!("{lines}{}\x1b[H", "\r\n".repeat(size.rows.into())),
    }
}

/// The terminal a pane draws into.
struct Grid {
    frame: Option<handoff::Frame>,
    size: Size,
    /// Scrollback kept, in bytes: Ghostty's limit is in bytes (`[advanced]
    /// scrollback_limit_bytes`, 10 MB by default).
    scrollback_bytes: usize,
    /// Text shown before the program's output: what the pane showed before
    /// a restart.
    history: Option<String>,
    /// Where the program's input modes are kept, and the escape sequences
    /// that set those it had on under the previous daemon.
    modes: Option<(PathBuf, Option<String>)>,
    /// The program's token and the command it reported to resume with.
    resume: Option<resume::Resume>,
}

struct Actor {
    keeper_pid: u32,
    pane: PaneId,
    term: Terminal,
    render: RenderState,
    row_iter: RowIterator,
    row_cells: RowCells,
    encoder: KeyEncoder,
    osc: OscTracker,
    status_seq: u64,
    replies: Arc<Mutex<Vec<u8>>>,
    master: Option<Master>,
    master_fd: Handle,
    link: Option<KeeperLink>,
    outbox: VecDeque<u8>,
    /// Where program output is read into, kept between reads.
    read_buf: Vec<u8>,
    size: Size,
    /// Every attached client's current viewport size for this pane.
    views: HashMap<ConnId, Size>,
    /// Focus can arrive before the asynchronous screen subscription.
    /// A missing entry means the client hasn't reported focus yet.
    focus: HashMap<ConnId, bool>,
    /// The attached client that most recently focused or sent input here; used
    /// to size alternate-screen programs that cannot reflow locally.
    active: Option<ConnId>,
    /// A size kept whatever the attached windows show.
    pinned: Option<Size>,
    pending_resize: Option<Size>,
    last_resize: Instant,
    screen: Arc<PaneScreen>,
    version: u64,
    dirty: bool,
    full: bool,
    last_publish: Instant,
    sync_since: Option<Instant>,
    nudge_until: Option<Instant>,
    exit: Option<i32>,
    exited_at: Option<Instant>,
    closing: bool,
    cwd: Option<PathBuf>,
    detector: Option<Detector>,
    /// When the user last typed or pasted here.
    typed_at: Option<Instant>,
    /// Sent text waiting for the user to pause.
    waiting_text: VecDeque<String>,
    facts: Facts,
    screen_tx: watch::Sender<Arc<PaneScreen>>,
    signals: broadcast::Sender<PaneSignal>,
    /// Where output is saved; `None` once the pane is closed.
    saved: Option<Saved>,
    /// Where the program's input modes are kept, and what was last
    /// written there.
    modes: Option<(PathBuf, String)>,
    /// The program's token and the command it reported to resume with.
    resume: Option<resume::Resume>,
    /// When output was last saved.
    saved_at: Option<Instant>,
    /// Output arrived since the last save.
    unsaved: bool,
    /// When the core was last told output arrived.
    heard_at: Option<Instant>,
    /// The background shells last counted on screen; `None` until the
    /// first count, which is always sent.
    shells: Option<u16>,
    /// The screen changed since shells were last counted.
    shells_due: bool,
    /// When shells were last counted.
    shells_at: Instant,
    /// The core was told the agent saves no transcript.
    not_saving_told: bool,
    /// The agent's process, shared with the pane's handle.
    agent_pid: Arc<AtomicU32>,
}

/// How often at most a changing screen is read for background shells.
const SHELLS_EVERY: Duration = Duration::from_secs(1);

/// How often a pane tells the core its program is still writing; the quiet
/// marker can start this much early, against minutes of threshold.
pub const HEARD_EVERY: Duration = Duration::from_secs(30);

fn ghostty_err(e: ghostty_vt::Error) -> io::Error {
    io::Error::other(format!("terminal engine: {e}"))
}

impl Actor {
    fn new(
        pane: PaneId,
        adopted: Adopted,
        link: KeeperLink,
        Grid {
            frame,
            size,
            scrollback_bytes,
            history,
            modes,
            resume,
        }: Grid,
        facts: Facts,
        screen_tx: watch::Sender<Arc<PaneScreen>>,
        signals: broadcast::Sender<PaneSignal>,
    ) -> io::Result<Self> {
        let mut term =
            Terminal::new(size.cols, size.rows, scrollback_bytes).map_err(ghostty_err)?;
        if crate::panes::settings().terminal.kitty_graphics {
            // Pixels stay in memory, read when a window asks for them.
            term.enable_kitty_graphics().map_err(ghostty_err)?;
            term.set_kitty_source_forwarding(false)
                .map_err(ghostty_err)?;
        }
        let replies = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&replies);
        term.set_write_pty_callback(move |bytes| {
            if let Ok(mut out) = sink.lock() {
                out.extend_from_slice(bytes);
            }
        })
        .map_err(ghostty_err)?;
        let master = Master::from(adopted.master);
        let master_fd = handle_of(&master);
        termada_keeper::set_nonblocking(master_fd)?;
        let mut actor = Self {
            keeper_pid: adopted.keeper_pid,
            pane,
            term,
            render: RenderState::new().map_err(ghostty_err)?,
            row_iter: RowIterator::new().map_err(ghostty_err)?,
            row_cells: RowCells::new().map_err(ghostty_err)?,
            encoder: KeyEncoder::new().map_err(ghostty_err)?,
            osc: OscTracker::default(),
            status_seq: 0,
            replies,
            master: Some(master),
            master_fd,
            link: Some(link),
            outbox: VecDeque::new(),
            read_buf: vec![0; 64 * 1024],
            size,
            views: HashMap::new(),
            focus: HashMap::new(),
            active: None,
            pinned: None,
            pending_resize: None,
            last_resize: Instant::now(),
            screen: Arc::new(PaneScreen::blank(size)),
            version: 0,
            dirty: true,
            full: true,
            last_publish: Instant::now(),
            sync_since: None,
            nudge_until: None,
            exit: None,
            exited_at: None,
            closing: false,
            cwd: None,
            detector: Some(Detector::new(pane, adopted.child_pid, Instant::now())),
            typed_at: None,
            waiting_text: VecDeque::new(),
            facts,
            screen_tx,
            signals,
            saved: None,
            modes: None,
            resume,
            saved_at: None,
            unsaved: false,
            heard_at: None,
            shells: None,
            shells_due: true,
            shells_at: Instant::now(),
            not_saving_told: false,
            agent_pid: Arc::default(),
        };
        // Make sure the PTY matches the terminal we draw into.
        let _ = termada_keeper::resize(master_fd, actor.link.as_ref(), size.cols, size.rows);
        if let Some(text) = history {
            actor.feed(text.as_bytes());
            actor.feed(SAVED_MARK.as_bytes());
        }
        // Before the buffered output, which may change them again and is
        // kept in turn.
        if let Some((path, kept)) = modes {
            if frame.is_none()
                && let Some(text) = &kept
            {
                actor.term.write(text.as_bytes());
            }
            actor.modes = Some((path, kept.unwrap_or_default()));
        }
        if let Some(frame) = frame {
            // Reconstruct the grid without treating old text as new program output.
            actor.term.write(frame.vt.as_bytes());
        }
        actor.feed(&adopted.buffered);
        if let Some(code) = adopted.exited {
            actor.on_exit(Some(code), ExitReason::ProcessEnded);
        }
        Ok(actor)
    }

    fn run(mut self, rx: mpsc::Receiver<PaneCmd>, mut wake: WakeReader) {
        loop {
            let mut fds = vec![(handle_of(&wake), false)];
            let master_at = self.master.as_ref().map(|_| {
                fds.push((self.master_fd, !self.outbox.is_empty()));
                fds.len() - 1
            });
            let link_at = self.link.as_ref().map(|l| {
                fds.push((l.handle(), false));
                fds.len() - 1
            });
            let Ok(ready) = termada_keeper::poll_io(&fds, self.timeout_ms()) else {
                tracing::error!(pane = %self.pane, "poll failed; pane thread stopping");
                return;
            };
            if ready[0].readable {
                let mut sink = [0u8; 64];
                // End of file: the handle that wakes this thread is gone.
                let mut orphaned = false;
                loop {
                    match wake.read(&mut sink) {
                        Ok(0) => {
                            orphaned = true;
                            break;
                        }
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
                loop {
                    match rx.try_recv() {
                        Ok(cmd) => {
                            if self.handle(cmd).is_break() {
                                return;
                            }
                        }
                        Err(mpsc::TryRecvError::Empty) => break,
                        Err(mpsc::TryRecvError::Disconnected) => {
                            orphaned = true;
                            break;
                        }
                    }
                }
                // Nothing can reach this pane's thread any more, as when a
                // restarted pane's new thread replaced it; the wake pipe
                // would read as ready forever and spin.
                if orphaned {
                    tracing::debug!(pane = %self.pane, "pane thread let go");
                    return;
                }
            }
            if let Some(i) = master_at {
                if ready[i].writable {
                    self.flush_outbox();
                }
                if ready[i].readable {
                    self.read_master();
                }
            }
            if let Some(i) = link_at
                && ready[i].readable
            {
                self.read_link();
            }
            self.apply_pending_resize();
            self.end_nudge();
            self.maybe_ack_exit();
            self.maybe_publish();
            self.release_text();
            self.detect();
            self.watch_resume_owner();
            self.read_footer();
            self.maybe_save();
            if self.closing && self.link.is_none() {
                return;
            }
        }
    }

    /// How long poll may sleep before a timer is due.
    fn timeout_ms(&self) -> i32 {
        let mut due: Option<Instant> = None;
        let mut at = |t: Instant| due = Some(due.map_or(t, |d| d.min(t)));
        if self.dirty {
            at(self.last_publish + FRAME_INTERVAL);
        }
        if self.pending_resize.is_some() {
            at(self.last_resize + RESIZE_DEBOUNCE);
        }
        if let Some(t) = self.nudge_until {
            at(t);
        }
        if let Some(t) = self.typed_at
            && !self.waiting_text.is_empty()
        {
            at(t + TYPING_PAUSE);
        }
        if let Some(d) = &self.detector
            && self.master.is_some()
        {
            at(d.due());
        }
        if self.shells_due && self.exit.is_none() {
            at(self.shells_at + SHELLS_EVERY);
        }
        if let Some(r) = &self.resume
            && r.watching()
            && self.exit.is_none()
        {
            at(r.checked_at + resume::OWNER_EVERY);
        }
        if let Some(t) = self.exited_at
            && self.link.is_some()
        {
            at(t + EXIT_DRAIN);
        }
        if self.unsaved && self.saved.is_some() {
            at(self
                .saved_at
                .map_or_else(Instant::now, |t| t + SAVE_INTERVAL));
        }
        match due {
            None => -1,
            Some(t) => {
                let ms = t.saturating_duration_since(Instant::now()).as_millis();
                i32::try_from(ms).unwrap_or(i32::MAX).max(1)
            }
        }
    }

    fn has_focus(&self) -> bool {
        self.focus.values().any(|&focused| focused)
    }

    fn handle(&mut self, cmd: PaneCmd) -> ControlFlow<()> {
        match cmd {
            PaneCmd::Handoff { path, done } => {
                self.handoff(&path);
                let _ = done.send(());
                return ControlFlow::Break(());
            }
            PaneCmd::Attach { from, view } => {
                self.views.insert(from, view);
                if let Some(want) = self.desired_size() {
                    // A phone can reconnect just before the desktop. Give
                    // both one resize interval before cropping the grid.
                    if self.views.len() == 1
                        && (want.cols < self.size.cols || want.rows < self.size.rows)
                        && self.in_alt_screen()
                    {
                        self.last_resize = Instant::now();
                        self.pending_resize = Some(want);
                    } else {
                        self.resize_now(want);
                    }
                }
            }
            PaneCmd::Detach { from } => {
                self.views.remove(&from);
                let lost_focus = self.focus.remove(&from) == Some(true);
                if self.active == Some(from) {
                    self.active = None;
                }
                if let Some(want) = self.desired_size() {
                    self.resize_now(want);
                    if lost_focus && !self.has_focus() {
                        self.write_focus(false);
                    }
                } else {
                    // Nobody shows it now: the program has lost focus.
                    self.pending_resize = None;
                    self.write_focus(false);
                }
            }
            PaneCmd::ViewSize { from, view } => {
                self.views.insert(from, view);
                if let Some(want) = self.desired_size() {
                    // The newest desired size replaces a queued one; back at
                    // the pane's size, nothing is left to do.
                    self.pending_resize = (want != self.size).then_some(want);
                }
            }
            PaneCmd::Pin(size) => {
                self.pinned = size;
                if let Some(want) = self.desired_size() {
                    self.resize_now(want);
                }
            }
            PaneCmd::Scroll(lines) => {
                self.term.scroll_viewport_delta(-(lines as isize));
                self.dirty = true;
            }
            PaneCmd::Input { from, input } => {
                // Normal screens stay at the widest attached window and reflow
                // locally; alternate screens follow the active attached window
                // because full-screen TUIs cannot reflow locally.
                if let InputEvent::Focus(focused) = input {
                    let had_focus = self.has_focus();
                    let previous = self.focus.insert(from, focused);
                    match (previous, focused) {
                        (Some(false), true) => self.set_active(Some(from)),
                        (_, false) if self.active == Some(from) => self.set_active(None),
                        // Recovery can repeat the initial focus. A reaffirmation
                        // may expand a pane after a popup, never shrink it.
                        (Some(true), true)
                            if self.views.get(&from).is_some_and(|view| {
                                (view.cols, view.rows) > (self.size.cols, self.size.rows)
                            }) =>
                        {
                            self.set_active(Some(from))
                        }
                        _ => {}
                    }
                    if had_focus != self.has_focus() {
                        self.write_focus(!had_focus);
                    }
                    return ControlFlow::Continue(());
                }
                let passive_hover = matches!(
                    input,
                    InputEvent::Mouse(termada_proto::MouseInput {
                        kind: termada_proto::MouseKind::Moved,
                        ..
                    })
                );
                if !passive_hover && self.views.contains_key(&from) {
                    self.set_active(Some(from));
                }
                // Nothing reads keys once the program ended; Enter asks for
                // the shell.
                if self.exit.is_some() {
                    if let InputEvent::Key(key) = &input
                        && key.code == KeyCode::Enter
                        && key.mods == Mods::NONE
                        && key.kind != KeyKind::Release
                    {
                        let _ = self.facts.send(Fact::OpenShell {
                            pane: self.pane,
                            why: crate::domain::ShellWhy::Enter,
                        });
                    }
                    return ControlFlow::Continue(());
                }
                // Only a person's Esc counts as an interrupt: typed answers
                // and scripted keys come through `Keys`.
                if let InputEvent::Key(key) = &input
                    && key.code == KeyCode::Esc
                    && key.mods == Mods::NONE
                    && key.kind != KeyKind::Release
                    && let Some(d) = self.detector.as_mut()
                {
                    d.escaped(Instant::now());
                }
                if matches!(input, InputEvent::Key(_) | InputEvent::Paste(_)) {
                    self.typed_at = Some(Instant::now());
                    if self.scroll_offset() > 0 {
                        self.term.scroll_viewport_bottom();
                        self.dirty = true;
                    }
                }
                let bytes = self.encode(&input);
                self.write(&bytes);
            }
            PaneCmd::Text { text, now } => {
                self.waiting_text.push_back(text);
                // `now` skips the wait but keeps the order: text sent earlier
                // goes first.
                if now || self.typing_paused() {
                    self.type_waiting_text();
                }
            }
            PaneCmd::Paste { text, reply } => {
                let pasted = if self.term.mode_get(MODE_BRACKETED_PASTE).unwrap_or(false) {
                    self.write(&bracketed(&text));
                    Ok(())
                } else {
                    Err("the agent does not take pasted text".to_owned())
                };
                let _ = reply.send(pasted);
            }
            PaneCmd::Resume { agent, command } => {
                if let (Some(agent), Some(detector)) = (agent, self.detector.as_mut()) {
                    detector.expecting(agent, Instant::now());
                }
                self.write(format!("{command}\r").as_bytes());
            }
            PaneCmd::Explain { reply } => {
                let explained = self
                    .detector
                    .as_ref()
                    .and_then(Detector::agent)
                    .map(|agent| {
                        let screen = screen_text(&self.term, 0);
                        termada_agents::explain(
                            agent,
                            termada_agents::Input {
                                screen: &screen,
                                osc_title: self.osc.title().unwrap_or_default(),
                                osc_progress: self.osc.progress().unwrap_or_default(),
                            },
                        )
                    });
                let _ = reply.send(explained);
            }
            PaneCmd::ShellInFront { reply } => {
                let _ = reply.send(self.shell_in_front());
            }
            PaneCmd::Keys(keys) => {
                for key in keys {
                    let bytes = keys::encode_key(&mut self.encoder, &self.term, &key);
                    self.write(&bytes);
                }
            }
            PaneCmd::Interrupt => {
                let esc = KeyInput::press(KeyCode::Esc);
                let bytes = keys::encode_key(&mut self.encoder, &self.term, &esc);
                self.write(&bytes);
                if let Some(d) = self.detector.as_mut() {
                    d.escaped(Instant::now());
                }
            }
            PaneCmd::ReadText { scrollback, reply } => {
                let lines = usize::try_from(scrollback).unwrap_or(usize::MAX);
                let _ = reply.send(screen_text(&self.term, lines));
            }
            PaneCmd::ReadAnsi { scrollback, reply } => {
                let lines = usize::try_from(scrollback).unwrap_or(usize::MAX);
                let ansi = screen_span(&self.term, lines)
                    .and_then(|(start, end)| {
                        self.term.read_ansi_screen(start, end, false, true).ok()
                    })
                    .unwrap_or_default();
                let _ = reply.send(ansi.trim_end().to_owned());
            }
            PaneCmd::TypedAgo { reply } => {
                let _ = reply.send(self.typed_at.map(|t| t.elapsed()));
            }
            PaneCmd::TypeAnswer {
                prompt,
                request,
                answer,
                reply,
            } => {
                let screen = screen_text(&self.term, 0);
                let typed = prompts::check(&screen, &prompt, &request, &answer).map(|keys| {
                    for key in keys {
                        let bytes = keys::encode_key(&mut self.encoder, &self.term, &key);
                        self.write(&bytes);
                    }
                });
                let _ = reply.send(typed);
            }
            PaneCmd::Image { image, reply } => {
                let _ = reply.send(self.image(image));
            }
            PaneCmd::HyperlinkAt { x, y, reply } => {
                let uri = self
                    .term
                    .viewport_hyperlink_uri(x, u32::from(y))
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let _ = reply.send(uri);
            }
            PaneCmd::LinkAt { x, y, reply } => {
                let _ = reply.send(self.link_at(x, y));
            }
            PaneCmd::HostColors { text, background } => self.host_colors(text, background),
            PaneCmd::Clear => {
                self.term.clear_screen();
                self.full = true;
                self.dirty = true;
            }
            PaneCmd::Close => {
                self.closing = true;
                if let Some(saved) = self.saved.take() {
                    remove_kept(self.pane, &saved.path, "saved output");
                }
                if let Some((path, _)) = self.modes.take() {
                    remove_kept(self.pane, &path, "input modes");
                }
                if let Some(resume) = self.resume.take() {
                    resume.remove(self.pane);
                }
                match &self.link {
                    Some(link) if self.exit.is_none() => {
                        if link.close_pane().is_err() {
                            self.link = None;
                        }
                    }
                    _ => self.ack_now(),
                }
            }
        }
        ControlFlow::Continue(())
    }
}

impl Actor {
    /// Saves the output once it has waited long enough.
    fn maybe_save(&mut self) {
        if self.unsaved && self.saved_at.is_none_or(|t| t.elapsed() >= SAVE_INTERVAL) {
            self.save();
        }
    }

    /// Writes the program's input modes to the pane's file when they
    /// changed.
    fn keep_modes(&mut self) {
        let now = input_modes(&self.term);
        let Some((path, last)) = self.modes.as_mut() else {
            return;
        };
        if now == *last {
            return;
        }
        match write_private(path, &now) {
            Ok(()) => *last = now,
            Err(e) => tracing::warn!(pane = %self.pane, error = %e, "input modes not kept"),
        }
    }

    /// Writes the last lines of output to the pane's file.
    fn save(&mut self) {
        let Some(saved) = &self.saved else {
            return;
        };
        let rows = self.term.rows().map_or(0, usize::from);
        if !self.term.mode_get(ALT_SCREEN).unwrap_or(false) {
            let text = screen_text(&self.term, saved.lines.saturating_sub(rows));
            if let Err(e) = write_private(&saved.path, &text) {
                tracing::warn!(pane = %self.pane, error = %e, "output not saved");
            }
        }
        self.saved_at = Some(Instant::now());
        self.unsaved = false;
    }
}

/// The DEC private modes that decide how a program's input is sent:
/// cursor and keypad keys, mouse reports and their formats, focus reports,
/// bracketed paste, and light and dark reports (2031). A program sets them
/// once, when it starts.
const INPUT_MODES: &[u16] = &[
    1, 9, 66, 1000, 1002, 1003, 1004, 1005, 1006, 1015, 1016, 2004, 2031,
];

/// A full-screen program's frame is not history, and it keeps drawing on
/// this screen after a restart.
const ALT_SCREEN: u16 = 1049;

/// The escape sequences a fresh terminal reads to match `term`'s screen,
/// input modes and kitty keyboard flags.
fn input_modes(term: &Terminal) -> String {
    let mut out: String = std::iter::once(&ALT_SCREEN)
        .chain(INPUT_MODES)
        .filter(|&&mode| term.mode_get(mode).unwrap_or(false))
        .map(|mode| format!("\x1b[?{mode}h"))
        .collect();
    if let Ok(flags) = term.kitty_keyboard_flags()
        && flags != 0
    {
        out.push_str(&format!("\x1b[>{flags}u"));
    }
    out
}

/// Deletes one of a pane's kept files, `what` naming it in the log.
pub(crate) fn remove_kept(pane: PaneId, path: &Path, what: &str) {
    if let Err(e) = fs::remove_file(path)
        && e.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(%pane, error = %e, "{what} not deleted");
    }
}

/// Writes `text` and a line break to `path` whole, readable by the owner
/// only, in an owner-only folder.
pub(crate) fn write_private(path: &Path, text: &str) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    termada_support::fs::create_private_dir(dir, true)?;
    termada_support::fs::write_private(path, format!("{text}\n").as_bytes())
}

/// `text` as a bracketed paste, with any end marker inside it removed so
/// the paste cannot be closed early.
fn bracketed(text: &str) -> Vec<u8> {
    let safe = text.replace("\x1b[201~", "");
    format!("\x1b[200~{safe}\x1b[201~").into_bytes()
}
