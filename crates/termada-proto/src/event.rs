//! Events: facts the daemon has written to its log. Models change only by
//! applying these, in `seq` order.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::agent_message::AgentMessage;
use crate::archive::ArchivedSession;
use crate::check::Check;
use crate::comment::Comment;
use crate::ids::{
    CommandId, CommentId, MessageId, PaneId, RequestId, SessionId, TabId, TurnId, WorkspaceId,
};
use crate::model::{
    AgentState, ExitReason, Layout, Pane, Pending, Session, StateSource, Subagent, Tab, Usage,
    Workspace,
};
use crate::plan::Plan;
use crate::request::{Answer, Request, Resolution};
use crate::restore::Restore;
use crate::screen::Size;
use crate::turn::{Checkpoint, FileChange, Turn, TurnEdge, TurnOutcome};

/// One logged fact with its place in the log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventEnvelope {
    /// Position in this machine's log; never reused.
    pub seq: u64,
    /// When it was written (Unix milliseconds).
    pub at_ms: i64,
    /// The command that caused it, if any.
    pub command_id: Option<CommandId>,
    /// The fact.
    pub event: Event,
}

/// A fact about layout or sessions.
// Messages are built, sent, and dropped one at a time, so boxing the large
// variants would add indirection without saving memory.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    /// A workspace was created.
    WorkspaceCreated {
        /// The new workspace.
        workspace: Workspace,
    },
    /// A workspace was renamed.
    WorkspaceRenamed {
        /// The workspace.
        id: WorkspaceId,
        /// The new name.
        label: String,
    },
    /// A workspace was closed.
    WorkspaceClosed {
        /// The workspace.
        id: WorkspaceId,
    },
    /// A tab was created.
    TabCreated {
        /// The new tab.
        tab: Tab,
    },
    /// A tab was renamed.
    TabRenamed {
        /// The tab.
        id: TabId,
        /// The new name.
        label: Option<String>,
    },
    /// A tab was closed.
    TabClosed {
        /// The tab.
        id: TabId,
    },
    /// A tab's panes were rearranged.
    LayoutChanged {
        tab: TabId,
        /// Its new layout.
        layout: Layout,
    },
    /// A pane now belongs to another tab; its program is untouched.
    PaneMoved {
        pane: PaneId,
        /// Its new tab.
        tab: TabId,
    },
    /// A tab now sits at `index` among a workspace's tabs.
    TabMoved {
        tab: TabId,
        /// Its workspace now.
        workspace: WorkspaceId,
        /// Its place there, clamped to the end.
        index: u32,
    },
    /// A workspace now sits at `index` in the manual order.
    WorkspaceMoved {
        /// The workspace.
        id: WorkspaceId,
        /// Its place, clamped to the end.
        index: u32,
    },
    /// The workspaces were put in a new manual order.
    WorkspacesReordered {
        /// Every workspace, in order.
        order: Vec<WorkspaceId>,
    },
    /// A pane and its session were created; its keeper starts after this commits.
    PaneCreated {
        pane: Pane,
        /// Its session.
        session: Session,
    },
    /// A pane's program started.
    PaneStarted {
        pane: PaneId,
        /// The program's process ID.
        child_pid: u32,
    },
    /// A pane's program ended.
    PaneExited {
        pane: PaneId,
        /// Exit code, when known.
        code: Option<i32>,
        /// Why.
        reason: ExitReason,
    },
    /// A pane's program was started again in its folder.
    PaneRestarted {
        pane: PaneId,
        /// What it runs now; empty for the login shell.
        argv: Vec<String>,
        /// A command typed into that shell once it starts: an agent
        /// resumed through the shell, so the shell's
        /// aliases, `PATH` and account folders hold.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        typed: Option<Vec<String>>,
    },
    /// A pane was closed and its session removed.
    PaneClosed { pane: PaneId },
    /// A pane was renamed.
    PaneRenamed {
        pane: PaneId,
        /// The new name.
        label: Option<String>,
    },
    /// A right click in a pane now goes to its program, or opens its menu.
    PaneRightClick {
        pane: PaneId,
        /// True when it goes to the program.
        to_program: bool,
    },
    /// A pane was limited to the panes it opens: it is in `scopes` now.
    PaneLimited {
        pane: PaneId,
        /// Its scopes, outermost first.
        scopes: Vec<crate::scope::ScopeRoot>,
    },
    /// A pane's worker has `lead` as its lead.
    PaneLed { pane: PaneId, lead: crate::Lead },
    /// A pane's worker was detached from its lead.
    PaneUnled { pane: PaneId },
    /// A pane's agent started or stopped hearing of its pull request.
    PanePrWatched { pane: PaneId, watch: bool },
    /// A schedule was kept, in place of any of the same name.
    ScheduleSet { schedule: crate::Schedule },
    /// A schedule was dropped, or ran for the last time.
    ScheduleDeleted { name: String },
    /// A schedule ran and runs next at `next_ms`.
    ScheduleRan { name: String, next_ms: i64 },
    /// A pane's size was pinned, or unpinned with `None`.
    PaneSizePinned {
        pane: PaneId,
        /// The size kept.
        size: Option<Size>,
    },
    /// A pane's program reported a new working folder.
    PaneCwdChanged {
        pane: PaneId,
        /// The folder.
        cwd: PathBuf,
    },
    /// Text or keys were accepted for a pane; the daemon types them after this commits.
    InputAccepted {
        pane: PaneId,
        /// Characters or keys accepted.
        units: u32,
    },
    /// The program in a session changed: a different agent, or none.
    SessionAgentChanged {
        session: SessionId,
        /// The agent now running, if any.
        agent: Option<String>,
        /// When (Unix milliseconds).
        at_ms: i64,
    },
    /// An agent's integration named its conversation.
    SessionIdentified {
        session: SessionId,
        /// The agent's own session ID.
        agent_session_id: Option<String>,
        /// Its transcript.
        agent_session_path: Option<PathBuf>,
        /// The command that resumes it.
        resume_argv: Option<Vec<String>>,
    },
    /// What an agent is doing changed.
    SessionActivity {
        session: SessionId,
        /// New state.
        state: AgentState,
        /// Where it came from.
        source: StateSource,
        /// The reporting integration, for reports.
        report_source: Option<String>,
        /// When (Unix milliseconds).
        at_ms: i64,
    },
    /// An agent started or stopped waiting on the user.
    SessionPending {
        session: SessionId,
        /// What it waits on; `None` when it moved on.
        pending: Option<Pending>,
        /// When (Unix milliseconds).
        at_ms: i64,
    },
    /// An agent finished a turn.
    SessionTurnFinished {
        session: SessionId,
        /// The agent's last message.
        summary: Option<String>,
        /// When (Unix milliseconds).
        at_ms: i64,
    },
    /// A session's metadata tokens changed; `tokens` is all it keeps.
    SessionTokens {
        session: SessionId,
        /// Its tokens.
        tokens: crate::Tokens,
    },
    /// A workspace's metadata tokens changed; `tokens` is all it keeps.
    WorkspaceTokens {
        /// The workspace.
        id: WorkspaceId,
        /// Its tokens.
        tokens: crate::Tokens,
    },
    /// A session's title changed.
    SessionTitled {
        session: SessionId,
        title: Option<String>,
    },
    /// A session was pinned or unpinned.
    SessionPinned {
        session: SessionId,
        /// Pinned or not.
        pinned: bool,
    },
    /// A session went into a group, or out of one.
    SessionGrouped {
        session: SessionId,
        group: Option<crate::Group>,
    },
    /// A session's idle agent was ended to free memory.
    SessionSlept { session: SessionId },
    /// Whether a session's agent starts again by itself.
    SessionWakesItself { session: SessionId, wakes: bool },
    /// A session's review base was chosen, or cleared.
    SessionBaseChosen {
        session: SessionId,
        base: Option<String>,
    },
    /// A session was snoozed, or its snooze ended.
    SessionSnoozed {
        session: SessionId,
        /// Until when (Unix milliseconds).
        until_ms: Option<i64>,
    },
    /// The user settled a session, or unsettled it.
    SessionSettled {
        session: SessionId,
        /// True when settled.
        settled: bool,
    },
    /// A working agent went quiet, silent since `since_ms`, or spoke again
    /// with `None`.
    SessionQuiet {
        session: SessionId,
        /// Silent since (Unix milliseconds).
        since_ms: Option<i64>,
    },
    /// The agent's permission mode changed.
    SessionModeChanged {
        session: SessionId,
        /// The mode, in the agent's words.
        mode: Option<String>,
    },
    /// The agent reported how much of its context and limits it has used.
    SessionUsage { session: SessionId, usage: Usage },
    /// The user looked at a session.
    SessionSeen { session: SessionId },
    /// An agent asked the user something.
    RequestOpened { request: Request },
    /// An answer is being typed into the pane; nobody else may answer.
    RequestAnswering {
        /// The request.
        id: RequestId,
        /// The answer being typed.
        answer: Answer,
        /// Where it came from.
        surface: String,
        /// Which device.
        device: Option<String>,
        /// When (Unix milliseconds).
        at_ms: i64,
    },
    /// A typed answer was not typed: the pane no longer showed the prompt.
    /// The request waits again.
    RequestAnswerFailed {
        /// The request.
        id: RequestId,
        /// Why, for the person who answered.
        reason: String,
    },
    /// A request reached its final status.
    RequestResolved {
        /// The request.
        id: RequestId,
        /// How.
        resolution: Resolution,
    },
    /// An agent turn began.
    TurnStarted { turn: Turn },
    /// The agent's integration reported the start of a turn its activity
    /// had already opened: the turn is now a reported one.
    TurnReported {
        turn: TurnId,
        /// The prompt, when the agent reports it.
        prompt: Option<String>,
        /// The agent's own turn ID, when it reports one.
        agent_turn_id: Option<String>,
    },
    /// The agent's edit tools wrote files during a turn.
    TurnAuthored {
        turn: TurnId,
        /// The files, absolute.
        paths: Vec<PathBuf>,
    },
    /// A turn ended.
    TurnEnded {
        turn: TurnId,
        /// How.
        outcome: TurnOutcome,
        /// The agent's last message.
        summary: Option<String>,
        /// When (Unix milliseconds).
        at_ms: i64,
    },
    /// A turn's worktree was captured.
    TurnCheckpointed {
        turn: TurnId,
        /// Which end.
        edge: TurnEdge,
        /// The capture.
        checkpoint: Checkpoint,
    },
    /// A turn's changed files in one worktree were counted.
    TurnSummarized {
        turn: TurnId,
        /// The files and their line counts.
        files: Vec<FileChange>,
        /// The worktree's top folder; absent, the turn's first.
        #[serde(default)]
        top: Option<PathBuf>,
    },
    /// A turn's worktrees could not all be compared with their start.
    TurnChangesUnavailable { turn: TurnId },
    /// A turn's files were put back to how they were before it.
    TurnRestored { turn: TurnId, restore: Restore },
    /// A turn's restore was undone.
    TurnRestoreUndone {
        turn: TurnId,
        /// When (Unix milliseconds).
        at_ms: i64,
    },
    /// Turns' checkpoints were dropped for their age or the size cap; the
    /// turns stay, without diffs.
    CheckpointsPruned { turns: Vec<TurnId> },
    /// The agent is to be told something with its next prompt.
    SessionNoticed {
        session: SessionId,
        /// What.
        text: String,
    },
    /// The notice went to the agent with a prompt.
    SessionNoticeDelivered {
        session: SessionId,
        /// What it said.
        text: String,
    },
    /// A subagent of the session's agent was seen, or more of it became
    /// known (its kind, its worktree).
    SubagentSeen {
        session: SessionId,
        subagent: Subagent,
    },
    /// A subagent ended.
    SubagentEnded {
        session: SessionId,
        /// The agent's own ID for it.
        id: String,
    },
    /// The number of shells the session's agent runs in the background
    /// changed.
    SessionBackground {
        session: SessionId,
        /// Shells running now.
        shells: u16,
        /// When (Unix milliseconds).
        at_ms: i64,
    },
    /// The session's agent said it saves no transcript of its conversation,
    /// so starting it again here would lose what it did since.
    SessionNotSaving { session: SessionId },
    /// The session's agent saves its conversation again, through a setting
    /// Termada turned on while it ran.
    SessionSaving { session: SessionId },
    /// The agent's plan changed.
    SessionPlanned {
        session: SessionId,
        /// The plan now.
        plan: Plan,
    },
    /// A pull request was tracked or refreshed on a session.
    SessionPrUpdated {
        session: SessionId,
        /// The pull request record (merged by canonical URL).
        pr: crate::TrackedPr,
    },
    /// A tracked pull request URL redirected to a new canonical URL (for
    /// example after a repository transfer or rename).
    SessionPrRedirected {
        session: SessionId,
        /// The old pull request URL to remove.
        from_url: String,
        /// The canonical pull request record (merged by canonical URL).
        pr: Box<crate::TrackedPr>,
    },
    /// A tracked pull request was removed from a session's list.
    SessionPrRemoved {
        session: SessionId,
        /// The pull request URL removed from `Session.prs`.
        url: String,
    },
    /// The agent ran test or lint commands during a turn.
    TurnChecked {
        turn: TurnId,
        /// The runs.
        checks: Vec<Check>,
    },
    /// A comment was queued.
    CommentAdded { comment: Comment },
    /// A queued comment's text changed.
    CommentEdited {
        comment: CommentId,
        /// The new text.
        text: String,
        /// When (Unix milliseconds).
        at_ms: i64,
    },
    /// A queued comment was deleted.
    CommentDeleted { comment: CommentId },
    /// The user sent comments; they are typed once the agent is idle.
    CommentsSending {
        comments: Vec<CommentId>,
        /// When (Unix milliseconds).
        at_ms: i64,
    },
    /// Comments were typed into the agent as one prompt.
    CommentsSent {
        comments: Vec<CommentId>,
        /// When (Unix milliseconds).
        at_ms: i64,
    },
    /// The agent took the prompt.
    CommentsDelivered {
        comments: Vec<CommentId>,
        /// When (Unix milliseconds).
        at_ms: i64,
    },
    /// Comments went back to the queue, not delivered.
    CommentsReturned {
        comments: Vec<CommentId>,
        /// Why.
        reason: String,
        /// When (Unix milliseconds).
        at_ms: i64,
    },
    /// A message was queued for an agent.
    MessageQueued { message: AgentMessage },
    /// The receiver gave the result a message asked for.
    MessageAnswered {
        message: MessageId,
        /// The result, as JSON.
        result: String,
        /// When (Unix milliseconds).
        at_ms: i64,
    },
    /// Messages were typed into their receiver as one prompt.
    MessagesTyped {
        messages: Vec<MessageId>,
        /// When (Unix milliseconds).
        at_ms: i64,
    },
    /// The receiver took the prompt.
    MessagesDelivered {
        messages: Vec<MessageId>,
        /// When (Unix milliseconds).
        at_ms: i64,
    },
    /// Messages will never reach their receiver.
    MessagesFailed {
        messages: Vec<MessageId>,
        /// Why.
        reason: String,
        /// When (Unix milliseconds).
        at_ms: i64,
    },
    /// A session went into the archive; its pane closes next.
    SessionArchived {
        /// What the archive keeps of it.
        archived: ArchivedSession,
    },
    /// An archived session came back.
    SessionUnarchived { session: SessionId },
    /// An archived session's record was deleted; its bundle files stay.
    ArchivedDeleted { session: SessionId },
    /// The user saved the archive's recovery key.
    ArchiveKeySaved,
    /// An archived session's bundle began going to a store: in one put,
    /// or as a new multipart upload whose parts follow.
    ArchiveUploadStarted {
        session: SessionId,
        store: String,
        /// The multipart upload, if it is one.
        upload_id: Option<String>,
    },
    /// One part of a multipart upload is stored.
    ArchivePartUploaded {
        session: SessionId,
        store: String,
        /// The part's number, from 1.
        part: u32,
        /// What the store calls it.
        id: String,
    },
    /// The copy in a store was read back and matches the bundle.
    ArchiveUploadVerified {
        session: SessionId,
        store: String,
        /// When (Unix milliseconds).
        at_ms: i64,
    },
    /// The local bundle was removed: every store has a checked copy and the
    /// rule's days are up.
    ArchiveBundleRemoved {
        session: SessionId,
        /// When (Unix milliseconds).
        at_ms: i64,
    },
    /// The agent's own files of an archived session were removed from this
    /// machine.
    ArchiveFreed {
        session: SessionId,
        /// The files removed.
        files: u32,
        /// Their size in bytes.
        bytes: u64,
        /// When (Unix milliseconds).
        at_ms: i64,
    },
    /// The user looked at a briefing built at `at_ms`.
    BriefingSeen {
        /// When the briefing was built (Unix milliseconds).
        at_ms: i64,
    },
    /// A workspace's folder changed branch or upstream; `None` when it is
    /// no longer in a repository.
    WorkspaceGit {
        /// The workspace.
        id: WorkspaceId,
        /// Its branch now.
        git: Option<crate::model::WorkspaceGit>,
    },
    /// An agent pane's folder went onto a branch other than its
    /// workspace's, or back; `None` when it shares its workspace's branch
    /// again or left the repository.
    PaneGit {
        pane: PaneId,
        /// Its own branch now.
        branch: Option<String>,
    },
    /// A plugin's view of the agents list was set, replaced or cleared.
    AgentViewChanged {
        /// The view now on, if any.
        view: Option<crate::agent_view::AgentView>,
    },
    /// A device paired over Termada Link.
    PeerPaired {
        /// The device.
        peer: crate::peer::Peer,
    },
    /// A device's pairing was taken back; its connections end.
    PeerRevoked {
        /// Its key fingerprint.
        fingerprint: String,
    },
    /// A plugin was added to the registry, or replaced the one with its id.
    PluginRegistered { plugin: Box<crate::plugin::Plugin> },
    /// A plugin was taken out of the registry.
    PluginRemoved {
        /// Its id.
        id: String,
    },
    /// A plugin was turned on or off.
    PluginEnabled {
        /// Its id.
        id: String,
        /// Whether it runs.
        enabled: bool,
    },
    /// A plugin's command failed.
    PluginFailed {
        /// Its id.
        id: String,
        failure: crate::plugin::PluginFailure,
    },
    /// An upload attempt failed; it is tried again later.
    ArchiveUploadFailed {
        session: SessionId,
        store: String,
        /// Why.
        reason: String,
        /// When (Unix milliseconds).
        at_ms: i64,
    },
}

impl Event {
    /// The record this event is about, for the log's `entity` column.
    pub fn entity(&self) -> String {
        match self {
            Self::WorkspaceCreated { workspace } => workspace.id.to_string(),
            Self::WorkspaceRenamed { id, .. }
            | Self::WorkspaceTokens { id, .. }
            | Self::WorkspaceClosed { id }
            | Self::WorkspaceGit { id, .. } => id.to_string(),
            Self::TabCreated { tab } => tab.id.to_string(),
            Self::TabRenamed { id, .. } | Self::TabClosed { id } => id.to_string(),
            Self::LayoutChanged { tab, .. } | Self::TabMoved { tab, .. } => tab.to_string(),
            Self::WorkspaceMoved { id, .. } => id.to_string(),
            Self::WorkspacesReordered { .. } => "workspace_order".to_owned(),
            Self::PaneMoved { pane, .. } => pane.to_string(),
            Self::PaneCreated { pane, .. } => pane.id.to_string(),
            Self::PaneStarted { pane, .. }
            | Self::PaneExited { pane, .. }
            | Self::PaneRestarted { pane, .. }
            | Self::PaneClosed { pane }
            | Self::PaneRenamed { pane, .. }
            | Self::PaneRightClick { pane, .. }
            | Self::PaneLimited { pane, .. }
            | Self::PaneLed { pane, .. }
            | Self::PaneUnled { pane }
            | Self::PanePrWatched { pane, .. }
            | Self::PaneSizePinned { pane, .. }
            | Self::PaneCwdChanged { pane, .. }
            | Self::PaneGit { pane, .. }
            | Self::InputAccepted { pane, .. } => pane.to_string(),
            Self::SessionAgentChanged { session, .. }
            | Self::SessionIdentified { session, .. }
            | Self::SessionActivity { session, .. }
            | Self::SessionPending { session, .. }
            | Self::SessionTurnFinished { session, .. }
            | Self::SessionTitled { session, .. }
            | Self::SessionTokens { session, .. }
            | Self::SessionPinned { session, .. }
            | Self::SessionGrouped { session, .. }
            | Self::SessionSlept { session }
            | Self::SessionWakesItself { session, .. }
            | Self::SessionBaseChosen { session, .. }
            | Self::SessionSnoozed { session, .. }
            | Self::SessionSettled { session, .. }
            | Self::SessionQuiet { session, .. }
            | Self::SessionModeChanged { session, .. }
            | Self::SessionUsage { session, .. }
            | Self::SessionNoticed { session, .. }
            | Self::SessionNoticeDelivered { session, .. }
            | Self::SessionPlanned { session, .. }
            | Self::SubagentSeen { session, .. }
            | Self::SubagentEnded { session, .. }
            | Self::SessionBackground { session, .. }
            | Self::SessionNotSaving { session }
            | Self::SessionSaving { session }
            | Self::SessionUnarchived { session }
            | Self::ArchivedDeleted { session }
            | Self::ArchiveUploadStarted { session, .. }
            | Self::ArchivePartUploaded { session, .. }
            | Self::ArchiveUploadVerified { session, .. }
            | Self::ArchiveUploadFailed { session, .. }
            | Self::ArchiveBundleRemoved { session, .. }
            | Self::ArchiveFreed { session, .. }
            | Self::SessionSeen { session } => session.to_string(),
            Self::SessionArchived { archived } => archived.session.id.to_string(),
            Self::ArchiveKeySaved => "archive".to_owned(),
            Self::BriefingSeen { .. } => "briefing".to_owned(),
            Self::PeerPaired { peer } => peer.fingerprint.clone(),
            Self::AgentViewChanged { .. } => "agent_view".to_owned(),
            Self::PeerRevoked { fingerprint } => fingerprint.clone(),
            Self::PluginRegistered { plugin } => plugin.plugin_id.clone(),
            Self::PluginRemoved { id }
            | Self::PluginEnabled { id, .. }
            | Self::PluginFailed { id, .. } => id.clone(),
            Self::RequestOpened { request } => request.id.to_string(),
            Self::RequestAnswering { id, .. }
            | Self::RequestAnswerFailed { id, .. }
            | Self::RequestResolved { id, .. } => id.to_string(),
            Self::TurnStarted { turn } => turn.id.to_string(),
            Self::TurnAuthored { turn, .. }
            | Self::TurnReported { turn, .. }
            | Self::TurnEnded { turn, .. }
            | Self::TurnCheckpointed { turn, .. }
            | Self::TurnSummarized { turn, .. }
            | Self::TurnChangesUnavailable { turn }
            | Self::TurnChecked { turn, .. }
            | Self::TurnRestored { turn, .. }
            | Self::TurnRestoreUndone { turn, .. } => turn.to_string(),
            Self::CommentAdded { comment } => comment.id.to_string(),
            Self::CommentEdited { comment, .. } | Self::CommentDeleted { comment } => {
                comment.to_string()
            }
            Self::CommentsSending { comments, .. }
            | Self::CommentsSent { comments, .. }
            | Self::CommentsDelivered { comments, .. }
            | Self::CommentsReturned { comments, .. } => comments
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(","),
            Self::MessageQueued { message } => message.id.to_string(),
            Self::MessageAnswered { message, .. } => message.to_string(),
            Self::ScheduleSet { schedule } => format!("schedule:{}", schedule.name),
            Self::ScheduleDeleted { name } | Self::ScheduleRan { name, .. } => {
                format!("schedule:{name}")
            }
            Self::MessagesTyped { messages, .. }
            | Self::MessagesDelivered { messages, .. }
            | Self::MessagesFailed { messages, .. } => messages
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(","),
            Self::CheckpointsPruned { turns } => turns
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(","),
            Self::SessionPrUpdated { session, .. }
            | Self::SessionPrRedirected { session, .. }
            | Self::SessionPrRemoved { session, .. } => session.to_string(),
        }
    }

    /// A stable name for the log's `kind` column.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::WorkspaceCreated { .. } => "workspace.created",
            Self::WorkspaceRenamed { .. } => "workspace.renamed",
            Self::WorkspaceClosed { .. } => "workspace.closed",
            Self::TabCreated { .. } => "tab.created",
            Self::TabRenamed { .. } => "tab.renamed",
            Self::TabClosed { .. } => "tab.closed",
            Self::LayoutChanged { .. } => "tab.layout_changed",
            Self::PaneMoved { .. } => "pane.moved",
            Self::TabMoved { .. } => "tab.moved",
            Self::WorkspaceMoved { .. } => "workspace.moved",
            Self::WorkspacesReordered { .. } => "workspace.reordered",
            Self::PaneCreated { .. } => "pane.created",
            Self::PaneStarted { .. } => "pane.started",
            Self::PaneExited { .. } => "pane.exited",
            Self::PaneRestarted { .. } => "pane.restarted",
            Self::PaneClosed { .. } => "pane.closed",
            Self::PaneRenamed { .. } => "pane.renamed",
            Self::PaneRightClick { .. } => "pane.right_click",
            Self::PaneLimited { .. } => "pane.limited",
            Self::PaneLed { .. } => "pane.led",
            Self::PaneUnled { .. } => "pane.unled",
            Self::PanePrWatched { .. } => "pane.pr_watched",
            Self::ScheduleSet { .. } => "schedule.set",
            Self::ScheduleDeleted { .. } => "schedule.deleted",
            Self::ScheduleRan { .. } => "schedule.ran",
            Self::PaneSizePinned { .. } => "pane.size_pinned",
            Self::PaneCwdChanged { .. } => "pane.cwd_changed",
            Self::InputAccepted { .. } => "pane.input_accepted",
            Self::SessionAgentChanged { .. } => "session.agent_changed",
            Self::SessionIdentified { .. } => "session.identified",
            Self::SessionActivity { .. } => "session.activity",
            Self::SessionPending { .. } => "session.pending",
            Self::SessionTurnFinished { .. } => "session.turn_finished",
            Self::SessionTitled { .. } => "session.titled",
            Self::SessionTokens { .. } => "session.tokens",
            Self::WorkspaceTokens { .. } => "workspace.tokens",
            Self::SessionPinned { .. } => "session.pinned",
            Self::SessionGrouped { .. } => "session.grouped",
            Self::SessionSlept { .. } => "session.slept",
            Self::SessionWakesItself { .. } => "session.wakes_itself",
            Self::SessionSnoozed { .. } => "session.snoozed",
            Self::SessionSettled { .. } => "session.settled",
            Self::SessionQuiet { .. } => "session.quiet",
            Self::SessionBaseChosen { .. } => "session.base_chosen",
            Self::SessionModeChanged { .. } => "session.mode_changed",
            Self::SessionUsage { .. } => "session.usage",
            Self::SessionSeen { .. } => "session.seen",
            Self::RequestOpened { .. } => "request.opened",
            Self::RequestAnswering { .. } => "request.answering",
            Self::RequestAnswerFailed { .. } => "request.answer_failed",
            Self::RequestResolved { .. } => "request.resolved",
            Self::TurnStarted { .. } => "turn.started",
            Self::TurnReported { .. } => "turn.reported",
            Self::TurnAuthored { .. } => "turn.authored",
            Self::TurnEnded { .. } => "turn.ended",
            Self::TurnCheckpointed { .. } => "turn.checkpointed",
            Self::TurnSummarized { .. } => "turn.summarized",
            Self::TurnChangesUnavailable { .. } => "turn.changes_unavailable",
            Self::TurnChecked { .. } => "turn.checked",
            Self::TurnRestored { .. } => "turn.restored",
            Self::CheckpointsPruned { .. } => "turn.checkpoints_pruned",
            Self::TurnRestoreUndone { .. } => "turn.restore_undone",
            Self::SessionNoticed { .. } => "session.noticed",
            Self::SessionNoticeDelivered { .. } => "session.notice_delivered",
            Self::SessionPlanned { .. } => "session.planned",
            Self::SessionPrUpdated { .. } => "session.pr_updated",
            Self::SessionPrRedirected { .. } => "session.pr_redirected",
            Self::SessionPrRemoved { .. } => "session.pr_removed",
            Self::SubagentSeen { .. } => "session.subagent_seen",
            Self::SubagentEnded { .. } => "session.subagent_ended",
            Self::SessionBackground { .. } => "session.background",
            Self::SessionNotSaving { .. } => "session.not_saving",
            Self::SessionSaving { .. } => "session.saving",
            Self::CommentAdded { .. } => "comment.added",
            Self::CommentEdited { .. } => "comment.edited",
            Self::CommentDeleted { .. } => "comment.deleted",
            Self::CommentsSending { .. } => "comment.sending",
            Self::CommentsSent { .. } => "comment.sent",
            Self::CommentsDelivered { .. } => "comment.delivered",
            Self::CommentsReturned { .. } => "comment.returned",
            Self::MessageQueued { .. } => "message.queued",
            Self::MessageAnswered { .. } => "message.answered",
            Self::MessagesTyped { .. } => "message.typed",
            Self::MessagesDelivered { .. } => "message.delivered",
            Self::MessagesFailed { .. } => "message.failed",
            Self::SessionArchived { .. } => "session.archived",
            Self::SessionUnarchived { .. } => "session.unarchived",
            Self::ArchivedDeleted { .. } => "archive.deleted",
            Self::ArchiveKeySaved => "archive.key_saved",
            Self::ArchiveUploadStarted { .. } => "archive.upload_started",
            Self::ArchivePartUploaded { .. } => "archive.part_uploaded",
            Self::ArchiveUploadVerified { .. } => "archive.upload_verified",
            Self::ArchiveUploadFailed { .. } => "archive.upload_failed",
            Self::ArchiveBundleRemoved { .. } => "archive.bundle_removed",
            Self::ArchiveFreed { .. } => "archive.freed",
            Self::BriefingSeen { .. } => "briefing.seen",
            Self::WorkspaceGit { .. } => "workspace.git",
            Self::PaneGit { .. } => "pane.git",
            Self::PeerPaired { .. } => "peer.paired",
            Self::AgentViewChanged { .. } => "agent.view_changed",
            Self::PeerRevoked { .. } => "peer.revoked",
            Self::PluginRegistered { .. } => "plugin.registered",
            Self::PluginRemoved { .. } => "plugin.removed",
            Self::PluginEnabled { .. } => "plugin.enabled",
            Self::PluginFailed { .. } => "plugin.failed",
        }
    }
}
