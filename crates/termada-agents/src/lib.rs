//! What Termada knows about the coding agents in its panes:
//!
//! - which agent runs in a pane, from its foreground processes, and what it
//!   is doing, from detection manifests read against its screen;
//! - connecting an agent: its hooks or plugin, and Termada's MCP server, in
//!   its own settings beside the user's;
//! - what a connected agent's hooks send, turned into pane reports;
//! - its conversations on disk: threads, plans, context use, resuming and
//!   saving.
//!
//! Reports from a connected agent take precedence over detection, which is
//! the best guess when there are none.

pub mod agent_hooks;
pub mod archive;
pub mod ask;
pub mod background;
pub mod catalog;
pub mod chat;
pub mod codex;
pub mod codex_config;
pub mod codex_trust;
pub mod detect;
pub(crate) mod hermes_config;
pub mod hooks;
mod identity;
pub mod install;
pub(crate) mod kimi_config;
pub(crate) mod limits;
pub mod manifest;
pub mod mcp_config;
pub(crate) mod opencode_config;
pub mod plans;
pub mod process;
pub mod prompts;
pub mod report_json;
pub mod resume;
pub mod saved;
pub mod saving;
mod tail;
pub mod thread;
pub mod tools;

pub use background::{background_agents, background_shells, input_empty, not_saving};
pub use detect::{
    AgentId, IdleHold, RulesInUse, Source, agent, agent_for, agent_named, agent_process,
    all_agents, caller_agent, detect, executable, explain, keeper_of, known_agent, mode_key,
    prompt_for, rules_in_use, session_env, start_refusal, under_shared_server, use_manifests,
};
pub use identity::can;
pub use manifest::{Detection, Input, Manifest, ManifestError};
pub use process::{
    Environment, ForegroundJob, ForegroundProcess, ProcessStart, ancestors, cwd, environ,
    foreground_group, foreground_job, leader_name, live_group, peer_pid, process_start,
    session_marker, shell_in_front,
};
