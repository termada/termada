//! Desktop notifications: the escape sequence the host terminal shows as
//! one, or the system's own notifier.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// How long a system notification may wait to be clicked before its
/// notifier is stopped.
const CLICK_WAIT: Duration = Duration::from_secs(3600);

/// The sequence a host terminal shows as a desktop notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Osc {
    /// `OSC 9`: one line; iTerm2's.
    Nine,
    /// `OSC 99`: a title and a body; kitty's.
    NinetyNine,
    /// `OSC 777`: a title and a body; most others'.
    SevenSevenSeven,
    /// Terminal does not support OSC notifications; rely on the bell or status line.
    None,
}

impl Osc {
    /// The one the terminal the window runs in shows, from the environment
    /// `var` reads.
    pub fn of(var: impl Fn(&str) -> Option<String>) -> Self {
        let is = |name: &str, value: &str| var(name).is_some_and(|v| v == value);
        let term = var("TERM").unwrap_or_default().to_ascii_lowercase();
        if is("TERM_PROGRAM", "Apple_Terminal")
            || matches!(term.as_str(), "dumb" | "linux" | "vt100" | "vt220" | "ansi")
        {
            Self::None
        } else if var("KITTY_WINDOW_ID").is_some() || term == "xterm-kitty" {
            Self::NinetyNine
        } else if is("TERM_PROGRAM", "iTerm.app") || is("LC_TERMINAL", "iTerm2") {
            Self::Nine
        } else {
            Self::SevenSevenSeven
        }
    }
}

/// `text` without control characters, which would end a sequence early.
pub fn osc_text(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

/// `title` and `body` as `osc`'s notification, passed through tmux to the
/// terminal outside it when `in_tmux`.
pub fn sequence(osc: Osc, title: &str, body: &str, in_tmux: bool) -> String {
    if osc == Osc::None {
        return String::new();
    }
    let (title, body) = (osc_text(title), osc_text(body));
    let shown = match osc {
        Osc::SevenSevenSeven => format!("\x1b]777;notify;{};{body}\x07", title.replace(';', ",")),
        Osc::Nine if body.is_empty() => format!("\x1b]9;{title}\x07"),
        Osc::Nine => format!("\x1b]9;{title}: {body}\x07"),
        Osc::NinetyNine => format!(
            "\x1b]99;i=termada:d=0:p=title;{title}\x1b\\\x1b]99;i=termada:d=1:p=body;{body}\x1b\\"
        ),
        Osc::None => return String::new(),
    };
    if in_tmux {
        format!("\x1bPtmux;{}\x1b\\", shown.replace('\x1b', "\x1b\x1b"))
    } else {
        shown
    }
}

/// Shows `title` and `body` with the notifier of the system the window
/// runs on, waiting off this thread; `clicked` runs when the user clicks
/// it, where the notifier says so. `focus` is the command that shows the
/// pane, for a notifier that runs one when clicked. Fails when this
/// system has no notifier, or the window is reached over ssh, so the
/// caller uses the terminal's instead.
pub fn system(
    title: &str,
    body: &str,
    focus: &[String],
    clicked: impl FnOnce() + Send + 'static,
) -> Result<(), String> {
    if std::env::var_os("SSH_CONNECTION").is_some() {
        return Err("over ssh".into());
    }
    notify(title, body, focus, clicked)
}

/// notify-send waits for a click with `--wait`; one too old for that
/// fails at once, and the notification is shown again without it.
#[cfg(not(any(target_os = "macos", windows)))]
fn notify(
    title: &str,
    body: &str,
    _focus: &[String],
    clicked: impl FnOnce() + Send + 'static,
) -> Result<(), String> {
    let base = |command: &mut Command| {
        command
            .args(["--app-name=Termada", "--"])
            .arg(title)
            .arg(body)
            .stdin(Stdio::null())
            .stderr(Stdio::null());
    };
    let mut waiting = Command::new("notify-send");
    waiting.args(["--action=default=Show", "--wait"]);
    base(&mut waiting);
    let child = started(waiting.stdout(Stdio::piped()))?;
    let mut plain = Command::new("notify-send");
    base(&mut plain);
    wait_for_click(child, clicked, Some(plain));
    Ok(())
}

/// terminal-notifier runs `focus` when clicked and brings the terminal
/// forward; without it, AppleScript shows one that only opens the
/// terminal.
#[cfg(target_os = "macos")]
fn notify(
    title: &str,
    body: &str,
    focus: &[String],
    _clicked: impl FnOnce() + Send + 'static,
) -> Result<(), String> {
    let mut command = Command::new("terminal-notifier");
    command.args(["-title", title, "-message", body, "-group", "termada"]);
    if !focus.is_empty() {
        command.args(["-execute", &shell_words(focus)]);
    }
    if let Some(app) = std::env::var_os("__CFBundleIdentifier") {
        command.arg("-activate").arg(app);
    }
    let child = match started(command.stdout(Stdio::null()).stderr(Stdio::null())) {
        Ok(child) => child,
        Err(_) => started(
            Command::new("osascript")
                .args([
                    "-e",
                    "display notification (system attribute \"TERMADA_BODY\") \
                     with title (system attribute \"TERMADA_TITLE\")",
                ])
                .env("TERMADA_TITLE", title)
                .env("TERMADA_BODY", body)
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        )?,
    };
    wait_for_click(child, || {}, None);
    Ok(())
}

/// The title and body are in the environment, so no part of them is
/// PowerShell input.
#[cfg(windows)]
fn notify(
    title: &str,
    body: &str,
    _focus: &[String],
    _clicked: impl FnOnce() + Send + 'static,
) -> Result<(), String> {
    const TOAST: &str = "\
        $m = [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, \
        ContentType = WindowsRuntime]; \
        $t = $m::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02); \
        $x = $t.GetElementsByTagName('text'); \
        $x.Item(0).AppendChild($t.CreateTextNode($env:TERMADA_TITLE)) > $null; \
        $x.Item(1).AppendChild($t.CreateTextNode($env:TERMADA_BODY)) > $null; \
        $id = '{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\WindowsPowerShell\\v1.0\\powershell.exe'; \
        $m::CreateToastNotifier($id).Show([Windows.UI.Notifications.ToastNotification]::new($t))";
    let child = started(
        Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", TOAST])
            .env("TERMADA_TITLE", title)
            .env("TERMADA_BODY", body)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
    )?;
    wait_for_click(child, || {}, None);
    Ok(())
}

/// `command` started, or why not.
fn started(command: &mut Command) -> Result<Child, String> {
    command
        .spawn()
        .map_err(|e| format!("cannot run {:?}: {e}", command.get_program()))
}

/// `words` as one shell command, each word quoted.
#[cfg(target_os = "macos")]
fn shell_words(words: &[String]) -> String {
    words
        .iter()
        .map(|w| format!("'{}'", w.replace('\'', "'\\''")))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Waits for `child` off this thread, stopping it after [`CLICK_WAIT`];
/// runs `clicked` when it printed `default`, the click. When it failed at
/// once with nothing printed, starts `fallback` instead.
fn wait_for_click(
    mut child: Child,
    clicked: impl FnOnce() + Send + 'static,
    fallback: Option<Command>,
) {
    let _ = std::thread::Builder::new()
        .name("notification".into())
        .spawn(move || {
            let started = Instant::now();
            let printed = child.stdout.take().map(|mut out| {
                std::thread::spawn(move || {
                    let mut text = String::new();
                    let _ = out.read_to_string(&mut text);
                    text
                })
            });
            let status = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break Some(status),
                    Ok(None) if started.elapsed() < CLICK_WAIT => {
                        std::thread::sleep(Duration::from_millis(200));
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                }
            };
            let text = printed
                .and_then(|reader| reader.join().ok())
                .unwrap_or_default();
            if text.lines().any(|l| l.trim() == "default") {
                clicked();
            } else if let (Some(status), Some(mut fallback)) = (status, fallback)
                && !status.success()
                && text.is_empty()
                && started.elapsed() < Duration::from_secs(2)
                && let Ok(mut child) = fallback.spawn()
            {
                let _ = child.wait();
            }
        });
}
