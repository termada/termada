//! The user's messages in an agent's chat, for the minimap beside its pane
//! and the phone's "This chat" list. Agents that draw full
//! screen keep no terminal history, so the messages come from the
//! agent's transcript: the session's own path when a hook reported it,
//! else the file named after its conversation ID in the agent's home, as
//! the environment the agent runs with names it.
//! Each transcript is read from where the last read stopped.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use termada_agents::Environment;
use termada_agents::chat::{Kind, Reader};
use termada_agents::saved::{self, Saved, Size};
use termada_proto::{ChatMessage, Session};

/// How long a conversation whose transcript was not found waits before
/// it is looked for again.
const MISS_KEPT: Duration = Duration::from_secs(30);

/// Bytes read from a transcript at a time.
const CHUNK: usize = 1 << 20;

/// Transcripts found and read so far.
#[derive(Debug, Default)]
pub struct Chats {
    pub(crate) seen: Mutex<Seen>,
    /// Held while every transcript is read for the session tools, with
    /// what is not kept yet.
    pub(crate) refreshing: Mutex<Saves>,
    /// The file the transcripts read are kept in between daemon starts.
    pub(crate) kept_in: Option<PathBuf>,
}

/// Whether the transcripts read have changed since they were last kept,
/// and when that was.
#[derive(Debug, Default)]
pub(crate) struct Saves {
    pub(crate) unsaved: bool,
    pub(crate) at: Option<Instant>,
}

#[derive(Debug, Default)]
pub(crate) struct Seen {
    /// Conversation to transcript, or when it was last looked for in vain.
    found: HashMap<(Kind, String), Result<PathBuf, Instant>>,
    /// Transcript to what was read of it, each locked on its own so a long
    /// read holds up no other.
    pub(crate) read: HashMap<PathBuf, Arc<Mutex<Transcript>>>,
}

/// What was read of one transcript.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Transcript {
    /// The bytes of its text read.
    pub(crate) offset: u64,
    /// The size of the compressed file it was last read from.
    #[serde(default)]
    packed: Option<u64>,
    pub(crate) reader: Reader,
}

impl Transcript {
    /// Reads what `path` gained since the last read, if it is still there;
    /// true when that changed what is known of it.
    pub(crate) fn catch_up(&mut self, path: &Path) -> bool {
        let before = (self.offset, self.packed);
        if let Err(e) = self.read_on(path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(path = %path.display(), error = %e, "cannot read the transcript");
        }
        (self.offset, self.packed) != before
    }

    fn read_on(&mut self, path: &Path) -> std::io::Result<()> {
        let (packed, nothing_new) = match saved::size(path)? {
            Size::Plain(bytes) => (None, bytes == self.offset),
            Size::Packed(bytes) => (Some(bytes), self.packed == Some(bytes)),
        };
        // Noted before reading, so a damaged file is not read at every search.
        self.packed = packed;
        if nothing_new {
            return Ok(());
        }
        let mut file = Saved::open(path)?;
        let Some(mut text) = file.text_from(self.offset)? else {
            // Shorter than what was read of it, so it was replaced.
            *self = Self::new(self.reader.kind());
            return self.read_on(path);
        };
        let mut buf = vec![0; CHUNK];
        loop {
            let n = text.read(&mut buf)?;
            if n == 0 {
                return Ok(());
            }
            self.reader.feed(&buf[..n]);
            self.offset += n as u64;
        }
    }

    fn new(kind: Kind) -> Self {
        Self {
            offset: 0,
            packed: None,
            reader: Reader::new(kind),
        }
    }
}

impl Seen {
    /// The read of `path`, a transcript of `kind`'s, new when none was.
    pub(crate) fn entry(&mut self, path: &Path, kind: Kind) -> Arc<Mutex<Transcript>> {
        self.read
            .entry(path.to_path_buf())
            .or_insert_with(|| Arc::new(Mutex::new(Transcript::new(kind))))
            .clone()
    }
}

/// `mutex` locked, whether or not a thread panicked holding it.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Chats {
    /// The transcripts read, kept in `file` between daemon starts, with
    /// what the file already holds.
    pub fn kept_in(file: PathBuf) -> Self {
        let read = crate::conversations::load(&file);
        Self {
            seen: Mutex::new(Seen {
                found: HashMap::new(),
                read,
            }),
            refreshing: Mutex::default(),
            kept_in: Some(file),
        }
    }

    /// The messages in `session`'s chat, oldest first; empty when its
    /// agent keeps no transcript Termada reads or none is found. `env`
    /// reads the environment the agent runs with, when it must be looked
    /// for; the daemon's serves when that is unread. Blocks on file reads.
    pub fn messages(
        &self,
        session: &Session,
        env: impl FnOnce() -> Option<Environment>,
    ) -> Vec<ChatMessage> {
        let Some(kind) = session.agent.as_deref().and_then(Kind::of) else {
            return Vec::new();
        };
        let (entry, path) = {
            let mut seen = lock(&self.seen);
            let Some(path) = transcript(&mut seen, kind, session, env) else {
                return Vec::new();
            };
            (seen.entry(&path, kind), path)
        };
        let mut read = lock(&entry);
        read.catch_up(&path);
        read.reader.chat()
    }
}

/// True when `session`'s agent saved its conversation where an agent
/// started with the environment `var` reads finds it, or keeps one
/// Termada does not read. Blocks on file reads.
pub fn saved(session: &Session, var: impl Fn(&str) -> Option<OsString>) -> bool {
    session.agent.as_deref().and_then(Kind::of).is_none() || saved_at(session, var).is_some()
}

/// Where `session`'s agent saved its conversation, as [`saved`] finds
/// it. Blocks on file reads.
pub fn saved_at(session: &Session, var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let kind = session.agent.as_deref().and_then(Kind::of)?;
    reported(session).or_else(|| find(kind, session.agent_session_id.as_deref()?, var))
}

/// The transcript a hook reported for `session`, when it is there.
fn reported(session: &Session) -> Option<PathBuf> {
    let path = session.agent_session_path.as_deref()?;
    saved::exists(path).then(|| saved::plain(path))
}

/// The transcript of conversation `id` in the agent's home, as the
/// environment `var` reads names it.
fn find(kind: Kind, id: &str, var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let (name, default) = kind.home_var();
    kind.find(&home(var, name, default)?, id)
}

/// The home `session`'s agent keeps its conversations in, read off the
/// transcript a hook reported, when an agent started with the environment
/// `var` reads would look elsewhere: the variable naming that home, and
/// the home. Blocks on file reads.
pub fn home_elsewhere(
    session: &Session,
    var: impl Fn(&str) -> Option<OsString>,
) -> Option<(&'static str, PathBuf)> {
    let kind = session.agent.as_deref().and_then(Kind::of)?;
    let own = kind.home_of(&reported(session)?)?;
    let (name, default) = kind.home_var();
    let same = |a: &Path, b: &Path| {
        termada_support::fs::canonical(a)
            .ok()
            .zip(termada_support::fs::canonical(b).ok())
            .is_some_and(|(a, b)| a == b)
    };
    let looked_in = home(var, name, default);
    (!looked_in.is_some_and(|h| same(&h, &own))).then_some((name, own))
}

/// `session`'s transcript: the path a hook reported, else the one found
/// by its conversation ID in the home the environment `env` reads names.
fn transcript(
    seen: &mut Seen,
    kind: Kind,
    session: &Session,
    env: impl FnOnce() -> Option<Environment>,
) -> Option<PathBuf> {
    if let Some(path) = reported(session) {
        return Some(path);
    }
    let id = session.agent_session_id.clone()?;
    let key = (kind, id);
    match seen.found.get(&key) {
        Some(Ok(path)) if saved::exists(path) => return Some(path.clone()),
        Some(Err(at)) if at.elapsed() < MISS_KEPT => return None,
        _ => {}
    }
    let env = env();
    let found = find(kind, &key.1, crate::restart::var_in(env.as_ref()));
    seen.found
        .insert(key, found.clone().ok_or_else(Instant::now));
    found
}

/// The agent's home: `$name`, else `~/default`, as `var` reads them.
fn home(var: impl Fn(&str) -> Option<OsString>, name: &str, default: &str) -> Option<PathBuf> {
    var(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| var("HOME").map(|h| PathBuf::from(h).join(default)))
}
