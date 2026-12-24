//! Commands: the only way any client changes daemon state.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::archive::FreeRefusal;
use crate::comment::LineRange;
use crate::diff::DiffScope;
use crate::ids::{CommentId, MessageId, PaneId, RequestId, SessionId, TabId, TurnId, WorkspaceId};
use crate::model::{Direction, SplitDirection};
use crate::request::{Answer, RequestStatus};
use crate::screen::{KeyInput, Size};

/// A request to change state. Every command travels with a `CommandId`, so a
/// retry is answered from its stored receipt instead of being applied again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Command {
    /// Create a workspace with one tab and one pane. A folder that already
    /// has a workspace gets the tab in it, unless `label` is another name.
    WorkspaceNew {
        /// Name; defaults to the folder's name.
        label: Option<String>,
        /// Folder its panes start in.
        cwd: PathBuf,
        /// Program for the first pane; empty for the login shell.
        argv: Vec<String>,
    },
    /// Create a workspace with its tabs and split panes in one step, as
    /// another tool left them. Agents with a resume command wait to resume
    /// and start one at a time; other panes start the login shell.
    WorkspaceImport {
        /// Name; refused when a workspace already has it.
        label: String,
        /// The workspace's folder.
        cwd: PathBuf,
        /// Its tabs, in order; at least one.
        tabs: Vec<ImportTab>,
    },
    /// Rename a workspace.
    WorkspaceRename {
        /// The workspace.
        id: WorkspaceId,
        /// New name.
        label: String,
    },
    /// Set or clear a workspace's metadata tokens.
    WorkspaceTokens {
        /// The workspace.
        id: WorkspaceId,
        /// The tokens, checked by [`crate::token_patch`].
        tokens: crate::TokenPatch,
        /// How long the tokens set live, in milliseconds.
        ttl_ms: Option<u64>,
    },
    /// Close a workspace and every pane in it.
    WorkspaceClose {
        /// The workspace.
        id: WorkspaceId,
    },
    /// Create a tab with one pane.
    TabNew {
        /// The workspace to add it to.
        workspace: WorkspaceId,
        /// Folder for its pane; defaults to the workspace's.
        cwd: Option<PathBuf>,
        /// Program for its pane; empty for the login shell.
        argv: Vec<String>,
        /// Name; `None` shows the first pane's label.
        #[serde(default)]
        label: Option<String>,
    },
    /// Rename a tab.
    TabRename {
        /// The tab.
        id: TabId,
        /// New name; `None` clears it.
        label: Option<String>,
    },
    /// Close a tab and its panes.
    TabClose {
        /// The tab.
        id: TabId,
    },
    /// Split a pane, starting a new one beside or below it.
    PaneSplit {
        /// The pane to split.
        pane: PaneId,
        /// Side by side or stacked.
        direction: SplitDirection,
        /// Folder for the new pane; defaults to the split pane's.
        cwd: Option<PathBuf>,
        /// Program for the new pane; empty for the login shell.
        argv: Vec<String>,
        /// Close the new pane when its program exits, and never restart it.
        #[serde(default)]
        temporary: bool,
    },
    /// Close a pane, ending its program.
    PaneClose { pane: PaneId },
    /// Clear a pane's screen and history. Nothing reaches its program.
    PaneClear { pane: PaneId },
    /// Pin a pane's terminal size, or unpin it with `None`.
    PaneSize {
        pane: PaneId,
        /// The size to keep.
        pinned: Option<Size>,
    },
    /// Exchange two panes of the same tab.
    PaneSwap {
        /// One pane.
        a: PaneId,
        /// The other.
        b: PaneId,
    },
    /// Turn the split that holds a pane the other way: side by side
    /// becomes stacked and back.
    PaneFlip { pane: PaneId },
    /// Move the divider nearest a pane.
    PaneResize {
        pane: PaneId,
        /// Which way.
        toward: Direction,
        /// How far, in thousandths of the split.
        step_permille: u16,
    },
    /// Set the divider between two panes, the split that holds one on
    /// each side, at `ratio_permille` of it (kept within 100 to 900).
    PaneDivider {
        /// A pane on one side.
        a: PaneId,
        /// A pane on the other side.
        b: PaneId,
        /// The first side's share, in thousandths.
        ratio_permille: u16,
    },
    /// Size every split in a tab so its panes get equal shares.
    TabEven { tab: TabId },
    /// Rename a pane.
    PaneRename {
        pane: PaneId,
        /// New name; `None` clears it.
        label: Option<String>,
    },
    /// Send a pane's right clicks to its program, or back to its menu.
    PaneRightClick {
        pane: PaneId,
        /// True to send them to the program.
        to_program: bool,
    },
    /// Type text into a pane, as a paste.
    PaneSendText {
        pane: PaneId,
        text: String,
        /// Refuse unless the pane still shows this session.
        expect_session: Option<SessionId>,
        /// Type at once instead of waiting until the user pauses, after any
        /// text still waiting.
        now: bool,
    },
    /// Press keys in a pane.
    PaneSendKeys {
        pane: PaneId,
        /// The keys, in order.
        keys: Vec<KeyInput>,
        /// Refuse unless the pane still shows this session.
        expect_session: Option<SessionId>,
        /// Refuse while its agent waits on the user, whom these keys would
        /// answer for. Daemons before protocol minor 43 press them anyway.
        #[serde(default)]
        unless_asking: bool,
    },
    /// Interrupt the agent in a pane: press Escape, taken as a person's
    /// Escape, so an agent that reports no interrupt reads as stopped.
    PaneInterrupt {
        pane: PaneId,
        /// Refuse unless the pane still shows this session.
        expect_session: Option<SessionId>,
    },
    /// Move a pane to another tab or workspace. Its program keeps running.
    PaneMove {
        pane: PaneId,
        /// Where it goes.
        to: MoveTarget,
    },
    /// Put a tab at `index` among a workspace's tabs, in its own workspace
    /// or another.
    TabMove {
        tab: TabId,
        /// The workspace it ends up in.
        workspace: WorkspaceId,
        /// Its place there, counted from 0; past the end means last.
        index: u32,
    },
    /// Join a tab's panes into another tab, side by side; the tab closes.
    TabJoin {
        /// The tab that goes away.
        tab: TabId,
        /// The tab that receives its panes.
        into: TabId,
    },
    /// Put a workspace at `index` in the manual order.
    WorkspaceMove {
        /// The workspace.
        id: WorkspaceId,
        /// Its place, counted from 0; past the end means last.
        index: u32,
    },
    /// Put the workspaces in `order`, which names each of them once.
    WorkspaceReorder {
        /// Every workspace, in its new order.
        order: Vec<WorkspaceId>,
    },
    /// Pin a session to the top of its workspace, or unpin it.
    SessionPin {
        session: SessionId,
        /// Pinned or not.
        pinned: bool,
    },
    /// Put a session in a group, or take it out with `None`.
    SessionGroup {
        session: SessionId,
        group: Option<crate::Group>,
    },
    /// Choose the base a session's branch review compares against, or go
    /// back to finding one with `None`.
    SessionSetBase {
        session: SessionId,
        /// A branch or other commit name.
        base: Option<String>,
    },
    /// Rank a session last until a time, or end its snooze with `None`.
    SessionSnooze {
        session: SessionId,
        /// Until when (Unix milliseconds); `i64::MAX` until it needs you.
        until_ms: Option<i64>,
    },
    /// Mark a session settled, or no longer settled.
    SessionSettle {
        session: SessionId,
        /// True to settle it.
        settled: bool,
    },
    /// Continue a copy of a session's conversation as a new session, with
    /// the agent's own fork, in a new tab beside it.
    SessionFork { session: SessionId },
    /// Start the session's agent with a new conversation in a new tab
    /// beside it, in the same folder.
    SessionStartFresh { session: SessionId },
    /// Record that the user looked at a session.
    SessionSeen { session: SessionId },
    /// Queue a comment on a session.
    CommentAdd {
        /// The session it goes to.
        session: SessionId,
        /// The diff it is written on.
        scope: DiffScope,
        /// That diff's worktree top folder.
        top: PathBuf,
        /// The file, relative to `top`.
        path: PathBuf,
        /// The lines; `None` for the whole file.
        lines: Option<LineRange>,
        /// The diff lines it is about, with their signs.
        excerpt: Vec<String>,
        /// What the user wrote.
        text: String,
    },
    /// Change a queued comment's text.
    CommentEdit {
        comment: CommentId,
        /// The new text.
        text: String,
    },
    /// Delete a queued comment.
    CommentDelete { comment: CommentId },
    /// Send a session's queued comments to its agent as one prompt, once
    /// it is idle.
    CommentSend { session: SessionId },
    /// Queue or steer a message for the agent in a pane.
    MessageSend {
        /// The receiver's pane.
        to: PaneId,
        /// The sender's pane, when the sender runs in one.
        from: Option<PaneId>,
        /// The sender, when it runs on another machine.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        far: Option<Box<crate::FarSender>>,
        /// What it says.
        text: String,
        /// How to deliver when the receiver is working (`auto` by default).
        #[serde(default, skip_serializing_if = "crate::MessageMode::is_auto")]
        mode: crate::MessageMode,
        /// The JSON Schema, as JSON, of a result the receiver gives with
        /// `MessageResult`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result_schema: Option<String>,
    },
    /// Marks waiting messages addressed to `pane`'s agent as delivered once
    /// consumed directly (for example via `read_messages` or `wait_for_agent`),
    /// preventing duplicate PTY delivery.
    MessagesAck {
        /// The receiving agent's pane.
        pane: PaneId,
        /// Message IDs to mark delivered.
        messages: Vec<MessageId>,
    },
    /// The result, as JSON, the agent in `pane` gives for the newest message
    /// that asked it for one; refused unless it matches that schema.
    MessageResult { pane: PaneId, result: String },
    /// Put the files a turn and the turns after it changed in one
    /// worktree back to how they were before it, after saving the current
    /// state.
    TurnRestore {
        turn: TurnId,
        /// The files, relative to the worktree's top folder, as the user
        /// confirmed them.
        files: Vec<PathBuf>,
        /// The worktree; absent, the one review follows.
        #[serde(default)]
        place: Option<PathBuf>,
    },
    /// Undo a turn's last restore.
    TurnRestoreUndo { turn: TurnId },
    /// Stage files of the repository a pane is in, or take them out of
    /// the index.
    GitStage {
        pane: PaneId,
        /// The files, relative to the repository's top folder.
        paths: Vec<PathBuf>,
        /// True to stage, false to unstage.
        stage: bool,
        /// The worktree's top folder; absent, the one the pane is in.
        #[serde(default)]
        place: Option<PathBuf>,
    },
    /// Stop a command running in a pane, and everything it started, as
    /// the pane's list of processes names it.
    ProcessStop {
        pane: PaneId,
        /// The command's process ID, from that list.
        pid: u32,
    },
    /// Put an idle session's records and transcript in a bundle and close
    /// its pane.
    SessionArchive { session: SessionId },
    /// Bring an archived session back into a new workspace, resuming its
    /// conversation.
    SessionUnarchive { session: SessionId },
    /// Delete an archived session's record; its bundle files and store
    /// copies stay.
    SessionDelete { session: SessionId },
    /// Make the archive key, or show the one made, until the user saves it.
    ArchiveKeyCreate,
    /// The user saved the archive's recovery key.
    ArchiveKeySaved,
    /// Remove the agent's own files of these archived sessions, as the dry
    /// run the user confirmed showed; planned again before anything goes.
    ArchiveFree {
        /// The sessions confirmed.
        sessions: Vec<SessionId>,
    },
    /// The user looked at a briefing built at `at_ms`; the next one starts
    /// there.
    BriefingSeen {
        /// When the briefing was built (Unix milliseconds).
        at_ms: i64,
    },
    /// Start an agent in a pane at its shell prompt: the agent's command is
    /// typed into the shell, and the pane takes `name` when there is one.
    /// Refused when a program is in front of the shell.
    AgentStart {
        pane: PaneId,
        /// The pane's new name, if any: a letter, then up to 39 letters,
        /// digits, `-`, `_` or single spaces. A daemon before
        /// [`crate::UNNAMED_START_MINOR`] needs one.
        #[serde(default)]
        name: Option<String>,
        /// The agent, by label (`claude`, `codex`).
        agent: String,
        /// Arguments after the agent's command.
        args: Vec<String>,
    },
    /// Limit `pane` to the panes it opens from now on, and itself: what
    /// runs in it may act on no other pane. It stays limited until it
    /// closes.
    PaneLimit { pane: PaneId },
    /// Make `lead` the lead of the worker in `pane`, until the pane closes or
    /// is detached.
    PaneLead { pane: PaneId, lead: crate::Lead },
    /// Detach the worker in `pane` from its lead so its turns and requests
    /// no longer notify the lead.
    PaneUnlead { pane: PaneId },
    /// Start or stop telling the agent in `pane` when its folder's pull
    /// request changes.
    PaneWatchPr { pane: PaneId, watch: bool },
    /// Track or refresh a pull request on `pane`'s session.
    SessionReportPr {
        pane: PaneId,
        /// Pull request metadata (at minimum URL, repo, and number).
        pr: crate::TrackedPr,
    },
    /// Record an automatically discovered PR unless this chat excluded it.
    SessionDiscoverPr {
        pane: PaneId,
        /// Verified metadata returned by GitHub.
        pr: Box<crate::TrackedPr>,
    },
    /// Replace a redirected pull request URL (`from_url`) with its canonical
    /// `pr` record on `pane`'s session (for example after a repository transfer
    /// or rename).
    SessionPrRedirected {
        pane: PaneId,
        /// The old pull request URL that redirected.
        from_url: String,
        /// The canonical pull request record returned by GitHub.
        pr: Box<crate::TrackedPr>,
    },
    /// Stop tracking a pull request URL on `pane`'s session without changing
    /// anything on GitHub.
    SessionRemovePr {
        pane: PaneId,
        /// The tracked pull request URL to detach from the session.
        url: String,
    },
    /// Keep `schedule`, in place of any of the same name.
    ScheduleSet { schedule: crate::Schedule },
    /// Drop the schedule called `name`.
    ScheduleDelete { name: String },
    /// The schedule called `name` ran; it runs next at `next_ms`, or is
    /// done without.
    ScheduleRan { name: String, next_ms: Option<i64> },
    /// `command` from a caller in `scopes` ([`crate::scope`]): refused
    /// when it acts on a pane outside the innermost one, and the panes it
    /// opens join them. The daemon wraps a scoped caller's commands so.
    Within {
        /// The caller's scopes, outermost first.
        scopes: Vec<crate::scope::ScopeRoot>,
        command: Box<Command>,
    },
    /// Offer the chat in `from` to the idle agent in `to`, which reads it
    /// before it takes over. Daemons from [`crate::HANDOFF_MINOR`] take it.
    HandoffOffer {
        from: PaneId,
        to: PaneId,
        handoff: Box<crate::Handoff>,
        /// What to do next, in the words of whoever hands it over.
        brief: String,
    },
    /// Take over the chat last offered to the agent in `pane`, and settle the
    /// original. Refused when the original did anything since.
    HandoffAccept { pane: PaneId },
    /// Start a pane's program again: an agent resumes its own conversation.
    /// Refused while the agent is busy.
    PaneRestart { pane: PaneId },
    /// End a pane's idle agent and leave its chat waiting to resume, until
    /// `PaneRestart` or a message starts it. Refused when anything would be
    /// lost. Daemons from [`crate::SLEEP_MINOR`] take it.
    PaneSleep { pane: PaneId },
    /// Give `pane`'s agent a conversation of its own: a copy of the
    /// thread of its conversation it wrote, or of `thread` (the ID of a
    /// thread's last record), which its agent then resumes. Two agents that
    /// resumed one conversation each write a thread into it, and resuming
    /// it opens only the newest. Refused while the agent is busy; answered
    /// once the agent starts again.
    AgentSplit {
        pane: PaneId,
        /// The thread; the one ending with the agent's last reply when
        /// `None`.
        thread: Option<String>,
    },
    /// Get `pane`'s agent saving its conversation again: Termada
    /// turns saving on in the agent's settings, has it compact its
    /// conversation once it is idle, which writes it down as a summary,
    /// checks that it did, then starts the agent again on it. Answered when
    /// done.
    SessionSave { pane: PaneId },
    /// Record the git branch of each workspace's folder; sent by the
    /// daemon's git watcher. Workspaces left out are unchanged.
    WorkspaceGit {
        /// Each workspace read, with its branch or `None` outside a
        /// repository.
        found: Vec<(WorkspaceId, Option<crate::model::WorkspaceGit>)>,
    },
    /// Record the branch of each agent pane's folder where it is not its
    /// workspace's; sent by the daemon's git watcher. Panes left out are
    /// unchanged.
    PaneGit {
        /// Each agent pane read, with its own branch or `None` when it
        /// shares its workspace's or is outside a repository.
        found: Vec<(PaneId, Option<String>)>,
    },
    /// Set a plugin's view of the agents list, replacing any other.
    AgentViewSet {
        /// The view, checked by [`crate::agent_view::checked`].
        view: crate::agent_view::AgentView,
    },
    /// Clear the agents list's view: any, or only the one `source` set.
    AgentViewClear {
        /// Who set the view to clear.
        source: Option<String>,
    },
    /// Keep a device that proved it holds a pairing code.
    PeerPair {
        /// The device.
        peer: crate::peer::Peer,
    },
    /// Take back a device's pairing by name or key fingerprint; its
    /// connections end at once.
    PeerRevoke {
        /// Its name or fingerprint.
        peer: String,
    },
    /// Add a plugin to the registry, or replace the one with its id.
    PluginRegister {
        /// The plugin, its manifest already read and checked.
        plugin: Box<crate::plugin::Plugin>,
    },
    /// Take a plugin out of the registry. Its files stay.
    PluginRemove {
        /// Its id.
        id: String,
    },
    /// Turn a plugin on or off.
    PluginEnable {
        /// Its id.
        id: String,
        /// Whether it runs.
        enabled: bool,
    },
    /// Record that a plugin's command failed.
    PluginFailed {
        /// Its id.
        id: String,
        failure: crate::plugin::PluginFailure,
    },
    /// Answer a request; the first answer wins.
    RequestAnswer {
        request: RequestId,
        /// The decision.
        answer: Answer,
        /// Where the answer comes from: `cli`, `phone`.
        surface: String,
        /// Which device.
        device: Option<String>,
    },
}

/// Where a moved pane goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MoveTarget {
    /// A new tab in its own workspace.
    NewTab,
    /// Beside the last pane of an existing tab.
    Tab(TabId),
    /// A new tab in another workspace.
    Workspace(WorkspaceId),
    /// A new workspace named after its folder.
    NewWorkspace,
    /// On `side` of another pane, in whichever tab that pane is.
    Beside {
        /// The pane it goes beside.
        pane: PaneId,
        /// Which side of it.
        side: Direction,
    },
}

/// A tab of a workspace being imported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportTab {
    /// Its name, if it had one.
    pub label: Option<String>,
    /// Its panes.
    pub layout: ImportLayout,
}

/// The panes of an imported tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImportLayout {
    /// One pane.
    Pane(ImportPane),
    /// Two areas divided at `ratio_permille` of the width or height.
    Split {
        /// Direction of the division.
        direction: SplitDirection,
        /// Share of the first child, in thousandths; kept within 100 to 900.
        ratio_permille: u16,
        /// The left or top child.
        first: Box<ImportLayout>,
        /// The right or bottom child.
        second: Box<ImportLayout>,
    },
}

/// One imported pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportPane {
    /// Its folder.
    pub cwd: PathBuf,
    /// Its name, if it had one.
    pub label: Option<String>,
    /// The agent it ran.
    pub agent: Option<String>,
    /// The agent's conversation.
    pub agent_session_id: Option<String>,
    /// The command that resumes the conversation; derived from the agent
    /// and conversation when absent.
    pub resume_argv: Option<Vec<String>>,
}

/// What a successful command created.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReplyBody {
    /// Done; nothing new to name.
    Done,
    /// A workspace with its first tab and pane.
    Workspace {
        workspace: WorkspaceId,
        /// Its tab.
        tab: TabId,
        /// Its pane.
        pane: PaneId,
    },
    /// A tab with its first pane.
    Tab {
        tab: TabId,
        /// Its pane.
        pane: PaneId,
    },
    /// A pane.
    Pane { pane: PaneId },
    /// A comment.
    Comment { comment: CommentId },
    /// A queued message.
    Message { message: MessageId },
    /// A request and where it now is.
    Request {
        request: RequestId,
        /// Its status.
        status: RequestStatus,
    },
    /// The archive's recovery key, to write down.
    RecoveryKey(String),
    /// An archived session came back in a new workspace.
    Unarchived {
        workspace: WorkspaceId,
        /// Its tab.
        tab: TabId,
        /// The pane resuming the session.
        pane: PaneId,
        /// What the user should know, such as a check that could not run.
        notes: Vec<String>,
    },
    /// Local transcripts removed.
    Freed {
        /// The sessions freed.
        sessions: u32,
        /// The files removed.
        files: u32,
        /// Their size in bytes.
        bytes: u64,
        /// Confirmed sessions whose files stayed after all, and why.
        refused: Vec<FreeRefusal>,
    },
}

/// Why a command was refused. Each message says what to do next.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
pub enum CommandError {
    /// The target does not exist.
    #[error("no {what} with ID {id}; list them with `termada {what} list`")]
    NotFound {
        /// Kind of record.
        what: String,
        /// The ID given.
        id: String,
    },
    /// The agent in the pane is waiting on the user, so typing could answer its prompt.
    #[error(
        "the agent in this pane is waiting for an answer ({state}); answer it in the pane, or retry when it is idle"
    )]
    SessionBusy {
        /// What it is waiting on.
        state: String,
    },
    /// The pane now shows a different session than the caller expected.
    #[error("the pane now shows session {actual}, not {expected}; nothing was typed")]
    SessionChanged {
        /// The session the caller named.
        expected: String,
        /// The session the pane shows.
        actual: String,
    },
    /// The pane's program is not running.
    #[error("the pane's program has exited; nothing was typed")]
    PaneExited,
    /// The pane's shell is not at its prompt: its program is starting, or
    /// another program is in front. Retry once the shell is back.
    #[error("pane {pane} is busy: {why}")]
    PaneBusy {
        pane: PaneId,
        /// What holds it.
        why: String,
    },
    /// The request was answered, released, or cancelled already.
    #[error("already resolved ({status}) from {surface}")]
    AlreadyResolved {
        /// Where it is.
        status: RequestStatus,
        /// Where it was answered.
        surface: String,
        /// Which device answered.
        device: Option<String>,
        /// When (Unix milliseconds).
        at_ms: i64,
    },
    /// The command is not valid as given.
    #[error("{reason}")]
    Invalid {
        /// What is wrong and how to fix it.
        reason: String,
    },
    /// The caller is limited to the panes it opened, and this acts on
    /// another.
    #[error("{reason}")]
    OutOfScope {
        /// Which pane, and the caller's scope.
        reason: String,
    },
}

impl CommandError {
    /// A missing record of the given kind.
    pub fn not_found(what: &str, id: impl std::fmt::Display) -> Self {
        Self::NotFound {
            what: what.to_owned(),
            id: id.to_string(),
        }
    }
}
