//! What a pane thread is told and what it reports.

use super::*;

/// What pane threads and the report socket tell the core.
#[derive(Debug)]
pub enum Fact {
    /// Events to record as they are.
    Events(Vec<Event>),
    /// Events of work the command `by` asked for, such as a restart.
    Asked {
        /// The command.
        by: CommandId,
        events: Vec<Event>,
    },
    /// Starts a pane that waits to resume, unless it was closed or started
    /// meanwhile.
    Resume {
        pane: PaneId,
        /// The pane's [`Event::PaneRestarted`].
        event: Box<Event>,
    },
    /// What detection saw; the core turns it into events against the model.
    Observed(Observation),
    /// The background shells the agent's footer counts changed.
    Shells {
        pane: PaneId,
        /// Shells running now.
        shells: u16,
    },
    /// The pane's program ended, or Enter was pressed after it did: its
    /// login shell may start in its place (see [`crate::domain::open_shell`]).
    OpenShell {
        pane: PaneId,
        /// Why.
        why: crate::domain::ShellWhy,
    },
    /// The agent's footer said it saves no transcript.
    NotSaving { pane: PaneId },
    /// The agent saves its conversation now that saving was turned on for
    /// it; `recorded` hears once that is written.
    Saving {
        session: termada_proto::SessionId,
        /// Answered once recorded, or dropped when it was not.
        recorded: tokio::sync::oneshot::Sender<()>,
    },
    /// An integration's report; `ack` hears whether it was applied.
    Reported {
        report: Box<termada_proto::PaneReport>,
        /// Answered once the report is written or dropped.
        ack: tokio::sync::oneshot::Sender<termada_proto::ReportAck>,
    },
    /// A hook's reports enter the core together. The socket waits for
    /// checkpoint receipts after the core has queued the work.
    Hook {
        first: Box<termada_proto::PaneReport>,
        tail: Vec<termada_proto::ReportBody>,
        ack: tokio::sync::oneshot::Sender<
            Vec<tokio::sync::oneshot::Receiver<termada_proto::ReportAck>>,
        >,
    },
    /// An integration waits on this request's connection for the answer.
    Hold {
        request: termada_proto::RequestId,
        /// Hears the answer, or `None` when the request ends without one.
        decision: tokio::sync::oneshot::Sender<Option<termada_proto::Answer>>,
    },
    /// The wait is over without an answer: the integration hung up, or its
    /// time is nearly up. An open request is released.
    Unhold { request: termada_proto::RequestId },
    /// A typed answer was not typed; the request waits again and `reply`
    /// tells the person who answered to answer in the terminal.
    TypingFailed {
        request: termada_proto::RequestId,
        /// Why, in words for that person.
        reason: String,
        /// The answer command's reply.
        reply: tokio::sync::oneshot::Sender<
            Result<termada_proto::ReplyBody, termada_proto::CommandError>,
        >,
    },
    /// Look for sent comments and waiting messages that can be typed now.
    Deliver,
    /// Enter followed a pasted parcel: the session can take the next.
    ParcelEntered { session: termada_proto::SessionId },
    /// A mid-turn steered parcel was pasted and submitted into a working agent.
    ParcelMidTurnDelivered { parcel: crate::domain::Parcel },
    /// A parcel could not be pasted.
    ParcelNotTyped {
        session: termada_proto::SessionId,
        /// What was not pasted.
        parcel: crate::domain::Parcel,
        /// Why, in words for the user.
        reason: String,
    },
    /// The wait for the agent to confirm a typed parcel is over.
    ParcelUnconfirmed {
        /// What was typed.
        parcel: crate::domain::Parcel,
    },
    /// A restore job finished: the saved point (`None` for an undo), or
    /// why it failed.
    Restored {
        job: crate::domain::RestoreJob,
        /// What came of it.
        outcome: Result<Option<termada_proto::Checkpoint>, String>,
        /// The restore command's reply.
        reply: tokio::sync::oneshot::Sender<
            Result<termada_proto::ReplyBody, termada_proto::CommandError>,
        >,
    },
    /// A session's bundle was written, or why it was not.
    Archived {
        session: termada_proto::SessionId,
        /// What the archive keeps of it, or why it failed.
        archived: Result<Box<termada_proto::ArchivedSession>, String>,
        /// The archive command's reply.
        reply: tokio::sync::oneshot::Sender<
            Result<termada_proto::ReplyBody, termada_proto::CommandError>,
        >,
    },
    /// Start the uploads archived bundles still need.
    Uploads,
    /// The pane's program wrote output; sent at most every [`HEARD_EVERY`].
    Heard { pane: PaneId },
    /// The chat's namer named it.
    Named {
        session: termada_proto::SessionId,
        title: String,
    },
    /// Mark working agents that have gone silent, or clear marks.
    QuietSweep,
    /// Do what the archive rules ask now: remove the local bundles past
    /// their days, and with `auto`, archive the sessions due.
    Sweep {
        /// Also look for sessions to archive on their own.
        auto: bool,
    },
    /// Local transcripts were freed, or could not be.
    Freed {
        /// The sessions confirmed, now free to archive work again.
        sessions: Vec<termada_proto::SessionId>,
        /// Files and bytes removed per session.
        removed: Vec<(termada_proto::SessionId, u32, u64)>,
        /// Confirmed sessions whose files stayed, and why.
        refused: Vec<termada_proto::FreeRefusal>,
        /// The free command's reply.
        reply: tokio::sync::oneshot::Sender<
            Result<termada_proto::ReplyBody, termada_proto::CommandError>,
        >,
    },
    /// The sweep found these sessions due to be archived on their own.
    AutoArchive(Vec<termada_proto::SessionId>),
    /// These archived sessions' local bundles were removed by the sweep.
    BundlesRemoved(Vec<termada_proto::SessionId>),
    /// An upload finished: read back and matched, or why not.
    UploadDone {
        /// The archived session.
        session: termada_proto::SessionId,
        store: String,
        /// The SHA-256 of the bundle it sent.
        sha256: String,
        /// How it came out.
        outcome: Result<(), String>,
    },
    /// An archived session's files are back in place, or why not.
    Unarchived {
        session: termada_proto::SessionId,
        /// Notes for the user, or why it failed.
        outcome: Result<Vec<String>, String>,
        /// The unarchive command's reply.
        reply: tokio::sync::oneshot::Sender<
            Result<termada_proto::ReplyBody, termada_proto::CommandError>,
        >,
    },
    /// The archive key was found: the user's word that they saved its
    /// recovery key can be recorded.
    KeySaved {
        /// The command's reply.
        reply: tokio::sync::oneshot::Sender<
            Result<termada_proto::ReplyBody, termada_proto::CommandError>,
        >,
    },
    /// Time to drop old events, and checkpoints past their age, and repack.
    Prune,
    /// After a repack, checkpoints still take more than the size cap.
    OverCap,
    /// After typing: whether the agent took the answer in time.
    Typed {
        request: termada_proto::RequestId,
        /// Its prompt left the screen.
        took: bool,
    },
}

/// Where pane threads, workers and the core itself send facts.
///
/// Unbounded on purpose. The core is the only reader and also sends facts
/// to itself, so a full bounded channel would stall it on its own send, and
/// a pane thread that blocked on a full channel would stop reading its
/// terminal. What keeps it small is the senders: a pane sends only when its
/// title, its agent or its shells change (shells are counted at most once a
/// second), and that it was heard at most every [`HEARD_EVERY`]; workers
/// send once per job. A core that stopped reading would let it grow, and
/// that is a bug in the core, not something a bound would fix.
pub type Facts = tokio::sync::mpsc::UnboundedSender<Fact>;

/// What the rest of the daemon asks of a pane.
#[derive(Debug)]
pub enum PaneCmd {
    /// Stop reading the PTY at the exact point saved for the next daemon.
    Handoff {
        path: PathBuf,
        done: tokio::sync::oneshot::Sender<()>,
    },
    /// A client started watching at `view`.
    Attach { from: ConnId, view: Viewport },
    /// A client stopped watching.
    Detach { from: ConnId },
    /// A client's view changed size.
    ViewSize { from: ConnId, view: Viewport },
    /// A client typed, clicked, pasted, or changed focus.
    Input { from: ConnId, input: InputEvent },
    /// Text from `pane.send_text`, written as is once the user pauses
    /// typing, or at once when `now` (after any text still waiting).
    Text {
        text: String,
        /// Skip the wait for a pause.
        now: bool,
    },
    /// Type `command` and Enter into the shell that just started, and
    /// keep `agent`'s session while its start-up files run.
    Resume {
        /// The agent the command starts, when known.
        agent: Option<AgentId>,
        /// The command, as one shell line.
        command: String,
    },
    /// Whether the pane's own shell is alone in front, at its prompt;
    /// `reply` hears what is in front when it is not.
    ShellInFront {
        /// Hears `Ok` at the prompt, else what is in front.
        reply: tokio::sync::oneshot::Sender<Result<(), String>>,
    },
    /// How the rules of the agent in front read the screen now; `None`
    /// when no agent is in front.
    Explain {
        /// Hears the report.
        reply: tokio::sync::oneshot::Sender<Option<termada_proto::Explain>>,
    },
    /// Keys from `pane.send_keys`.
    Keys(Vec<KeyInput>),
    /// Escape, taken as a person's.
    Interrupt,
    /// Text pasted as one bracketed paste, now; `reply` hears an error,
    /// with nothing written, when the program has not turned bracketed
    /// paste on, since its lines would each be taken as Enter.
    Paste {
        text: String,
        /// Hears whether it was written.
        reply: tokio::sync::oneshot::Sender<Result<(), String>>,
    },
    /// Scroll the view of the pane's history; positive is up.
    Scroll(i32),
    /// Read the screen's text plus up to `scrollback` lines above it.
    ReadText {
        /// Lines of history to include.
        scrollback: u32,
        /// Where the text goes.
        reply: tokio::sync::oneshot::Sender<String>,
    },
    /// Read the screen as [`PaneCmd::ReadText`] does, with its colours and
    /// styles as escape sequences.
    ReadAnsi {
        /// Lines of history to include.
        scrollback: u32,
        /// Where the text goes.
        reply: tokio::sync::oneshot::Sender<String>,
    },
    /// The link under a cell of the view, if any.
    LinkAt {
        /// Column.
        x: u16,
        /// Row of the view.
        y: u16,
        /// Where the link goes.
        reply: tokio::sync::oneshot::Sender<Option<termada_proto::PaneLink>>,
    },
    /// How long ago the user last typed or pasted here; none when never.
    TypedAgo {
        /// Where the answer goes.
        reply: tokio::sync::oneshot::Sender<Option<Duration>>,
    },
    /// Type an answer into the agent's prompt, only if the screen shows
    /// it. `reply` hears whether the keys were written.
    TypeAnswer {
        /// The prompt, from the agent's manifest.
        prompt: PromptSpec,
        /// What the agent asked.
        request: Box<Request>,
        answer: Answer,
        /// Hears `Ok` once typed, or why nothing was.
        reply: tokio::sync::oneshot::Sender<Result<(), Mismatch>>,
    },
    /// The pixels of Kitty graphics image `image`, when the screen has it
    /// and they fit in a message.
    Image {
        /// The image's number in the pane.
        image: u32,
        /// Where they go.
        reply: tokio::sync::oneshot::Sender<Option<ImageData>>,
    },
    /// The OSC 8 link under a cell of the view, or empty text.
    HyperlinkAt {
        /// Column.
        x: u16,
        /// Row of the view.
        y: u16,
        /// Where the link goes.
        reply: tokio::sync::oneshot::Sender<String>,
    },
    /// Clear the screen and history, keeping the cursor's line; nothing
    /// reaches the program.
    Clear,
    /// Keep the terminal at this size whatever the typist shows, or follow
    /// the typist again with `None`.
    Pin(Option<Size>),
    /// The colours of the terminal the user looks at, `[r, g, b]`: the
    /// program's queries are answered with them, and a program that asked
    /// to hear of it is told when light turns dark or back.
    HostColors {
        /// Default text colour.
        text: Option<[u8; 3]>,
        /// Default background colour.
        background: Option<[u8; 3]>,
    },
    /// End the program and the keeper.
    Close,
}

/// Something a watching client should hear about at once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaneSignal {
    /// The program rang the bell.
    Bell,
    /// The program set the clipboard (OSC 52).
    Clipboard(String),
}

/// The pane's screen as of its last publication. Rows are shared between
/// publications, so an unchanged row costs nothing to republish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneScreen {
    /// Bumped when every row must be resent (a resize).
    pub generation: u64,
    /// The terminal's size.
    pub size: Size,
    /// One entry per visible row.
    pub rows: Vec<Arc<Row>>,
    /// The version at which each row last changed.
    pub row_versions: Vec<u64>,
    /// True when a row soft-wraps onto the following row.
    pub row_wrapped: Vec<bool>,
    /// Where the cursor is.
    pub cursor: CursorState,
    /// The window title the program set.
    pub title: Option<String>,
    /// True when the program wants mouse events.
    pub mouse_tracking: bool,
    /// Lines above the bottom the view is scrolled; 0 follows new output.
    pub scroll_offset: u32,
    /// The program's exit code, once it has exited.
    pub exited: Option<i32>,
    /// Lines of history above the screen.
    pub history: u32,
    /// True while the program shows the alternate screen.
    pub alt_screen: bool,
    /// That program is a chat, whose text a narrower window can wrap.
    pub reflow_alt: bool,
    /// Kitty graphics images on the screen.
    pub images: Vec<ImagePlacement>,
}

impl PaneScreen {
    pub(super) fn blank(size: Size) -> Self {
        Self {
            generation: 0,
            size,
            rows: blank_rows(usize::from(size.rows)),
            row_versions: vec![0; usize::from(size.rows)],
            row_wrapped: vec![false; usize::from(size.rows)],
            cursor: CursorState {
                x: 0,
                y: 0,
                visible: true,
                shape: CursorShape::Block,
                blink: false,
            },
            title: None,
            mouse_tracking: false,
            scroll_offset: 0,
            exited: None,
            history: 0,
            alt_screen: false,
            reflow_alt: false,
            images: Vec::new(),
        }
    }
}
