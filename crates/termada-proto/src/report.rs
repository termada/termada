//! Pane reports: what an agent's integration tells Termada about the agent
//! in its pane. One report or one complete hook per connection to `pane.sock`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{
    AgentState, Answer, AnswerBy, PaneId, PlanStep, Question, RequestId, RequestKind, RequestMatch,
    Usage,
};

/// The source of reports a program makes through OSC 7501. A hook's reports
/// say more, so they take precedence.
pub const STATUS_SOURCE: &str = "termada:status";

/// One report from an integration about the agent in a pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneReport {
    /// The pane the agent runs in (`TERMADA_PANE_ID`); any ID when
    /// `unplaced` is set.
    pub pane: PaneId,
    /// Who reports, as `termada:claude`; staleness is judged per source.
    pub source: String,
    /// Increases with every report from this source; an older one is dropped.
    pub seq: u64,
    /// What is reported.
    pub body: ReportBody,
    /// Set when the hook that reports does not know its pane, as in an
    /// agent's shared server: the daemon gives the report to the pane that
    /// runs the conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unplaced: Option<Unplaced>,
}

/// A hook sends its reports together so the daemon can order them on arrival.
/// Older daemons read only the first report and acknowledge that one alone.
#[derive(Debug, Serialize, Deserialize)]
pub struct ReportFrame {
    /// A plain report, including the sender's sequence for older daemons.
    #[serde(flatten)]
    pub first: PaneReport,
    /// Remaining reports from this hook, even when empty. Absent for a plain
    /// report, whose sender owns the sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook_tail: Option<Vec<ReportBody>>,
}

/// The conversation an unplaced report is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unplaced {
    /// The agent, by manifest ID.
    pub agent: String,
    /// Its conversation's ID.
    pub conversation: String,
    /// The folder it works in.
    pub cwd: PathBuf,
}

/// The report methods. The first three keep Herdr's fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReportBody {
    /// `pane.report_agent`: which agent runs and what it is doing.
    Agent {
        /// The agent, by manifest ID.
        agent: String,
        /// What it is doing.
        state: AgentState,
        /// Its own words, such as the tool waiting for permission.
        message: Option<String>,
        /// Its own session ID.
        agent_session_id: Option<String>,
        /// Its transcript.
        agent_session_path: Option<PathBuf>,
        /// The command that resumes the conversation.
        resume_argv: Option<Vec<String>>,
        /// The agent's permission mode, in its own words (`default`, `plan`).
        #[serde(default)]
        permission_mode: Option<String>,
    },
    /// `pane.report_agent_session`: the agent started or resumed a conversation.
    AgentSession {
        /// The agent, by manifest ID.
        agent: String,
        /// Its own session ID.
        agent_session_id: String,
        /// Its transcript.
        agent_session_path: Option<PathBuf>,
        /// Why the session started (`startup`, `resume`, `clear`, `compact`).
        session_start_source: Option<String>,
        /// The command that resumes the conversation.
        #[serde(default)]
        resume_argv: Option<Vec<String>>,
    },
    /// A subagent of the agent was seen, or ended.
    Subagent {
        /// The agent's own ID for it.
        id: String,
        /// What kind it is, in the agent's words.
        kind: Option<String>,
        /// The linked git worktree its folder is in, if any.
        worktree: Option<PathBuf>,
        /// True when it ended.
        ended: bool,
    },
    /// `pane.release_agent` and `pane.clear_agent_authority`: the reporter
    /// stops speaking for the pane, so what runs there is read off the
    /// screen again. `agent` names the agent released; `None` releases
    /// whichever is reported, and an empty source releases any reporter.
    Released {
        /// The agent, by the name it was reported under.
        agent: Option<String>,
    },
    /// `pane.report_metadata`: what the row shows.
    Metadata {
        /// The task title.
        title: Option<String>,
        /// A display name for the agent.
        display_agent: Option<String>,
        /// Tokens to set or clear, checked by [`crate::token_patch`].
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        tokens: crate::TokenPatch,
        /// How long the tokens set live, in milliseconds.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ttl_ms: Option<u64>,
    },
    /// `pane.report_turn`: a turn started or ended.
    Turn {
        /// The agent's own session ID.
        agent_session_id: Option<String>,
        /// The agent's turn ID, when it has one.
        turn_id: Option<String>,
        /// Where the turn is.
        phase: TurnPhase,
        /// The user's prompt, at the start.
        prompt: Option<String>,
        /// The agent's last message, at the end.
        summary: Option<String>,
        /// Why the turn failed.
        error: Option<String>,
        /// At the end, the agent set a timer or left a task that starts it
        /// again.
        #[serde(default)]
        wakes_itself: bool,
    },
    /// `pane.request`: the agent asks the user something.
    Request {
        /// What it asks for.
        kind: RequestKind,
        /// One line, in the agent's words.
        title: String,
        /// More detail, such as a plan's text.
        body: Option<String>,
        /// The tool asked about.
        tool: Option<String>,
        /// The tool's input, as compact JSON.
        tool_input: Option<String>,
        /// The questions, for a question request.
        questions: Vec<Question>,
        /// How an answer reaches the agent.
        answer_by: AnswerBy,
        /// The fields the integration resolves it by.
        matcher: RequestMatch,
        /// When set, the integration waits for the answer on this
        /// connection; the agent kills it after this many seconds.
        wait_s: Option<u32>,
    },
    /// `pane.request_resolved`: the agent moved past a request.
    RequestResolved {
        /// Which request, by its fields.
        matcher: RequestMatch,
        /// How.
        how: ResolvedHow,
    },
    /// `pane.report_usage`: how much of its context and limits the agent
    /// has used.
    Usage { usage: Usage },
    /// `pane.report_files_edited`: the agent's own edit tools wrote files,
    /// so review can tell its changes from anyone else's.
    FilesEdited {
        /// The files, absolute.
        paths: Vec<PathBuf>,
    },
    /// Capture any new worktree before an edit tool or shell command runs.
    /// Answered once the capture is taken.
    FilesEditing {
        /// Absolute file paths or shell working directories.
        paths: Vec<PathBuf>,
    },
    /// `pane.report_command`: the agent ran a shell command and it
    /// finished, so review can record test and lint runs.
    CommandRan {
        /// The command line.
        command: String,
        /// Its exit code.
        exit_code: i32,
    },
    /// `pane.report_plan`: the agent wrote or updated its plan. A part
    /// left out keeps what the session had.
    Plan {
        /// The plan's text.
        text: Option<String>,
        /// Its steps.
        steps: Option<Vec<PlanStep>>,
    },
    /// A pull request URL seen in an agent's tool call or reported by a hook.
    Pr {
        /// Canonical or raw GitHub pull request URL.
        url: String,
    },
    /// A completed create invocation. Only GitHub can confirm it succeeded.
    PrCandidate(PrCandidate),
}

/// Evidence from a completed command. Keep command text and output local.
/// The branch form retains the original report's wire representation.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PrCandidate {
    /// The canonical URL printed by the create command.
    Url {
        url: String,
        /// Also check a literal head when the command supplied one.
        head: Option<String>,
        /// A project script's literal title must match GitHub.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    /// Literal arguments when a filter consumed the URL.
    Branch {
        /// Working directory of the command, when the hook knows it.
        cwd: Option<PathBuf>,
        /// Explicit repository, otherwise resolve the Git remote.
        repo: Option<String>,
        /// Branch passed to `--head`.
        head: String,
    },
}

/// How an agent moved past a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolvedHow {
    /// The user answered in the agent's own pane.
    InAgent,
    /// The request no longer applies.
    Cancelled,
}

/// Where a turn is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TurnPhase {
    /// The user sent a prompt.
    Start,
    /// The agent finished.
    End,
    /// The turn failed (API error, usage limit).
    Failed,
    /// The user interrupted the agent.
    Interrupted,
}

/// The daemon's answer to a report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReportAck {
    /// Applied and written.
    Recorded,
    /// Dropped: an equal or newer `seq` from the same source came first.
    Stale,
    /// Dropped: no such pane.
    UnknownPane,
    /// Dropped: the daemon could not save it; sending it again may work.
    Failed,
    /// A request was opened with this ID.
    Opened(RequestId),
    /// The answer to a request the integration waited on; `None` when the
    /// request ended without one.
    Decision(Option<Answer>),
    /// Recorded, and this is to be passed to the agent with the prompt
    /// the report is about.
    Context(String),
}
