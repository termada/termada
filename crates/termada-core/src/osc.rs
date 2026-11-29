//! Passive OSC capture from a pane's output: the window title (OSC 0 and 2),
//! progress (OSC 9), program status (OSC 7501) and program resume (OSC
//! 7577), which libghostty does not expose. Nothing here changes what the terminal draws.
//!
//! Adapted from Herdr's `src/pane/osc.rs` (Copyright Herdr contributors,
//! Apache-2.0; see NOTICE).

use std::path::PathBuf;

use base64::Engine;
use termada_proto::AgentState;

/// The answer to `OSC 7501 ; ?`, which a program sends to learn the terminal
/// reads its status.
pub const STATUS_ANSWER: &[u8] =
    b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\";
/// Longest program name kept from a status report.
const MAX_APP_CHARS: usize = 64;

/// Longest title or progress text kept. Titles are untrusted program output.
const MAX_CHARS: usize = 256;
/// Longest OSC body collected; longer ones are discarded.
const MAX_BODY_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum State {
    #[default]
    Ground,
    Escape,
    Body,
    BodyEscape,
    Ignoring,
    IgnoringEscape,
    Discarding,
    DiscardingEscape,
}

/// Collects complete OSC bodies from a byte stream split at any point.
#[derive(Debug, Default)]
struct Collector {
    state: State,
    body: Vec<u8>,
}

impl Collector {
    fn observe(&mut self, bytes: &[u8], mut receive: impl FnMut(&[u8])) {
        let mut i = 0;
        while i < bytes.len() {
            if matches!(self.state, State::Ground | State::Ignoring) {
                let Some(offset) = bytes[i..].iter().position(|&b| b == 0x1b) else {
                    return;
                };
                i += offset;
            }
            let byte = bytes[i];
            i += 1;
            self.state = match (self.state, byte) {
                (State::Ground, 0x1b) => State::Escape,
                (State::Ground, _) => State::Ground,
                (State::Escape, b']') => {
                    self.body.clear();
                    State::Body
                }
                (State::Escape, 0x1b) => State::Escape,
                // DCS, APC, PM, and SOS strings may contain ESC ] that is not an OSC.
                (State::Escape, b'P' | b'_' | b'^' | b'X') => State::Ignoring,
                (State::Escape, _) => State::Ground,
                (State::Body, 0x07) => self.finish(&mut receive),
                (State::Body, 0x1b) => State::BodyEscape,
                (State::Body, b) => self.push(&[b]),
                (State::BodyEscape, b'\\') => self.finish(&mut receive),
                (State::BodyEscape, 0x07) => match self.push(&[0x1b]) {
                    State::Body => self.finish(&mut receive),
                    other => other,
                },
                (State::BodyEscape, 0x1b) => match self.push(&[0x1b]) {
                    State::Body => State::BodyEscape,
                    other => other,
                },
                (State::BodyEscape, b) => self.push(&[0x1b, b]),
                (State::Ignoring, 0x1b) => State::IgnoringEscape,
                (State::Ignoring, _) => State::Ignoring,
                (State::IgnoringEscape, b'\\') => State::Ground,
                (State::IgnoringEscape, 0x1b) => State::IgnoringEscape,
                (State::IgnoringEscape, _) => State::Ignoring,
                (State::Discarding, 0x07) => State::Ground,
                (State::Discarding, 0x1b) => State::DiscardingEscape,
                (State::Discarding, _) => State::Discarding,
                (State::DiscardingEscape, b'\\') => State::Ground,
                (State::DiscardingEscape, 0x1b) => State::DiscardingEscape,
                (State::DiscardingEscape, _) => State::Discarding,
            };
        }
    }

    fn push(&mut self, bytes: &[u8]) -> State {
        self.body.extend_from_slice(bytes);
        if self.body.len() > MAX_BODY_BYTES {
            self.body.clear();
            State::Discarding
        } else {
            State::Body
        }
    }

    fn finish(&mut self, receive: &mut impl FnMut(&[u8])) -> State {
        receive(&self.body);
        self.body.clear();
        State::Ground
    }
}

/// What a program last said about itself through OSC 7501.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProgramStatus {
    /// Its state, with its name and message when it gave them.
    Reported {
        state: AgentState,
        app: Option<String>,
        message: Option<String>,
    },
    /// It no longer reports.
    Cleared,
}

/// The latest title, progress and status a pane's program set.
#[derive(Debug, Default)]
pub struct OscTracker {
    collector: Collector,
    title: Option<String>,
    progress: Option<String>,
    status: Option<ProgramStatus>,
    status_asked: bool,
    /// OSC 7577 bodies not taken yet, in the order they came.
    resume_reports: Vec<Vec<u8>>,
}

impl OscTracker {
    /// Feeds output; true when the title changed.
    pub fn observe(&mut self, bytes: &[u8]) -> bool {
        let Self {
            collector,
            title,
            progress,
            status,
            status_asked,
            resume_reports,
        } = self;
        let mut changed = false;
        collector.observe(bytes, |body| {
            let Some(sep) = body.iter().position(|&b| b == b';') else {
                return;
            };
            let (command, payload) = (&body[..sep], &body[sep + 1..]);
            match command {
                b"0" | b"2" => {
                    let text = sanitize(payload);
                    let next = (!text.is_empty()).then_some(text);
                    changed |= *title != next;
                    *title = next;
                }
                b"9" => *progress = Some(sanitize(payload)),
                b"7501" if payload.first() == Some(&b'?') => *status_asked = true,
                b"7501" => {
                    if let Some(report) = parse_status(payload) {
                        *status = Some(report);
                    }
                }
                b"7577" => resume_reports.push(payload.to_vec()),
                _ => {}
            }
        });
        changed
    }

    /// The window title, if one is set.
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// The last progress report, if one was sent.
    pub fn progress(&self) -> Option<&str> {
        self.progress.as_deref()
    }

    /// The newest status report not taken yet.
    pub fn take_status(&mut self) -> Option<ProgramStatus> {
        self.status.take()
    }

    /// The OSC 7577 reports sent since last called.
    pub fn take_resume_reports(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.resume_reports)
    }

    /// Whether the program asked if its status is read, since last called.
    pub fn take_status_query(&mut self) -> bool {
        std::mem::take(&mut self.status_asked)
    }
}

/// Reads a report's `key=value` fields, separated by `:`. Records with an
/// `id` describe a program's sub-tasks and are not read.
fn parse_status(payload: &[u8]) -> Option<ProgramStatus> {
    let text = std::str::from_utf8(payload).ok()?;
    let field = |key: &str| {
        text.split(':')
            .find_map(|f| f.strip_prefix(key)?.strip_prefix('='))
            .filter(|value| !value.is_empty())
    };
    if field("id").is_some() {
        return None;
    }
    let state = match field("state")? {
        "clear" => return Some(ProgramStatus::Cleared),
        "idle" | "done" => AgentState::Idle,
        "working" => AgentState::Working,
        "blocked" => AgentState::Blocked,
        "error" => AgentState::Failed,
        _ => return None,
    };
    let app = field("app")
        .filter(|a| {
            a.chars().count() <= MAX_APP_CHARS
                && a.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        })
        .map(str::to_owned);
    let message = field("msg")
        .and_then(|m| base64::engine::general_purpose::STANDARD.decode(m).ok())
        .map(|m| sanitize(&m))
        .filter(|m| !m.is_empty());
    Some(ProgramStatus::Reported {
        state,
        app,
        message,
    })
}

fn sanitize(payload: &[u8]) -> String {
    String::from_utf8_lossy(payload)
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_CHARS)
        .collect()
}

/// Reads a working directory reported by OSC 7 (`file://host/path`) or as a
/// plain path. A `file://` URI naming another host is ignored.
pub fn parse_reported_cwd(value: &[u8]) -> Option<PathBuf> {
    let value = std::str::from_utf8(value).ok()?.trim();
    if let Some(rest) = value.strip_prefix("file://") {
        let path = if rest.starts_with('/') {
            rest
        } else {
            let slash = rest.find('/')?;
            let host = &rest[..slash];
            if !(host.is_empty() || host.eq_ignore_ascii_case("localhost") || is_this_host(host)) {
                return None;
            }
            &rest[slash..]
        };
        return percent_decode(path).map(PathBuf::from);
    }
    let path = value.trim_matches('"');
    (!path.is_empty()).then(|| PathBuf::from(path))
}

/// Whether `host` names this machine, as the kernel's node name does.
/// macOS has no `/etc/hostname`, and a daemon need not inherit
/// `HOSTNAME`, so neither is asked.
fn is_this_host(host: &str) -> bool {
    termada_support::process::node_name().is_some_and(|name| name.eq_ignore_ascii_case(host))
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_split_across_reads_and_cleared_by_empty() {
        let mut t = OscTracker::default();
        assert!(!t.observe(b"\x1b]0;hal"));
        assert!(t.observe(b"lo\x07rest"));
        assert_eq!(t.title(), Some("hallo"));
        assert!(t.observe(b"\x1b]2;\x1b\\"));
        assert_eq!(t.title(), None);
    }

    #[test]
    fn osc_inside_dcs_is_ignored() {
        let mut t = OscTracker::default();
        t.observe(b"\x1bP\x1b]0;fake\x07\x1b\\");
        assert_eq!(t.title(), None);
    }

    #[test]
    fn cwd_from_file_uri() {
        assert_eq!(
            parse_reported_cwd(b"file://localhost/srv/my%20dir"),
            Some(PathBuf::from("/srv/my dir"))
        );
        assert_eq!(parse_reported_cwd(b"file://elsewhere.example/x"), None);
    }

    /// Regression: this machine's own name was looked up in `HOSTNAME` or
    /// `/etc/hostname`, which macOS lacks, so every folder a shell there
    /// reported was ignored.
    #[test]
    fn cwd_from_a_uri_naming_this_machine() {
        let name = termada_support::process::node_name().unwrap();
        let uri = format!("file://{name}/srv/app");
        assert_eq!(
            parse_reported_cwd(uri.as_bytes()),
            Some(PathBuf::from("/srv/app"))
        );
    }
}
