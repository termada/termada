//! Review comments: notes on a file or line range of a diff, queued on an
//! agent session and sent to the agent as one prompt.

use std::fmt::Write as _;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::diff::DiffScope;
use crate::ids::{CommentId, SessionId};

/// How long delivered comments stay in the model.
pub(crate) const DELIVERED_KEPT_MS: i64 = 24 * 3_600_000;

/// Which side of a diff line numbers count on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiffSide {
    /// The file before the change.
    Old,
    /// The file after it.
    New,
}

/// Lines `start` to `end` on one side, inclusive, from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineRange {
    /// Which side the numbers count on.
    pub side: DiffSide,
    /// First line.
    pub start: u32,
    /// Last line.
    pub end: u32,
}

impl LineRange {
    /// `line 12`, `lines 3-4`, with ` (before the change)` on the old side.
    pub fn place(&self) -> String {
        let range = if self.start == self.end {
            format!("line {}", self.start)
        } else {
            format!("lines {}-{}", self.start, self.end)
        };
        match self.side {
            DiffSide::Old => format!("{range} (before the change)"),
            DiffSide::New => range,
        }
    }
}

/// Where a comment is on its way to the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommentStatus {
    /// Written, not sent; after a failed delivery it carries the reason.
    Queued,
    /// Sent by the user; typed once the agent is idle.
    Sending,
    /// Typed into the agent; waiting for it to confirm.
    Sent,
    /// The agent took it as a prompt.
    Delivered,
}

/// A note on a file or line range, for the agent session that changed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    /// ID.
    pub id: CommentId,
    /// The session it goes to.
    pub session: SessionId,
    /// The agent's conversation when it was written; another conversation
    /// in the same pane never receives it.
    pub conversation: Option<String>,
    /// The diff it was written on.
    pub scope: DiffScope,
    /// That diff's worktree top folder.
    pub top: PathBuf,
    /// The file, relative to `top`.
    pub path: PathBuf,
    /// The lines; `None` for the whole file.
    pub lines: Option<LineRange>,
    /// The diff lines it is about, each with its `+`, `-`, or space sign.
    pub excerpt: Vec<String>,
    /// What the user wrote.
    pub text: String,
    /// Where it is.
    pub status: CommentStatus,
    /// Why the last delivery failed, while queued again.
    pub reason: Option<String>,
    /// When it was written (Unix milliseconds).
    pub created_ms: i64,
    /// When it last changed.
    pub changed_ms: i64,
}

/// The prompt that sends `comments`, by worktree, path and then line, each
/// with its place, its excerpt in a `diff` code block, and its text. It
/// names the worktree, or each one when they differ.
pub fn comment_prompt(comments: &[&Comment]) -> String {
    let mut sorted = comments.to_vec();
    sorted.sort_by_key(|c| {
        (
            c.top.clone(),
            c.path.clone(),
            c.lines.map(|l| (l.start, l.end)),
        )
    });
    let one_top = sorted.windows(2).all(|pair| pair[0].top == pair[1].top);
    let mut out = match sorted.first().filter(|_| one_top) {
        Some(c) => format!("Comments on your changes in {}:", c.top.display()),
        None => String::from("Comments on your changes:"),
    };
    let mut top = None;
    for c in sorted {
        if !one_top && top != Some(&c.top) {
            let _ = write!(out, "\n\nIn {}:", c.top.display());
            top = Some(&c.top);
        }
        out.push_str("\n\n");
        if c.path.as_os_str().is_empty() {
            out.push_str("On the pull request");
        } else {
            out.push_str(&c.path.to_string_lossy());
        }
        if let Some(l) = c.lines {
            let _ = write!(out, " {}", l.place());
        }
        out.push(':');
        if !c.excerpt.is_empty() {
            let fence = fence(&c.excerpt);
            let _ = write!(out, "\n{fence}diff");
            for line in &c.excerpt {
                let _ = write!(out, "\n{line}");
            }
            let _ = write!(out, "\n{fence}");
        }
        let _ = write!(out, "\n{}", c.text.trim());
    }
    out
}

/// A code fence longer than any run of backticks in `lines`, so none of
/// them can close it.
fn fence(lines: &[String]) -> String {
    let longest = lines
        .iter()
        .flat_map(|line| line.split(|ch| ch != '`'))
        .map(str::len)
        .max()
        .unwrap_or(0);
    "`".repeat(longest.max(2) + 1)
}

/// `text` as compared with what an agent reports it received: its
/// `<pasted_content>` wrapper removed, tabs as spaces, each run of
/// whitespace as one space, trimmed.
pub fn normalised(text: &str) -> String {
    without_tags(&without_tags(text, "<pasted_content"), "</pasted_content")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// `text` with each tag starting `open` replaced by a space. Either end of
/// the wrapper can carry attributes.
fn without_tags(text: &str, open: &str) -> String {
    let mut rest = text;
    let mut kept = String::with_capacity(text.len());
    while let Some(at) = rest.find(open) {
        kept.push_str(&rest[..at]);
        kept.push(' ');
        let tag = &rest[at..];
        rest = tag.find('>').map_or("", |end| &tag[end + 1..]);
    }
    kept.push_str(rest);
    kept
}
