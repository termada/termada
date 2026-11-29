//! Agents' conversations, live, archived, or ended, as the transcripts on
//! a machine hold them: listing, searching and reading them.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::ids::{PaneId, SessionId};

/// Which conversations to list, newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionFilter {
    /// Terms a conversation holds every one of, in its prompts, replies,
    /// title, folder or branch, in any case; none lists every one.
    pub terms: Vec<String>,
    /// Only this agent's, by manifest ID.
    pub agent: Option<String>,
    /// Only those whose folder holds this, in any case.
    pub folder: Option<String>,
    /// Only those last active before this (Unix milliseconds).
    pub before_ms: Option<i64>,
    /// The most to answer with.
    pub limit: u32,
}

/// One conversation a listing found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHit {
    /// The agent's own ID for the conversation.
    pub id: String,
    /// The agent, by manifest ID.
    pub agent: String,
    /// Its transcript on the machine.
    pub transcript: PathBuf,
    pub folder: Option<PathBuf>,
    pub branch: Option<String>,
    /// Its title, the user's or the agent's.
    pub title: Option<String>,
    /// Its first prompt, on one line and cut short.
    pub first_prompt: Option<String>,
    /// When it started and was last active (Unix milliseconds).
    pub first_ms: Option<i64>,
    pub last_ms: Option<i64>,
    /// How many prompts it has.
    pub turns: u32,
    /// The pane it runs in now, if any.
    pub pane: Option<PaneId>,
    /// Its archived session, if it is archived.
    pub archived: Option<SessionId>,
    /// With terms, the turns holding most of them, best first.
    pub matches: Vec<TurnMatch>,
    /// With terms, how many turns hold any of them.
    pub matched_turns: u32,
}

/// A turn that holds a search's terms.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnMatch {
    /// The turn's number, from 1.
    pub turn: u32,
    /// The terms are in what the agent wrote, not the prompt.
    pub in_reply: bool,
    /// The text around the first term, on one line.
    pub snippet: String,
}

/// Some of a conversation's turns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTurns {
    /// The conversation; its `matches` are empty.
    pub session: SessionHit,
    /// The turns asked for, oldest first.
    pub turns: Vec<SessionTurn>,
}

/// One prompt of a conversation and what the agent said to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTurn {
    /// From 1.
    pub number: u32,
    /// When it was sent (Unix milliseconds), when the transcript says.
    pub at_ms: Option<i64>,
    pub prompt: String,
    /// Everything the agent wrote in the turn, oldest first; empty while
    /// it has not replied.
    pub reply: String,
    /// Sent before the agent last compacted its conversation.
    pub compacted: bool,
}

/// `text` in lower case, one character for each of `text`'s, so a match's
/// position counts the same in both.
pub fn fold(text: &str) -> String {
    text.chars()
        .map(|c| c.to_lowercase().next().unwrap_or(c))
        .collect()
}

/// `text` on one line, cut to about `chars` characters from just before
/// the first of `terms` it holds. `terms` are folded.
pub fn snippet(text: &str, terms: &[String], chars: usize) -> String {
    let line: Vec<char> = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .collect();
    let folded = fold(&line.iter().collect::<String>());
    let at = terms
        .iter()
        .filter_map(|w| folded.find(w.as_str()))
        .min()
        .map_or(0, |byte| folded[..byte].chars().count());
    let start = at.saturating_sub(chars / 4);
    let end = (start + chars).min(line.len());
    format!(
        "{}{}{}",
        if start > 0 { "…" } else { "" },
        line[start..end].iter().collect::<String>(),
        if end < line.len() { "…" } else { "" }
    )
}

/// The terms of a search: its words, and each quoted phrase as one,
/// folded.
pub fn terms(query: &str) -> Vec<String> {
    query
        .split('"')
        .enumerate()
        .flat_map(|(i, part)| {
            if i % 2 == 1 {
                let phrase = part.split_whitespace().collect::<Vec<_>>().join(" ");
                vec![phrase]
            } else {
                part.split_whitespace().map(str::to_owned).collect()
            }
        })
        .filter(|t| !t.is_empty())
        .map(|t| fold(&t))
        .collect()
}
