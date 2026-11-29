//! The terminal's own colours: asked for now and then, and picked out of
//! the input when they come back, so the window's colours follow the
//! terminal's theme, light or dark, as it changes. Whether it shows Kitty
//! graphics is asked the same way, once.
//!
//! The terminal answers on the same stream as keys, and crossterm reads
//! `ESC ] 11;rgb:… ESC \` as Alt+], the characters, then Alt+\, and
//! `ESC _ Gi=31;OK ESC \` as Alt+_ and so on. While an answer is due, such
//! a run is taken as the answer; anything else in it goes on as the keys it
//! was.

use std::io::{self, Write};
use std::sync::atomic::{AtomicI64, AtomicU8, Ordering};
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::theme::QUERY;

/// How often the colours are asked for, so a theme changed while the
/// window has the focus shows within this long.
pub const ASK_EVERY: Duration = Duration::from_secs(5);

/// How long after asking an answer is looked for.
const DUE_FOR_MS: i64 = 2_000;

/// How long the next character of an answer may take. An answer arrives
/// whole, and nobody types this fast.
const GAP: Duration = Duration::from_millis(50);

/// The longest answer read; `11;rgb:ffff/ffff/ffff` is 21 characters, and
/// a graphics refusal names its reason.
const LONGEST: usize = 128;

/// The graphics question: a 1×1 image the terminal checks and keeps no
/// copy of, numbered [`GRAPHICS_ID`].
const GRAPHICS_QUERY: &[u8] = b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\";
/// The number the graphics answer starts with.
const GRAPHICS_ID: &str = "Gi=31;";

/// When graphics were asked about, in ms; 0 once answered.
static GRAPHICS_ASKED_AT: AtomicI64 = AtomicI64::new(0);

/// When the colours were last asked for, in ms.
static ASKED_AT: AtomicI64 = AtomicI64::new(0);

/// Answers still due since then.
static DUE: AtomicU8 = AtomicU8::new(0);

/// Asks the terminal for its text and background colours.
pub fn ask(now_ms: i64) -> io::Result<()> {
    ASKED_AT.store(now_ms, Ordering::Relaxed);
    DUE.store(2, Ordering::Relaxed);
    let mut out = io::stdout();
    out.write_all(QUERY)?;
    out.flush()
}

/// Asks the terminal whether it shows Kitty graphics.
pub fn ask_graphics(now_ms: i64) -> io::Result<()> {
    GRAPHICS_ASKED_AT.store(now_ms, Ordering::Relaxed);
    let mut out = io::stdout();
    out.write_all(GRAPHICS_QUERY)?;
    out.flush()
}

/// What the input thread passes on after reading `first`.
pub enum Read {
    /// An answer, such as `11;rgb:1212/1212/1212`.
    Answer(String),
    /// Whether the terminal shows Kitty graphics.
    Graphics(bool),
    /// Input, in the order it came.
    Events(Vec<Event>),
}

/// Reads an answer starting at `first` while one is due; otherwise, or
/// when the run is not one, gives back the events as they came.
pub fn read(first: Event, now_ms: i64) -> Read {
    let within = |at: i64| now_ms.saturating_sub(at) < DUE_FOR_MS;
    let colours = DUE.load(Ordering::Relaxed) > 0 && within(ASKED_AT.load(Ordering::Relaxed));
    let graphics = GRAPHICS_ASKED_AT.load(Ordering::Relaxed);
    let graphics = graphics > 0 && within(graphics);
    let mut seen = vec![first];
    if !colours && !graphics {
        return Read::Events(seen);
    }
    // `ESC ]` comes as Alt+], or as Esc then ] when the bytes split; `ESC _`
    // the same way.
    match key(&seen[0]) {
        Some((KeyCode::Char(']' | '_'), KeyModifiers::ALT)) => {}
        Some((KeyCode::Esc, KeyModifiers::NONE)) => {
            if !follows(&mut seen, &[']', '_']) {
                return Read::Events(seen);
            }
        }
        _ => return Read::Events(seen),
    }
    let mut body = String::new();
    loop {
        let Some(ev) = next() else {
            return Read::Events(seen);
        };
        let ends = match key(&ev) {
            // `ESC \` comes as Alt+\, or as Esc then \; BEL as Ctrl+G.
            Some((KeyCode::Char('\\'), KeyModifiers::ALT))
            | Some((KeyCode::Char('g'), KeyModifiers::CONTROL)) => true,
            Some((KeyCode::Esc, KeyModifiers::NONE)) => {
                seen.push(ev);
                if !follows(&mut seen, &['\\']) {
                    return Read::Events(seen);
                }
                return answer(body, seen);
            }
            Some((KeyCode::Char(c), m))
                if !m.intersects(KeyModifiers::ALT | KeyModifiers::CONTROL)
                    && body.len() < LONGEST =>
            {
                body.push(c);
                false
            }
            _ => {
                seen.push(ev);
                return Read::Events(seen);
            }
        };
        seen.push(ev);
        if ends {
            return answer(body, seen);
        }
    }
}

/// `body` as an answer when it is one for a colour or graphics asked for.
fn answer(body: String, seen: Vec<Event>) -> Read {
    if let Some(said) = body.strip_prefix(GRAPHICS_ID) {
        GRAPHICS_ASKED_AT.store(0, Ordering::Relaxed);
        return Read::Graphics(said == "OK");
    }
    if body.starts_with("10;") || body.starts_with("11;") {
        let _ = DUE.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1));
        Read::Answer(body)
    } else {
        Read::Events(seen)
    }
}

/// Reads the next event into `seen`; true when it is one of the plain
/// characters `chars`.
fn follows(seen: &mut Vec<Event>, chars: &[char]) -> bool {
    let Some(ev) = next() else {
        return false;
    };
    let matched = matches!(
        key(&ev),
        Some((KeyCode::Char(got), m)) if chars.contains(&got) && !m.intersects(KeyModifiers::ALT | KeyModifiers::CONTROL)
    );
    seen.push(ev);
    matched
}

/// The next event, when one comes within [`GAP`].
fn next() -> Option<Event> {
    event::poll(GAP)
        .ok()
        .filter(|ready| *ready)
        .and_then(|_| event::read().ok())
}

/// A key press's code and modifiers.
fn key(ev: &Event) -> Option<(KeyCode, KeyModifiers)> {
    match ev {
        Event::Key(KeyEvent {
            code,
            modifiers,
            kind: KeyEventKind::Press,
            ..
        }) => Some((*code, *modifiers)),
        _ => None,
    }
}
