// Adapted from Herdr's `src/api/schema.rs` (Copyright Herdr contributors,
// Apache-2.0; see NOTICE). Changes: tests removed, and a JSON Schema document and the protocol version added.

use serde::{Deserialize, Serialize};

pub mod agents;
pub mod common;
pub mod events;
pub mod integrations;
pub mod operations;
pub mod panes;
pub mod plugins;
pub mod response;
pub mod server;
pub mod session;
pub mod tabs;
pub mod termada;
pub mod workspaces;
pub mod worktrees;

pub use agents::*;
pub use common::*;
pub use events::*;
pub use integrations::*;
pub use panes::*;
pub use plugins::*;
pub use response::*;
pub use server::*;
pub use session::*;
pub use tabs::*;
pub use termada::*;
pub use workspaces::*;
pub use worktrees::*;

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Request {
    pub id: String,
    #[serde(flatten)]
    pub method: Method,
}

// Variant order and parameter types preserve the existing wire contract.
// The two flags are independent: presentation impact, then client-shell admission.
operations::define_operations! {
    Ping(PingParams) => "ping";
    ServerReloadConfig(EmptyParams) => "server.reload_config";
    NotificationShow(NotificationShowParams) => "notification.show";
    SessionSnapshot(EmptyParams) => "session.snapshot";
    WorkspaceCreate(WorkspaceCreateParams) => "workspace.create";
    WorkspaceList(EmptyParams) => "workspace.list";
    WorkspaceGet(WorkspaceTarget) => "workspace.get";
    WorkspaceFocus(WorkspaceTarget) => "workspace.focus";
    WorkspaceRename(WorkspaceRenameParams) => "workspace.rename";
    WorkspaceMove(WorkspaceMoveParams) => "workspace.move";
    WorkspaceMoveBlock(WorkspaceMoveBlockParams) => "workspace.move_block";
    WorkspaceReportMetadata(WorkspaceReportMetadataParams) => "workspace.report_metadata";
    WorkspaceClose(WorkspaceCloseParams) => "workspace.close";
    WorktreeList(WorktreeListParams) => "worktree.list";
    WorktreeCreate(WorktreeCreateParams) => "worktree.create";
    WorktreeOpen(WorktreeOpenParams) => "worktree.open";
    WorktreeRemove(WorktreeRemoveParams) => "worktree.remove";
    TabCreate(TabCreateParams) => "tab.create";
    TabList(TabListParams) => "tab.list";
    TabGet(TabTarget) => "tab.get";
    TabFocus(TabTarget) => "tab.focus";
    TabRename(TabRenameParams) => "tab.rename";
    TabMove(TabMoveParams) => "tab.move";
    TabClose(TabTarget) => "tab.close";
    AgentList(EmptyParams) => "agent.list";
    AgentGet(AgentTarget) => "agent.get";
    AgentRead(AgentReadParams) => "agent.read";
    AgentExplain(AgentTarget) => "agent.explain";
    AgentSendKeys(AgentSendKeysParams) => "agent.send_keys";
    AgentRename(AgentRenameParams) => "agent.rename";
    AgentViewSet(AgentViewSetParams) => "agent.view.set";
    AgentViewClear(AgentViewClearParams) => "agent.view.clear";
    AgentFocus(AgentTarget) => "agent.focus";
    AgentStart(AgentStartParams) => "agent.start";
    AgentPrompt(AgentPromptParams) => "agent.prompt";
    AgentWait(AgentWaitParams) => "agent.wait";
    PaneSplit(PaneSplitParams) => "pane.split";
    PaneSwap(PaneSwapParams) => "pane.swap";
    PaneMove(PaneMoveParams) => "pane.move";
    PaneZoom(PaneZoomParams) => "pane.zoom";
    PaneLayout(PaneLayoutParams) => "pane.layout";
    PaneProcessInfo(PaneProcessInfoParams) => "pane.process_info";
    LayoutExport(LayoutExportParams) => "layout.export";
    LayoutApply(LayoutApplyParams) => "layout.apply";
    LayoutSetSplitRatio(LayoutSetSplitRatioParams) => "layout.set_split_ratio";
    PaneNeighbor(PaneNeighborParams) => "pane.neighbor";
    PaneEdges(PaneEdgesParams) => "pane.edges";
    PaneFocusDirection(PaneFocusDirectionParams) => "pane.focus_direction";
    PaneResize(PaneResizeParams) => "pane.resize";
    PaneScroll(PaneScrollParams) => "pane.scroll";
    PaneClear(PaneTarget) => "pane.clear";
    PaneUnlead(PaneTarget) => "pane.unlead";
    PaneList(PaneListParams) => "pane.list";
    PaneCurrent(PaneCurrentParams) => "pane.current";
    PaneGet(PaneTarget) => "pane.get";
    PaneFocus(PaneTarget) => "pane.focus";
    PaneInputSet(PaneInputSetParams) => "pane.input.set";
    PaneLinkActivate(PaneLinkActivateParams) => "pane.link.activate";
    PaneLinkResolve(PaneLinkActivateParams) => "pane.link.resolve";
    PaneRename(PaneRenameParams) => "pane.rename";
    PaneSendText(PaneSendTextParams) => "pane.send_text";
    PaneSendKeys(PaneSendKeysParams) => "pane.send_keys";
    PaneSendInput(PaneSendInputParams) => "pane.send_input";
    PaneRead(PaneReadParams) => "pane.read";
    PaneReportAgent(PaneReportAgentParams) => "pane.report_agent";
    PaneReportAgentSession(PaneReportAgentSessionParams) => "pane.report_agent_session";
    PaneReportMetadata(PaneReportMetadataParams) => "pane.report_metadata";
    PaneReportPr(PaneReportPrParams) => "pane.report_pr";
    PaneRemovePr(PaneRemovePrParams) => "pane.remove_pr";
    PaneClearAgentAuthority(PaneClearAgentAuthorityParams) => "pane.clear_agent_authority";
    PaneReleaseAgent(PaneReleaseAgentParams) => "pane.release_agent";
    PaneClose(PaneTarget) => "pane.close";
    PopupClose(EmptyParams) => "popup.close";
    EventsSubscribe(EventsSubscribeParams) => "events.subscribe";
    PaneWaitForOutput(PaneWaitForOutputParams) => "pane.wait_for_output";
    IntegrationList(EmptyParams) => "integration.list";
    PluginLink(PluginLinkParams) => "plugin.link";
    PluginList(PluginListParams) => "plugin.list";
    PluginUnlink(PluginUnlinkParams) => "plugin.unlink";
    PluginEnable(PluginSetEnabledParams) => "plugin.enable";
    PluginDisable(PluginSetEnabledParams) => "plugin.disable";
    PluginActionList(PluginActionListParams) => "plugin.action.list";
    PluginActionInvoke(PluginActionInvokeParams) => "plugin.action.invoke";
    PluginLogList(PluginLogListParams) => "plugin.log.list";
    PluginPaneOpen(PluginPaneOpenParams) => "plugin.pane.open";
    PluginPaneFocus(PluginPaneFocusParams) => "plugin.pane.focus";
    PluginPaneClose(PluginPaneCloseParams) => "plugin.pane.close";
    TurnList(TurnListParams) => "turn.list";
    TurnGet(TurnTarget) => "turn.get";
    TurnDiff(TurnDiffParams) => "turn.diff";
    TurnRestorePlan(TurnRestorePlanParams) => "turn.restore_plan";
    TurnRestore(TurnRestoreParams) => "turn.restore";
    TurnRestoreUndo(TurnTarget) => "turn.restore_undo";
    ReviewDiff(ReviewDiffParams) => "review.diff";
    ReviewFile(ReviewFileParams) => "review.file";
    ReviewPullRequest(PaneTarget) => "review.pull_request";
    CommentList(PaneTarget) => "comment.list";
    CommentAdd(CommentAddParams) => "comment.add";
    CommentEdit(CommentEditParams) => "comment.edit";
    CommentDelete(CommentTarget) => "comment.delete";
    CommentSend(PaneTarget) => "comment.send";
    RequestList(RequestListParams) => "request.list";
    RequestGet(RequestTarget) => "request.get";
    RequestAnswer(RequestAnswerParams) => "request.answer";
    MachineList(EmptyParams) => "machine.list";
    BriefingGet(BriefingGetParams) => "briefing.get";
    AgentMessage(AgentMessageParams) => "agent.message";
}

/// The protocol version a `ping` reports; plugins compare it with the one
/// they were written for.
pub const PROTOCOL_VERSION: u32 = 22;

/// Every request, reply and event as JSON Schema, for `api schema`.
pub fn document() -> serde_json::Value {
    serde_json::json!({
        "protocol": PROTOCOL_VERSION,
        "schema_version": 1,
        "schemas": {
            "request": schemars::schema_for!(Request),
            "success_response": schemars::schema_for!(SuccessResponse),
            "error_response": schemars::schema_for!(ErrorResponse),
            "event": schemars::schema_for!(EventEnvelope),
        },
    })
}
