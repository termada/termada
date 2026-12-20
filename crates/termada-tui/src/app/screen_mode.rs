//! Sets up and puts back the terminal.

use super::*;

/// Whether this client pushed kitty keyboard flags it must pop on exit.
pub(super) static KEYBOARD_PUSHED: AtomicBool = AtomicBool::new(false);

pub(crate) fn setup_terminal(
    caps: &mut crate::term_caps::TermCaps,
) -> io::Result<(
    Terminal<CrosstermBackend<Stdout>>,
    Option<crate::term_caps::ProbeReply>,
)> {
    enable_raw_mode()?;
    let mut out = io::stdout();
    execute!(
        out,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste,
        EnableFocusChange
    )?;
    let probe = probe_startup(*caps);
    if let Some(reply) = &probe {
        caps.apply_probe(reply);
    }
    if caps.keyboard_enhancement && terminal::supports_keyboard_enhancement().unwrap_or(false) {
        execute!(
            out,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )?;
        KEYBOARD_PUSHED.store(true, Ordering::Relaxed);
    }
    Ok((Terminal::new(CrosstermBackend::new(out))?, probe))
}

/// Queries the host terminal once on raw stdin before the input thread starts,
/// bounding total wait to ~80 ms and returning as soon as DA1 arrives.
#[cfg(unix)]
fn probe_startup(caps: crate::term_caps::TermCaps) -> Option<crate::term_caps::ProbeReply> {
    use std::io::Read;
    if !caps.osc_colors {
        return None;
    }
    let query = crate::term_caps::startup_probe_bytes(caps);
    let mut out = io::stdout();
    if out.write_all(&query).and_then(|()| out.flush()).is_err() {
        return None;
    }
    let mut stdin = io::stdin();
    let fd = termada_keeper::handle_of(&stdin);
    let deadline = Instant::now() + Duration::from_millis(80);
    let mut raw = Vec::with_capacity(256);
    let mut chunk = [0u8; 256];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        let ms = i32::try_from(left.as_millis()).unwrap_or(80).max(1);
        let Ok(ready) = termada_keeper::poll_io(&[(fd, false)], ms) else {
            break;
        };
        if !ready.first().is_some_and(|r| r.readable) {
            break;
        }
        match stdin.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&chunk[..n]);
                if raw.len() >= 2048 || crate::term_caps::ProbeReply::parse(&raw).da1_seen {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    (!raw.is_empty()).then(|| crate::term_caps::ProbeReply::parse(&raw))
}

#[cfg(not(unix))]
fn probe_startup(_caps: crate::term_caps::TermCaps) -> Option<crate::term_caps::ProbeReply> {
    None
}

pub(crate) fn restore_terminal() {
    let mut out = io::stdout();
    // Never query the terminal here: the input thread holds crossterm's
    // reader, so a query would wait for the next keypress.
    if KEYBOARD_PUSHED.swap(false, Ordering::Relaxed) {
        let _ = execute!(out, PopKeyboardEnhancementFlags);
    }
    graphics::forget_all(&mut out);
    let _ = execute!(
        out,
        SetCursorStyle::DefaultUserShape,
        DisableFocusChange,
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen,
        crossterm::cursor::Show
    );
    let _ = disable_raw_mode();
}

/// Forwards the terminal's keys, mouse and resizes to the main loop. Fails
/// only when the thread cannot start.
pub(super) fn spawn_input(tx: Sender<AppEvent>) -> io::Result<()> {
    // Closing a terminal sends SIGHUP before the input reader can report EOF.
    #[cfg(unix)]
    {
        let mut hangups = signal_hook::iterator::Signals::new([signal_hook::consts::SIGHUP])?;
        let events = tx.clone();
        std::thread::Builder::new()
            .name("terminal-hangup".into())
            .spawn(move || {
                if hangups.forever().next().is_some() {
                    let _ = events.send(AppEvent::TerminalClosed);
                }
            })?;
    }
    std::thread::Builder::new()
        .name("input".into())
        .spawn(move || {
            while let Ok(ev) = event::read() {
                let sent = match host_colors::read(ev, now_ms()) {
                    host_colors::Read::Answer(answer) => {
                        tx.send(AppEvent::HostColor(answer)).is_ok()
                    }
                    host_colors::Read::Graphics(shows) => {
                        tx.send(AppEvent::HostGraphics(shows)).is_ok()
                    }
                    host_colors::Read::Events(events) => events
                        .into_iter()
                        .all(|ev| tx.send(AppEvent::Term(ev)).is_ok()),
                };
                if !sent {
                    return;
                }
            }
            let _ = tx.send(AppEvent::TerminalClosed);
        })
        .map(drop)
}
