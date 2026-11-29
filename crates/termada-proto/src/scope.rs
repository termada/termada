//! Scoped control: a plugin, or an agent, limited to the panes it opened.
//!
//! A pane lists the scopes it is in, outermost first. A pane opened by a
//! caller in a scope joins that scope; `Command::PaneLimit` starts a scope
//! of a pane's own. A caller in a scope may act only on the panes in its
//! innermost scope; it may still read every pane.

use serde::{Deserialize, Serialize};

use crate::PaneId;

/// What a scope is rooted at.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ScopeRoot {
    /// A plugin whose manifest limits it to its own panes.
    Plugin(String),
    /// A pane limited to the panes it opens, and itself.
    Pane(PaneId),
}

impl ScopeRoot {
    /// The panes a caller in this scope may act on, in words.
    pub fn reach(&self) -> String {
        match self {
            Self::Plugin(id) => format!("the panes plugin {id} opened"),
            Self::Pane(pane) => format!("pane {pane} and the panes opened from it"),
        }
    }
}

impl std::fmt::Display for ScopeRoot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Plugin(id) => write!(f, "plugin {id}"),
            Self::Pane(pane) => write!(f, "pane {pane}"),
        }
    }
}

/// Whom the daemon's own connection speaks for, as its hello says: the
/// process that asked the API, or a plugin opening its pane. Honoured only
/// from the daemon's own process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Caller {
    /// The process on the other end of an API connection.
    Process(u32),
    /// A plugin.
    Plugin(String),
}

/// The words every refusal of scoped control carries, by which the API
/// gives it the `out_of_scope` code whatever method it came from.
pub const OUT_OF_SCOPE: &str = "is outside this caller's scope";

/// Whether a caller in `scopes` may act on a pane in `pane_scopes`: a
/// caller in no scope may act on any pane.
pub fn within(scopes: &[ScopeRoot], pane_scopes: &[ScopeRoot]) -> bool {
    scopes.last().is_none_or(|root| pane_scopes.contains(root))
}
