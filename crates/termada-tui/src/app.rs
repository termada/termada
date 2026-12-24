//! The client's main loop: daemon messages and host input in, actions and
//! frames out.

use std::collections::{HashMap, HashSet};
use std::io::{self, Stdout, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant, SystemTime};

use base64::Engine;
use crossterm::cursor::SetCursorStyle;
use crossterm::event::{
    self, DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture, Event as TermEvent, KeyboardEnhancementFlags,
    MouseEvent, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{
    self, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use termada_proto::{
    ClientMsg, Command, CommandId, CursorShape, DiffScope, Event, InputEvent, Job, JobDone,
    KeyInput, Model, PROTOCOL_MINOR, PaneId, PaneStatus, ReplyBody, ServerMsg, SessionId, Size,
    Steer, TurnId,
};

use termada_config::{Source, ToastDelivery};

use crate::conn::{self, AppEvent, ConnError, Endpoint, Target, Via};
use image_paste::Pasting;

mod agent_tools;
mod briefing;
mod chats;
mod config_file;
mod connect_offer;
mod conns;
mod effects;
mod graphics;
mod host_colors;
mod image_paste;
mod messages;
mod new_chat;
mod plugins;
mod ports;
mod saved_screens;
mod screen_mode;
mod search;
mod shot;
mod status;
mod sync;
mod upgrade;
use crate::control::{self, After, Effect, QueryFor, StorageDone, StorageJob, WorktreeJob};
use crate::desktop::osc_text;
use crate::draw;
use crate::input;
use crate::last_screens::{self, LastScreens, Screen};
use crate::layout;
use crate::machines::{self, Machine};
use crate::notify::{self, Notice, Sound};
use crate::view::{
    ClientView, MachineState, OfferKind, Overlay, SettingsMode, Trouble, UpdateStage,
};
use crate::views::{Claim, Restored, Shown, ViewId};
use screen_mode::spawn_input;
pub(crate) use screen_mode::{restore_terminal, setup_terminal};
pub(crate) use termada_proto::now_ms;

/// Lines one wheel notch scrolls a pane's history.
/// How long the first connection may take, including starting the daemon.
const FIRST_CONNECT: Duration = Duration::from_secs(3);

/// How often an idle client draws again, so row ages stay current.
const REDRAW_EVERY: Duration = Duration::from_secs(30);

/// How often the Undo countdown is drawn again, a held archive sent once
/// its time is up, and a message checked for its time.
const UNDO_WAIT: Duration = Duration::from_secs(1);

/// How often the settings file is checked for changes.
const SETTINGS_EVERY: Duration = Duration::from_secs(2);

/// How long the loop waits with the review panel open, so it refreshes.
const PANEL_WAIT: Duration = Duration::from_millis(control::REFRESH_MS.unsigned_abs());

/// How often the screen is looked at during a jump to a message.
const JUMP_WAIT: Duration = Duration::from_millis(40);

/// How long a message stays on the bar over the panes.
const MESSAGE_FOR: Duration = Duration::from_secs(6);
/// How often the screen is drawn while the copy box is up.
const TOAST_STEP: Duration = Duration::from_millis(100);

/// How often a client of another machine asks whether it is there.
const PING_EVERY: Duration = Duration::from_secs(2);
/// Silence from another machine longer than this is shown.
const QUIET_AFTER: Duration = Duration::from_secs(5);
/// Silence from another machine, while it is asked every `PING_EVERY`,
/// longer than this ends its connection and reaches it again. A laptop
/// waking from sleep can find its link dead with nothing failing; ssh's own
/// check would take about a minute to notice.
const GONE_AFTER: Duration = Duration::from_secs(10);
/// How often the loop wakes while attached to another machine, so the
/// time since last contact stays current.
const REMOTE_WAIT: Duration = Duration::from_secs(1);
/// How often the window looks again while an update goes on or was just
/// done.
const UPDATE_STEP: Duration = Duration::from_secs(1);

/// Why the client stopped.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// The daemon could not be reached.
    #[error(transparent)]
    Conn(#[from] ConnError),
    /// The host terminal failed.
    #[error("terminal error: {0}")]
    Io(#[from] io::Error),
}

/// Runs the client until the user detaches, showing `target` and the
/// `others` beside it, as the view `shown` remembers, with `note` on the
/// bottom line unless an error shows there, and `zoom` shown zoomed once it
/// arrives. This machine's
/// daemon is started when none answers, and failing to reach it within 3 s
/// is an error; another machine is tried until it answers, with the screen
/// open.
pub fn run(
    endpoint: Endpoint,
    target: Target,
    others: Vec<Target>,
    shown: Option<Claim>,
    note: Option<String>,
    zoom: Option<PaneId>,
) -> Result<Ended, ClientError> {
    let first = match &target {
        Target::Local => Some(conn::connect(&endpoint, FIRST_CONNECT, &conn::hello())?),
        Target::Remote(_) | Target::Link(_) => None,
    };
    let (tx, rx) = mpsc::channel();

    let mut caps = crate::term_caps::TermCaps::from_env();
    let (mut term, startup_probe) = setup_terminal(&mut caps)?;
    let restore_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        restore_hook(info);
    }));
    spawn_input(tx.clone()).map_err(|e| {
        restore_terminal();
        io::Error::new(e.kind(), format!("cannot start reading keys: {e}"))
    })?;
    let size = term.size()?;
    let mut app = App {
        view: ClientView::new(
            Default::default(),
            layout::width_class(
                size.width,
                termada_config::UiConfig::default().mobile_width_threshold,
            ),
            termada_config::host_name(),
        ),
        area: Rect::new(0, 0, size.width, size.height),
        machines: std::iter::once(target)
            .chain(others)
            .map(Machine::new)
            .collect(),
        endpoint,
        tx,
        attached: HashMap::new(),
        pending: HashMap::new(),
        jobs: HashMap::new(),
        queries: HashMap::new(),
        reveal: zoom.map(|pane| (pane, After::RevealZoomed)),
        seen_sent: HashSet::new(),
        cursor_shape: None,
        title: None,
        colors_asked: None,
        graphics: graphics::Graphics::default(),
        notify_base: None,
        redraw: false,
        held: Vec::new(),
        status_asked: None,
        sound_failed: false,
        host_focused: true,
        focus_sent: None,
        repeat_focus: false,
        shown_sent: None,
        active_written_ms: 0,
        opened_first: false,
        settings_seen: None,
        settings_checked: Instant::now(),
        local_shell: std::env::var("SHELL")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "/bin/sh".into()),
        quit: false,
        terminal_closed: false,
        binary: crate::binary::Binary::current(),
        restart: None,
        updated: None,
        sending: None,
        fetching: None,
        shown: None,
        pasting: None,
        gathering: None,
        briefing_seen_at: Vec::new(),
        message_since: None,
        last_input: Instant::now(),
    };
    app.view.cols = size.width;
    if let Some(claim) = shown {
        let (shown, marked) = Shown::start(claim);
        if let Err(e) = marked {
            app.view.message = Some(format!("cannot mark this window's view as showing: {e}"));
        }
        app.view.sidebar_width = shown.sidebar_width();
        app.shown = Some(shown);
    }
    app.view.shell.clone_from(&app.local_shell);
    app.view.light_terminal =
        crate::theme::light_terminal(std::env::var("COLORFGBG").ok().as_deref());
    app.view.set_term_caps(caps);
    if let Some(reply) = startup_probe
        && (reply.host_colors.text.is_some() || reply.host_colors.background.is_some())
    {
        app.view.set_host_colors(reply.host_colors);
        app.colors_asked = Some(Instant::now());
    }
    app.view.wsl = std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .is_ok_and(|release| release.to_ascii_lowercase().contains("microsoft"));
    app.report_view_folder();
    app.load_config(false);
    if let Some(note) = note
        && app.view.message.is_none()
    {
        app.view.tell(note);
    }
    // The sidebar and the side-by-side choice come back as the person
    // left them, over the config's starting order; a window that started again on a new build says so.
    let start_collapsed = app.view.config.config.ui.sidebar_start_collapsed;
    app.view.show_sidebar(!start_collapsed);
    if let Some(shown) = &app.shown {
        shown.restore_settings(&mut app.view);
        app.updated = shown.just_updated().then(upgrade::Updated::here);
    }
    // Menus offer what the agents' manifests allow; the daemon reports any
    // file it could not use.
    if let Some(dir) = termada_config::manifests_dir() {
        termada_agents::use_manifests(Some(&dir), Vec::new());
    }
    // The newest client notifies until the user types in another one.
    app.claim_active();
    let reached = first.is_some();
    if let Some((conn, reader)) = first {
        app.handle(AppEvent::Connected(0, conn, reader));
    }
    app.load_last_screens();
    for index in usize::from(reached)..app.machines.len() {
        app.reach(index);
    }
    let result = app.run(&mut term, &rx);
    app.finish_links(&rx);
    app.keep_screens(true);
    drop(term);
    restore_terminal();
    // The view this window leaves behind, unless it was forgotten. A
    // window that starts again keeps it showing, as after a hangup.
    let kept = app.shown.take().and_then(|shown| {
        let id = (!shown.forget).then(|| shown.id().clone());
        if let Err(e) = shown.end(app.quit) {
            eprintln!("termada: cannot update this window's view: {e}");
        }
        id
    });
    if app.terminal_closed {
        return Ok(Ended::Closed(None));
    }
    result.map(|()| match (app.quit, app.restart, kept) {
        (false, Some(binary), Some(view)) => Ended::Upgraded { binary, view },
        (_, _, kept) => Ended::Closed(kept),
    })
}

/// How a window ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    /// It closed, leaving the view it showed, if any, to resume.
    Closed(Option<ViewId>),
    /// Its binary was replaced and a machine it shows reconnected: start
    /// `binary` again on `view`.
    Upgraded {
        /// The new binary.
        binary: PathBuf,
        /// The view to show.
        view: ViewId,
    },
}

/// How long a status-line notice stays.
const TOAST_FOR: Duration = Duration::from_secs(5);

/// The least time a notice waits before it shows, dropped when it is no
/// longer so by then: an agent that finishes and at once takes the next
/// queued message does not notify.
const NOTICE_GRACE: Duration = Duration::from_secs(1);

/// The least time between tries of an offline machine brought forward
/// without the user asking, as when the window comes back to the front.
const WAKE_EVERY: Duration = Duration::from_secs(10);

/// How machine `m`'s connection stands for its sidebar heading.
fn machine_state(m: &Machine) -> MachineState {
    let Some(conn) = &m.conn else {
        return if upgrade::switching(m) {
            MachineState::Updating
        } else if m.offline.is_some() {
            MachineState::Offline
        } else if m.info.is_some() {
            MachineState::Reconnecting
        } else {
            MachineState::Connecting
        };
    };
    if m.ended.is_some() || m.heard.quiet() > QUIET_AFTER {
        MachineState::Attention
    } else if conn.server.minor > PROTOCOL_MINOR {
        MachineState::Newer
    } else {
        MachineState::Online
    }
}

/// The time in `zone` as minutes after midnight.
fn local_minute(zone: &jiff::tz::TimeZone) -> u16 {
    let now = jiff::Timestamp::now().to_zoned(zone.clone());
    u16::from(now.hour().unsigned_abs()) * 60 + u16::from(now.minute().unsigned_abs())
}

/// True when process `pid` is a running termada, so a pid the system gave
/// to another program after a client ended does not count as a client.
fn alive(pid: u32) -> bool {
    notify::process_name(pid).is_some_and(|name| name == "termada")
}

struct App {
    view: ClientView,
    area: Rect,
    /// The machines shown: the target first.
    machines: Vec<Machine>,
    endpoint: Endpoint,
    tx: Sender<AppEvent>,
    /// Machine work asked for and not yet answered: the machine doing it,
    /// and what to do then.
    jobs: HashMap<CommandId, (usize, JobFor)>,
    /// The machine and size of each attachment, even after the pane leaves the model.
    attached: HashMap<PaneId, (usize, Size)>,
    pending: HashMap<CommandId, After>,
    /// Queries sent and what their answers are for.
    queries: HashMap<CommandId, QueryFor>,
    /// A pane to show once its creation event arrives.
    reveal: Option<(PaneId, After)>,
    /// Sessions this client already marked seen.
    seen_sent: HashSet<SessionId>,
    cursor_shape: Option<CursorShape>,
    /// The host window title last written.
    title: Option<String>,
    /// When the terminal was last asked for its colours; `None` to ask
    /// at once.
    colors_asked: Option<Instant>,
    /// What the terminal has of the panes' images.
    graphics: graphics::Graphics,
    /// The panes and sessions notices were last worked out from, all
    /// they compare; `None` until the first snapshot, so starting a
    /// client raises nothing.
    notify_base: Option<Model>,
    /// The next frame draws every cell, not only those that changed.
    redraw: bool,
    /// Notices waiting out `[ui.toast] delay_seconds`, each until when.
    held: Vec<(Instant, Notice)>,
    /// When the shown tab's machine was last asked for the tab row's
    /// values.
    status_asked: Option<Instant>,
    /// A sound file could not be played and the bottom line said why;
    /// later failures only ring the bell.
    sound_failed: bool,
    /// True while the host terminal window has focus.
    host_focused: bool,
    /// The pane last told it has focus, and the program it was running
    /// then: a program started again has not heard it.
    focus_sent: Option<(PaneId, Option<u32>)>,
    /// A local action returned to the pane without passing it a key.
    repeat_focus: bool,
    /// What the window shows, as last told to the machine at that index.
    shown_sent: Option<(usize, termada_proto::Shown)>,
    /// When this client last claimed the active-client file.
    active_written_ms: i64,
    /// The start-folder workspace is settled: opened, or not needed.
    opened_first: bool,
    /// The settings source and its file's change time when last loaded.
    settings_seen: Option<(Source, Option<SystemTime>)>,
    /// When the settings source was last checked.
    settings_checked: Instant,
    /// This device's `$SHELL`, for its own machine's panes.
    local_shell: String,
    quit: bool,
    /// Unlike Quit, a hangup leaves the window available to restore.
    terminal_closed: bool,
    /// The binary this window started from.
    binary: Option<crate::binary::Binary>,
    /// The binary to start again from, once it replaced the one this
    /// window started from.
    restart: Option<PathBuf>,
    /// The build this window or its machines just switched to.
    updated: Option<upgrade::Updated>,
    /// This window's build, read while it is sent to machines that run
    /// an older one.
    sending: Option<upgrade::Sending>,
    fetching: Option<upgrade::Fetching>,
    /// The view this window shows.
    shown: Option<Shown>,
    /// An image paste into a far pane, while it runs.
    pasting: Option<Pasting>,
    /// Briefings being asked for, until every machine answers.
    gathering: Option<briefing::Gathering>,
    /// Each machine's time in the briefing shown, to mark it seen.
    briefing_seen_at: Vec<(usize, i64)>,
    /// The message shown and since when, so it goes after `MESSAGE_FOR`.
    message_since: Option<(String, Instant)>,
    /// When a key, click, or paste last came from the terminal.
    last_input: Instant,
}

impl App {
    fn run(
        &mut self,
        term: &mut Terminal<CrosstermBackend<Stdout>>,
        rx: &Receiver<AppEvent>,
    ) -> Result<(), ClientError> {
        while !self.quit && !self.restart_now() {
            // With nothing happening, the screen is still drawn again now
            // and then, so ages and inactive sessions move on.
            let wait = if self.view.undo.is_some()
                || self.view.message.is_some()
                || self.view.note.is_some()
            {
                UNDO_WAIT
            } else if self.view.panel().is_some() {
                PANEL_WAIT
            } else {
                REDRAW_EVERY
            };
            // The copy box dims, then goes.
            let wait = if self.view.toast.is_some() {
                wait.min(TOAST_STEP)
            } else {
                wait
            };
            // Updating and Updated move on by the clock.
            let moving =
                self.view.update.as_ref().is_some_and(|u| {
                    matches!(u.stage, UpdateStage::Updating | UpdateStage::Updated)
                });
            let wait = if moving { wait.min(UPDATE_STEP) } else { wait };
            // A jump to a message looks at the screen after each step.
            let wait = if self.view.jump.is_some() {
                wait.min(JUMP_WAIT)
            } else {
                wait
            };
            // The terminal is asked for its colours now and then on local terminals.
            let wait = if self.view.term_caps.poll_osc_colors {
                wait.min(host_colors::ASK_EVERY)
            } else {
                wait
            };
            let wait = if self.watching_settings() {
                wait.min(SETTINGS_EVERY)
            } else {
                wait
            };
            let wait = if self.machines.iter().any(|m| m.target.is_remote()) {
                wait.min(REMOTE_WAIT)
            } else {
                wait
            };
            // An agent whose turn just finished moves off the Working
            // shelf on time.
            let now = now_ms();
            let wait = match crate::navigator::next_regroup_ms(&self.view, now) {
                Some(at) => wait.min(Duration::from_millis(
                    u64::try_from(at.saturating_sub(now)).unwrap_or(0),
                )),
                None => wait,
            };
            // A held notice shows on time.
            let wait = match self.held.iter().map(|(until, _)| *until).min() {
                Some(until) => wait.min(until.saturating_duration_since(Instant::now())),
                None => wait,
            };
            // A changed view record is written on time.
            let wait = match self.shown.as_ref().and_then(Shown::due) {
                Some(due) => wait.min(due.saturating_duration_since(Instant::now())),
                None => wait,
            };
            match rx.recv_timeout(wait) {
                Ok(first) => {
                    self.handle(first);
                    while !self.quit
                        && !self.terminal_closed
                        && let Ok(more) = rx.try_recv()
                    {
                        self.handle(more);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            if self.terminal_closed {
                break;
            }
            self.sync_terminal_size();
            self.after_batch();
            // Not `clear`, which asks the terminal where its cursor is and
            // waits for an answer the input reader takes.
            if std::mem::take(&mut self.redraw) {
                term.resize(self.area)?;
                self.graphics_cleared();
            }
            let sync = self.view.term_caps.sync_output;
            if sync {
                let mut out = io::stdout();
                let _ = out.write_all(b"\x1b[?2026h");
            }
            let mut park = None;
            term.draw(|f| {
                park = draw::frame(f, &self.view);
                // With NO_COLOR, crossterm writes empty colour codes that
                // also reset dim, bold and reverse. Skip colour changes.
                if crossterm::style::Colored::ansi_color_disabled_memoized() {
                    for cell in &mut f.buffer_mut().content {
                        cell.fg = ratatui::style::Color::Reset;
                        cell.bg = ratatui::style::Color::Reset;
                        cell.underline_color = ratatui::style::Color::Reset;
                    }
                }
            })?;
            if let Some(pos) = park {
                term.set_cursor_position(pos)?;
            }
            self.paint_images(self.area)?;
            self.update_cursor_shape()?;
            if sync {
                let mut out = io::stdout();
                let _ = out.write_all(b"\x1b[?2026l");
                let _ = out.flush();
            }
            self.update_title()?;
            self.ask_colors()?;
            self.ask_graphics()?;
        }
        Ok(())
    }

    /// The bar's trouble: each machine's connection trouble, or its time
    /// since last contact once it has been quiet for five seconds.
    fn show_status(&mut self) {
        let parts: Vec<Trouble> = self
            .machines
            .iter()
            .filter_map(|m| {
                // A machine away for an update is away on purpose; the
                // update notice says so.
                if self.coming_back(m) {
                    return None;
                }
                if let Some(status) = &m.status {
                    return Some(status.clone());
                }
                let quiet = m.heard.quiet();
                (m.target.is_remote() && m.conn.is_some() && quiet > QUIET_AFTER).then(|| {
                    Trouble::Waiting(format!(
                        "{}: last contact {} s ago",
                        m.name(),
                        quiet.as_secs()
                    ))
                })
            })
            .collect();
        self.view.banner = Trouble::joined(&parts);
        let reaching: Vec<&str> = self
            .machines
            .iter()
            .filter(|m| {
                m.target.is_remote()
                    && m.conn.is_none()
                    && m.status.is_none()
                    && m.offline.is_none()
                    && !self.coming_back(m)
            })
            .map(Machine::name)
            .collect();
        self.view.connecting =
            (!reaching.is_empty()).then(|| format!("Connecting to {}…", reaching.join(", ")));
        self.view.update = self.update_notice();
        self.view.machine_state = self
            .machines
            .iter()
            .filter(|m| m.target.is_remote())
            .map(|m| (m.name().to_owned(), machine_state(m)))
            .collect();
        self.view.offline_why = self
            .machines
            .iter()
            .filter(|m| m.conn.is_none())
            .filter_map(|m| Some((m.name().to_owned(), m.offline.clone()?)))
            .collect();
        self.refresh_known_machines();
        self.view.stale = self
            .machines
            .iter()
            .filter(|m| m.conn.is_none())
            .flat_map(|m| {
                let state = machine_state(m);
                m.model.panes.keys().map(move |p| (*p, state))
            })
            .collect();
    }

    /// What the window showed belongs to one connection.
    fn forget_attachments(&mut self, index: usize) {
        let model = &self.machines[index].model;
        for (pane, chat) in &mut self.view.chats {
            if model.panes.contains_key(pane) {
                chat.hover = None;
            }
        }
        self.attached.retain(|_, (at, _)| *at != index);
        if self.shown_sent.is_some_and(|(at, _)| at == index) {
            self.shown_sent = None;
        }
        // The daemon that heard it is gone; the next one hears it again.
        if self
            .focus_sent
            .is_some_and(|(pane, _)| model.panes.contains_key(&pane))
        {
            self.focus_sent = None;
        }
    }

    /// Draws the machines' models merged, after `event` changed one.
    /// Brings the window's model up to date with the machines', after
    /// `event` when one arrived. With one machine the window's model is
    /// that machine's, so the event is applied to it again rather than
    /// the whole model copied.
    fn remodel(&mut self, event: Option<&Event>) {
        let model = match (event, self.machines.len()) {
            (Some(event), 1) => {
                let mut model = std::mem::take(&mut self.view.model);
                model.apply(event);
                model
            }
            _ => machines::merged(&self.machines, self.focused_machine()),
        };
        self.view.machine_of = machines::names(&self.machines);
        self.view.set_model(model, event);
    }

    fn command(&mut self, command: Command, after: After) {
        let id = CommandId::new();
        self.pending.insert(id, after);
        self.send(&ClientMsg::Command { id, command });
    }

    /// Sends `command` to machine `at`, whatever it names.
    fn command_on(&mut self, at: usize, command: Command, after: After) {
        let id = CommandId::new();
        self.pending.insert(id, after);
        self.send_to(at, &ClientMsg::Command { id, command });
    }

    fn term_event(&mut self, ev: TermEvent) {
        if matches!(
            ev,
            TermEvent::Key(_) | TermEvent::Mouse(_) | TermEvent::Paste(_)
        ) {
            self.last_input = Instant::now();
        }
        let hovering = matches!(&ev, TermEvent::Mouse(m) if m.kind == event::MouseEventKind::Moved);
        let returning = self.view.overlay.is_some()
            || matches!(ev, TermEvent::Key(_) if self.view.keys == crate::keymap::PrefixState::Prefix)
            || matches!(
                ev,
                TermEvent::FocusGained
                    | TermEvent::Mouse(MouseEvent {
                        kind: event::MouseEventKind::Down(_),
                        ..
                    })
            );
        match ev {
            TermEvent::Key(k) => {
                if let Some(key) = input::key(k) {
                    self.key(key);
                }
            }
            TermEvent::Mouse(m) => self.mouse(m),
            TermEvent::Paste(text) => {
                let effects = control::paste(&mut self.view, text);
                self.run_effects(effects);
            }
            TermEvent::FocusGained => {
                self.host_focused = true;
                // Back at the window: what went offline while away, such
                // as a laptop that slept, is tried now.
                for index in 0..self.machines.len() {
                    if self.machines[index].offline.is_some() {
                        self.try_now(index, false);
                    }
                }
                // The window in front tells its machine what it shows.
                self.shown_sent = None;
                self.redraw |= self.view.config.config.ui.redraw_on_focus_gained;
                // Re-check terminal size on focus gained (mobile terminals
                // such as Moshi can change height while unfocused).
                self.sync_terminal_size();
                // A theme may have changed while away, and the window
                // looked at decides the colours programs in panes see.
                self.colors_asked = None;
                self.report_host_colors(None);
                self.report_view_folder();
            }
            TermEvent::FocusLost => self.host_focused = false,
            TermEvent::Resize(cols, rows) => {
                // Read live TIOCGWINSZ so coalesced or stale resize events
                // over mosh never leave the viewport at the wrong height.
                let (cols, rows) = terminal::size().unwrap_or((cols, rows));
                self.apply_resize(cols, rows);
            }
        }
        // A click on the preview needs the card until hit testing finishes.
        if !hovering || !self.host_focused {
            self.view.clear_turn_preview();
        }
        // The phone can have resized the pane before its frame reaches us.
        // Reaffirm focus after a local action and let the daemon size the pane.
        self.repeat_focus |= returning && self.view.overlay.is_none();
    }

    /// Brings `self.area` and the layout class in step with the live terminal
    /// size, so mouse hit-testing and drawing agree even when mobile terminals
    /// or mosh change viewport dimensions without delivering a resize event.
    fn sync_terminal_size(&mut self) {
        if let Ok((cols, rows)) = terminal::size()
            && (cols != self.area.width || rows != self.area.height)
        {
            self.apply_resize(cols, rows);
        }
    }

    fn apply_resize(&mut self, cols: u16, rows: u16) {
        self.view.clear_turn_preview();
        self.area = Rect::new(0, 0, cols, rows);
        self.view.cols = cols;
        self.redraw = true;
        self.report_view_folder();
        self.view
            .set_docks(layout::width_class(cols, self.phone_max()) == layout::WidthClass::Docked);
        if let Some(pane) = self.view.copy.as_ref().map(|c| c.pane)
            && let Some((_, rect)) = self.pane_rects().into_iter().find(|(p, _)| *p == pane)
            && let Some(copy) = self.view.copy.as_mut()
        {
            copy.resize(usize::from(rect.height));
        }
    }

    /// Sends input to the focused pane at the size this client shows it.
    fn forward(&mut self, input: InputEvent) {
        let Some(pane) = self.view.focused() else {
            return;
        };
        self.input(pane, input);
    }

    /// Sends input to `pane`.
    fn input(&mut self, pane: PaneId, input: InputEvent) {
        let Some((at, view)) = self.attached.get(&pane).copied() else {
            return;
        };
        self.send_to(at, &ClientMsg::Input { pane, view, input });
    }

    /// Brings back what this window's view showed, then keeps its record
    /// up to date.
    fn keep_view(&mut self) {
        let Some(shown) = &mut self.shown else {
            return;
        };
        if shown.restore(&mut self.view) == Restored::Gone {
            self.view.message = Some("the project this window showed is gone".into());
        }
        shown.restore_panels(&mut self.view);
        let name = self
            .view
            .workspace
            .and_then(|ws| machines::of_workspace(&self.machines, ws))
            .map(|m| self.machines[m].name().to_owned())
            .unwrap_or_default();
        if let Err(e) = shown.keep(&self.view, name) {
            self.view.message = Some(format!("cannot save this window's view: {e}"));
        }
    }

    /// Puts `text` on the clipboard where this window's screen is and
    /// shows the copy box. Under ssh or mosh, or with no clipboard tool,
    /// the terminal takes it with OSC 52 and shows its own notice, if any.
    fn copy(&mut self, text: &str) {
        if !conn::under_ssh() && termada_link::clipboard::write_text(text) {
            self.view.toast = Some((copied(text), now_ms()));
        } else {
            clipboard(text, self.view.term_caps.in_tmux);
        }
    }

    /// Takes the copy box down once it has shown for `TOAST_MS`.
    fn expire_toast(&mut self) {
        if self
            .view
            .toast
            .as_ref()
            .is_some_and(|(_, since)| now_ms() - since >= crate::view::TOAST_MS)
        {
            self.view.toast = None;
        }
    }

    /// Clears the bottom line's error or notice once it has shown for
    /// `MESSAGE_FOR`; the bar it sits on covers the panes' last row.
    fn expire_message(&mut self) {
        let Some(text) = self.view.message.clone().or_else(|| self.view.note.clone()) else {
            self.message_since = None;
            return;
        };
        match &self.message_since {
            Some((shown, since)) if *shown == text => {
                if since.elapsed() >= MESSAGE_FOR {
                    self.view.message = None;
                    self.view.note = None;
                    self.message_since = None;
                }
            }
            _ => self.message_since = Some((text, Instant::now())),
        }
    }

    fn key(&mut self, key: KeyInput) {
        self.claim_active();
        if let Some(shown) = &mut self.shown {
            shown.touched();
        }
        let effects = control::key(&mut self.view, self.area, key);
        self.run_effects(effects);
    }

    /// The widest window drawn with the phone layout.
    fn phone_max(&self) -> u16 {
        self.view.config.config.ui.mobile_width_threshold
    }

    fn apply_mouse_capture(&self) {
        let mut out = io::stdout();
        let _ = if self.view.mouse_capture {
            execute!(out, EnableMouseCapture)
        } else {
            execute!(out, DisableMouseCapture)
        };
    }

    fn mouse(&mut self, m: MouseEvent) {
        if let Some(input) = input::mouse(&m) {
            self.sync_terminal_size();
            // Double-clicks are timed against this clock.
            self.view.now_ms = now_ms();
            let effects = control::mouse(&mut self.view, self.area, input);
            self.run_effects(effects);
        }
    }
}

/// What the copy box says about `text`.
fn copied(text: &str) -> String {
    let lines = text.lines().count();
    if lines > 1 {
        return format!("Copied {lines} lines");
    }
    match text.chars().count() {
        1 => "Copied 1 character".to_owned(),
        n => format!("Copied {n} characters"),
    }
}

/// Puts `text` on the host terminal's clipboard with OSC 52, wrapped in tmux
/// DCS passthrough when inside tmux.
fn clipboard(text: &str, in_tmux: bool) {
    let encoded = base64::engine::general_purpose::STANDARD.encode(text);
    let seq = crate::term_caps::osc52_sequence(&encoded, in_tmux);
    let mut out = io::stdout();
    let _ = out.write_all(seq.as_bytes());
    let _ = out.flush();
}

/// The program that opens URLs on this host.
#[cfg(target_os = "macos")]
const OPENER: &str = "open";
/// The program that opens URLs on this host.
#[cfg(not(target_os = "macos"))]
const OPENER: &str = "xdg-open";

/// The user's editor: `$VISUAL`, else `$EDITOR`.
fn editor() -> Option<String> {
    ["VISUAL", "EDITOR"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()))
}

/// What the client does when machine work it asked for is answered.
#[derive(Debug)]
enum JobFor {
    /// Open a folder it gives, or show its notice or failure.
    Show,
    /// Open the file it gives in an editor beside `pane`.
    Edit {
        /// The pane the editor opens beside.
        pane: PaneId,
        /// The line to open at.
        line: Option<u32>,
        /// What to show once it opens.
        after: After,
    },
    /// Show the agent taking over the chat in this pane, if it still has
    /// focus.
    HandOff { from: PaneId },
    /// A custom command: name it if it fails.
    Command(String),
    /// An image kept for a paste: paste its path into `pane`.
    Paste { pane: PaneId },
    /// Whether a newer build is installed on the machine.
    UpdateCheck,
    /// The tab row's values for these items.
    Status(Vec<termada_proto::StatusItem>),
    /// Switching the machine to its newer build.
    Update,
    /// A piece of this window's build sent to the machine, ending at
    /// `end` in the file.
    InstallPart {
        /// Where the piece ends.
        end: u64,
    },
    /// A piece of a paired machine's build.
    BuildPiece,
    /// The agents the machine offers to connect.
    Offers,
    /// Connecting the agents offered.
    Connect,
    /// Not now to the agents offered.
    NotNow,
    /// Which agents a machine has, and with `latest` what is on offer.
    Tools {
        /// The newest versions were asked for.
        latest: bool,
    },
    /// An agent New chat installs, and what starts the chat after.
    ToolInstall {
        /// The agent, such as `codex`.
        agent: String,
        /// What starts the chat.
        then: Vec<Effect>,
    },
    /// The bell's update of a machine's agents.
    ToolUpdate,
    /// Running a pull request merge or lifecycle action on `pane`'s machine.
    PrAction { pane: PaneId, url: String },
    /// New chat's listing of folder `dir` on `machine`.
    Folders {
        /// The machine, by name.
        machine: String,
        /// The folder as typed.
        dir: String,
    },
    /// A folder New chat made: open it running `argv`, named `label` when
    /// one was typed.
    Start {
        /// What the chat runs; empty for a shell.
        argv: Vec<String>,
        /// The project's name, when one was typed.
        label: Option<String>,
    },
    /// A clone New chat started: open it running `argv`; when it fails,
    /// New chat opens again with `url` typed.
    Clone {
        /// The repository.
        url: String,
        /// What the chat runs; empty for a shell.
        argv: Vec<String>,
    },
    /// The Plugins page's search of GitHub.
    PluginListings,
}

/// When `file` last changed, if it can be read.
/// What a save changed, as the window says it.
fn saved_words(
    changes: &[(String, termada_config::Change)],
    keymap: &crate::keymap::Keymap,
) -> String {
    let named = |key: &str| {
        termada_config::catalog::find(key).map_or_else(
            || {
                key.strip_prefix("keys.")
                    .and_then(|name| {
                        crate::keymap::names()
                            .into_iter()
                            .find(|n| n.name == name)
                            .map(|n| n.title)
                    })
                    .unwrap_or_else(|| key.to_owned())
            },
            |s| s.title.to_owned(),
        )
    };
    let Some((key, change)) = changes.last() else {
        return String::new();
    };
    let what = named(key);
    match change {
        termada_config::Change::Reset => format!("{what}: back to the default"),
        termada_config::Change::Set(v) => {
            let shown = termada_config::catalog::find(key).map_or_else(
                || {
                    v.as_array().map_or_else(String::new, |keys| {
                        let keys: Vec<String> = keys
                            .iter()
                            .filter_map(|k| k.as_str())
                            .map(|k| keymap.caps(k).join(" "))
                            .collect();
                        if keys.is_empty() {
                            "no keys".to_owned()
                        } else {
                            keys.join(" · ")
                        }
                    })
                },
                |s| s.show(v),
            );
            format!("{what}: {shown}")
        }
    }
}

fn changed_at(file: &std::path::Path, theme: &termada_config::ThemeConfig) -> Option<SystemTime> {
    let modified = |f: &std::path::Path| std::fs::metadata(f).and_then(|m| m.modified()).ok();
    let themed = theme
        .name
        .as_deref()
        .and_then(|name| termada_config::theme_file(file, name))
        .and_then(|f| modified(&f));
    let layout = termada_config::layout_path().and_then(|f| modified(&f));
    let choice = termada_config::layout_choice_path().and_then(|f| modified(&f));
    modified(file).max(themed).max(layout).max(choice)
}
