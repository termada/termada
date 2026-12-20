//! The detection manifest engine: TOML rules that read an agent's state off
//! its screen and terminal title.
//!
//! Adapted from Herdr's `src/detect/manifest.rs` (Copyright Herdr contributors,
//! Apache-2.0; see NOTICE). Changes: bundled manifests plus local overrides
//! in Termada's `manifests` folder and the signed catalog (`catalog.rs`), a `[[prompts]]`
//! section for typed answers and a `mode_key`, the explain report reduced to the matched
//! rule, and typed errors.

use std::str::FromStr;

use regex::Regex;
use serde::Deserialize;
use termada_proto::{AgentState, KeyInput, RequestKind, RuleResult};

use crate::prompts::{PromptSpec, RawPrompt};
use crate::tools::{RawRecipe, Recipe};

/// The engine version these manifests are checked against.
pub const ENGINE_VERSION: u32 = 7;
/// `top_non_empty_lines` arrived in this engine version.
const TOP_NON_EMPTY_LINES_ENGINE_VERSION: u32 = 3;
/// The `[tool]` recipe arrived in this engine version.
const TOOL_ENGINE_VERSION: u32 = 4;
/// `name` arrived in this engine version.
const NAME_ENGINE_VERSION: u32 = 5;
const SESSION_ENGINE_VERSION: u32 = 6;
const AGENT_TABLE_ENGINE_VERSION: u32 = 7;
/// The longest name a manifest may give its agent.
const MAX_NAME_CHARS: usize = 40;
const MAX_TOP_REGION_LINE_COUNT: usize = u16::MAX as usize;
const MAX_RULES_PER_MANIFEST: usize = 128;
const MAX_GATE_DEPTH: usize = 8;
const MAX_TOTAL_GATES: usize = 512;
const MAX_MATCHERS_PER_GATE: usize = 32;
const MAX_TOTAL_MATCHERS: usize = 1024;
const MAX_MATCHER_CHARS: usize = 512;

/// Why a manifest was rejected.
#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    /// The TOML did not match the manifest shape.
    #[error("manifest is not valid TOML for a detection manifest: {0}")]
    Parse(String),
    /// The manifest parsed but breaks a rule of the format.
    #[error("manifest is invalid: {0}")]
    Invalid(String),
}

/// What the engine reads: the pane's recent screen text and the strings the
/// program set with OSC title and progress sequences. Empty strings mean
/// "not available".
#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    /// Recent screen rows joined by newlines.
    pub screen: &'a str,
    /// The terminal title (OSC 0 or 2).
    pub osc_title: &'a str,
    /// The progress report (OSC 9).
    pub osc_progress: &'a str,
}

impl<'a> Input<'a> {
    /// Screen text only.
    pub fn screen(screen: &'a str) -> Self {
        Self {
            screen,
            osc_title: "",
            osc_progress: "",
        }
    }
}

/// What a manifest read off the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detection {
    pub state: AgentState,
    /// The rule that decided it; `None` when no rule matched and a known
    /// agent fell back to idle.
    pub rule_id: Option<String>,
    /// The screen shows a viewer (history, transcript), not the live prompt:
    /// keep the previous state.
    pub skip_state_update: bool,
    /// The live idle prompt is visible.
    pub visible_idle: bool,
    /// Live chrome asking the user is visible.
    pub visible_blocker: bool,
    /// The terminal itself shows a prompt, independent of its title.
    pub screen_blocker: bool,
    /// Live working chrome is visible.
    pub visible_working: bool,
}

impl Detection {
    /// The result for a known agent whose screen matched no rule.
    pub fn idle_fallback() -> Self {
        Self {
            state: AgentState::Idle,
            rule_id: None,
            skip_state_update: false,
            visible_idle: false,
            visible_blocker: false,
            screen_blocker: false,
            visible_working: false,
        }
    }
}

/// A parsed, validated, compiled manifest.
#[derive(Debug)]
pub struct Manifest {
    id: String,
    version: Option<String>,
    min_engine_version: Option<u32>,
    aliases: Vec<String>,
    rules: Vec<ManifestRule>,
    compiled: Vec<CompiledGate>,
    prompts: Vec<PromptSpec>,
    mode_key: Option<KeyInput>,
    tool: Option<Recipe>,
    name: Option<String>,
    session_env: Vec<String>,
    needs_arg: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    id: String,
    version: Option<String>,
    min_engine_version: Option<u32>,
    #[serde(rename = "updated_at")]
    _updated_at: Option<String>,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    rules: Vec<ManifestRule>,
    /// Prompts Termada may type answers into (a Termada addition).
    #[serde(default)]
    prompts: Vec<RawPrompt>,
    /// The key that cycles the agent's permission mode, as a send-keys
    /// name (a Termada addition).
    mode_key: Option<String>,
    /// How the agent is installed and updated (a Termada addition).
    tool: Option<RawRecipe>,
    /// The agent's name as its maker writes it, for an agent Termada has
    /// no connector to name it (a Termada addition).
    name: Option<String>,
    /// Variables the agent sets for the commands it runs. An agent that
    /// inherits them takes itself for a child session, so panes and the
    /// daemon never keep them (a Termada addition).
    #[serde(default)]
    session_env: Vec<String>,
    /// The first arguments under which the program is the agent, for a
    /// program that is also a server or a one-shot tool (a Termada addition).
    #[serde(default)]
    needs_arg: Vec<String>,
    /// Read only from a built-in manifest; see [`crate::identity`].
    agent: Option<AgentFacts>,
}

/// A manifest's `[agent]` table.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AgentFacts {
    /// The command that starts the agent, when it is not the id.
    pub(crate) command: Option<String>,
    /// Where package managers install its entry script.
    #[serde(default)]
    pub(crate) package_paths: Vec<String>,
    /// Its script is run by Node under the name of Node.
    #[serde(default)]
    pub(crate) runs_on_node: bool,
    /// The command that resumes a conversation: `{id}` takes its ID, and
    /// `{file}` its ID or session file.
    #[serde(default)]
    pub(crate) resume: Vec<String>,
    /// The command that continues a copy of conversation `{id}`.
    #[serde(default)]
    pub(crate) fork: Vec<String>,
    /// The command that reopens the latest conversation in the current
    /// folder, for an agent that never reports which one it is on.
    #[serde(default, rename = "continue")]
    pub(crate) continue_latest: Vec<String>,
    /// What Termada can do with it.
    #[serde(default)]
    pub(crate) can: Vec<termada_proto::Ability>,
    /// The command that answers one prompt with no tools and saves
    /// nothing, for Termada's own questions: `{prompt}` takes the prompt,
    /// and `{model}` the model.
    #[serde(default)]
    pub(crate) ask: Vec<String>,
    /// The model `ask` uses unless the user names one.
    pub(crate) ask_model: Option<String>,
}

/// A manifest's `min_engine_version`, readable even when the manifest has
/// fields this engine does not know.
pub(crate) fn declared_min_engine(source: &str) -> Option<u32> {
    #[derive(Deserialize)]
    struct Declared {
        min_engine_version: Option<u32>,
    }
    toml::from_str::<Declared>(source).ok()?.min_engine_version
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct ManifestRule {
    id: String,
    state: Option<ManifestState>,
    #[serde(default)]
    priority: i32,
    #[serde(default = "default_region")]
    region: String,
    #[serde(default)]
    visible_idle: bool,
    #[serde(default)]
    visible_blocker: bool,
    #[serde(default)]
    visible_working: bool,
    #[serde(default)]
    skip_state_update: bool,
    #[serde(default)]
    all: Vec<ManifestGate>,
    #[serde(default)]
    any: Vec<ManifestGate>,
    #[serde(default, rename = "not")]
    not_gate: Vec<ManifestGate>,
    #[serde(default)]
    contains: Vec<String>,
    #[serde(default)]
    regex: Vec<String>,
    #[serde(default)]
    line_regex: Vec<String>,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct ManifestGate {
    #[serde(default)]
    all: Vec<ManifestGate>,
    #[serde(default)]
    any: Vec<ManifestGate>,
    #[serde(default, rename = "not")]
    not_gate: Vec<ManifestGate>,
    #[serde(default)]
    contains: Vec<String>,
    #[serde(default)]
    regex: Vec<String>,
    #[serde(default)]
    line_regex: Vec<String>,
}

#[derive(Debug)]
struct CompiledGate {
    all: Vec<CompiledGate>,
    any: Vec<CompiledGate>,
    not_gate: Vec<CompiledGate>,
    contains: Vec<String>,
    regex: Vec<Regex>,
    line_regex: Vec<Regex>,
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum ManifestState {
    Idle,
    Working,
    Blocked,
    Unknown,
}

impl From<ManifestState> for AgentState {
    fn from(value: ManifestState) -> Self {
        match value {
            ManifestState::Idle => Self::Idle,
            ManifestState::Working => Self::Working,
            ManifestState::Blocked => Self::Blocked,
            ManifestState::Unknown => Self::Unknown,
        }
    }
}

fn default_region() -> String {
    "whole_recent".to_owned()
}

impl Manifest {
    /// Parses and validates a manifest, compiling its patterns once.
    pub fn parse(content: &str) -> Result<Self, ManifestError> {
        let raw: RawManifest =
            toml::from_str(content).map_err(|e| ManifestError::Parse(e.to_string()))?;
        validate(&raw).map_err(ManifestError::Invalid)?;
        let compiled = raw
            .rules
            .iter()
            .map(|rule| {
                compile_gate(&gate_of(rule))
                    .map_err(|e| ManifestError::Invalid(format!("rule {}: {e}", rule.id)))
            })
            .collect::<Result<_, _>>()?;
        let prompts = raw
            .prompts
            .into_iter()
            .enumerate()
            .map(|(i, p)| {
                p.into_spec()
                    .map_err(|e| ManifestError::Invalid(format!("prompt {}: {e}", i + 1)))
            })
            .collect::<Result<_, _>>()?;
        let mode_key = raw
            .mode_key
            .as_deref()
            .map(KeyInput::from_str)
            .transpose()
            .map_err(|e| ManifestError::Invalid(format!("mode_key: {e}")))?;
        let tool = raw
            .tool
            .clone()
            .map(RawRecipe::into_recipe)
            .transpose()
            .map_err(ManifestError::Invalid)?;
        Ok(Self {
            id: raw.id,
            version: raw.version,
            min_engine_version: raw.min_engine_version,
            aliases: raw.aliases,
            rules: raw.rules,
            compiled,
            prompts,
            mode_key,
            tool,
            name: raw.name,
            session_env: raw.session_env,
            needs_arg: raw.needs_arg,
        })
    }

    /// Variables the agent sets for the commands it runs.
    pub fn session_env(&self) -> &[String] {
        &self.session_env
    }

    /// The first arguments under which the program is the agent; empty
    /// when any run of it is.
    pub fn needs_arg(&self) -> &[String] {
        &self.needs_arg
    }

    /// The agent's name as its maker writes it, if the manifest says.
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// How the agent is installed and updated, if the manifest says.
    pub fn tool(&self) -> Option<&Recipe> {
        self.tool.as_ref()
    }

    /// The prompt Termada types `kind` answers into, if the manifest has one.
    pub fn prompt(&self, kind: RequestKind) -> Option<&PromptSpec> {
        self.prompts.iter().find(|p| p.kind == kind)
    }

    /// The key that cycles the agent's permission mode, if it has one.
    pub fn mode_key(&self) -> Option<&KeyInput> {
        self.mode_key.as_ref()
    }

    /// The agent this manifest is for.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The manifest's version, such as `2026.10.11.1`.
    pub fn version(&self) -> Option<&str> {
        self.version.as_deref()
    }

    /// The oldest engine the manifest says it works with.
    pub fn min_engine_version(&self) -> Option<u32> {
        self.min_engine_version
    }

    /// Whether it reads the screen at all; an agent without rules reports
    /// its state through hooks.
    pub fn has_rules(&self) -> bool {
        !self.rules.is_empty()
    }

    /// Other names the agent goes by.
    pub fn aliases(&self) -> &[String] {
        &self.aliases
    }

    /// Reads the state off `input`: the matching rule with the highest
    /// priority wins (the first listed on a tie); no match falls back to idle.
    pub fn evaluate(&self, input: Input<'_>) -> Detection {
        let mut matched: Option<&ManifestRule> = None;
        let mut screen: Option<&ManifestRule> = None;
        for (rule, gate) in self.rules.iter().zip(&self.compiled) {
            let text = region(input, &rule.region);
            if !gate_matches(gate, text, &text.to_lowercase()) {
                continue;
            }
            if matched.is_none_or(|m| m.priority < rule.priority) {
                matched = Some(rule);
            }
            // The title can still be spinning while the live screen asks
            // a question. Respect the screen's own rule order, including viewers.
            if !matches!(rule.region.trim(), "osc_title" | "osc_progress")
                && screen.is_none_or(|m| m.priority < rule.priority)
            {
                screen = Some(rule);
            }
        }
        let Some(rule) = matched else {
            return Detection::idle_fallback();
        };
        let state = rule.state.map_or(AgentState::Unknown, AgentState::from);
        let screen_blocker =
            screen.is_some_and(|r| r.visible_blocker && r.state == Some(ManifestState::Blocked));
        Detection {
            state,
            rule_id: Some(rule.id.clone()),
            skip_state_update: rule.skip_state_update
                || (state == AgentState::Working && screen.is_some_and(|r| r.skip_state_update)),
            visible_idle: rule.visible_idle && state == AgentState::Idle,
            visible_blocker: (rule.visible_blocker && state == AgentState::Blocked)
                || (state == AgentState::Working && screen_blocker),
            screen_blocker,
            visible_working: rule.visible_working && state == AgentState::Working,
        }
    }

    /// Every rule's reading of `input`, in the order they are listed; the
    /// rule [`Manifest::evaluate`] picks is among the matched ones. Adapted
    /// from Herdr's `src/detect/manifest.rs` (`evaluate_loaded_manifest`,
    /// `rule_evidence`; Copyright Herdr contributors, Apache-2.0; see
    /// NOTICE).
    pub fn explain(&self, input: Input<'_>) -> Vec<RuleResult> {
        const PREVIEW_CHARS: usize = 240;
        self.rules
            .iter()
            .zip(&self.compiled)
            .map(|(rule, gate)| {
                let text = region(input, &rule.region);
                let mut preview: String = text.chars().take(PREVIEW_CHARS).collect();
                if text.chars().count() > PREVIEW_CHARS {
                    preview.push_str("...");
                }
                RuleResult {
                    id: rule.id.clone(),
                    priority: rule.priority,
                    region: rule.region.clone(),
                    state: rule.state.map_or(AgentState::Unknown, AgentState::from),
                    matched: gate_matches(gate, text, &text.to_lowercase()),
                    contains: rule.contains.clone(),
                    regex: rule.regex.clone(),
                    line_regex: rule.line_regex.clone(),
                    groups: (rule.all.len(), rule.any.len(), rule.not_gate.len()),
                    region_bytes: text.len(),
                    region_preview: preview,
                }
            })
            .collect()
    }
}

fn gate_of(rule: &ManifestRule) -> ManifestGate {
    ManifestGate {
        all: rule.all.clone(),
        any: rule.any.clone(),
        not_gate: rule.not_gate.clone(),
        contains: rule.contains.clone(),
        regex: rule.regex.clone(),
        line_regex: rule.line_regex.clone(),
    }
}

#[derive(Default)]
struct Complexity {
    gates: usize,
    matchers: usize,
}

fn validate(manifest: &RawManifest) -> Result<(), String> {
    if manifest.rules.is_empty() && manifest.agent.is_none() {
        return Err("manifest must contain at least one rule".into());
    }
    if manifest.agent.is_some()
        && manifest
            .min_engine_version
            .is_none_or(|v| v < AGENT_TABLE_ENGINE_VERSION)
    {
        return Err(format!(
            "an [agent] table needs min_engine_version = {AGENT_TABLE_ENGINE_VERSION} or more"
        ));
    }
    if manifest.rules.len() > MAX_RULES_PER_MANIFEST {
        return Err(format!(
            "manifest contains {} rules, max is {MAX_RULES_PER_MANIFEST}",
            manifest.rules.len()
        ));
    }
    if manifest.tool.is_some()
        && manifest
            .min_engine_version
            .is_none_or(|v| v < TOOL_ENGINE_VERSION)
    {
        return Err(format!(
            "a [tool] recipe needs min_engine_version = {TOOL_ENGINE_VERSION} or more"
        ));
    }
    if (!manifest.session_env.is_empty() || !manifest.needs_arg.is_empty())
        && manifest
            .min_engine_version
            .is_none_or(|v| v < SESSION_ENGINE_VERSION)
    {
        return Err(format!(
            "session_env and needs_arg need min_engine_version = {SESSION_ENGINE_VERSION} or more"
        ));
    }
    if let Some(name) = &manifest.name {
        if manifest
            .min_engine_version
            .is_none_or(|v| v < NAME_ENGINE_VERSION)
        {
            return Err(format!(
                "a name needs min_engine_version = {NAME_ENGINE_VERSION} or more"
            ));
        }
        let chars = name.chars().count();
        if name.trim() != name
            || !(1..=MAX_NAME_CHARS).contains(&chars)
            || name.chars().any(char::is_control)
        {
            return Err(format!(
                "name must be 1 to {MAX_NAME_CHARS} characters with no control characters or outer spaces"
            ));
        }
    }
    if let Some(v) = manifest.min_engine_version
        && v > ENGINE_VERSION
    {
        return Err(format!(
            "manifest requires engine {v}, this engine is {ENGINE_VERSION}"
        ));
    }
    let mut complexity = Complexity::default();
    for rule in &manifest.rules {
        if rule.id.trim().is_empty() {
            return Err("manifest rule id must not be empty".into());
        }
        if rule.skip_state_update {
            if rule.state != Some(ManifestState::Unknown) {
                return Err(format!(
                    "rule {} uses skip_state_update without state = \"unknown\"",
                    rule.id
                ));
            }
            if rule.visible_idle || rule.visible_blocker || rule.visible_working {
                return Err(format!(
                    "rule {} uses skip_state_update with visible state evidence",
                    rule.id
                ));
            }
        }
        validate_region_name(&rule.region)
            .map_err(|e| format!("rule {} uses invalid region: {e}", rule.id))?;
        if rule.region.trim().starts_with("top_non_empty_lines(")
            && manifest
                .min_engine_version
                .is_some_and(|v| v < TOP_NON_EMPTY_LINES_ENGINE_VERSION)
        {
            return Err(format!(
                "rule {} uses top_non_empty_lines but min_engine_version is below \
                 {TOP_NON_EMPTY_LINES_ENGINE_VERSION}",
                rule.id
            ));
        }
        validate_gate(&gate_of(rule), "rule", 0, &mut complexity)
            .map_err(|e| format!("rule {} has invalid matcher gates: {e}", rule.id))?;
    }
    Ok(())
}

fn validate_gate(
    gate: &ManifestGate,
    context: &str,
    depth: usize,
    complexity: &mut Complexity,
) -> Result<(), String> {
    count_gate(gate, context, depth, complexity)?;
    if !has_positive_matcher(gate) {
        return Err(format!("{context} must contain a positive matcher"));
    }
    for nested in &gate.all {
        validate_gate(nested, "all gate", depth + 1, complexity)?;
    }
    for nested in &gate.any {
        validate_gate(nested, "any gate", depth + 1, complexity)?;
    }
    for nested in &gate.not_gate {
        if !has_any_matcher(nested) {
            return Err(format!("{context} contains an empty not gate"));
        }
        validate_not_gate(nested, depth + 1, complexity)?;
    }
    Ok(())
}

fn validate_not_gate(
    gate: &ManifestGate,
    depth: usize,
    complexity: &mut Complexity,
) -> Result<(), String> {
    count_gate(gate, "not gate", depth, complexity)?;
    if !has_any_matcher(gate) {
        return Err("not gate must contain a matcher".into());
    }
    for nested in &gate.all {
        validate_gate(nested, "not all gate", depth + 1, complexity)?;
    }
    for nested in &gate.any {
        validate_gate(nested, "not any gate", depth + 1, complexity)?;
    }
    for nested in &gate.not_gate {
        validate_not_gate(nested, depth + 1, complexity)?;
    }
    Ok(())
}

/// Charges one gate against the depth, gate, and matcher limits and checks
/// its own patterns.
fn count_gate(
    gate: &ManifestGate,
    context: &str,
    depth: usize,
    complexity: &mut Complexity,
) -> Result<(), String> {
    if depth > MAX_GATE_DEPTH {
        return Err(format!("{context} exceeds max gate depth {MAX_GATE_DEPTH}"));
    }
    complexity.gates += 1;
    if complexity.gates > MAX_TOTAL_GATES {
        return Err(format!("manifest exceeds max gate count {MAX_TOTAL_GATES}"));
    }
    let matchers = gate.contains.len() + gate.regex.len() + gate.line_regex.len();
    if matchers > MAX_MATCHERS_PER_GATE {
        return Err(format!(
            "{context} has {matchers} direct matchers, max is {MAX_MATCHERS_PER_GATE}"
        ));
    }
    complexity.matchers += matchers;
    if complexity.matchers > MAX_TOTAL_MATCHERS {
        return Err(format!(
            "manifest exceeds max matcher count {MAX_TOTAL_MATCHERS}"
        ));
    }
    let all_matchers = gate
        .contains
        .iter()
        .chain(&gate.regex)
        .chain(&gate.line_regex);
    if all_matchers
        .clone()
        .any(|m| m.chars().count() > MAX_MATCHER_CHARS)
    {
        return Err(format!(
            "{context} matcher exceeds max length {MAX_MATCHER_CHARS}"
        ));
    }
    for (field, patterns) in [("regex", &gate.regex), ("line_regex", &gate.line_regex)] {
        for pattern in patterns {
            Regex::new(pattern)
                .map_err(|e| format!("{context} has invalid {field} {pattern:?}: {e}"))?;
        }
    }
    Ok(())
}

fn has_positive_matcher(gate: &ManifestGate) -> bool {
    !gate.contains.is_empty()
        || !gate.regex.is_empty()
        || !gate.line_regex.is_empty()
        || !gate.all.is_empty()
        || !gate.any.is_empty()
}

fn has_any_matcher(gate: &ManifestGate) -> bool {
    has_positive_matcher(gate) || !gate.not_gate.is_empty()
}

/// Checks a region name, with its line count where it takes one.
pub fn validate_region_name(spec: &str) -> Result<(), String> {
    let trimmed = spec.trim();
    match trimmed {
        "whole_recent"
        | "after_last_prompt_marker"
        | "before_current_prompt_marker"
        | "whole_recent_without_current_prompt_marker"
        | "current_prompt_block_marker"
        | "after_current_prompt_block_marker"
        | "prompt_box_body"
        | "above_prompt_box"
        | "last_non_empty_above_prompt_box"
        | "after_last_horizontal_rule"
        | "osc_title"
        | "osc_progress" => Ok(()),
        _ if region_count(trimmed, "bottom_lines").is_some()
            || region_count(trimmed, "bottom_non_empty_lines").is_some()
            || top_region_count(trimmed).is_some() =>
        {
            Ok(())
        }
        _ => Err(trimmed.to_owned()),
    }
}

fn compile_gate(gate: &ManifestGate) -> Result<CompiledGate, String> {
    let compile = |patterns: &[String]| {
        patterns
            .iter()
            .map(|p| Regex::new(p).map_err(|e| e.to_string()))
            .collect::<Result<Vec<_>, _>>()
    };
    Ok(CompiledGate {
        all: gate
            .all
            .iter()
            .map(compile_gate)
            .collect::<Result<_, _>>()?,
        any: gate
            .any
            .iter()
            .map(compile_gate)
            .collect::<Result<_, _>>()?,
        not_gate: gate
            .not_gate
            .iter()
            .map(compile_gate)
            .collect::<Result<_, _>>()?,
        contains: gate.contains.iter().map(|n| n.to_lowercase()).collect(),
        regex: compile(&gate.regex)?,
        line_regex: compile(&gate.line_regex)?,
    })
}

/// A gate matches when every `contains` (case-insensitive), `regex`, and
/// `line_regex` (any one line) matches, every `all` gate matches, at least
/// one `any` gate matches (if there are any), and no `not` gate matches.
fn gate_matches(gate: &CompiledGate, text: &str, lower: &str) -> bool {
    gate.contains.iter().all(|needle| lower.contains(needle))
        && gate.regex.iter().all(|re| re.is_match(text))
        && gate
            .line_regex
            .iter()
            .all(|re| text.lines().any(|line| re.is_match(line)))
        && gate.all.iter().all(|g| gate_matches(g, text, lower))
        && (gate.any.is_empty() || gate.any.iter().any(|g| gate_matches(g, text, lower)))
        && !gate.not_gate.iter().any(|g| gate_matches(g, text, lower))
}

/// The part of the input a rule's region names.
pub fn region<'a>(input: Input<'a>, spec: &str) -> &'a str {
    let trimmed = spec.trim();
    let content = input.screen;
    match trimmed {
        "osc_title" => input.osc_title,
        "osc_progress" => input.osc_progress,
        "whole_recent" => content,
        "after_last_prompt_marker" => after_last_prompt_marker(content),
        "before_current_prompt_marker" => before_current_prompt_marker(content),
        "whole_recent_without_current_prompt_marker" => {
            if current_prompt_index(&lines(content)).is_some() {
                ""
            } else {
                content
            }
        }
        "current_prompt_block_marker" => current_prompt_block_marker(content).unwrap_or(""),
        "after_current_prompt_block_marker" => {
            after_current_prompt_block_marker(content).unwrap_or("")
        }
        "prompt_box_body" => prompt_box_body(content).unwrap_or(""),
        "above_prompt_box" => above_prompt_box(content),
        "last_non_empty_above_prompt_box" => last_non_empty_line(above_prompt_box(content)),
        "after_last_horizontal_rule" => after_last_horizontal_rule(content),
        _ => {
            if let Some(count) = region_count(trimmed, "bottom_lines") {
                bottom_lines(content, count)
            } else if let Some(count) = region_count(trimmed, "bottom_non_empty_lines") {
                bottom_non_empty_lines(content, count)
            } else if let Some(count) = top_region_count(trimmed) {
                top_non_empty_lines(content, count)
            } else {
                ""
            }
        }
    }
}

fn lines(content: &str) -> Vec<&str> {
    content.lines().collect()
}

fn region_count(spec: &str, name: &str) -> Option<usize> {
    spec.strip_prefix(name)?
        .strip_prefix('(')?
        .strip_suffix(')')?
        .parse()
        .ok()
}

fn top_region_count(spec: &str) -> Option<usize> {
    let count = spec
        .strip_prefix("top_non_empty_lines")?
        .strip_prefix('(')?
        .strip_suffix(')')?;
    if count.starts_with('0') || !count.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    count
        .parse::<usize>()
        .ok()
        .filter(|c| *c <= MAX_TOP_REGION_LINE_COUNT)
}

fn bottom_lines(content: &str, count: usize) -> &str {
    let lines = lines(content);
    from_line(content, &lines, lines.len().saturating_sub(count))
}

fn bottom_non_empty_lines(content: &str, count: usize) -> &str {
    let lines = lines(content);
    let Some(start) = lines
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, l)| !l.trim().is_empty())
        .take(count)
        .last()
        .map(|(i, _)| i)
    else {
        return "";
    };
    from_line(content, &lines, start)
}

fn top_non_empty_lines(content: &str, count: usize) -> &str {
    let lines = lines(content);
    let Some(end) = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
        .take(count)
        .last()
        .map(|(i, _)| i)
    else {
        return "";
    };
    &content[..line_start(content, &lines, end + 1)]
}

fn after_last_prompt_marker(content: &str) -> &str {
    let lines = lines(content);
    match lines.iter().rposition(|l| prompt_line(l)) {
        Some(i) => from_line(content, &lines, i + 1),
        None => content,
    }
}

fn before_current_prompt_marker(content: &str) -> &str {
    let lines = lines(content);
    match current_prompt_index(&lines) {
        Some(i) => &content[..line_start(content, &lines, i)],
        None => content,
    }
}

fn current_prompt_block_marker(content: &str) -> Option<&str> {
    let lines = lines(content);
    let prompt = current_prompt_index(&lines)?;
    lines[..prompt]
        .iter()
        .rev()
        .find(|l| block_marker_line(l))
        .copied()
}

fn after_current_prompt_block_marker(content: &str) -> Option<&str> {
    let lines = lines(content);
    let prompt = current_prompt_index(&lines)?;
    let block = lines[..prompt].iter().rposition(|l| block_marker_line(l))?;
    Some(from_line(content, &lines, block))
}

/// The last prompt line, if no block marker follows it.
fn current_prompt_index(lines: &[&str]) -> Option<usize> {
    let prompt = lines.iter().rposition(|l| prompt_line(l))?;
    if lines[prompt + 1..].iter().any(|l| block_marker_line(l)) {
        return None;
    }
    Some(prompt)
}

fn prompt_line(line: &str) -> bool {
    line == "›" || line.starts_with("› ")
}

fn block_marker_line(line: &str) -> bool {
    line.starts_with(['•', '■', '✗', '✓'])
}

fn prompt_box_body(content: &str) -> Option<&str> {
    let lines = lines(content);
    let top = prompt_box_top(&lines)?;
    let start = line_start(content, &lines, top + 1);
    let end_index = lines[top + 1..]
        .iter()
        .position(|l| horizontal_rule(l))
        .map_or(lines.len(), |r| top + 1 + r);
    let end = line_start(content, &lines, end_index);
    Some(&content[start.min(end)..end])
}

fn above_prompt_box(content: &str) -> &str {
    let lines = lines(content);
    match prompt_box_top(&lines) {
        Some(top) => &content[..line_start(content, &lines, top)],
        None => content,
    }
}

fn after_last_horizontal_rule(content: &str) -> &str {
    let mut last_rule_end = 0;
    let mut offset = 0;
    for line in content.lines() {
        let next = offset + line.len() + 1;
        if horizontal_rule(line) {
            last_rule_end = next.min(content.len());
        }
        offset = next;
    }
    &content[last_rule_end..]
}

fn last_non_empty_line(content: &str) -> &str {
    content
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
}

/// The top border of the prompt box: the second horizontal rule from the bottom.
fn prompt_box_top(lines: &[&str]) -> Option<usize> {
    lines
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, l)| horizontal_rule(l))
        .nth(1)
        .map(|(i, _)| i)
}

/// A line of `─`, optionally followed by a label when the rule is at least
/// three characters long.
fn horizontal_rule(line: &str) -> bool {
    let trimmed = line.trim();
    let rule_chars = trimmed.chars().take_while(|&c| c == '─').count();
    if rule_chars == 0 {
        return false;
    }
    let rule_bytes = rule_chars * '─'.len_utf8();
    trimmed[rule_bytes..].trim_start().is_empty() || rule_chars >= 3
}

fn from_line<'a>(content: &'a str, lines: &[&str], index: usize) -> &'a str {
    &content[line_start(content, lines, index)..]
}

/// The byte offset where line `index` starts.
fn line_start(content: &str, lines: &[&str], index: usize) -> usize {
    lines[..index.min(lines.len())]
        .iter()
        .map(|l| l.len() + 1)
        .sum::<usize>()
        .min(content.len())
}
