//! Who each agent is. An agent is one file in `manifests/` and one line in
//! [`BUNDLED`].
//!
//! The `[agent]` table is read only from the manifests built into this
//! binary, never from a downloaded or local one: Termada runs these commands
//! by itself after a restart.

use std::sync::LazyLock;

use serde::Deserialize;

use termada_proto::Ability;

use crate::manifest::AgentFacts;

macro_rules! bundled {
    ($($id:literal),* $(,)?) => {
        &[$(($id, include_str!(concat!("../manifests/", $id, ".toml")))),*]
    };
}

/// Every agent and its manifest, in catalog order.
pub(crate) const BUNDLED: &[(&str, &str)] = bundled![
    "pi",
    "claude",
    "codex",
    "agy",
    "gemini",
    "cursor",
    "devin",
    "cline",
    "omp",
    "mastracode",
    "opencode",
    "copilot",
    "kimi",
    "kiro",
    "droid",
    "amp",
    "grok",
    "hermes",
    "kilo",
    "qodercli",
    "qwen",
    "letta",
    "maki",
    "muse",
    "goose",
    "crush",
    "ollama",
    "command-code",
    "swival",
    "dsh-tui",
    "empryo",
];

/// What a built-in manifest says about its agent.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct Identity {
    #[serde(default)]
    pub(crate) aliases: Vec<String>,
    #[serde(default)]
    pub(crate) session_env: Vec<String>,
    #[serde(default)]
    pub(crate) agent: AgentFacts,
}

static IDENTITIES: LazyLock<Vec<(&str, Identity)>> = LazyLock::new(|| {
    BUNDLED
        .iter()
        .map(|(id, source)| {
            let identity =
                toml::from_str(source).unwrap_or_else(|e| panic!("built-in manifest {id}: {e}"));
            (*id, identity)
        })
        .collect()
});

/// Every agent's identity, in catalog order.
pub(crate) fn identities() -> impl Iterator<Item = (&'static str, &'static Identity)> {
    IDENTITIES.iter().map(|(id, identity)| (*id, identity))
}

/// Whether `agent` supports `ability`.
pub fn can(agent: &str, ability: Ability) -> bool {
    identity(agent).is_some_and(|i| i.agent.can.contains(&ability))
}

/// The identity of the agent `id`.
pub(crate) fn identity(id: &str) -> Option<&'static Identity> {
    identities().find(|(known, _)| *known == id).map(|(_, i)| i)
}
