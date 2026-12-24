//! `termada pane report-*` and `termada pane hook`: send pane reports from
//! inside a Termada pane. An agent runs these from its hooks, so they never
//! fail it: with nowhere to report, or when the daemon does not answer
//! within 50 ms, they exit 0 and print nothing. Two wait longer: a report
//! that the agent is about to write files waits up to [`EDIT_BUDGET`] for
//! the worktree to be captured, and `report-request --wait` waits for its
//! answer until the agent kills it. Outside a pane, as in an agent's
//! shared server or a Herdr pane, `hook` still reports, and the daemon
//! finds the pane by the conversation.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use termada_support::local::{self, Stream};

use clap::builder::PossibleValuesParser;
use clap::{Args, Subcommand, ValueEnum};
use termada_proto::{
    Ability, AgentState, Answer, AnswerBy, PaneId, PaneReport, ReportAck, ReportBody, ReportFrame,
    RequestKind, RequestMatch, ResolvedHow, TurnPhase, Unplaced, read_frame, write_frame,
};

/// The whole budget for reaching the daemon, below the 50 ms a report may
/// take, so process start and exit fit too.
const BUDGET: Duration = Duration::from_millis(35);

/// How long an agent about to write waits for the daemon to capture the
/// worktree first: the daemon's own wait, and a little for the answer.
const EDIT_BUDGET: Duration = Duration::from_millis(3_200);

/// Reports to the pane this runs in.
#[derive(Debug, Subcommand)]
pub enum ReportCmd {
    /// Which agent runs here and what it is doing.
    ReportAgent {
        /// The agent, by manifest ID (`claude`, `codex`).
        #[arg(long)]
        agent: String,
        /// What it is doing.
        #[arg(long, value_enum)]
        state: State,
        /// Its own words, such as the tool waiting for permission.
        #[arg(long)]
        message: Option<String>,
        /// Its own session ID.
        #[arg(long)]
        agent_session_id: Option<String>,
        /// Its transcript.
        #[arg(long)]
        agent_session_path: Option<PathBuf>,
        /// The command that resumes the conversation, one argument per flag.
        #[arg(long = "resume-arg", allow_hyphen_values = true)]
        resume_argv: Vec<String>,
        #[command(flatten)]
        from: Origin,
    },
    /// The agent started or resumed a conversation.
    ReportAgentSession {
        /// The agent, by manifest ID.
        #[arg(long)]
        agent: String,
        /// Its own session ID.
        #[arg(long)]
        agent_session_id: String,
        /// Its transcript.
        #[arg(long)]
        agent_session_path: Option<PathBuf>,
        /// Why the session started.
        #[arg(long)]
        session_start_source: Option<String>,
        /// The command that resumes the conversation, one argument per flag.
        #[arg(long = "resume-arg", allow_hyphen_values = true)]
        resume_argv: Vec<String>,
        #[command(flatten)]
        from: Origin,
    },
    /// What the pane's row shows.
    ReportMetadata {
        /// The task title.
        #[arg(long)]
        title: Option<String>,
        /// A display name for the agent.
        #[arg(long)]
        display_agent: Option<String>,
        #[command(flatten)]
        from: Origin,
    },
    /// A turn started or ended.
    ReportTurn {
        /// Where the turn is.
        #[arg(long, value_enum)]
        phase: Phase,
        /// The agent's own session ID.
        #[arg(long)]
        agent_session_id: Option<String>,
        /// The agent's turn ID.
        #[arg(long)]
        turn_id: Option<String>,
        /// The user's prompt.
        #[arg(long)]
        prompt: Option<String>,
        /// The agent's last message.
        #[arg(long)]
        summary: Option<String>,
        /// Why the turn failed.
        #[arg(long)]
        error: Option<String>,
        #[command(flatten)]
        from: Origin,
    },
    /// The agent's own edit tools wrote files, so review can tell its
    /// changes from anyone else's.
    ReportFilesEdited {
        /// A file written; relative paths are read from the current folder.
        #[arg(long = "path", required = true)]
        paths: Vec<PathBuf>,
        #[command(flatten)]
        from: Origin,
    },
    /// The agent asks the user something. With `--wait`, waits for the
    /// answer and prints it as JSON; prints nothing when there is none.
    Request {
        /// What it asks for.
        #[arg(long, value_enum)]
        kind: Kind,
        /// One line, in the agent's words.
        #[arg(long)]
        title: String,
        /// More detail, such as a plan's text.
        #[arg(long)]
        body: Option<String>,
        /// The tool asked about.
        #[arg(long)]
        tool: Option<String>,
        /// The tool's input, as JSON.
        #[arg(long)]
        tool_input: Option<String>,
        /// The questions, as a JSON list of {id, header, text, options:
        /// [{label, description}], multi_select, free_text}.
        #[arg(long)]
        questions: Option<String>,
        /// How an answer reaches the agent.
        #[arg(long, value_enum, default_value = "reply")]
        answer_by: By,
        #[command(flatten)]
        matcher: MatchArgs,
        /// Wait for the answer; the agent kills this after SECONDS.
        #[arg(long, value_name = "SECONDS")]
        wait: Option<u32>,
        #[command(flatten)]
        from: Origin,
    },
    /// The agent moved past a request: answered in its own pane, or moot.
    RequestResolved {
        /// The tool the request was about.
        #[arg(long)]
        tool: Option<String>,
        #[command(flatten)]
        matcher: MatchArgs,
        /// How.
        #[arg(long, value_enum)]
        how: How,
        #[command(flatten)]
        from: Origin,
    },
    /// Read an agent's hook payload on stdin and report what it says.
    Hook {
        /// The agent whose hook this is.
        #[arg(value_parser = PossibleValuesParser::new(termada_agents::install::hook_agents()))]
        agent: String,
        /// What the hook entry reports: session, working, idle, blocked,
        /// prompt, editing, edited, stop, failed, or interrupted.
        action: Option<String>,
    },
}

/// Who reports, and the report's order.
#[derive(Debug, Args)]
pub struct Origin {
    /// Who reports; newer reports from the same source replace older ones.
    #[arg(long, default_value = "cli")]
    source: String,
    /// The report's order within its source; defaults to the clock.
    #[arg(long)]
    seq: Option<u64>,
}

/// The fields that name a request.
#[derive(Debug, Args)]
pub struct MatchArgs {
    /// The agent's own session ID.
    #[arg(long = "session")]
    agent_session_id: Option<String>,
    /// The agent's turn or prompt ID.
    #[arg(long = "turn")]
    turn_id: Option<String>,
    /// A digest of the tool input.
    #[arg(long = "digest")]
    input_digest: Option<String>,
}

/// What a request asks for.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Kind {
    /// Permission to use a tool.
    Permission,
    /// Questions with options.
    Question,
    /// A plan to approve.
    Plan,
}

/// How an answer reaches the agent.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum By {
    /// The waiting command prints it.
    Reply,
    /// Termada types it into the pane.
    Keys,
}

/// How the agent moved past a request.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum How {
    /// Answered in the agent's own pane.
    InAgent,
    /// No longer applies.
    Cancelled,
}

/// Agent states a report can carry.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum State {
    /// Working on a turn.
    Working,
    /// At its prompt.
    Idle,
    /// Waiting on the user.
    Blocked,
    /// Not known.
    Unknown,
}

/// Turn phases a report can carry.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Phase {
    /// The user sent a prompt.
    Start,
    /// The agent finished.
    End,
    /// The turn failed.
    Failed,
    /// The user interrupted.
    Interrupted,
}

/// Runs a pane command. Never fails: reporting is best effort.
pub fn run(cmd: ReportCmd) {
    let hook = matches!(cmd, ReportCmd::Hook { .. });
    let mut unplaced = None;
    let (source, seq, bodies, held, notice_payload) = match cmd {
        ReportCmd::Hook { agent, action } => {
            // Read the payload even when there is nowhere to send it, so the
            // agent never sees a broken pipe.
            let mut payload = String::new();
            let _ = std::io::stdin().read_to_string(&mut payload);
            if std::env::var(termada_agents::ask::HOOKS_ENV)
                .is_ok_and(|v| v == termada_agents::ask::HOOKS_OFF)
            {
                return;
            }
            // Another agent can run this one's hooks (Grok and Cursor run
            // Claude Code's); what they report is not this agent's.
            let caller = std::env::var("TERMADA_PANE_ID").ok().and_then(|pane| {
                termada_agents::caller_agent(&termada_agents::ancestors(std::process::id()), &pane)
            });
            if caller.is_some_and(|c| c.as_str() != agent) {
                return;
            }
            let Some(plan) =
                termada_agents::hooks::plan(&agent, action.as_deref(), &payload, &|name| {
                    std::env::var(name).ok()
                })
            else {
                return;
            };
            unplaced = unplaced_target(&agent, &payload, plan.parent);
            let notices = (!plan.from_subagent
                && termada_agents::can(&agent, Ability::TakeNotices))
            .then(|| payload.clone());
            let source = if plan.from_subagent {
                format!("termada:{agent}:subagent")
            } else {
                format!("termada:{agent}")
            };
            let held = plan.held.map(|body| (body, payload));
            (source, clock(), plan.reports, held, notices)
        }
        other => {
            let Some((from, body)) = body(other) else {
                return;
            };
            let seq = from.seq.unwrap_or_else(clock);
            if matches!(
                body,
                ReportBody::Request {
                    wait_s: Some(_),
                    ..
                }
            ) {
                let Some((sock, pane)) = target() else { return };
                let report = PaneReport {
                    pane,
                    source: from.source,
                    seq,
                    body,
                    unplaced: None,
                };
                if let Some(answer) = wait_for_answer(&sock, &report) {
                    println!("{}", decision_json(&answer));
                }
                return;
            }
            (from.source, seq, vec![body], None, None)
        }
    };
    let Some((sock, pane, unplaced)) = target()
        .map(|(sock, pane)| (sock, pane, None))
        .or_else(|| unplaced.map(|(sock, pane, at)| (sock, pane, Some(at))))
    else {
        return;
    };
    let deadline = Instant::now() + BUDGET;
    let sent = bodies.len();
    let mut context = Vec::new();
    let mut bodies = bodies.into_iter();
    if let Some(body) = bodies.next() {
        let first = PaneReport {
            pane,
            source: source.clone(),
            seq,
            body,
            unplaced: unplaced.clone(),
        };
        let frame = ReportFrame {
            first,
            hook_tail: hook.then(|| bodies.collect()),
        };
        // A held request has its own connection, even if the status timed out.
        for reply in send(&sock, frame, deadline).into_iter().flatten() {
            if let ReportAck::Context(text) = reply {
                context.push(text);
            }
        }
    }
    // Context is emitted only when no held request reply will be printed on stdout.
    if held.is_none()
        && let (false, Some(payload)) = (context.is_empty(), &notice_payload)
        && let Some(reply) = termada_agents::hooks::context_reply(payload, &context.join("\n\n"))
    {
        println!("{reply}");
    }
    // The held request goes last, so it orders after the reports above.
    let Some((body, payload)) = held else { return };
    let report = PaneReport {
        pane,
        source,
        seq: seq.saturating_add(sent as u64),
        body,
        unplaced,
    };
    let answer = wait_for_answer(
        &sock,
        &ReportFrame {
            first: report,
            hook_tail: Some(Vec::new()),
        },
    );
    if let Some(reply) = termada_agents::hooks::answer_reply(&payload, answer.as_ref()) {
        println!("{reply}");
    }
}

/// The report a `report-*` command makes; `None` for `hook`, and for edited
/// files when none can be placed.
fn body(cmd: ReportCmd) -> Option<(Origin, ReportBody)> {
    let made = match cmd {
        ReportCmd::ReportAgent {
            agent,
            state,
            message,
            agent_session_id,
            agent_session_path,
            resume_argv,
            from,
        } => (
            from,
            ReportBody::Agent {
                agent,
                state: match state {
                    State::Working => AgentState::Working,
                    State::Idle => AgentState::Idle,
                    State::Blocked => AgentState::Blocked,
                    State::Unknown => AgentState::Unknown,
                },
                message,
                agent_session_id,
                agent_session_path,
                resume_argv: (!resume_argv.is_empty()).then_some(resume_argv),
                permission_mode: None,
            },
        ),
        ReportCmd::ReportAgentSession {
            agent,
            agent_session_id,
            agent_session_path,
            session_start_source,
            resume_argv,
            from,
        } => (
            from,
            ReportBody::AgentSession {
                agent,
                agent_session_id,
                agent_session_path,
                session_start_source,
                resume_argv: (!resume_argv.is_empty()).then_some(resume_argv),
            },
        ),
        ReportCmd::ReportMetadata {
            title,
            display_agent,
            from,
        } => (
            from,
            ReportBody::Metadata {
                title,
                display_agent,
                tokens: termada_proto::TokenPatch::new(),
                ttl_ms: None,
            },
        ),
        ReportCmd::ReportTurn {
            phase,
            agent_session_id,
            turn_id,
            prompt,
            summary,
            error,
            from,
        } => (
            from,
            ReportBody::Turn {
                agent_session_id,
                turn_id,
                phase: match phase {
                    Phase::Start => TurnPhase::Start,
                    Phase::End => TurnPhase::End,
                    Phase::Failed => TurnPhase::Failed,
                    Phase::Interrupted => TurnPhase::Interrupted,
                },
                prompt,
                summary,
                error,
                wakes_itself: false,
            },
        ),
        ReportCmd::ReportFilesEdited { paths, from } => {
            let here = std::env::current_dir().ok();
            (
                from,
                termada_agents::hooks::files_edited(here.as_deref(), paths)?,
            )
        }
        ReportCmd::Request {
            kind,
            title,
            body,
            tool,
            tool_input,
            questions,
            answer_by,
            matcher,
            wait,
            from,
        } => {
            let questions = match questions {
                Some(json) => serde_json::from_str(&json).ok()?,
                None => Vec::new(),
            };
            let matcher = matcher.into_match(tool.clone());
            (
                from,
                ReportBody::Request {
                    kind: match kind {
                        Kind::Permission => RequestKind::Permission,
                        Kind::Question => RequestKind::Question,
                        Kind::Plan => RequestKind::Plan,
                    },
                    title,
                    body,
                    tool,
                    tool_input,
                    questions,
                    answer_by: match answer_by {
                        By::Reply => AnswerBy::Reply,
                        By::Keys => AnswerBy::Keys,
                    },
                    matcher,
                    wait_s: wait,
                },
            )
        }
        ReportCmd::RequestResolved {
            tool,
            matcher,
            how,
            from,
        } => (
            from,
            ReportBody::RequestResolved {
                matcher: matcher.into_match(tool),
                how: match how {
                    How::InAgent => ResolvedHow::InAgent,
                    How::Cancelled => ResolvedHow::Cancelled,
                },
            },
        ),
        ReportCmd::Hook { .. } => return None,
    };
    Some(made)
}

impl MatchArgs {
    fn into_match(self, tool: Option<String>) -> RequestMatch {
        RequestMatch {
            agent_session_id: self.agent_session_id,
            turn_id: self.turn_id,
            tool,
            input_digest: self.input_digest,
        }
    }
}

/// An answer as the JSON `pane request --wait` prints.
fn decision_json(answer: &Answer) -> String {
    let value = match answer {
        Answer::Allow => serde_json::json!({ "decision": "allow" }),
        Answer::Deny { message } => serde_json::json!({ "decision": "deny", "message": message }),
        Answer::Answers(answers) => serde_json::json!({
            "decision": "answers",
            "answers": answers
                .iter()
                .map(|a| serde_json::json!({ "id": a.id, "chosen": a.chosen, "text": a.text }))
                .collect::<Vec<_>>(),
        }),
    };
    value.to_string()
}

/// Sends a request whose integration waits, and waits for its answer with
/// no limit of its own: the agent ends this process when its hook time is
/// up. Only reaching the daemon is held to the budget.
fn wait_for_answer(sock: &Path, report: &impl serde::Serialize) -> Option<Answer> {
    let deadline = Instant::now() + BUDGET;
    let mut stream = connect(sock, deadline)?;
    let left = deadline.checked_duration_since(Instant::now())?;
    stream.set_write_timeout(Some(left)).ok()?;
    write_frame(&mut stream, report).ok()?;
    match read_frame(&mut stream).ok()? {
        ReportAck::Decision(answer) => answer,
        _ => None,
    }
}

/// True when this process runs inside a Termada pane with a socket to report to.
#[cfg(unix)]
pub(crate) fn has_pane_target() -> bool {
    target().is_some()
}

/// Reports a pull request URL created inside the current Termada pane.
/// Best-effort within [`BUDGET`]; never blocks or fails the caller.
#[cfg(unix)]
pub(crate) fn report_pr(url: String) {
    let Some((sock, pane)) = target() else {
        return;
    };
    let report = PaneReport {
        pane,
        source: "termada:gh".to_owned(),
        seq: clock(),
        body: ReportBody::Pr { url },
        unplaced: None,
    };
    let _ = send(
        &sock,
        ReportFrame {
            first: report,
            hook_tail: None,
        },
        Instant::now() + BUDGET,
    );
}

/// The pane this runs in, from the environment the daemon gave it.
fn target() -> Option<(PathBuf, PaneId)> {
    if std::env::var("TERMADA_ENV").ok()? != "1" {
        return None;
    }
    let sock = PathBuf::from(std::env::var_os("TERMADA_SOCKET_PATH")?);
    let pane = PaneId::from_str(&std::env::var("TERMADA_PANE_ID").ok()?).ok()?;
    Some((sock, pane))
}

/// Where a hook that does not know its pane reports: the pane socket of
/// the daemon of `TERMADA_HOME`, a pane ID the daemon replaces, and the
/// conversation. `parent` is the conversation that started this one,
/// whose pane it shows in. `None` without a session ID, a folder, or a
/// home; no daemon is started.
fn unplaced_target(
    agent: &str,
    payload: &str,
    parent: Option<String>,
) -> Option<(PathBuf, PaneId, Unplaced)> {
    let hook: serde_json::Value = serde_json::from_str(payload).ok()?;
    let session = hook.get("session_id")?.as_str()?;
    let conversation = parent.as_deref().unwrap_or(session).to_owned();
    let cwd = PathBuf::from(hook.get("cwd")?.as_str()?);
    let sock = termada_core::Paths::resolve().ok()?.pane_sock();
    Some((
        sock,
        PaneId::new(),
        Unplaced {
            agent: agent.to_owned(),
            conversation,
            cwd,
        },
    ))
}

/// Unix nanoseconds: a `seq` that grows across separate hook processes.
fn clock() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn waits_for_capture(body: &ReportBody) -> bool {
    matches!(body, ReportBody::FilesEditing { .. })
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum Replies {
    Hook(Vec<ReportAck>),
    One(ReportAck),
}

/// Only a single acknowledgement means an older daemon read just the first
/// report. Never resend after a timeout: the whole hook may have landed.
fn send(sock: &Path, mut frame: ReportFrame, mut deadline: Instant) -> Option<Vec<ReportAck>> {
    let mut replies = match exchange(sock, &frame, deadline)? {
        Replies::Hook(all) => return Some(all),
        Replies::One(ack) => vec![ack],
    };
    for body in frame.hook_tail.take().into_iter().flatten() {
        // A checkpoint can wait longer than a normal report. Give the
        // connection on each side of it its own short budget.
        if waits_for_capture(&frame.first.body) || waits_for_capture(&body) {
            deadline = Instant::now() + BUDGET;
        }
        frame.first.body = body;
        frame.first.seq = frame.first.seq.saturating_add(1);
        let Replies::One(ack) = exchange(sock, &frame, deadline)? else {
            return None;
        };
        replies.push(ack);
    }
    Some(replies)
}

fn exchange(sock: &Path, frame: &ReportFrame, deadline: Instant) -> Option<Replies> {
    // Reaching the daemon keeps to the budget; an edit's answer waits for
    // the capture before it.
    let capturing = std::iter::once(&frame.first.body)
        .chain(frame.hook_tail.iter().flatten())
        .any(waits_for_capture);
    let answer_by = if capturing {
        deadline.max(Instant::now() + EDIT_BUDGET)
    } else {
        deadline
    };
    let mut stream = connect(sock, deadline)?;
    let left = deadline.checked_duration_since(Instant::now())?;
    stream.set_write_timeout(Some(left)).ok()?;
    write_frame(&mut stream, frame).ok()?;
    let left = answer_by.checked_duration_since(Instant::now())?;
    stream.set_read_timeout(Some(left)).ok()?;
    read_frame(&mut stream).ok()
}

/// Connects within `deadline`. A stuck daemon whose backlog is full blocks
/// the connect itself, so it runs on a thread that is left behind at the
/// deadline; the process exits soon after and takes the thread with it.
fn connect(sock: &Path, deadline: Instant) -> Option<Stream> {
    let (tx, rx) = std::sync::mpsc::channel();
    let sock = sock.to_path_buf();
    std::thread::spawn(move || {
        let _ = tx.send(local::connect(&sock));
    });
    rx.recv_timeout(deadline.checked_duration_since(Instant::now())?)
        .ok()?
        .ok()
}
