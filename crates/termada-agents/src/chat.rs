//! The user's messages in an agent's transcript, each with the agent's
//! last reply of that turn, read as the transcript grows.
//!
//! Claude Code writes one JSON record a line: the user's prompts are
//! `type: "user"` records whose content is text, not tool results, not
//! the agent's own notes (`isMeta`), and not a subagent's (`isSidechain`).
//! A compact summary marks the messages before it as compacted: Claude's
//! screen no longer shows them, but the list keeps them.
//! Codex writes `response_item` records: the user's are `role: "user"`
//! messages, less the context Codex adds itself, which starts with `<` or
//! `# AGENTS.md`.

pub mod transcript;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use termada_proto::ChatMessage;

use crate::saved;

/// The most of a prompt a chat shows: enough to show and to match on
/// screen.
const PROMPT_SHOWN: usize = 500;
/// The most of a reply a chat shows, for a preview.
const REPLY_SHOWN: usize = 400;
/// The most messages a chat shows, the newest: windows ask for the whole
/// list every few seconds.
const MESSAGES_SHOWN: usize = 100;
/// The most characters of one prompt or reply kept: a pasted log can run
/// to megabytes.
const TEXT_KEPT: usize = 64 * 1024;
/// The most bytes kept of everything an agent wrote in one turn.
const SAID_KEPT: usize = 4 * TEXT_KEPT;

/// Which agent wrote the transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Kind {
    /// Claude Code.
    Claude,
    /// Codex.
    Codex,
}

impl Kind {
    /// Every agent whose transcripts Termada reads.
    pub const ALL: [Self; 2] = [Self::Claude, Self::Codex];

    /// The kind for an agent's manifest ID, when Termada reads its
    /// transcripts.
    pub fn of(agent: &str) -> Option<Self> {
        match agent {
            "claude" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            _ => None,
        }
    }

    /// The agent's manifest ID.
    pub fn agent(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    /// The transcript of every conversation under the agent's `home`, a
    /// subagent's left out.
    pub fn transcripts(self, home: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        match self {
            Self::Claude => {
                for project in dirs(&home.join("projects")) {
                    out.extend(jsonl(&project));
                }
            }
            Self::Codex => {
                for year in dirs(&home.join("sessions")) {
                    for month in dirs(&year) {
                        for day in dirs(&month) {
                            out.extend(jsonl(&day));
                        }
                    }
                }
                out.extend(jsonl(&home.join("archived_sessions")));
            }
        }
        out
    }

    /// The conversation ID a transcript's file name carries.
    pub fn id_of(self, transcript: &Path) -> Option<String> {
        let stem = transcript.file_stem()?.to_str()?;
        match self {
            Self::Claude => Some(stem.to_owned()),
            // `rollout-<time>-<id>`, the ID a UUID.
            Self::Codex => {
                let at = stem.len().checked_sub(UUID_LEN)?;
                (stem.get(..at)?.ends_with('-')).then(|| stem[at..].to_owned())
            }
        }
    }

    /// The agent home a transcript is in, as [`Kind::transcripts`] lists
    /// them.
    pub fn home_of(self, transcript: &Path) -> Option<PathBuf> {
        let named = |dir: &Path, name: &str| dir.file_name().is_some_and(|n| n == name);
        let parent = transcript.parent()?;
        let top = match self {
            Self::Claude => parent.parent().filter(|d| named(d, "projects"))?,
            Self::Codex if named(parent, "archived_sessions") => parent,
            Self::Codex => transcript
                .ancestors()
                .nth(4)
                .filter(|d| named(d, "sessions"))?,
        };
        top.parent().map(Path::to_path_buf)
    }

    /// The variable naming the agent's home, and the folder under `HOME`
    /// it defaults to.
    pub fn home_var(self) -> (&'static str, &'static str) {
        match self {
            Self::Claude => ("CLAUDE_CONFIG_DIR", ".claude"),
            Self::Codex => ("CODEX_HOME", ".codex"),
        }
    }

    /// The transcript of conversation `id` under the agent's `home`.
    pub fn find(self, home: &Path, id: &str) -> Option<PathBuf> {
        match self {
            Self::Claude => find_claude(home, id),
            Self::Codex => find_codex(home, id),
        }
    }
}

/// How long a UUID is, written out.
const UUID_LEN: usize = 36;

/// The folders in `dir`.
fn dirs(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|d| {
            d.flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .map(|e| e.path())
                .collect()
        })
        .unwrap_or_default()
}

/// The `.jsonl` files in `dir`, by their plain names.
fn jsonl(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|d| {
            d.flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .map(|e| saved::plain(&e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
                .collect()
        })
        .unwrap_or_default()
}

/// Claude keeps `projects/<folder>/<id>.jsonl`.
fn find_claude(home: &Path, id: &str) -> Option<PathBuf> {
    let name = format!("{id}.jsonl");
    std::fs::read_dir(home.join("projects"))
        .ok()?
        .flatten()
        .map(|dir| dir.path().join(&name))
        .find(|path| path.is_file())
}

/// Codex keeps `sessions/<year>/<month>/<day>/rollout-<time>-<id>.jsonl`,
/// compressed or not; the newest days are looked at first.
fn find_codex(home: &Path, id: &str) -> Option<PathBuf> {
    let suffix = format!("-{id}.jsonl");
    let newest_first = |dir: &Path| -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
            .map(|d| d.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        out.sort_unstable_by(|a, b| b.cmp(a));
        out
    };
    for year in newest_first(&home.join("sessions")) {
        for month in newest_first(&year) {
            for day in newest_first(&month) {
                let found = newest_first(&day)
                    .iter()
                    .map(|f| saved::plain(f))
                    .find(|f| {
                        f.file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.ends_with(&suffix))
                    });
                if found.is_some() {
                    return found;
                }
            }
        }
    }
    None
}

/// Reads a transcript a piece at a time and keeps its turns.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reader {
    kind: Kind,
    /// The start of a line whose end has not been read yet.
    partial: Vec<u8>,
    #[serde(default)]
    creates: Vec<CreatedPr>,
    turns: Vec<Said>,
    /// The current turn's reply is Codex's final answer, which later
    /// commentary does not replace.
    final_reply: bool,
    about: About,
    /// The title is one the user gave, which the agent's own does not
    /// replace.
    titled_by_user: bool,
}

/// One prompt of a conversation and what the agent said to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Said {
    pub prompt: String,
    /// The agent's last reply; empty while it has not replied.
    pub reply: String,
    /// Everything the agent wrote in the turn, its last reply included,
    /// oldest first.
    pub said: String,
    /// Sent before the agent last compacted its conversation.
    pub compacted: bool,
    /// When it was sent (Unix milliseconds), when the transcript says.
    pub at_ms: Option<i64>,
}

/// What a transcript says of its conversation besides the turns.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct About {
    /// The folder the agent worked in, as it last said.
    pub folder: Option<PathBuf>,
    /// The git branch it was on, as it last said.
    pub branch: Option<String>,
    /// The conversation's title, the user's or the agent's.
    pub title: Option<String>,
    /// The first and last record's times (Unix milliseconds).
    pub first_ms: Option<i64>,
    pub last_ms: Option<i64>,
}

pub(crate) const MAX_CREATES: usize = 32;

/// A completed command scoped to its originating turn. Only the evidence
/// needed for GitHub verification survives the transcript read.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreatedPr {
    pub turn_id: String,
    pub completed_at_ms: i64,
    pub candidate: termada_proto::PrCandidate,
}

impl Reader {
    /// An empty reader for `kind`'s transcripts.
    pub fn new(kind: Kind) -> Self {
        Self {
            kind,
            partial: Vec::new(),
            creates: Vec::new(),
            turns: Vec::new(),
            final_reply: false,
            about: About::default(),
            titled_by_user: false,
        }
    }

    /// Whose transcripts it reads.
    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// Recent create commands, including ones whose tool hook never arrived.
    pub fn creates(&self) -> &[CreatedPr] {
        &self.creates
    }

    /// The turns read so far, oldest first.
    pub fn turns(&self) -> &[Said] {
        &self.turns
    }

    /// What the transcript said of its conversation so far.
    pub fn about(&self) -> &About {
        &self.about
    }

    /// The newest messages as a chat shows them, oldest first.
    pub fn chat(&self) -> Vec<ChatMessage> {
        let from = self.turns.len().saturating_sub(MESSAGES_SHOWN);
        self.turns[from..]
            .iter()
            .map(|t| ChatMessage {
                prompt: cut(&t.prompt, PROMPT_SHOWN),
                reply: cut(&t.reply, REPLY_SHOWN),
                compacted: t.compacted,
            })
            .collect()
    }

    /// Reads the next `bytes` of the transcript.
    pub fn feed(&mut self, bytes: &[u8]) {
        let mut rest = bytes;
        while let Some(end) = rest.iter().position(|b| *b == b'\n') {
            let (line, after) = rest.split_at(end);
            rest = &after[1..];
            if self.partial.is_empty() {
                self.line(line);
            } else {
                let mut whole = std::mem::take(&mut self.partial);
                whole.extend_from_slice(line);
                self.line(&whole);
            }
        }
        self.partial.extend_from_slice(rest);
    }

    fn line(&mut self, line: &[u8]) {
        // Most records are tool calls and requests; skip them unparsed.
        let Ok(text) = std::str::from_utf8(line) else {
            return;
        };
        if text.contains("CommandExecution")
            && (text.contains("create") || text.contains("--title"))
            && let Some(prs) = crate::hooks::pr::from_record(text)
        {
            self.creates.extend(prs);
            self.creates
                .drain(..self.creates.len().saturating_sub(MAX_CREATES));
        }
        match self.kind {
            Kind::Claude
                if text.contains("\"user\"")
                    || text.contains("\"assistant\"")
                    || text.contains("\"local_command\"")
                    || text.contains("-title\"") =>
            {
                if let Ok(record) = serde_json::from_str::<ClaudeRecord>(text) {
                    self.claude(record);
                }
            }
            Kind::Codex
                if text.contains("\"response_item\"") || text.contains("\"session_meta\"") =>
            {
                if let Ok(record) = serde_json::from_str::<CodexRecord>(text) {
                    self.codex(record);
                }
            }
            _ => {}
        }
    }

    /// Notes a record's time.
    fn at(&mut self, timestamp: Option<&str>) -> Option<i64> {
        let ms = timestamp?.parse::<jiff::Timestamp>().ok()?.as_millisecond();
        self.about.first_ms.get_or_insert(ms);
        self.about.last_ms = Some(ms);
        Some(ms)
    }

    fn claude(&mut self, record: ClaudeRecord) {
        if record.is_sidechain {
            return;
        }
        match record.kind.as_str() {
            "custom-title" => {
                self.about.title = record.custom_title;
                self.titled_by_user = true;
                return;
            }
            "ai-title" if !self.titled_by_user => {
                self.about.title = record.ai_title;
                return;
            }
            _ => {}
        }
        let at = self.at(record.timestamp.as_deref());
        if let Some(cwd) = record.cwd {
            self.about.folder = Some(cwd);
        }
        if let Some(branch) = record.git_branch.filter(|b| !b.is_empty()) {
            self.about.branch = Some(branch);
        }
        // A command Claude runs itself (`/artifacts`) is a system record.
        if record.kind == "system" && record.subtype.as_deref() == Some("local_command") {
            if let Some(prompt) = record.content.as_deref().and_then(claude_prompt) {
                self.push(prompt, at);
            }
            return;
        }
        let Some(message) = record.message else {
            return;
        };
        match record.kind.as_str() {
            "user" if record.is_compact_summary => {
                for t in &mut self.turns {
                    t.compacted = true;
                }
            }
            "user" if !record.is_meta => {
                if let Some(prompt) = message.content.prompt().and_then(|t| claude_prompt(&t)) {
                    self.push(prompt, at);
                }
            }
            "assistant" => {
                if let Some(text) = message.content.text() {
                    self.reply(&text, false);
                }
            }
            _ => {}
        }
    }

    fn codex(&mut self, record: CodexRecord) {
        let at = self.at(record.timestamp.as_deref());
        let Some(payload) = record.payload else {
            return;
        };
        if record.kind == "session_meta" {
            self.about.folder = payload.cwd;
            self.about.branch = payload.git.and_then(|g| g.branch);
            return;
        }
        if record.kind != "response_item" || payload.kind.as_deref() != Some("message") {
            return;
        }
        let text: Vec<&str> = payload
            .content
            .iter()
            .filter(|b| matches!(b.kind.as_str(), "input_text" | "output_text"))
            .filter_map(|b| b.text.as_deref())
            .collect();
        let text = text.join("\n");
        match payload.role.as_deref() {
            Some("user") => {
                let trimmed = text.trim_start();
                if !trimmed.is_empty()
                    && !trimmed.starts_with('<')
                    && !trimmed.starts_with("# AGENTS.md")
                {
                    self.push(trimmed.to_owned(), at);
                }
            }
            Some("assistant") if !text.trim().is_empty() => {
                self.reply(&text, payload.phase.as_deref() == Some("final_answer"));
            }
            _ => {}
        }
    }

    fn push(&mut self, prompt: String, at_ms: Option<i64>) {
        self.final_reply = false;
        self.turns.push(Said {
            prompt: cut(&prompt, TEXT_KEPT),
            reply: String::new(),
            said: String::new(),
            compacted: false,
            at_ms,
        });
    }

    fn reply(&mut self, text: &str, is_final: bool) {
        let Some(last) = self.turns.last_mut() else {
            return;
        };
        let text = text.trim();
        let room = SAID_KEPT.saturating_sub(last.said.len() + 2);
        if room > 0 {
            if !last.said.is_empty() {
                last.said.push_str("\n\n");
            }
            last.said.push_str(head(text, room));
        }
        if self.final_reply && !is_final {
            return;
        }
        last.reply = cut(text, TEXT_KEPT);
        self.final_reply = is_final;
    }
}

/// What Claude's screen shows for a user record's text, or `None` for
/// text it does not show as a prompt: `/name` for a slash command, and
/// nothing for command output, shell input, or an interruption note.
pub(crate) fn claude_prompt(text: &str) -> Option<String> {
    let text = text.trim_start();
    if let Some((_, rest)) = text.split_once("<command-name>") {
        return rest.split("</command-name>").next().map(str::to_owned);
    }
    if text.is_empty() || text.starts_with('<') || text.starts_with("[Request interrupted") {
        return None;
    }
    Some(text.to_owned())
}

/// `text` cut to at most `max` characters.
/// The start of `text`, at most `max` bytes, ending between characters.
fn head(text: &str, max: usize) -> &str {
    let mut at = max.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    &text[..at]
}

fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => text[..at].to_owned(),
        None => text.to_owned(),
    }
}

/// The fields of a Claude Code transcript record Termada reads.
#[derive(Deserialize)]
pub(crate) struct ClaudeRecord {
    #[serde(rename = "type")]
    pub(crate) kind: String,
    pub(crate) message: Option<ClaudeMessage>,
    subtype: Option<String>,
    content: Option<String>,
    #[serde(rename = "isMeta", default)]
    pub(crate) is_meta: bool,
    #[serde(rename = "isSidechain", default)]
    pub(crate) is_sidechain: bool,
    #[serde(rename = "isCompactSummary", default)]
    is_compact_summary: bool,
    /// The record's ID; the records of a thread link to their parents.
    pub(crate) uuid: Option<String>,
    #[serde(rename = "parentUuid")]
    pub(crate) parent_uuid: Option<String>,
    /// What a compaction's first record follows in place of a parent.
    #[serde(rename = "logicalParentUuid")]
    pub(crate) logical_parent_uuid: Option<String>,
    pub(crate) timestamp: Option<String>,
    cwd: Option<PathBuf>,
    #[serde(rename = "gitBranch")]
    git_branch: Option<String>,
    #[serde(rename = "aiTitle")]
    ai_title: Option<String>,
    #[serde(rename = "customTitle")]
    custom_title: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct ClaudeMessage {
    pub(crate) content: ClaudeContent,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum ClaudeContent {
    Text(String),
    Blocks(Vec<Block>),
}

impl ClaudeContent {
    /// A user record's prompt text; `None` when it carries tool results.
    pub(crate) fn prompt(&self) -> Option<String> {
        match self {
            Self::Text(t) => Some(t.clone()),
            Self::Blocks(blocks) if blocks.iter().any(|b| b.kind == "tool_result") => None,
            Self::Blocks(_) => self.text(),
        }
    }

    /// The text blocks joined; `None` when there are none.
    pub(crate) fn text(&self) -> Option<String> {
        match self {
            Self::Text(t) => Some(t.clone()),
            Self::Blocks(blocks) => {
                let parts: Vec<&str> = blocks
                    .iter()
                    .filter(|b| b.kind == "text")
                    .filter_map(|b| b.text.as_deref())
                    .collect();
                (!parts.is_empty()).then(|| parts.join("\n"))
            }
        }
    }
}

/// A content block: its type and its text, when it has one.
#[derive(Deserialize)]
pub(crate) struct Block {
    #[serde(rename = "type")]
    kind: String,
    text: Option<String>,
}

/// The fields of a Codex rollout record Termada reads.
#[derive(Deserialize)]
struct CodexRecord {
    #[serde(rename = "type")]
    kind: String,
    timestamp: Option<String>,
    payload: Option<CodexPayload>,
}

#[derive(Deserialize)]
struct CodexPayload {
    #[serde(rename = "type")]
    kind: Option<String>,
    role: Option<String>,
    #[serde(default)]
    content: Vec<Block>,
    phase: Option<String>,
    /// A session's folder and branch, in its `session_meta` record.
    cwd: Option<PathBuf>,
    git: Option<CodexGit>,
}

#[derive(Deserialize)]
struct CodexGit {
    branch: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(text: &str) -> String {
        format!(r#"{{"type":"user","message":{{"role":"user","content":"{text}"}}}}"#)
    }

    #[test]
    fn a_compaction_keeps_the_earlier_messages() {
        let mut reader = Reader::new(Kind::Claude);
        let summary = r#"{"type":"user","isCompactSummary":true,"message":{"role":"user","content":"This session is being continued"}}"#;
        let lines = [
            user("first"),
            user("second"),
            summary.to_owned(),
            user("third"),
        ];
        reader.feed(format!("{}\n", lines.join("\n")).as_bytes());

        let seen: Vec<(&str, bool)> = reader
            .turns()
            .iter()
            .map(|m| (m.prompt.as_str(), m.compacted))
            .collect();
        assert_eq!(seen, [("first", true), ("second", true), ("third", false)]);
    }

    /// Regression: what an agent wrote in a turn was capped in characters
    /// but measured in bytes, so a turn just under the cap overflowed it.
    #[test]
    fn a_long_turn_keeps_no_more_than_its_cap() {
        let mut reader = Reader::new(Kind::Claude);
        reader.push("go".into(), None);
        reader.reply(&"a".repeat(SAID_KEPT - 1), false);
        reader.reply("more", false);
        reader.reply(&"é".repeat(SAID_KEPT), false);
        assert!(reader.turns()[0].said.len() <= SAID_KEPT);
    }
}
