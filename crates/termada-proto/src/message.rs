//! Messages on a connection to the daemon.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::archive::{ArchivedSession, FreePlan};
use crate::branch::BranchReply;
use crate::briefing::Briefing;
use crate::command::{Command, CommandError, ReplyBody};
use crate::diff::{DiffReply, DiffScope, FileTones};
use crate::event::EventEnvelope;
use crate::explain::Explain;
use crate::files::{FileText, FilesAt, FilesReply, History};
use crate::ids::{CommandId, PaneId, TabId, TurnId, WorkspaceId};
use crate::job::{Job, JobDone};
use crate::model::Model;
use crate::processes::ProcessesReply;
use crate::pull_request::PullRequestReply;
use crate::restore::RestorePlan;
use crate::screen::{InputEvent, ScreenFrame, Size};
use crate::search::TextMatch;

/// Protocol major version. A different major is refused.
pub const PROTOCOL_MAJOR: u16 = 1;
/// Protocol minor version. Adding a field or message raises it.
pub const PROTOCOL_MINOR: u16 = 49;

/// What kind of program is connecting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientKind {
    /// The terminal client.
    Tui,
    /// A command-line call.
    Cli,
    /// The daemon itself.
    Daemon,
}

/// The first message each side sends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    /// Protocol major version.
    pub major: u16,
    /// Protocol minor version.
    pub minor: u16,
    /// Who is speaking.
    pub client: ClientKind,
    /// A label for logs, such as the program version.
    pub name: String,
    /// The machine a daemon runs on; `None` from clients.
    #[serde(default)]
    pub machine: Option<MachineInfo>,
    /// From a daemon to a device paired view-only over Termada Link:
    /// typing, commands, and jobs are refused.
    #[serde(default)]
    pub view_only: bool,
    /// Set by `termada gate --link` for a connection that came in on a
    /// paired device's ssh key: the daemon gives it that device's scope.
    #[serde(default)]
    pub link_peer: Option<String>,
    /// From a terminal client whose screen is on another machine: it
    /// reached this one from elsewhere, or runs under ssh. What programs
    /// here copy to this machine's clipboard is sent on to it.
    #[serde(default)]
    pub away: bool,
    /// From the daemon's own connections: whom it speaks for, so their
    /// scope applies. Ignored from any other process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acting_for: Option<crate::scope::Caller>,
}

/// Which machine a daemon runs on, as its hello names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineInfo {
    /// The machine's stable ID (`data/machine-id`).
    pub id: String,
    /// Its host name, for people.
    pub name: String,
    /// The daemon's home folder, where a client on another machine opens
    /// its first workspace.
    #[serde(default)]
    pub home: Option<PathBuf>,
    /// The folder that holds its projects, where New chat browses and
    /// clones on it.
    #[serde(default)]
    pub projects: Option<PathBuf>,
    /// The daemon's `$SHELL`, which custom commands in panes use there.
    #[serde(default)]
    pub shell: Option<String>,
    /// The build the daemon runs, as [`crate::BUILD`] names it.
    #[serde(default)]
    pub build: Option<String>,
    /// When that build was made, as [`crate::built_s`] says.
    #[serde(default)]
    pub built_s: Option<i64>,
    /// The system and processor it runs on, as [`crate::target`] says.
    #[serde(default)]
    pub target: Option<String>,
}

impl Hello {
    fn with(client: ClientKind, name: &str) -> Self {
        Self {
            major: PROTOCOL_MAJOR,
            minor: PROTOCOL_MINOR,
            client,
            name: name.to_owned(),
            machine: None,
            view_only: false,
            link_peer: None,
            away: false,
            acting_for: None,
        }
    }

    /// The same hello from the daemon's own connection speaking for
    /// `caller`.
    #[must_use]
    pub fn acting_for(self, caller: crate::scope::Caller) -> Self {
        Self {
            acting_for: Some(caller),
            ..self
        }
    }

    /// This hello, saying whether the client's screen is on another
    /// machine.
    #[must_use]
    pub fn away(self, away: bool) -> Self {
        Self { away, ..self }
    }

    /// This hello, naming the machine the daemon runs on.
    #[must_use]
    pub fn on(self, machine: MachineInfo) -> Self {
        Self {
            machine: Some(machine),
            ..self
        }
    }

    /// This hello, telling a device it may only look.
    #[must_use]
    pub fn view_only(self, view_only: bool) -> Self {
        Self { view_only, ..self }
    }

    /// The terminal client's hello.
    pub fn tui(name: &str) -> Self {
        Self::with(ClientKind::Tui, name)
    }

    /// A command-line call's hello.
    pub fn cli(name: &str) -> Self {
        Self::with(ClientKind::Cli, name)
    }

    /// The daemon's hello.
    pub fn daemon(name: &str) -> Self {
        Self::with(ClientKind::Daemon, name)
    }
}

/// A read that changes nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Query {
    /// The current model. A client of [`TURN_FILES_MINOR`] or later gets
    /// it as [`crate::Model::for_client`] makes it.
    Model,
    /// One turn whole, with the files it changed. Daemons from
    /// [`TURN_FILES_MINOR`] take it.
    Turn(TurnId),
    /// What the window that reported last shows. Answered by
    /// `QueryReply::Shown`.
    Shown,
    /// The fingerprints of the paired devices with a window attached here.
    /// Answered by `QueryReply::Attached`.
    Attached,
    /// How the detection rules of a pane's agent read its screen now.
    AgentExplain { pane: PaneId },
    /// What the log says happened to a pane's program and its agent's
    /// conversation, oldest first.
    AgentHistory { pane: PaneId },
    /// A pane's text: the screen, plus up to `scrollback` lines above it.
    PaneText {
        pane: PaneId,
        /// Lines of scrollback to include.
        scrollback: u32,
    },
    /// A pane's text as [`Query::PaneText`] reads it, with the escape
    /// sequences that colour and style it.
    PaneAnsi {
        pane: PaneId,
        /// Lines of scrollback to include.
        scrollback: u32,
    },
    /// The OSC 8 link under a cell of a pane's view; empty text when none.
    HyperlinkAt {
        pane: PaneId,
        /// Column.
        x: u16,
        /// Row of the view.
        y: u16,
    },
    /// The link under a cell of a pane's view, if any.
    PaneLink {
        pane: PaneId,
        /// Column.
        x: u16,
        /// Row of the view.
        y: u16,
    },
    /// The pixels of image `image` on a pane's screen; none when it is
    /// gone or too large to send.
    Image {
        pane: PaneId,
        /// The image's number in the pane.
        image: u32,
    },
    /// A review diff of the worktree a pane is in.
    Diff {
        pane: PaneId,
        /// What to compare.
        scope: DiffScope,
        /// The worktree's top folder; absent, the one the pane is in.
        #[serde(default)]
        place: Option<PathBuf>,
        /// The files whose lines to send, most wanted first; absent, every
        /// file's. Either way a reply carries a bounded number of lines,
        /// and marks the files it leaves out.
        #[serde(default)]
        open: Option<Vec<PathBuf>>,
        /// Leave out changes that only touch whitespace.
        #[serde(default)]
        hide_whitespace: bool,
    },
    /// Branches to choose a review base from.
    Branches {
        /// The pane whose repository it is.
        pane: PaneId,
        /// The worktree's top folder; absent, the one the pane is in.
        #[serde(default)]
        place: Option<PathBuf>,
    },
    /// Syntax tones for both sides of one file of a review diff.
    Highlight {
        pane: PaneId,
        /// The diff's scope, which decides the old and new sides.
        scope: DiffScope,
        /// The file, relative to the diff's top folder.
        path: PathBuf,
        /// The worktree's top folder; absent, the one the pane is in.
        #[serde(default)]
        place: Option<PathBuf>,
    },
    /// What restoring a turn would change.
    RestorePlan {
        turn: TurnId,
        /// The worktree to restore; absent, the one review follows.
        #[serde(default)]
        place: Option<PathBuf>,
    },
    /// The files of the repository `pane` is in, at a place.
    Files {
        pane: PaneId,
        /// Where to read them.
        at: FilesAt,
    },
    /// One file's text at a place, with its tones.
    FileText {
        pane: PaneId,
        /// Where to read it.
        at: FilesAt,
        /// The file, relative to the repository's top folder.
        path: PathBuf,
    },
    /// The branches and newest commits to browse.
    History { pane: PaneId },
    /// The commands running in the pane, with their ports and pages.
    Processes { pane: PaneId },
    /// Where the branch of the pane's checkout stands.
    Branch { pane: PaneId },
    /// The pull request of the branch the pane is on, through `gh`.
    PullRequest { pane: PaneId },
    /// One pull request looked up by its canonical URL, through `gh`.
    PullRequestByUrl { pane: PaneId, url: String },
    /// The unified diff of a pull request fetched by URL through `gh pr diff`,
    /// answered by `QueryReply::Diff`. Daemons from [`PR_PREVIEW_MINOR`] take it.
    PullRequestDiff { pane: PaneId, url: String },
    /// A GitHub Actions run of a pull request, with one step's log, read
    /// through `gh` and answered by [`QueryReply::PrChecks`]. Daemons from
    /// [`PR_CHECKS_MINOR`] take it.
    PrChecks {
        /// The pane whose machine asks.
        pane: PaneId,
        /// The check to look at.
        target: crate::checks::Target,
        /// Which log to bring.
        step: crate::checks::LogRequest,
    },
    /// Archived sessions, newest first.
    Archived,
    /// What freeing local transcripts would remove: the dry run.
    ArchiveFreePlan,
    /// What happened since `since_ms`, or since the user last closed a
    /// briefing when `None`.
    Briefing {
        /// The start (Unix milliseconds).
        since_ms: Option<i64>,
    },
    /// The lines of running panes' text, history included, that hold
    /// `query` (smart case): the panes of `workspace`, or every pane.
    SearchText {
        /// What to find.
        query: String,
        /// Only this workspace's panes.
        workspace: Option<WorkspaceId>,
    },
    /// The user's messages in the chat of the agent in a pane, from the
    /// agent's transcript; empty when there is none.
    Chat { pane: PaneId },
    /// The agents' conversations whose transcripts are on this machine,
    /// newest first.
    Sessions(crate::SessionFilter),
    /// Turns of the conversation whose ID is or starts with `id`: `count`
    /// of them from turn `from`, or the newest `count` without it.
    SessionTurns {
        id: String,
        from: Option<u32>,
        count: u32,
    },
}

/// One message the user sent an agent, and the agent's last reply of
/// that turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    /// What the user wrote, cut to a few hundred characters.
    pub prompt: String,
    /// The agent's last words of the turn, cut likewise; empty while none.
    pub reply: String,
    /// Sent before the agent last compacted its conversation, so its screen
    /// no longer shows it.
    #[serde(default)]
    pub compacted: bool,
}

/// The answer to a [`Query`].
// Built, sent, and dropped one at a time, as [`ServerMsg`] is.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum QueryReply {
    /// See [`Query::Turn`].
    Turn(Box<crate::Turn>),
    /// The model as of `seq`.
    Model {
        /// Last event applied.
        seq: u64,
        model: Model,
    },
    /// Text.
    Text(String),
    /// A link on a pane's view, if any.
    Link(Option<crate::screen::PaneLink>),
    /// The answer to `Query::Shown`.
    Shown(Shown),
    /// The answer to `Query::Attached`, sorted.
    Attached(Vec<String>),
    /// The answer to `Query::AgentExplain`.
    Explain(Box<Explain>),
    /// The answer to `Query::AgentHistory`.
    AgentHistory(Vec<HistoryLine>),
    /// The answer to `Query::Image`.
    Image(Option<crate::screen::ImageData>),
    /// A review diff.
    Diff(DiffReply),
    /// Branch names, locals first.
    Branches(Vec<String>),
    /// Tones for one file.
    Highlight(FileTones),
    /// What a restore would change.
    RestorePlan(RestorePlan),
    /// Files at a place.
    Files(FilesReply),
    /// One file's text.
    FileText(FileText),
    /// Branches and commits.
    History(History),
    /// The commands running in a pane.
    Processes(ProcessesReply),
    /// See `Query::Branch`.
    Branch(BranchReply),
    /// The branch's pull request.
    PullRequest(PullRequestReply),
    /// Archived sessions, newest first.
    Archived(Vec<ArchivedSession>),
    /// What freeing local transcripts would remove.
    FreePlan(FreePlan),
    /// What happened since a point in time.
    Briefing(Briefing),
    /// Lines that hold a search's text, by pane in sidebar order.
    Found {
        /// The lines.
        matches: Vec<TextMatch>,
        /// The search stopped at its limit; there are more.
        more: bool,
    },
    /// The user's messages in an agent's chat, oldest first.
    Chat(Vec<ChatMessage>),
    /// Conversations, newest first.
    Sessions {
        hits: Vec<crate::SessionHit>,
        /// More matched than the limit.
        more: bool,
        /// Transcripts were being read by another search, so what they
        /// gained since may be missing.
        indexing: bool,
    },
    /// See `Query::SessionTurns`.
    SessionTurns(crate::SessionTurns),
    /// See [`Query::PrChecks`].
    PrChecks(crate::checks::Run),
}

/// What a script asks the attached terminal client to do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Steer {
    /// Show and focus a pane.
    FocusPane(PaneId),
    /// Show a pane zoomed.
    ZoomPane(PaneId),
    /// Show a pane in its tab's layout, no longer zoomed. Sent only to
    /// clients of [`UNZOOM_MINOR`] or later; older ones are sent
    /// [`Steer::FocusPane`], which keeps a zoomed pane zoomed.
    UnzoomPane(PaneId),
    /// Load the config file again. Sent only to clients of
    /// [`RELOAD_MINOR`] or later.
    ReloadConfig,
    /// Show a tab.
    FocusTab(TabId),
    /// Show a workspace at its current tab.
    FocusWorkspace(WorkspaceId),
    /// Show a pane floating over its tab, at `width` and `height` (half
    /// the panes' by default). Sent only to clients of [`FLOAT_MINOR`] or
    /// later; older ones are sent [`Steer::FocusPane`].
    FloatPane {
        pane: PaneId,
        /// Its width, border included.
        width: Option<crate::PopupSize>,
        /// Its height, border included.
        height: Option<crate::PopupSize>,
    },
    /// Detach the client; everything keeps running.
    Detach,
    /// Show a notification as the client shows an agent's, under its
    /// `[ui.toast]` and `[ui.sound]` settings. Sent only to clients of
    /// [`NOTIFY_MINOR`] or later.
    Notify {
        /// The first line.
        title: String,
        /// The second line; may be empty.
        body: String,
    },
    /// A plugin view's newest state, or `None` once it is gone. Sent only
    /// to clients of [`VIEW_MINOR`] or later.
    PluginView {
        /// `plugin.view`.
        key: String,
        view: Option<crate::plugin_view::PluginView>,
    },
    /// Write what the window shows to its shot file for `id`. Sent only to
    /// clients of [`VIEW_MINOR`] or later.
    Shot { id: String },
    /// Show a scriptable native UI prompt (`termada prompt`) and answer it
    /// with [`ClientMsg::PromptAnswer`]. Sent only to clients of
    /// [`PROMPT_MINOR`] or later.
    Prompt { id: u64, prompt: UiPrompt },
}

/// A scriptable native UI prompt shown in an attached Termada window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiPrompt {
    /// Heading shown in the prompt box.
    pub title: String,
    /// Optional explanatory text shown above the field or choices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// What kind of input the prompt asks for.
    pub kind: UiPromptKind,
}

/// What kind of input a [`UiPrompt`] asks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum UiPromptKind {
    /// Yes / No confirmation.
    Confirm,
    /// Single-line text entry with optional initial text.
    Text {
        /// Initial value in the text field.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<String>,
    },
    /// Pick one option from a list.
    Choice {
        /// Options shown in order.
        options: Vec<String>,
    },
}

/// The user's answer to a [`UiPrompt`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum UiPromptAnswer {
    /// Result of a [`UiPromptKind::Confirm`] prompt.
    Confirmed(bool),
    /// Result of a [`UiPromptKind::Text`] prompt.
    Text(String),
    /// Result of a [`UiPromptKind::Choice`] prompt.
    Choice {
        /// Zero-based index into `options`.
        index: usize,
        /// The chosen option text.
        value: String,
    },
    /// The user cancelled the prompt (Esc or clicking outside).
    Cancelled,
}

/// The first protocol minor whose daemons take [`ClientMsg::Shown`] and
/// answer [`Query::Shown`].
pub const SHOWN_MINOR: u16 = 9;

/// What a window shows: its workspace, that workspace's tab, and the
/// focused pane, with the size of the area the tab's panes share and
/// whether the focused pane fills it. Older windows send no size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shown {
    pub workspace: Option<WorkspaceId>,
    /// Its tab.
    pub tab: Option<TabId>,
    /// The focused pane.
    pub pane: Option<PaneId>,
    /// The area the tab's panes share, in cells.
    #[serde(default)]
    pub area: Option<crate::screen::Size>,
    /// Whether the focused pane is zoomed to fill that area.
    #[serde(default)]
    pub zoomed: bool,
    /// The popup's pane, floating over the tab. Older windows send none.
    #[serde(default)]
    pub floating: Option<PaneId>,
}

/// The first protocol minor whose clients take [`Steer::PluginView`].
pub const VIEW_MINOR: u16 = 23;

/// The first protocol minor whose clients take [`Steer::Notify`].
pub const NOTIFY_MINOR: u16 = 7;

/// The first protocol minor whose daemon keeps scopes
/// ([`crate::scope`]) and takes `Command::PaneLimit`.
pub const SCOPE_MINOR: u16 = 22;

/// The first protocol minor whose daemon keeps a worker's lead and takes
/// `Command::PaneLead`.
pub const LEAD_MINOR: u16 = 26;

/// The first protocol minor whose daemon takes `Command::PaneInterrupt`.
pub const INTERRUPT_MINOR: u16 = 27;

/// The first protocol minor whose daemon answers `Query::Sessions` and
/// `Query::SessionTurns`.
pub const SESSIONS_MINOR: u16 = 28;

/// The first protocol minor whose daemon takes `Command::AgentStart`
/// without a name.
pub const UNNAMED_START_MINOR: u16 = 29;

/// The first protocol minor whose clients take [`Steer::FloatPane`].
pub const FLOAT_MINOR: u16 = 10;

/// The first protocol minor whose clients take [`Steer::UnzoomPane`].
pub const UNZOOM_MINOR: u16 = 11;

/// The first protocol minor whose clients take [`Steer::ReloadConfig`].
pub const RELOAD_MINOR: u16 = 12;

/// The first protocol minor whose daemons take [`crate::Job::InstallPart`].
pub const INSTALL_MINOR: u16 = 13;

/// The first protocol minor whose daemons take [`crate::Job::ReadBuild`].
pub const RELAY_MINOR: u16 = 24;

/// The first protocol minor whose daemons take [`crate::Job::NewProject`].
pub const NEW_PROJECT_MINOR: u16 = 33;

/// The first protocol minor whose daemons and clients support scriptable UI
/// prompts ([`ClientMsg::Prompt`], [`Steer::Prompt`], [`ClientMsg::PromptAnswer`]).
pub const PROMPT_MINOR: u16 = 34;

/// The first protocol minor whose daemons track multiple pull requests per
/// session (`Session.prs`, `Command::SessionReportPr`, `Event::SessionPrUpdated`).
pub const PR_TRACK_MINOR: u16 = 35;

/// The first protocol minor whose daemon takes `Command::PaneUnlead`.
pub const UNLEAD_MINOR: u16 = 36;

/// The first protocol minor whose daemon returns PR preview metadata,
/// handles `Job::PrMerge`, and answers `Query::PullRequestDiff`.
pub const PR_PREVIEW_MINOR: u16 = 38;

/// The first protocol minor whose daemon takes `MessageMode` steering on
/// `Command::MessageSend` and `Command::MessagesAck`.
pub const STEER_MINOR: u16 = 39;

/// The first protocol minor whose clients read a turn's changed files as
/// counts, and whose daemons answer [`Query::Turn`].
pub const TURN_FILES_MINOR: u16 = 40;

/// The first protocol minor whose clients read
/// [`crate::Event::TurnChangesUnavailable`].
pub const TURN_CHANGES_MINOR: u16 = 41;

/// The first protocol minor whose windows wrap a full-screen chat at their
/// own width.
pub const CHAT_REFLOW_MINOR: u16 = 42;

/// The first protocol minor whose daemon takes
/// [`crate::Command::PaneSleep`], and whose clients read what it records.
pub const SLEEP_MINOR: u16 = 45;

/// The first protocol minor whose daemon takes
/// [`crate::Command::HandoffOffer`].
pub const HANDOFF_MINOR: u16 = 46;

/// The first protocol minor whose daemon takes [`crate::Job::Handoff`].
pub const HANDOFF_JOB_MINOR: u16 = 47;

/// The first protocol minor whose daemon takes
/// [`crate::Command::SessionGroup`], and whose clients read what it records.
pub const GROUP_MINOR: u16 = 48;

/// The first protocol minor whose daemon answers [`Query::PrChecks`] and
/// takes [`crate::Job::PrRerun`].
pub const PR_CHECKS_MINOR: u16 = 49;

/// From a client to the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientMsg {
    /// Opening message.
    Hello(Hello),
    /// Change something.
    Command {
        /// Identifies the command for safe retries.
        id: CommandId,
        /// What to do.
        command: Command,
    },
    /// Read something.
    Query {
        /// Matches the reply.
        id: CommandId,
        /// What to read.
        query: Query,
    },
    /// Stream events. `None` sends a snapshot first; `Some(seq)` replays every
    /// event after `seq`, so a reconnecting client sees no gap.
    Subscribe {
        /// The last event this client applied.
        from_seq: Option<u64>,
    },
    /// Start receiving a pane's screen frames.
    Attach {
        pane: PaneId,
        /// The size this client shows it at.
        view: Size,
    },
    /// Stop receiving a pane's screen frames.
    Detach { pane: PaneId },
    /// This client now shows the pane at a new size. Applied only when this
    /// client is the one that last typed in the pane.
    ViewSize {
        pane: PaneId,
        /// The size.
        view: Size,
    },
    /// Input for a pane, with the size this client shows it at.
    Input {
        pane: PaneId,
        /// The size this client shows it at.
        view: Size,
        input: InputEvent,
    },
    /// Scroll the pane's view of its history. Typing in the pane returns to
    /// the bottom.
    Scroll {
        pane: PaneId,
        /// Lines to move: positive is up (older), negative is down.
        lines: i32,
    },
    /// Pass `steer` to every terminal client; the active one acts on it.
    Steer {
        /// Matches the `Steered` answer.
        id: u64,
        /// What to do.
        steer: Steer,
    },
    /// Do work on the daemon's machine; answered by `ServerMsg::Ran` with
    /// the same `id`.
    Run {
        /// Matches the answer.
        id: CommandId,
        /// The work.
        job: Job,
    },
    /// Are you there? Answered by `ServerMsg::Pong`.
    Ping,
    /// The colours of the terminal this window runs in, as `[r, g, b]`, so
    /// programs in panes that ask get them and hear when light turns dark.
    /// The window sent from last decides.
    HostColors {
        /// Its default text colour.
        text: Option<[u8; 3]>,
        /// Its default background colour.
        background: Option<[u8; 3]>,
    },
    /// What this window shows now. The daemon keeps the newest any window
    /// sent, for scripts and plugins that act on "the focused pane". Sent
    /// only to daemons of [`SHOWN_MINOR`] or later.
    Shown(Shown),
    /// Sent instead of `Hello` as a Termada Link stream's first message:
    /// the rest of the stream is one TCP connection to `port`, which a
    /// program in `pane` listens on. Answered by `ServerMsg::Tunneled` or
    /// `ServerMsg::Refused`.
    Tunnel {
        /// The pane whose program listens.
        pane: PaneId,
        port: u16,
    },
    /// Sent instead of `Hello` as a Termada Link stream's first message:
    /// one request to the machine as a paired device's archive store.
    /// Answered by `ServerMsg::Store` or `ServerMsg::Refused`.
    Store(StoreAsk),
    /// Ask an attached terminal window to show `prompt` and wait for the
    /// user's answer in [`ServerMsg::PromptResult`].
    Prompt {
        /// Matches [`ServerMsg::PromptResult`].
        id: u64,
        /// What to ask the user.
        prompt: UiPrompt,
    },
    /// A terminal window's answer to [`Steer::Prompt`].
    PromptAnswer {
        /// The prompt ID from [`Steer::Prompt`].
        id: u64,
        /// What the user answered.
        answer: UiPromptAnswer,
    },
}

/// A request to a machine that keeps a paired device's archive bundles.
/// Keys are plain file names: letters, digits, `.`, `_`, and `-`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StoreAsk {
    /// Write `key`, `size` bytes long. Answered by `StoreReply::Have` with
    /// what an earlier, cut-off put already left; the device then sends the
    /// rest as raw bytes and finishes the stream, and the machine answers
    /// `StoreReply::Stored` once the whole file is there.
    Put {
        /// The file's name.
        key: String,
        /// Its full length.
        size: u64,
    },
    /// Read `key`: answered by `StoreReply::Sending`, then its raw bytes.
    Get {
        /// The file's name.
        key: String,
    },
    /// The SHA-256 and length of the machine's copy of `key`.
    Check {
        /// The file's name.
        key: String,
    },
    /// The keys kept for this device.
    List,
    /// Remove `key`.
    Delete {
        /// The file's name.
        key: String,
    },
}

/// The machine's answer to a [`StoreAsk`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StoreReply {
    /// The machine holds the first `bytes` of the put already.
    Have {
        /// How many.
        bytes: u64,
    },
    /// The whole file is kept.
    Stored,
    /// `size` raw bytes follow.
    Sending {
        /// How many.
        size: u64,
    },
    /// The machine's copy, read back now.
    Hash {
        /// Its SHA-256, in hex.
        sha256: String,
        /// Its length.
        size: u64,
    },
    /// The keys kept for this device.
    Keys(Vec<String>),
    /// Done.
    Done,
}

/// From the daemon to a client.
// Messages are built, sent, and dropped one at a time, so boxing the large
// variants would add indirection without saving memory.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServerMsg {
    /// Opening message.
    Hello(Hello),
    /// The connection was refused; the reason says what to do.
    Refused {
        /// Why, and what to do.
        reason: String,
    },
    /// The result of a command, sent after its events are written.
    Reply {
        /// The command.
        id: CommandId,
        /// What happened.
        result: Result<ReplyBody, CommandError>,
    },
    /// The result of a query.
    QueryResult {
        /// The query.
        id: CommandId,
        /// The answer.
        result: Result<QueryReply, CommandError>,
    },
    /// The full model as of `seq`.
    Snapshot {
        /// Last event included.
        seq: u64,
        model: Model,
    },
    /// A logged event.
    Event(EventEnvelope),
    /// A pane's screen, or the rows of it that changed.
    Frame(ScreenFrame),
    /// A pane's program wrote to the clipboard (OSC 52).
    Clipboard { pane: PaneId, text: String },
    /// A pane's program rang the bell.
    Bell { pane: PaneId },
    /// A script's request, for terminal clients.
    Steer(Steer),
    /// How many terminal clients a `ClientMsg::Steer` reached.
    Steered {
        /// The request.
        id: u64,
        /// Terminal clients connected.
        clients: u32,
    },
    /// The answer to `ClientMsg::Run`.
    Ran {
        /// The request.
        id: CommandId,
        /// What it gave back, or why it failed.
        result: Result<JobDone, String>,
    },
    /// The answer to `ClientMsg::Ping`.
    Pong,
    /// The port answered: the rest of the stream is its TCP connection.
    Tunneled,
    /// An answer to `ClientMsg::Store`.
    Store(StoreReply),
    /// The answer to [`ClientMsg::Prompt`].
    PromptResult {
        /// Matches [`ClientMsg::Prompt`].
        id: u64,
        /// The user's answer, or why no prompt could be shown.
        answer: Result<UiPromptAnswer, String>,
    },
}

/// A Termada Link datagram, or a frame too large for one on its own short
/// stream. Each is one CBOR value with no length prefix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkDatagram {
    /// A screen frame, a diff against the frame `base` the device
    /// acknowledged.
    Frame(ScreenFrame),
    /// The device applied frame `number` of `pane`.
    Ack {
        pane: PaneId,
        /// The frame's number.
        number: u64,
    },
}

/// One thing that happened to a pane's program or its agent's
/// conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryLine {
    /// When (Unix milliseconds).
    pub at_ms: i64,
    /// What happened, in words.
    pub what: String,
    /// Someone asked for it (a command), rather than Termada or the
    /// program doing it on its own.
    pub asked: bool,
    /// For finished turns, the start of what the agent said last: the
    /// conversation's own words, kept apart so a report can leave them out.
    pub said: Option<String>,
}
