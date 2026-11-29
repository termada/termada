//! What an install added, and how an install can fail.

use super::*;

/// What one install added, so remove takes exactly that.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallRecord {
    pub agent: String,
    /// The settings file edited.
    pub settings: PathBuf,
    /// The hook script written.
    pub script: PathBuf,
    /// The settings file did not exist before.
    pub created_settings: bool,
    /// The settings had no `hooks` object before.
    pub created_hooks: bool,
    /// Folders created for the settings or the script, outermost first.
    pub created_dirs: Vec<PathBuf>,
    /// The hook entries added.
    pub hooks: Vec<AddedHook>,
    /// The change to the agent's `config.toml`, when install made one.
    #[serde(default)]
    pub features: Option<FeaturesEdit>,
    /// Other config files install created, which remove deletes once they
    /// hold nothing else.
    #[serde(default)]
    pub created_files: Vec<PathBuf>,
    /// The `hooks` object's text when it was on one line before install
    /// gave it new events, which spread it over lines; remove puts it back.
    #[serde(default)]
    pub hooks_line: Option<String>,
    /// Termada's MCP server entry, when install added one.
    #[serde(default)]
    pub mcp: Option<McpEdit>,
}

/// A change install made to an agent's `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeaturesEdit {
    /// The file.
    pub config: PathBuf,
    /// What changed.
    pub change: FeatureChange,
}

/// One hook entry added to the settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddedHook {
    /// The hook event, such as `Stop`.
    pub event: String,
    /// The settings had no entries for this event before.
    pub created_event: bool,
    /// The command the entry runs.
    pub command: String,
}

/// Whether an integration is installed in a settings file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntegrationStatus {
    /// No Termada hook entries.
    NotInstalled,
    /// Installed, and installing again would change nothing.
    Installed,
    /// Installed, but installing again would change its files.
    Outdated,
}

/// Why an install, remove, or status check failed.
#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    /// No integration exists for the agent.
    #[error("Termada cannot connect {agent}; it connects: {known}")]
    UnknownAgent {
        /// The agent asked for.
        agent: String,
        /// The agents it has one for.
        known: String,
    },
    /// The agent's own folder is missing.
    #[error("{} not found; install {agent} first", dir.display())]
    AgentMissing {
        agent: String,
        /// Its folder.
        dir: PathBuf,
    },
    /// Pi and OMP would load the same extensions folder.
    #[error(
        "Pi and OMP use the same extensions folder {}; give OMP its own (PI_CONFIG_DIR) before installing it",
        dir.display()
    )]
    SharedFolder {
        /// The folder.
        dir: PathBuf,
    },
    /// A running program kept rewriting the file while it was edited.
    #[error("{} kept changing while Termada edited it; close the agent and retry", path.display())]
    Busy {
        /// The file.
        path: PathBuf,
    },
    /// HOME is not set, so the agent's folder cannot be found.
    #[error("HOME is not set, so the agent's settings cannot be found")]
    NoHome,
    /// A file could not be read or written.
    #[error("cannot {action} {}: {source}", path.display())]
    Io {
        /// What was being done.
        action: &'static str,
        /// The file.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The settings are not valid JSON with comments.
    #[error("cannot read {} as JSON: {reason}; fix the file and retry", path.display())]
    Parse {
        /// The settings file.
        path: PathBuf,
        /// The parser's message.
        reason: String,
    },
    /// The settings have an unexpected shape.
    #[error("{}: {reason}; fix the file and retry", path.display())]
    Shape {
        /// The settings file.
        path: PathBuf,
        /// What is wrong.
        reason: String,
    },
}
