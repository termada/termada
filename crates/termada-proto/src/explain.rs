//! What `termada agent explain` reports: how an agent's detection rules
//! read a screen, rule by rule. The fields follow Herdr's
//! `src/detect/manifest.rs` explain report (Copyright Herdr contributors,
//! Apache-2.0; see NOTICE).

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::AgentState;

/// States as their lower-case words, as the other agent commands print them.
mod word {
    use super::{AgentState, Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(state: &AgentState, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(state.word())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<AgentState, D::Error> {
        let text = String::deserialize(d)?;
        [
            AgentState::Unknown,
            AgentState::Idle,
            AgentState::Working,
            AgentState::Blocked,
            AgentState::Failed,
        ]
        .into_iter()
        .find(|s| s.word() == text)
        .ok_or_else(|| serde::de::Error::custom(format!("{text:?} is not an agent state")))
    }
}

/// How an agent's rules read one screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Explain {
    /// The agent, by label.
    pub agent: String,
    /// The state the rules give.
    #[serde(with = "word")]
    pub state: AgentState,
    /// Where the rules come from: `built in`, `catalog`, or a file; `None`
    /// when the agent has no screen rules.
    pub source: Option<String>,
    /// The rules' version.
    pub version: Option<String>,
    /// The rule that decided the state.
    pub matched: Option<String>,
    /// The screen shows a viewer, not the live prompt: the state stays.
    pub skip_state_update: bool,
    /// The live idle prompt is visible.
    pub visible_idle: bool,
    /// Live chrome asking the user is visible.
    pub visible_blocker: bool,
    /// Live working chrome is visible.
    pub visible_working: bool,
    /// Why no rule decided, when none did.
    pub fallback_reason: Option<String>,
    /// Every rule, in the order the rules list them.
    pub rules: Vec<RuleResult>,
}

/// One rule's reading of the screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleResult {
    /// The rule.
    pub id: String,
    /// Its priority: the highest matching rule decides.
    pub priority: i32,
    /// The part of the screen it reads.
    pub region: String,
    /// The state it gives.
    #[serde(with = "word")]
    pub state: AgentState,
    /// Whether it matched.
    pub matched: bool,
    /// Its own text matchers (nested ones are counted below).
    pub contains: Vec<String>,
    /// Its own regular expressions.
    pub regex: Vec<String>,
    /// Its own per-line regular expressions.
    pub line_regex: Vec<String>,
    /// How many `all`, `any` and `not` groups it has.
    pub groups: (usize, usize, usize),
    /// The region's size in bytes.
    pub region_bytes: usize,
    /// The region's first 240 characters.
    pub region_preview: String,
}
