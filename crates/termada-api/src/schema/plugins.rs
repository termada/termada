// Adapted from Herdr's `src/api/schema/plugins.rs` (Copyright Herdr contributors,
// Apache-2.0; see NOTICE). Changes: tests removed, and module paths set for this crate. The managed-path helpers are removed, and PopupSize comes from termada-config.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::common::AgentStatus;
use super::common::SplitDirection;
use super::panes::PaneInfo;
use super::workspaces::WorkspaceWorktreeInfo;
use crate::cli::plugin::bindings;
use crate::cli::projection::{Field, cli_params};
use termada_proto::PopupSize;
pub use termada_proto::plugin::{
    Plugin as InstalledPluginInfo, PluginActionContext, PluginManifestAction, PluginManifestBuild,
    PluginManifestEventHook, PluginManifestLinkHandler, PluginManifestPane, PluginManifestStartup,
    PluginPanePlacement, PluginPlatform, PluginSourceInfo, PluginSourceKind,
};

cli_params! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
    pub struct PluginLinkParams => PluginLinkProjection {
        pub path: String => Field::new(String::new()).input(bindings::path()),
        #[serde(default = "super::common::default_true")]
        pub enabled: bool => Field::new(true)
            .input(bindings::boolean("disabled", false))
            .input(bindings::boolean("enabled", true)),
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub source: Option<PluginSourceInfo> => Field::new(None::<PluginSourceInfo>),
    }
}

cli_params! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, Default)]
    pub struct PluginListParams => PluginListProjection {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub plugin_id: Option<String> => Field::new(None).input(bindings::optional_text("plugin", "ID")),
    }
}

cli_params! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
    pub struct PluginUnlinkParams => PluginUnlinkProjection {
        pub plugin_id: String => Field::new(String::new()).input(bindings::id("plugin_id", "PLUGIN_ID")),
    }
}

cli_params! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
    pub struct PluginSetEnabledParams => PluginSetEnabledProjection {
        pub plugin_id: String => Field::new(String::new()).input(bindings::id("plugin_id", "PLUGIN_ID")),
    }
}

cli_params! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, Default)]
    pub struct PluginActionListParams => PluginActionListProjection {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub plugin_id: Option<String> => Field::new(None).input(bindings::optional_text("plugin", "ID")),
    }
}

cli_params! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, Default)]
    pub struct PluginLogListParams => PluginLogListProjection {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub plugin_id: Option<String> => Field::new(None).input(bindings::optional_text("plugin", "ID")),
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub limit: Option<usize> => Field::new(None).input(bindings::limit()),
    }
}

cli_params! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
    pub struct PluginActionInvokeParams => PluginActionInvokeProjection {
        pub action_id: String => Field::new(String::new()).input(bindings::id("action_id", "ACTION_ID")),
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub plugin_id: Option<String> => Field::new(None).input(bindings::optional_text("plugin", "ID")),
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub context: Option<PluginInvocationContext> => Field::new(Some(bindings::invocation_context())),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PluginCommandLogInfo {
    pub log_id: String,
    pub plugin_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    pub command: Vec<String>,
    pub status: PluginCommandStatus,
    pub started_unix_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_unix_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdout: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stderr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PluginCommandStatus {
    Running,
    Succeeded,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, Default)]
pub struct PluginInvocationContext {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<WorkspaceWorktreeInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused_pane_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused_pane_cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused_pane_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused_pane_status: Option<AgentStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invocation_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clicked_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_handler_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PluginActionInfo {
    pub plugin_id: String,
    pub action_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contexts: Vec<PluginActionContext>,
    pub command: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platforms: Option<Vec<PluginPlatform>>,
}

impl PluginActionInfo {
    pub fn qualified_id(&self) -> String {
        format!("{}.{}", self.plugin_id, self.action_id)
    }
}

cli_params! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
    pub struct PluginPaneOpenParams => PluginPaneOpenProjection {
        pub plugin_id: String => Field::new(String::new()).input(bindings::required_text("plugin", "ID").order(0)),
        pub entrypoint: String => Field::new(String::new()).input(bindings::required_text("entrypoint", "ID").order(1)),
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub placement: Option<PluginPanePlacement> => Field::new(None).input(bindings::placement().order(2)),
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub width: Option<PopupSize> => Field::new(None).input(bindings::width().hidden()),
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub height: Option<PopupSize> => Field::new(None).input(bindings::height().hidden()),
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub workspace_id: Option<String> => Field::new(None).input(bindings::optional_text("workspace", "ID").order(3)),
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub target_pane_id: Option<String> => Field::new(None).input(bindings::optional_text("target-pane", "PANE").order(4)),
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub direction: Option<SplitDirection> => Field::new(None).input(bindings::direction().order(5)),
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub cwd: Option<String> => Field::new(None).input(bindings::optional_text("cwd", "PATH").path().order(6)),
        #[serde(default)]
        pub focus: bool => Field::new(true)
            .input(bindings::boolean("focus", true).order(8))
            .input(bindings::boolean("no-focus", false).order(9)),
        #[serde(default, skip_serializing_if = "HashMap::is_empty")]
        pub env: HashMap<String, String> => Field::new(HashMap::new()).input(bindings::environment().order(7)),
    }
}

cli_params! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
    pub struct PluginPaneFocusParams => PluginPaneFocusProjection {
        pub pane_id: String => Field::new(String::new()).input(bindings::pane_id()),
    }
}

cli_params! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
    pub struct PluginPaneCloseParams => PluginPaneCloseProjection {
        pub pane_id: String => Field::new(String::new()).input(bindings::pane_id()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PluginPaneInfo {
    pub plugin_id: String,
    pub entrypoint: String,
    pub pane: PaneInfo,
}
