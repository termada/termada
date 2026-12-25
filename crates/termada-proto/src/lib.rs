//! Termada's protocol: the types every client and the daemon share, and the
//! framing that carries them. No I/O beyond reading and writing frames.

mod ability;
mod agent_message;
pub mod agent_view;
mod apply;
mod archive;
pub mod attention;
mod branch;
mod briefing;
mod check;
pub mod checks;
mod command;
mod comment;
mod diff;
mod event;
mod explain;
mod files;
mod findings;
mod frame;
mod history;
mod ids;
mod job;
pub mod links;
mod message;
mod model;
pub mod notice;
mod peer;
mod plan;
pub mod plugin;
pub mod plugin_view;
mod popup_size;
mod processes;
mod pull_request;
mod report;
mod request;
mod restore;
mod schedule;
pub mod scope;
mod screen;
mod search;
mod tokens;
mod turn;

pub use ability::Ability;
pub use agent_message::{
    AgentMessage, FarSender, Handoff, HandoffPart, Lead, MessageMode, MessageStatus, Sender,
    message_prompt,
};
pub use archive::{
    AgentFile, ArchiveEntry, ArchivedSession, ArchivedWorktree, FreePlan, FreeRefusal, FreeSession,
    Upload,
};
pub use branch::{BranchReply, BranchStatus};
pub use briefing::{
    BRIEFING_DEFAULT_MS, BriefItem, BriefSection, BriefWhat, Briefing, ProjectChanges, TurnBrief,
    briefing, merge_briefings,
};
pub use check::{Check, CheckKind, check_kinds};
pub use command::{
    Command, CommandError, ImportLayout, ImportPane, ImportTab, MoveTarget, ReplyBody,
};
pub use comment::{Comment, CommentStatus, DiffSide, LineRange, comment_prompt, normalised};
pub use diff::{
    Checkout, DiffFile, DiffLine, DiffReply, DiffScope, DiffView, FileStatus, FileTones, Hunk,
    LineKind, Staged, Tone, ToneSpan, Withheld,
};
pub use event::{Event, EventEnvelope};
pub use explain::{Explain, RuleResult};
pub use files::{CommitInfo, FILES_LIMIT, FileText, FilesAt, FilesReply, History};
pub use findings::{Finding, Problem, findings};
pub use frame::{
    FrameError, MAX_FRAME, encode_frame, from_cbor, read_frame, read_frame_async,
    read_frame_bytes_async, to_cbor, to_packed_cbor, write_frame, write_frame_async,
};
pub use history::{
    SessionFilter, SessionHit, SessionTurn, SessionTurns, TurnMatch, fold, snippet, terms,
};
pub use ids::{
    CommandId, CommentId, GroupId, IdParseError, MessageId, PaneId, RequestId, SessionId, TabId,
    TurnId, WorkspaceId,
};
pub use job::{
    AgentRules, BUILD_PIECE, FOLDERS_LIMIT, InstallPart, Job, JobDone, Repo, RulesFrom,
    RulesReport, StatusItem, Tool, Unconnected, newer_version,
};
pub use message::{
    CHAT_REFLOW_MINOR, ChatMessage, ClientKind, ClientMsg, FLOAT_MINOR, GROUP_MINOR,
    HANDOFF_JOB_MINOR, HANDOFF_MINOR, Hello, HistoryLine, INSTALL_MINOR, INTERRUPT_MINOR,
    LEAD_MINOR, LinkDatagram, MachineInfo, NEW_PROJECT_MINOR, NOTIFY_MINOR, PR_CHECKS_MINOR,
    PR_PREVIEW_MINOR, PR_TRACK_MINOR, PROMPT_MINOR, PROTOCOL_MAJOR, PROTOCOL_MINOR, Query,
    QueryReply, RELAY_MINOR, RELOAD_MINOR, SCOPE_MINOR, SESSIONS_MINOR, SHOWN_MINOR, SLEEP_MINOR,
    STEER_MINOR, ServerMsg, Shown, Steer, StoreAsk, StoreReply, TURN_CHANGES_MINOR,
    TURN_FILES_MINOR, UNLEAD_MINOR, UNNAMED_START_MINOR, UNZOOM_MINOR, UiPrompt, UiPromptAnswer,
    UiPromptKind, VIEW_MINOR,
};
pub use model::{
    AgentState, Direction, ExitReason, Group, Layout, Model, Pane, PaneStatus, Pending,
    PendingKind, Session, SplitDirection, StateSource, Subagent, Tab, Usage, Workspace,
    WorkspaceGit, name_refusal, split_permille, task_title,
};
pub use peer::{Peer, Scope};
pub use plan::{Plan, PlanStep, StepStatus};
pub use popup_size::PopupSize;
pub use processes::{Port, ProcessesReply, RunningProcess, WebPage};
pub use pull_request::{
    PrCheck, PrCheckState, PrComment, PrLifecycleAction, PrMergeMethod, PrMissing, PullRequest,
    PullRequestReply, TrackedPr, parse_github_pr_urls,
};
pub use report::{
    PaneReport, PrCandidate, ReportAck, ReportBody, ReportFrame, ResolvedHow, STATUS_SOURCE,
    TurnPhase, Unplaced,
};
pub use request::{
    Answer, AnswerBy, Question, QuestionAnswer, Request, RequestKind, RequestMatch, RequestOption,
    RequestStatus, Resolution,
};
pub use restore::{Restore, RestorePlan};
pub use schedule::{Schedule, Scheduled};
pub use screen::{
    Cell, Color, CursorShape, CursorState, ImageData, ImageFormat, ImagePlacement, InputEvent,
    KeyCode, KeyInput, KeyKind, Mods, MouseButton, MouseInput, MouseKind, PaneLink, Row,
    ScreenFrame, Size, Style, attr, screen_row_text,
};
pub use search::{TextMatch, find_lines, smart_matches};
pub use tokens::{
    MetaToken, TOKENS_KEPT, TOKENS_PER_REPORT, TokenPatch, Tokens, patched_tokens, token_expiry,
    token_patch, token_value,
};
pub use turn::{
    Checkpoint, FileChange, TURNS_KEPT, Turn, TurnEdge, TurnOutcome, TurnPlace, TurnSource, Turns,
};

/// This build's name: its short commit, or what `TERMADA_BUILD` said when
/// it was built.
pub const BUILD: &str = env!("TERMADA_BUILD");

/// When this build was made, in Unix seconds: its commit's time, or what
/// `TERMADA_BUILT` said; `None` when neither was known. Builds are told
/// apart by name and ordered by this.
pub fn built_s() -> Option<i64> {
    env!("TERMADA_BUILT").parse().ok()
}

/// The system and processor this build runs on, such as `linux-x86_64`:
/// a build runs on a machine with the same.
pub fn target() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// The version and build as `termada --version` prints them after the
/// program's name: `0.1.0 (6c01dd6)`.
pub const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("TERMADA_BUILD"), ")");

/// The wall clock in Unix milliseconds, the unit of every `_ms` time in
/// the model; 0 before 1970, the most an i64 holds past it.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// The build named in what `termada --version` printed:
/// `termada 0.1.0 (6c01dd6)` gives `6c01dd6`; builds older than the name
/// print none.
pub fn build_in_version(text: &str) -> Option<String> {
    let (_, rest) = text.trim().split_once('(')?;
    let (build, _) = rest.split_once(')')?;
    Some(build.trim().to_owned()).filter(|b| !b.is_empty())
}
