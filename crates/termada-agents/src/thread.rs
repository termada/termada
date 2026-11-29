//! The threads of a Claude Code conversation, and copying one into a
//! conversation of its own.
//!
//! Each record of a Claude Code transcript names its parent, so the file
//! is a tree. Two agents resuming one conversation each grow their own
//! branch of it, and resuming it later opens only the branch written last.
//! A thread here is one branch: from a record nothing follows back to the
//! start, across compactions.

use std::collections::{HashMap, HashSet};

use crate::chat::{ClaudeRecord, claude_prompt};

/// The most of a thread's last prompt and reply kept, to tell threads
/// apart in a list.
const SHOWN: usize = 200;

/// One thread of a conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    /// The ID of its last record.
    pub leaf: String,
    /// When its last record was written (RFC 3339), when the record says.
    pub at: Option<String>,
    /// Its last prompt, cut short.
    pub prompt: Option<String>,
    /// Its agent's last reply, cut short.
    pub reply: Option<String>,
    /// Its agent's last reply in full, to match against what a pane last
    /// showed.
    full_reply: Option<String>,
}

/// The records of `text`, a Claude Code transcript, that a thread is made
/// of; lines that are not such records are skipped.
struct Records {
    /// Each record with an ID: its line, and the IDs it follows.
    by_id: HashMap<String, (usize, Vec<String>)>,
    parsed: Vec<(usize, ClaudeRecord)>,
}

impl Records {
    fn read(text: &str) -> Self {
        let mut by_id = HashMap::new();
        let mut parsed = Vec::new();
        for (line, raw) in text.lines().enumerate() {
            let Ok(record) = serde_json::from_str::<ClaudeRecord>(raw) else {
                continue;
            };
            if let Some(id) = &record.uuid {
                let follows = [&record.parent_uuid, &record.logical_parent_uuid]
                    .into_iter()
                    .flatten()
                    .cloned()
                    .collect();
                by_id.insert(id.clone(), (parsed.len(), follows));
            }
            parsed.push((line, record));
        }
        Self { by_id, parsed }
    }

    /// The thread ending at `leaf`, last record first.
    fn chain(&self, leaf: &str) -> Vec<&ClaudeRecord> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut next = vec![leaf.to_owned()];
        while let Some(id) = next.pop() {
            if !seen.insert(id.clone()) {
                continue;
            }
            if let Some((at, follows)) = self.by_id.get(&id) {
                out.push(&self.parsed[*at].1);
                next.extend(follows.iter().cloned());
            }
        }
        out
    }

    /// The lines of the thread ending at `leaf`.
    fn lines(&self, leaf: &str) -> HashSet<usize> {
        self.chain(leaf)
            .iter()
            .filter_map(|r| r.uuid.as_ref())
            .filter_map(|id| self.by_id.get(id))
            .map(|(at, _)| self.parsed[*at].0)
            .collect()
    }
}

/// The threads of `text`, a Claude Code transcript, newest first.
/// Subagents' records are not threads of the conversation.
pub fn claude_threads(text: &str) -> Vec<Thread> {
    let records = Records::read(text);
    let followed: HashSet<&str> = records
        .by_id
        .values()
        .flat_map(|(_, follows)| follows.iter().map(String::as_str))
        .collect();
    let mut threads: Vec<Thread> = records
        .parsed
        .iter()
        .map(|(_, r)| r)
        .filter(|r| !r.is_sidechain && matches!(r.kind.as_str(), "user" | "assistant" | "system"))
        .filter_map(|r| r.uuid.as_deref())
        .filter(|id| !followed.contains(id))
        .map(|leaf| {
            let chain = records.chain(leaf);
            let prompt = chain.iter().find_map(|r| last_prompt(r));
            let full_reply = chain.iter().find_map(|r| last_reply(r));
            Thread {
                leaf: leaf.to_owned(),
                at: chain.first().and_then(|r| r.timestamp.clone()),
                prompt: prompt.map(|p| cut(&p)),
                reply: full_reply.as_deref().map(cut),
                full_reply,
            }
        })
        .filter(|t| t.prompt.is_some() || t.reply.is_some())
        .collect();
    threads.sort_by(|a, b| b.at.cmp(&a.at));
    threads
}

/// The thread whose agent last said `last_reply`, the newest when more
/// than one did (a branch nothing was added to since it split off).
pub fn thread_ending_with<'a>(threads: &'a [Thread], last_reply: &str) -> Option<&'a Thread> {
    let words = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
    let wanted = words(last_reply);
    (!wanted.is_empty()).then_some(())?;
    threads.iter().find(|t| {
        t.full_reply
            .as_deref()
            .map(words)
            .is_some_and(|said| said.starts_with(&wanted) || wanted.starts_with(&said))
    })
}

/// `text`, a Claude Code transcript of conversation `from`, cut down to
/// the thread ending at `leaf` and renamed conversation `to`: the file
/// Claude Code resumes as `to`. `None` when no record has that ID.
pub fn claude_copy(text: &str, from: &str, leaf: &str, to: &str) -> Option<String> {
    let records = Records::read(text);
    records.by_id.contains_key(leaf).then_some(())?;
    let keep = records.lines(leaf);
    // Only the conversation's name changes; each line keeps its bytes.
    let named =
        regex::Regex::new(&format!(r#""sessionId"\s*:\s*"{}""#, regex::escape(from))).ok()?;
    let renamed = format!(r#""sessionId":"{to}""#);
    let mut out = String::new();
    for (line, raw) in text.lines().enumerate() {
        if keep.contains(&line) {
            out.push_str(&named.replace_all(raw, renamed.as_str()));
            out.push('\n');
        }
    }
    Some(out)
}

/// A new conversation ID in Claude Code's form (a random UUID).
pub fn new_conversation_id() -> std::io::Result<String> {
    let mut b: [u8; 16] = termada_support::sign::random_bytes()?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

/// What a person typed in `r`, when it is a prompt Claude Code shows.
fn last_prompt(r: &ClaudeRecord) -> Option<String> {
    (r.kind == "user" && !r.is_meta)
        .then(|| r.message.as_ref()?.content.prompt())
        .flatten()
        .and_then(|t| claude_prompt(&t))
}

/// What the agent said in `r`, when it said anything.
fn last_reply(r: &ClaudeRecord) -> Option<String> {
    (r.kind == "assistant")
        .then(|| r.message.as_ref()?.content.text())
        .flatten()
        .filter(|t| !t.trim().is_empty())
}

/// `text` on one line, cut to [`SHOWN`] characters.
fn cut(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(SHOWN) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line,
    }
}
