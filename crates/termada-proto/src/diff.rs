//! A diff as review panels draw it: files, hunks, and lines with their old
//! and new numbers and changed-word ranges.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::ids::TurnId;

/// What a review diff compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiffScope {
    /// One turn: its start checkpoint to its end, or to the worktree while
    /// it runs.
    Turn(TurnId),
    /// `HEAD` to the worktree.
    Uncommitted,
    /// Where the branch left its base, to the worktree.
    Branch,
    /// Every kept turn of the pane's session: the first one's start
    /// checkpoint in the worktree to the last one's end, or to the worktree
    /// while a turn runs there.
    Session,
}

/// The answer to a diff query.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffReply {
    /// The worktree's top folder; `None` outside a repository.
    pub top: Option<PathBuf>,
    /// The diff; empty when there is a problem.
    pub view: DiffView,
    /// The base of the branch scope, as chosen or found.
    pub base: Option<String>,
    /// Why there is no diff, in words for the reader.
    pub problem: Option<String>,
    /// Untracked files left out for their size.
    pub skipped: Vec<PathBuf>,
    /// Files with staged changes, for the uncommitted scope only.
    #[serde(default)]
    pub staged: Vec<(PathBuf, Staged)>,
    /// Every checkout of the repository, the main one first.
    #[serde(default)]
    pub worktrees: Vec<Checkout>,
    /// True when the raw diff exceeded the size cap and was cut at a file boundary.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

/// A checkout of a repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkout {
    /// Its top folder.
    pub top: PathBuf,
    /// Its branch; `None` when detached.
    pub branch: Option<String>,
}

/// How much of a file's change is staged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Staged {
    /// All of it.
    All,
    /// Some of it: the worktree has more.
    Part,
}

/// A parsed diff.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffView {
    /// Changed files, in git's order.
    pub files: Vec<DiffFile>,
}

/// One changed file.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DiffFile {
    /// Relative to the worktree's top folder.
    pub path: PathBuf,
    /// Added, deleted, or modified.
    pub status: FileStatus,
    /// Git found binary content; there are no hunks.
    pub binary: bool,
    /// Lines added.
    pub added: u32,
    /// Lines removed.
    pub removed: u32,
    /// Changed during a turn by something other than the session's agent.
    pub also: bool,
    /// The changed regions; empty while `withheld`.
    pub hunks: Vec<Hunk>,
    /// The old and new blob IDs, which differ whenever the file's diff
    /// does.
    #[serde(default)]
    pub id: String,
    /// Why `hunks` were left out of the reply.
    #[serde(default)]
    pub withheld: Option<Withheld>,
}

/// Why a file's lines are not in a diff reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Withheld {
    /// Not asked for, or past what one reply carries.
    NotSent,
    /// Too many changed lines to show.
    TooLarge,
}

/// What happened to a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FileStatus {
    /// New.
    Added,
    /// Removed.
    Deleted,
    /// Changed.
    Modified,
}

/// One changed region of a file.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Hunk {
    /// The text after the hunk's second `@@`, often the enclosing function.
    pub header: String,
    /// Its lines.
    pub lines: Vec<DiffLine>,
}

/// One line of a hunk.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DiffLine {
    /// Context, added, or removed.
    pub kind: LineKind,
    /// The line's number in the old file.
    pub old: Option<u32>,
    /// The line's number in the new file.
    pub new: Option<u32>,
    /// The text, without the leading marker.
    pub text: String,
    /// Byte ranges of changed words in `text`.
    pub words: Vec<(u32, u32)>,
    /// The file ends here without a newline.
    pub no_newline: bool,
}

impl DiffLine {
    /// The line as a comment quotes it: its sign, then its text.
    pub fn quoted(&self) -> String {
        let sign = match self.kind {
            LineKind::Added => '+',
            LineKind::Removed => '-',
            LineKind::Context => ' ',
        };
        let text = self.text.strip_suffix('\r').unwrap_or(&self.text);
        format!("{sign}{text}")
    }
}

/// What a diff line is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LineKind {
    /// Unchanged.
    Context,
    /// Only in the new file.
    Added,
    /// Only in the old file.
    Removed,
}

/// A class of token, coloured by the client from its own palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tone {
    /// `fn`, `if`, `return`.
    Keyword,
    /// A function's name.
    Function,
    /// A type's name.
    Type,
    /// A string literal.
    String,
    /// A comment.
    Comment,
    /// A number.
    Number,
    /// A constant or a boolean.
    Constant,
    /// `+`, `=>`, `&&`.
    Operator,
    /// Brackets, commas, semicolons.
    Punctuation,
    /// A field or property name.
    Property,
    /// A markup tag.
    Tag,
    /// A markup attribute.
    Attribute,
    /// A heading in prose.
    Heading,
    /// A link in prose.
    Link,
}

/// One coloured run in a line: byte offsets in the line, its newline
/// excluded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToneSpan {
    /// First byte.
    pub start: u32,
    /// Byte after the last.
    pub end: u32,
    /// What it is.
    pub tone: Tone,
}

/// Both sides of one file's tones, by line: index 0 is line 1. An empty
/// side has no colour.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileTones {
    /// The old file.
    pub old: Vec<Vec<ToneSpan>>,
    /// The new file.
    pub new: Vec<Vec<ToneSpan>>,
    /// The new file's lines, without their newlines, so a client can show
    /// the unchanged lines between hunks; empty when the new side is
    /// missing or too large.
    #[serde(default)]
    pub new_text: Vec<String>,
}
