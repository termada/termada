//! Program resume (OSC 7577): a program in a pane reports the command that
//! brings it back, and after the machine restarts the pane runs it. A
//! report counts only with a hash over the pane's token, which only the
//! pane's own processes are given, so printed text and remote hosts cannot
//! make one.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use termada_support::sign::sha256_hex;

/// The variable that gives a pane's first process its token.
pub const TOKEN_VAR: &str = "OSC7577_TOKEN";

/// Seconds a report's time may differ from the clock.
const WINDOW_S: u64 = 60;
/// Most elements read from a report's command.
const MAX_ARGS: usize = 64;
/// The keys implemented here, which a report's `need` may name.
const KNOWN: &[&str] = &["pid", "time", "argv", "cwd", "clear", "need"];

/// Seconds since the Unix epoch, the unit of a report's time.
pub fn now_s() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// A new token: 24 random bytes, as 32 characters of `[A-Za-z0-9_-]`.
pub fn new_token() -> io::Result<String> {
    termada_support::sign::random_bytes::<24>().map(|b| URL_SAFE_NO_PAD.encode(b))
}

/// A pane's token, and the command its program reported, as the pane's
/// owner-only file keeps them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    /// The token the pane's program was given.
    pub token: String,
    /// What it reported last, until it clears it or ends on its own.
    #[serde(default)]
    pub record: Option<Record>,
}

/// A command a program reported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// The program to run, then its arguments.
    pub argv: Vec<String>,
    /// The folder it named to run in.
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    /// The process the command brings back.
    pub pid: u32,
    /// The user that process ran as, the only one it may run as again.
    pub uid: u32,
}

/// What `path` holds; `None` when it holds nothing or cannot be read,
/// which is logged.
pub fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "program resume not read");
            return None;
        }
    };
    serde_json::from_str(&text)
        .inspect_err(
            |e| tracing::warn!(path = %path.display(), error = %e, "program resume not read"),
        )
        .ok()
}

/// Writes `value` to `path`, readable by its owner only.
pub fn write(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let text = serde_json::to_string(value).map_err(io::Error::other)?;
    crate::pane_actor::write_private(path, &text)
}

/// What a verified report asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// Resume the owner with this command, in this folder when given.
    Resume {
        argv: Vec<String>,
        cwd: Option<PathBuf>,
    },
    /// Forget the owner's command.
    Clear,
}

/// What a report comes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// It has no effect: its hash is wrong or missing, or its time is
    /// outside the window, so who sent it is unknown.
    Ignored,
    /// It came from a holder of the token but is malformed: its owner's
    /// command, when it names one, is forgotten.
    Rejected { pid: Option<u32> },
    /// It is well formed, from `pid`'s owner at `time`.
    Report { pid: u32, time: u64, ask: Ask },
}

/// Checks the body of an OSC 7577 report against `token` at `now_s`,
/// seconds since the Unix epoch.
pub fn verify(body: &[u8], token: &str, now_s: u64) -> Verdict {
    const MAC: &[u8] = b":mac=";
    let Some(at) = body.windows(MAC.len()).rposition(|w| w == MAC) else {
        return Verdict::Ignored;
    };
    let (signed, mac) = (&body[..at], &body[at + MAC.len()..]);
    let hashed = [signed, b":", token.as_bytes()].concat();
    if !same(sha256_hex(&hashed).as_bytes(), mac) {
        return Verdict::Ignored;
    }
    let Ok(text) = std::str::from_utf8(signed) else {
        return Verdict::Rejected { pid: None };
    };
    let pairs: Vec<Option<(&str, &str)>> = text.split(':').map(pair).collect();
    let value = |key: &str| {
        pairs
            .iter()
            .flatten()
            .find_map(|(k, v)| (*k == key).then_some(*v))
    };
    let Some(time) = value("time").and_then(number) else {
        return Verdict::Ignored;
    };
    if time.abs_diff(now_s) > WINDOW_S {
        return Verdict::Ignored;
    }
    let pid = value("pid")
        .and_then(number)
        .and_then(|p| u32::try_from(p).ok());
    match (pid, ask(&pairs)) {
        (Some(pid), Some(ask)) => Verdict::Report { pid, time, ask },
        _ => Verdict::Rejected { pid },
    }
}

/// The report's request, when every pair is well formed, no key repeats,
/// every key it needs is implemented here, and it has exactly one of a
/// valid command and `clear=1`.
fn ask(pairs: &[Option<(&str, &str)>]) -> Option<Ask> {
    let mut keys = BTreeMap::new();
    for &p in pairs {
        let (key, value) = p?;
        if key == "mac" || keys.insert(key, value).is_some() {
            return None;
        }
    }
    let needs = keys.get("need").map(|n| n.split(','));
    if needs.into_iter().flatten().any(|k| !KNOWN.contains(&k)) {
        return None;
    }
    number(keys.get("pid")?)?;
    match (keys.get("argv"), keys.get("clear")) {
        (Some(argv), None) => Some(Ask::Resume {
            argv: command(argv)?,
            cwd: match keys.get("cwd") {
                Some(cwd) => Some(PathBuf::from(text(cwd).filter(|c| c.starts_with('/'))?)),
                None => None,
            },
        }),
        (None, Some(&"1")) => Some(Ask::Clear),
        _ => None,
    }
}

/// `key=value`, with a key of `[a-z]+` and a value of the allowed set.
fn pair(field: &str) -> Option<(&str, &str)> {
    let (key, value) = field.split_once('=')?;
    let key_ok = !key.is_empty() && key.bytes().all(|b| b.is_ascii_lowercase());
    let value_ok = value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"_.,+/=-".contains(&b));
    (key_ok && value_ok).then_some((key, value))
}

/// `[1-9][0-9]*` that fits.
fn number(value: &str) -> Option<u64> {
    let digits = value.starts_with(|c: char| ('1'..='9').contains(&c))
        && value.bytes().all(|b| b.is_ascii_digit());
    digits.then(|| value.parse().ok()).flatten()
}

/// The command: base64 elements joined by `,`, the first a bare program
/// name or an absolute path.
fn command(value: &str) -> Option<Vec<String>> {
    let argv: Vec<String> = value.split(',').map(text).collect::<Option<_>>()?;
    let program = argv.first()?;
    let named = program.starts_with('/') || !(program.contains('/') || program.starts_with('-'));
    (argv.len() <= MAX_ARGS && !program.is_empty() && named).then_some(argv)
}

/// Standard base64, padded correctly or not at all, of UTF-8 text with no
/// control characters.
fn text(value: &str) -> Option<String> {
    let engine = if value.contains('=') {
        STANDARD
    } else {
        STANDARD_NO_PAD
    };
    let decoded = String::from_utf8(engine.decode(value).ok()?).ok()?;
    (!decoded.chars().any(char::is_control)).then_some(decoded)
}

/// Equal bytes, compared in time that does not depend on where they differ.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The OSC 7577 report, made at `time` and signed with `token`, that
/// `record`'s command brings back its process.
pub fn report(record: &Record, token: &str, time: u64) -> String {
    let argv: Vec<String> = record.argv.iter().map(|a| STANDARD.encode(a)).collect();
    let mut body = format!("pid={}:time={time}:argv={}", record.pid, argv.join(","));
    if let Some(cwd) = &record.cwd {
        body.push_str(&format!(
            ":cwd={}",
            STANDARD.encode(cwd.to_string_lossy().as_bytes())
        ));
    }
    let mac = sha256_hex(format!("{body}:{token}").as_bytes());
    format!("\x1b]7577;{body}:mac={mac}\x1b\\")
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "dummy-token-replace-me";
    const NOW: u64 = 1_795_543_200;

    /// A body with the right mac for its keys.
    fn signed(keys: &str) -> String {
        format!(
            "{keys}:mac={}",
            sha256_hex(format!("{keys}:{TOKEN}").as_bytes())
        )
    }

    #[test]
    fn reads_the_examples_the_protocol_gives() {
        let nvim = b"pid=74877:time=1795543200:argv=bnZpbQ==,LVM=,L2hvbWUvdXNlci8ubG9jYWwvc3RhdGUvbnZpbS9zZXNzaW9ucy84ZjJjMWQudmlt:mac=9dbb99bfb856749a87563839d7ce9062818d78cf25909db93f309e0cd3b1909b";
        assert_eq!(
            verify(nvim, TOKEN, NOW),
            Verdict::Report {
                pid: 74877,
                time: NOW,
                ask: Ask::Resume {
                    argv: vec![
                        "nvim".into(),
                        "-S".into(),
                        "/home/user/.local/state/nvim/sessions/8f2c1d.vim".into()
                    ],
                    cwd: None,
                },
            }
        );
        let clear = b"pid=74877:time=1795543200:clear=1:mac=c30603369f98fef581a4098be889175b0c74f0641e49f8b25f4326cb38f97c93";
        assert!(matches!(
            verify(clear, TOKEN, NOW),
            Verdict::Report {
                ask: Ask::Clear,
                ..
            }
        ));
        let lazygit = b"pid=74877:time=1795543200:argv=bGF6eWdpdA==:cwd=L2hvbWUvdXNlci9zcmMvcHJvamVjdA==:mac=35cb909805c380336efd3689a125acc774a9dec8422a1d21492ebec06ca758e1";
        assert!(matches!(
            verify(lazygit, TOKEN, NOW),
            Verdict::Report { ask: Ask::Resume { cwd: Some(cwd), .. }, .. }
                if cwd == Path::new("/home/user/src/project")
        ));
        let wrapped = b"pid=90412:time=1795543200:argv=cmVzdW1lLXdyYXA=,c3No,ZGV2Ym94:mac=e76149d0ba54a83570ffab0583867dacdfa23928ba9d18604f0badea88b62b65";
        assert!(matches!(
            verify(wrapped, TOKEN, NOW),
            Verdict::Report { pid: 90412, .. }
        ));
    }

    #[test]
    fn ignores_or_rejects_what_the_protocol_says() {
        let t = format!("time={NOW}");
        let ignored = [
            format!("pid=74877:{t}:argv=bnZpbQ==:mac={}", "0".repeat(64)),
            format!("pid=74877:{t}:argv=bnZpbQ=="),
            format!("mac={}:pid=74877:{t}:argv=bnZpbQ==", sha256_hex(b"x")),
            signed("pid=74877:time=1000000000:argv=bnZpbQ=="),
            signed("pid=74877:argv=bnZpbQ=="),
        ];
        for body in ignored {
            assert_eq!(
                verify(body.as_bytes(), TOKEN, NOW),
                Verdict::Ignored,
                "{body}"
            );
        }
        let rejected = [
            signed(&format!("pid=74877:{t}:argv=Li9ydW4uc2g=")),
            signed(&format!("pid=74877:{t}:argv=bnZpbQ==:clear=1")),
            signed(&format!("pid=74877:{t}:argv=bnZpbQ==:cwd=cHJvamVjdA==")),
            signed(&format!("pid=74877:{t}:argv=bnZpbQ==:need=later")),
        ];
        for body in rejected {
            assert_eq!(
                verify(body.as_bytes(), TOKEN, NOW),
                Verdict::Rejected { pid: Some(74877) },
                "{body}"
            );
        }
        let wrong_token = signed(&format!("pid=74877:{t}:argv=bnZpbQ=="));
        assert_eq!(
            verify(wrong_token.as_bytes(), "another-token-entirely", NOW),
            Verdict::Ignored
        );
    }
}
