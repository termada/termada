//! What the window keeps about comments, undo, drags, machines and updates.

use super::*;

/// What a comment being written is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommentTarget {
    /// A new comment.
    New {
        /// The session it goes to.
        session: SessionId,
        /// The diff it is on.
        scope: DiffScope,
        /// That diff's worktree top folder.
        top: PathBuf,
        /// The file, relative to `top`.
        path: PathBuf,
        /// The lines; `None` for the whole file.
        lines: Option<LineRange>,
        /// The diff lines it is about, with their signs.
        excerpt: Vec<String>,
    },
    /// A queued comment being changed.
    Edit(CommentId),
}

/// An action that can still be taken back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Undo {
    /// What to take back.
    pub what: Undoable,
    /// The session's name when it happened.
    pub label: String,
    /// Until when Undo works (Unix milliseconds).
    pub until_ms: i64,
}

/// What [`Undo`] takes back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Undoable {
    /// An archive not sent yet: it goes when the time is up.
    Archive(SessionId),
    /// An archived record's delete not sent yet: it goes when the time is
    /// up.
    Delete(SessionId),
    /// An unpin already sent: Undo pins again.
    Unpin(SessionId),
    /// A snooze already sent: Undo puts back what was there before.
    Snooze {
        session: SessionId,
        /// Its snooze before.
        before: Option<i64>,
    },
}

/// A drag in progress: what was picked up, and whether it has moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Drag {
    /// What is being dragged.
    pub source: DragSource,
    /// Where the mouse is, once it has moved with the button held.
    pub over: Option<Position>,
    /// True when coming up without moving opens what was picked up: a
    /// session's row opens then, so a drag from it keeps the shown tab.
    pub opens: bool,
}

/// How a paired machine's connection stands, as its sidebar heading
/// shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MachineState {
    /// Connected and heard from lately.
    Online,
    /// Not connected yet.
    Connecting,
    /// Connected before; reaching it again.
    Reconnecting,
    /// Did not answer when tried, as when it is shut down or off the
    /// network; tried again in the background until it does.
    Offline,
    /// Switching to a newer build; back in a moment.
    Updating,
    /// Connected but silent, or its connection ended.
    Attention,
    /// Connected and answering, but running a newer Termada than this
    /// window, which should be updated.
    Newer,
}

impl MachineState {
    /// True while the window is trying to reach it, so a try can be
    /// brought forward.
    pub fn retryable(self) -> bool {
        matches!(self, Self::Connecting | Self::Reconnecting | Self::Offline)
    }
}

/// What keeps a machine from working as it should, as the bar says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// Trouble Termada is getting past by itself: a dropped connection
    /// being made again, or a machine gone quiet.
    Waiting(String),
    /// Trouble it cannot get past by itself, or that keeps it from
    /// reaching a machine at all.
    Error(String),
}

impl Trouble {
    /// What it says.
    pub fn text(&self) -> &str {
        match self {
            Self::Waiting(text) | Self::Error(text) => text,
        }
    }

    /// The troubles of several machines as one: an error if any is, their
    /// words joined; none without any.
    pub fn joined(troubles: &[Self]) -> Option<Self> {
        let text = troubles
            .iter()
            .map(Self::text)
            .collect::<Vec<_>>()
            .join("; ");
        match troubles {
            [] => None,
            _ if troubles.iter().any(|t| matches!(t, Self::Error(_))) => Some(Self::Error(text)),
            _ => Some(Self::Waiting(text)),
        }
    }
}

/// The status line's word on Termada's builds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateNotice {
    /// Where the update stands.
    pub stage: UpdateStage,
    /// What it says.
    pub text: String,
}

/// Where an update stands, as the status line shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateStage {
    /// A newer build is installed: a click or "Update Termada" switches to
    /// it.
    Available,
    /// Machines are switching to it.
    Updating,
    /// Just switched.
    Updated,
    /// A newer build still has to be installed somewhere: machines run
    /// different builds, or a newer release is out.
    Differs,
}
