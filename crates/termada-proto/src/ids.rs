//! Identifiers. Every record gets a ULID wrapped in its own type, so a pane ID
//! can never be passed where a tab ID is expected. Text form carries a prefix
//! (`pane_01J…`) so IDs read clearly in logs and command output.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use ulid::Ulid;

/// The text was not a valid ID of the expected kind.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{text:?} is not a valid {kind} ID (expected {prefix}_ followed by 26 characters)")]
pub struct IdParseError {
    text: String,
    kind: &'static str,
    prefix: &'static str,
}

macro_rules! id_type {
    ($(#[$doc:meta])* $name:ident, $prefix:literal, $kind:literal) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(Ulid);

        impl $name {
            /// A new, unique ID.
            pub fn new() -> Self {
                Self(Ulid::new())
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!($prefix, "_{}"), self.0)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(self, f)
            }
        }

        impl FromStr for $name {
            type Err = IdParseError;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                let error = || IdParseError { text: text.to_owned(), kind: $kind, prefix: $prefix };
                let raw = text
                    .strip_prefix(concat!($prefix, "_"))
                    .ok_or_else(error)?;
                Ulid::from_string(raw).map(Self).map_err(|_| error())
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = String::deserialize(deserializer)?;
                text.parse().map_err(serde::de::Error::custom)
            }
        }
    };
}

id_type!(
    /// Identifies one command, so a retried command is applied once.
    CommandId, "cmd", "command"
);
id_type!(
    /// Identifies a workspace.
    WorkspaceId, "ws", "workspace"
);
id_type!(
    /// Identifies a group of chats.
    GroupId, "group", "group"
);
id_type!(
    /// Identifies a tab.
    TabId, "tab", "tab"
);
id_type!(
    /// Identifies a pane. A pane is a location; it is not a conversation.
    PaneId, "pane", "pane"
);
id_type!(
    /// Identifies a request an agent made of the user.
    RequestId, "req", "request"
);
id_type!(
    /// Identifies a session: whatever runs in a pane. Agent session IDs are
    /// recorded on the session but never used as keys.
    SessionId, "ses", "session"
);
id_type!(
    /// Identifies a review comment.
    CommentId, "cmt", "comment"
);
id_type!(
    /// Identifies a message from one agent to another.
    MessageId, "msg", "message"
);
id_type!(
    /// Identifies a turn. Agent turn IDs are recorded on the turn but never
    /// used as keys.
    TurnId, "turn", "turn"
);
