//! Full conversation text for handoffs. The chat index keeps previews and can
//! discard long replies, so this reads the agent's own saved conversation.
//! `transcripts/<agent>.toml` says where an agent keeps it and which fields
//! hold who spoke and what they said. One reader serves them all.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Read};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::head;
use crate::saved::{self, Saved};

const PAGE_BYTES: usize = 16 * 1024;
const PAGE_MESSAGES: usize = 128;
const RECORD_LIMIT: u64 = 32 * 1024 * 1024;

const FORMATS: [(&str, &str); 13] = [
    ("agy", include_str!("../../transcripts/agy.toml")),
    ("claude", include_str!("../../transcripts/claude.toml")),
    ("codex", include_str!("../../transcripts/codex.toml")),
    ("copilot", include_str!("../../transcripts/copilot.toml")),
    ("droid", include_str!("../../transcripts/droid.toml")),
    ("hermes", include_str!("../../transcripts/hermes.toml")),
    ("kilo", include_str!("../../transcripts/kilo.toml")),
    (
        "mastracode",
        include_str!("../../transcripts/mastracode.toml"),
    ),
    ("omp", include_str!("../../transcripts/omp.toml")),
    ("opencode", include_str!("../../transcripts/opencode.toml")),
    ("pi", include_str!("../../transcripts/pi.toml")),
    ("qodercli", include_str!("../../transcripts/qodercli.toml")),
    ("qwen", include_str!("../../transcripts/qwen.toml")),
];

/// How one agent saves its conversations.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Format {
    /// The variable that moves the agent's folder.
    home: Option<String>,
    /// That folder under `HOME` when nothing moved it.
    folder: PathBuf,
    /// That folder on macOS, where the agent keeps it somewhere else.
    folder_macos: Option<PathBuf>,
    /// The conversation's file in that folder. `*` stands for any text within
    /// one name and `{id}` for the conversation.
    file: String,
    /// How a user message starts when the agent wrote it, not the user.
    #[serde(default)]
    context: Vec<String>,
    /// The tag around what the user typed, when the agent adds more to it.
    prompt_tag: Option<String>,
    store: Store,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Store {
    /// A file with one JSON record per line.
    Lines(Lines),
    /// A `SQLite` query for a conversation's roles and texts, oldest first.
    Query(String),
}

/// JSON pointers into a record. Records without a user or assistant role are
/// not messages.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Lines {
    role: String,
    /// Text, or a list of blocks of which only the text ones are read.
    content: String,
    /// What the role field says for "user" and "assistant", if not that.
    #[serde(default)]
    roles: BTreeMap<String, String>,
    /// Values a message's fields must have.
    #[serde(default)]
    only: BTreeMap<String, Vec<String>>,
    /// Values a message's fields must have when it has the fields. With no
    /// values, a message has no such field.
    #[serde(default)]
    if_present: BTreeMap<String, Vec<String>>,
    /// Fields that are true on records that are not messages.
    #[serde(default)]
    skip_if: Vec<String>,
}

impl Format {
    /// How `agent` saves its conversations, when Termada can read them whole.
    pub fn of(agent: &str) -> Option<Self> {
        let (_, text) = FORMATS.iter().find(|(id, _)| *id == agent)?;
        toml::from_str(text).ok()
    }

    /// The agents whose whole conversations Termada reads.
    pub fn agents() -> impl Iterator<Item = &'static str> {
        FORMATS.iter().map(|(id, _)| *id)
    }

    /// Where conversation `id` is saved: the file the agent `reported`, else
    /// the one in its folder as the environment `var` reads names it.
    pub fn locate(
        &self,
        reported: Option<&Path>,
        id: &str,
        var: impl Fn(&str) -> Option<OsString>,
    ) -> Option<PathBuf> {
        if let Some(path) = reported.filter(|p| saved::exists(p)) {
            return Some(saved::plain(path));
        }
        // The ID becomes part of a path, so it must not lead anywhere else.
        if id.is_empty() || id.contains(['/', '\\', '*']) {
            return None;
        }
        let set = |name: &str| var(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        let folder = self
            .folder_macos
            .as_ref()
            .filter(|_| cfg!(target_os = "macos"))
            .unwrap_or(&self.folder);
        let home = self
            .home
            .as_deref()
            .and_then(set)
            .or_else(|| set("HOME").map(|h| h.join(folder)))?;
        let names: Vec<String> = self
            .file
            .split('/')
            .map(|n| n.replace("{id}", id))
            .collect();
        find(&home, &names)
    }

    fn message(&self, role: Option<&str>, text: Option<String>) -> Option<Message> {
        let role = match role? {
            "user" => "user",
            "assistant" => "assistant",
            _ => return None,
        };
        let text = match &self.prompt_tag {
            Some(tag) if role == "user" => inside(&text?, tag),
            _ => text?,
        };
        if text.trim().is_empty() {
            return None;
        }
        // Preserve real prompts that happen to start with markup, including
        // HTML and code examples.
        let start = text.trim_start();
        let own = role == "user" && self.context.iter().any(|c| start.starts_with(c.as_str()));
        (!own).then_some(Message {
            role,
            text,
            continued: false,
        })
    }
}

/// What `tag` surrounds in `text`, or all of it without the tag.
fn inside(text: &str, tag: &str) -> String {
    text.split_once(&format!("<{tag}>"))
        .and_then(|(_, rest)| rest.split_once(&format!("</{tag}>")))
        .map_or(text, |(typed, _)| typed.trim())
        .to_owned()
}

/// The newest file whose folders and name match `names`.
fn find(dir: &Path, names: &[String]) -> Option<PathBuf> {
    let (name, rest) = names.split_first()?;
    let Some((start, end)) = name.split_once('*') else {
        let path = dir.join(name);
        return if rest.is_empty() {
            saved::exists(&path).then_some(path)
        } else {
            find(&path, rest)
        };
    };
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| saved::plain(&e.path()))
        .filter(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                n.len() >= start.len() + end.len() && n.starts_with(start) && n.ends_with(end)
            })
        })
        .collect();
    found.sort_unstable_by(|a, b| b.cmp(a));
    found.into_iter().find_map(|path| {
        if rest.is_empty() {
            saved::exists(&path).then_some(path)
        } else {
            find(&path, rest)
        }
    })
}

impl Lines {
    /// Who spoke and what they said, when `record` is a message.
    fn read<'a>(&'a self, record: &'a Value) -> Option<(&'a str, String)> {
        let text_at = |at: &str| record.pointer(at).and_then(Value::as_str);
        let listed = |at: &str, values: &[String]| {
            text_at(at).is_some_and(|v| values.iter().any(|known| known == v))
        };
        let message = self.only.iter().all(|(at, values)| listed(at, values))
            && self.if_present.iter().all(|(at, values)| {
                record.pointer(at).is_none_or(Value::is_null) || listed(at, values)
            })
            && !self
                .skip_if
                .iter()
                .any(|at| record.pointer(at).and_then(Value::as_bool) == Some(true));
        if !message {
            return None;
        }
        let role = text_at(&self.role)?;
        let role = if self.roles.is_empty() {
            role
        } else {
            self.roles.get(role)?
        };
        Some((role, text(record.pointer(&self.content)?)?))
    }
}

/// The text of a message's content. Tool calls, their results, images and
/// private reasoning have other block types or are marked as thoughts.
fn text(content: &Value) -> Option<String> {
    match content {
        Value::String(text) => Some(text.clone()),
        Value::Array(blocks) => {
            let texts: Vec<&str> = blocks
                .iter()
                .filter(|b| {
                    let kind = b.get("type").and_then(Value::as_str);
                    matches!(kind, None | Some("text" | "input_text" | "output_text"))
                        && b.get("thought").and_then(Value::as_bool) != Some(true)
                })
                .filter_map(|b| b.get("text")?.as_str())
                .collect();
            (!texts.is_empty()).then(|| texts.join("\n"))
        }
        _ => None,
    }
}

/// A user or assistant message. Very long messages span several pages.
#[derive(Debug, Serialize)]
pub struct Message {
    /// Who spoke.
    pub role: &'static str,
    /// The complete text or this page's portion.
    pub text: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    /// Continues a message from a previous page.
    pub continued: bool,
}

fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

/// A bounded page and the cursor for the next one, if any.
#[derive(Debug)]
pub struct Page {
    /// Text in transcript order, with roles.
    pub messages: Vec<Message>,
    /// Where the next page starts: a position in the transcript and, for a
    /// long message, within its text.
    pub next: Option<String>,
}

#[derive(Debug)]
enum Source {
    Lines(Saved, Lines),
    Query(Connection, String, String),
}

/// An opened conversation. Positions in it are bytes of a file or rows of a
/// database, and only ever go up as the conversation grows.
#[derive(Debug)]
pub struct Transcript {
    format: Format,
    source: Source,
}

impl Transcript {
    /// Open `agent`'s conversation `id`, saved at `path`.
    pub fn open(agent: &str, path: &Path, id: &str) -> io::Result<Self> {
        let format = Format::of(agent)
            .ok_or_else(|| invalid(&format!("Termada cannot read {agent}'s conversations")))?;
        let source = match &format.store {
            Store::Lines(lines) => {
                // The conversation's own file or folder ends in its ID.
                let named = !id.is_empty()
                    && path
                        .with_extension("")
                        .iter()
                        .any(|name| name.to_str().is_some_and(|n| n.ends_with(id)));
                if !named {
                    return Err(invalid(
                        "the transcript does not match the reported conversation",
                    ));
                }
                Source::Lines(Saved::open(path)?, lines.clone())
            }
            Store::Query(query) => {
                let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
                let db = Connection::open_with_flags(path, flags).map_err(io::Error::other)?;
                Source::Query(db, query.trim().to_owned(), id.to_owned())
            }
        };
        Ok(Self { format, source })
    }

    /// Where the conversation ends now.
    pub fn end(&mut self) -> io::Result<u64> {
        match &mut self.source {
            Source::Lines(file, _) => file.text_len(),
            Source::Query(db, query, id) => db
                .query_row(&format!("SELECT count(*) FROM ({query})"), [&*id], |r| {
                    r.get(0)
                })
                .map_err(io::Error::other),
        }
    }

    /// Shows `each` every record from `at` to `end` and where the next one
    /// starts, until it breaks.
    fn records(
        &mut self,
        mut at: u64,
        end: u64,
        mut each: impl FnMut(u64, Option<Message>) -> io::Result<ControlFlow<()>>,
    ) -> io::Result<()> {
        let format = &self.format;
        match &mut self.source {
            Source::Lines(file, lines) => {
                let text = file
                    .text_from(at)?
                    .ok_or_else(|| invalid("the saved conversation got shorter"))?;
                let mut reader = BufReader::new(text.take(end - at));
                let mut line = String::new();
                while at < end {
                    line.clear();
                    let n = reader.by_ref().take(RECORD_LIMIT).read_line(&mut line)?;
                    if !line.ends_with('\n') {
                        return Err(invalid(
                            "a transcript record is incomplete or over 32 MiB. Check the saved conversation",
                        ));
                    }
                    let record: Value = serde_json::from_str(&line).map_err(|e| {
                        invalid(&format!("cannot read transcript record at byte {at}: {e}"))
                    })?;
                    at += n as u64;
                    let message = lines
                        .read(&record)
                        .and_then(|(role, text)| format.message(Some(role), Some(text)));
                    if each(at, message)?.is_break() {
                        break;
                    }
                }
            }
            Source::Query(db, query, id) => {
                let mut rows = db
                    .prepare(&format!("{query} LIMIT ?2 OFFSET ?3"))
                    .map_err(io::Error::other)?;
                let mut rows = rows
                    .query(params![&*id, end - at, at])
                    .map_err(io::Error::other)?;
                while let Some(row) = rows.next().map_err(io::Error::other)? {
                    let role: Option<String> = row.get(0).map_err(io::Error::other)?;
                    let text: Option<String> = row.get(1).map_err(io::Error::other)?;
                    at += 1;
                    if each(at, format.message(role.as_deref(), text))?.is_break() {
                        break;
                    }
                }
            }
        }
        Ok(())
    }
}

/// Reads all of `transcript` before `end`, so that no agent is asked to take
/// over a conversation that turns out unreadable halfway.
pub fn check(transcript: &mut Transcript, end: u64) -> io::Result<()> {
    let mut spoken = false;
    transcript.records(0, end, |_, message| {
        spoken |= message.is_some();
        Ok(ControlFlow::Continue(()))
    })?;
    if spoken {
        Ok(())
    } else {
        Err(invalid("no conversation text has been saved yet"))
    }
}

/// The page of `transcript` at `cursor`, or the first; nothing from `to` on
/// is part of it.
pub fn page(transcript: &mut Transcript, to: u64, cursor: Option<&str>) -> io::Result<Page> {
    let bad = || invalid("invalid cursor. Start reading again without one");
    let (at, skip) = match cursor {
        None => (0, 0),
        Some(cursor) => cursor
            .split_once(':')
            .and_then(|(at, skip)| Some((at.parse().ok()?, skip.parse().ok()?)))
            .ok_or_else(bad)?,
    };
    if to > transcript.end()? {
        return Err(invalid(
            "the saved conversation got shorter since the handoff",
        ));
    }
    if at > to {
        return Err(bad());
    }
    let mut next: (u64, usize) = (at, skip);
    let mut left = PAGE_BYTES;
    let mut messages = Vec::new();
    transcript.records(at, to, |end, message| {
        if left == 0 || messages.len() >= PAGE_MESSAGES {
            return Ok(ControlFlow::Break(()));
        }
        if let Some(message) = message {
            let rest = message.text.get(next.1..).ok_or_else(bad)?;
            let portion = head(rest, left);
            if portion.is_empty() {
                return Ok(ControlFlow::Break(()));
            }
            messages.push(Message {
                role: message.role,
                text: portion.to_owned(),
                continued: next.1 != 0,
            });
            left -= portion.len();
            if portion.len() < rest.len() {
                next.1 += portion.len();
                return Ok(ControlFlow::Break(()));
            }
        }
        next = (end, 0);
        Ok(ControlFlow::Continue(()))
    })?;
    Ok(Page {
        messages,
        next: (next.0 < to).then(|| format!("{}:{}", next.0, next.1)),
    })
}
