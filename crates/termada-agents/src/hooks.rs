//! Claude Code hook payloads, turned into pane reports, and Termada's
//! answers turned into Claude Code's hook replies. Also what every agent's
//! hook reader shares: the conversation a hook names, the files a tool call
//! edits, and a tool call's digest. The hook script only forwards stdin
//! here, so all parsing lives in one tested place.

use std::path::{Component, Path, PathBuf};

use serde::Deserialize;
use serde_json::{Map, Value, json};
use termada_proto::{
    AgentState, Answer, AnswerBy, Question, ReportBody, RequestKind, RequestMatch, RequestOption,
    ResolvedHow, TurnPhase, Usage,
};

use crate::limits;

pub(crate) mod pr;
mod shell;

const AGENT: &str = "claude";

/// Seconds Claude Code lets the `PermissionRequest` hook wait; the install
/// sets the hook's timeout to this.
pub const PERMISSION_WAIT_SECS: u32 = 3900;

/// What Claude Code is told when a denial carries no message.
const DENIED: &str = "Denied from Termada";

/// The fields Termada reads from a Claude Code hook payload. Others are
/// ignored.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ClaudeHook {
    hook_event_name: String,
    session_id: Option<String>,
    transcript_path: Option<PathBuf>,
    /// Why a session started (`SessionStart` only).
    source: Option<String>,
    /// Set when a subagent, not the main conversation, fired the hook.
    agent_id: Option<String>,
    /// The subagent's kind (`Explore`), with `agent_id`.
    agent_type: Option<String>,
    prompt: Option<String>,
    /// The prompt a tool call belongs to.
    prompt_id: Option<String>,
    permission_mode: Option<String>,
    tool_name: Option<String>,
    tool_input: Option<Value>,
    /// What the tool returned (`PostToolUse`).
    tool_response: Option<Value>,
    /// Set when the user stopped the tool (`PostToolUseFailure`).
    is_interrupt: Option<bool>,
    cwd: Option<PathBuf>,
    last_assistant_message: Option<String>,
    error: Option<String>,
    error_details: Option<String>,
    /// Timers and background tasks it set that start it again (`Stop`).
    session_crons: Value,
    background_tasks: Value,
}

/// One question in `AskUserQuestion`'s input.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AskedQuestion {
    question: String,
    header: Option<String>,
    #[serde(default)]
    options: Vec<AskedOption>,
    #[serde(default)]
    multi_select: bool,
}

/// One answer offered in a hook's question; Claude Code and Codex both
/// send these.
#[derive(Debug, Deserialize)]
pub(crate) struct AskedOption {
    label: String,
    description: Option<String>,
}

impl From<AskedOption> for RequestOption {
    fn from(o: AskedOption) -> Self {
        Self {
            label: o.label,
            description: o.description,
        }
    }
}

/// The conversation a hook payload names, which every report about the
/// agent's state repeats.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Conversation<'h> {
    /// The agent, by manifest ID.
    pub agent: &'static str,
    /// The agent's own session ID.
    pub id: Option<&'h String>,
    /// The agent's transcript.
    pub transcript: Option<&'h PathBuf>,
    /// The permission mode the agent reports.
    pub mode: Option<&'h String>,
    /// The agent's own ID for the turn, when it has one.
    pub turn_id: Option<&'h String>,
}

impl Conversation<'_> {
    /// The agent is in `state`, saying `message`.
    pub(crate) fn state(self, state: AgentState, message: Option<String>) -> ReportBody {
        ReportBody::Agent {
            agent: self.agent.to_owned(),
            state,
            message,
            agent_session_id: self.id.cloned(),
            agent_session_path: self.transcript.cloned(),
            resume_argv: self.id.and_then(|id| {
                crate::resume::resume_argv(self.agent, &crate::resume::SessionRef::Id(id.clone()))
            }),
            permission_mode: self.mode.cloned(),
        }
    }

    /// A turn report: the user's prompt at its start; at its end the agent's
    /// last message, or why the turn failed or stopped.
    pub(crate) fn turn(
        self,
        phase: TurnPhase,
        prompt: Option<String>,
        closing: Option<String>,
    ) -> ReportBody {
        let (summary, error) = match phase {
            TurnPhase::Start => (None, None),
            TurnPhase::End => (closing, None),
            TurnPhase::Failed | TurnPhase::Interrupted => (None, closing),
        };
        ReportBody::Turn {
            agent_session_id: self.id.cloned(),
            turn_id: self.turn_id.cloned(),
            phase,
            prompt: prompt.filter(|_| phase == TurnPhase::Start),
            summary,
            error,
            wakes_itself: false,
        }
    }

    /// The conversation started, for `source` (such as `resume`); nothing
    /// when the payload names no session.
    pub(crate) fn started(self, source: Option<String>) -> Option<ReportBody> {
        self.id.map(|id| ReportBody::AgentSession {
            agent: self.agent.to_owned(),
            agent_session_id: id.clone(),
            agent_session_path: self.transcript.cloned(),
            session_start_source: source,
            resume_argv: None,
        })
    }
}

/// Why a payload could not be read.
#[derive(Debug, thiserror::Error)]
#[error("not a Claude Code hook payload: {0}")]
pub struct HookError(#[from] serde_json::Error);

/// What one hook event makes: reports to send at once, in order, and the
/// request the hook then waits on, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookPlan {
    /// Sent first, within the hook's time budget.
    pub reports: Vec<ReportBody>,
    /// A [`ReportBody::Request`] sent last, whose answer the hook prints.
    pub held: Option<ReportBody>,
    /// The conversation that started this one, whose pane it shows in.
    pub parent: Option<String>,
    /// True when this hook fired inside an ephemeral subagent rather than the
    /// pane's main agent session.
    pub from_subagent: bool,
}

/// What one hook event of `agent` reports; `None` when it reports nothing,
/// as for an `action` this Termada does not know.
pub fn plan(
    agent: &str,
    action: Option<&str>,
    payload: &str,
    env: &dyn Fn(&str) -> Option<String>,
) -> Option<HookPlan> {
    match agent {
        "claude" => claude_reports(payload, env).ok(),
        "codex" => crate::codex::hook_plan(payload, &crate::codex::CodexEnv::from_env()).ok(),
        other => {
            let action = action.map(str::parse).transpose().ok()?;
            Some(HookPlan {
                reports: crate::agent_hooks::reports(other, action, payload, env),
                held: None,
                parent: None,
                from_subagent: false,
            })
        }
    }
}

/// The reports one Claude Code hook event makes; `env` reads the
/// environment Claude Code runs its hooks in.
pub fn claude_reports(
    payload: &str,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<HookPlan, HookError> {
    let hook: ClaudeHook = serde_json::from_str(payload)?;
    let conversation = Conversation {
        agent: AGENT,
        id: hook.session_id.as_ref(),
        transcript: hook.transcript_path.as_ref(),
        mode: hook.permission_mode.as_ref(),
        turn_id: None,
    };
    let agent = |state, message| conversation.state(state, message);
    let turn = |phase, closing| conversation.turn(phase, hook.prompt.clone(), closing);
    let ended = |mut report: ReportBody| {
        if let ReportBody::Turn { wakes_itself, .. } = &mut report {
            let any = |list: &Value| list.as_array().is_some_and(|l| !l.is_empty());
            *wakes_itself = any(&hook.session_crons) || any(&hook.background_tasks);
        }
        report
    };
    // How full the context is, read from the transcript, and when a usage
    // limit resets; nothing when neither is known.
    let usage = |limit_resets_at: Option<i64>| {
        let context_used = hook
            .transcript_path
            .as_deref()
            .and_then(limits::context_tokens);
        (context_used.is_some() || limit_resets_at.is_some()).then_some(ReportBody::Usage {
            usage: Usage {
                context_used,
                context_window: None,
                limit_resets_at,
            },
        })
    };
    let mut held = None;
    let reports = match hook.hook_event_name.as_str() {
        // A subagent's session is not the pane's conversation.
        "SessionStart" if hook.agent_id.is_none() => conversation
            .started(hook.source.clone())
            .into_iter()
            .chain(usage(None))
            .collect(),
        "UserPromptSubmit" => vec![
            turn(TurnPhase::Start, None),
            agent(AgentState::Working, None),
        ],
        "PreToolUse" => before_tool(
            AGENT,
            hook.tool_name.as_deref(),
            hook.tool_input.as_ref(),
            hook.cwd.as_deref(),
        )
        .into_iter()
        .collect(),
        // Questions and plans arrive as permission requests for their tools.
        "PermissionRequest" => {
            held = Some(request(&hook));
            vec![agent(AgentState::Blocked, hook.tool_name.clone())]
        }
        // A failed tool call moved past its request as much as one that
        // worked.
        "PostToolUse" | "PostToolUseFailure" => {
            let command = claude_command(&hook);
            let candidate = match &command {
                Some(ReportBody::CommandRan { exit_code: 0, .. })
                    if hook.hook_event_name == "PostToolUse" =>
                {
                    pr::candidates(
                        hook.tool_name.as_deref(),
                        hook.tool_input.as_ref(),
                        hook.tool_response
                            .as_ref()
                            .and_then(|r| r.get("stdout")?.as_str())
                            .unwrap_or_default(),
                        Some(0),
                        hook.cwd.as_deref(),
                    )
                }
                _ => Vec::new(),
            };
            files_edited(
                hook.cwd.as_deref(),
                edits(AGENT, hook.tool_name.as_deref(), hook.tool_input.as_ref()),
            )
            .into_iter()
            .chain(command)
            .chain(claude_plan(&hook, env))
            .chain([
                ReportBody::RequestResolved {
                    matcher: matcher(&hook),
                    how: ResolvedHow::InAgent,
                },
                agent(AgentState::Working, None),
            ])
            .chain(candidate)
            .collect()
        }
        "Stop" => [
            ended(turn(
                TurnPhase::End,
                hook.last_assistant_message
                    .clone()
                    .filter(|m| !m.is_empty()),
            )),
            agent(AgentState::Idle, None),
        ]
        .into_iter()
        .chain(usage(None))
        .collect(),
        // A usage limit is a pause, not a failure: the turn can go on once
        // the limit resets.
        "StopFailure" if hook.error.as_deref() == Some("rate_limit") => {
            let text = hook
                .error_details
                .as_deref()
                .or(hook.last_assistant_message.as_deref())
                .unwrap_or_default();
            let resets = limits::reset_time(
                text,
                jiff::Timestamp::now().as_millisecond(),
                &jiff::tz::TimeZone::system(),
            );
            let error = hook.error_details.clone().or_else(|| hook.error.clone());
            usage(resets)
                .into_iter()
                .chain([turn(TurnPhase::Interrupted, error)])
                .collect()
        }
        "StopFailure" => {
            let error = hook.error_details.clone().or_else(|| hook.error.clone());
            [turn(TurnPhase::Failed, error)]
                .into_iter()
                .chain(usage(None))
                .collect()
        }
        _ => Vec::new(),
    };
    // A subagent's event also says which subagent it is.
    let subagent = hook.agent_id.clone().map(|id| ReportBody::Subagent {
        id,
        kind: hook.agent_type.clone(),
        worktree: hook.cwd.as_deref().and_then(linked_worktree),
        ended: hook.hook_event_name == "SubagentStop",
    });
    let reports = subagent
        .into_iter()
        .chain(subagent_returned(&hook))
        .chain(reports)
        .collect();
    Ok(HookPlan {
        reports,
        held,
        parent: None,
        from_subagent: hook.agent_id.is_some(),
    })
}

/// The subagent a tool call waited on, ended now that the call returned.
/// Not every subagent reports its own end; one started in the background
/// (`async_launched`) goes on, and reports its end itself.
fn subagent_returned(hook: &ClaudeHook) -> Option<ReportBody> {
    if !matches!(
        hook.hook_event_name.as_str(),
        "PostToolUse" | "PostToolUseFailure"
    ) {
        return None;
    }
    let response = hook.tool_response.as_ref()?;
    let id = response.get("agentId")?.as_str()?;
    if response.get("status").and_then(Value::as_str) == Some("async_launched") {
        return None;
    }
    Some(ReportBody::Subagent {
        id: id.to_owned(),
        kind: None,
        worktree: None,
        ended: true,
    })
}

/// The linked git worktree `dir` is in: the nearest folder up whose `.git`
/// is a file. `None` in a main checkout or outside git.
pub(crate) fn linked_worktree(dir: &Path) -> Option<PathBuf> {
    for folder in dir.ancestors() {
        let git = folder.join(".git");
        if git.is_file() {
            return Some(folder.to_path_buf());
        }
        if git.is_dir() {
            return None;
        }
    }
    None
}

/// The shell command a `Bash` call ran and its exit code. A call that ran
/// in the background, or that the user stopped, reports nothing: its exit
/// code says nothing about the command. A failure reports the code from
/// Claude Code's `Exit code N` error text.
fn claude_command(hook: &ClaudeHook) -> Option<ReportBody> {
    if hook.tool_name.as_deref() != Some("Bash") {
        return None;
    }
    let input = hook.tool_input.as_ref()?;
    if input.get("run_in_background").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let command = input.get("command")?.as_str()?.to_owned();
    let exit_code = if hook.hook_event_name == "PostToolUseFailure" {
        if hook.is_interrupt == Some(true) {
            return None;
        }
        hook.error
            .as_deref()?
            .strip_prefix("Exit code ")?
            .split(|c: char| !c.is_ascii_digit())
            .next()?
            .parse()
            .ok()?
    } else {
        let stopped = hook
            .tool_response
            .as_ref()
            .and_then(|r| r.get("interrupted"))
            .and_then(Value::as_bool);
        if stopped == Some(true) {
            return None;
        }
        0
    };
    Some(ReportBody::CommandRan { command, exit_code })
}

/// The plan a finished call of one of Claude Code's plan tools holds; a
/// failed call holds none. `env` reads Claude Code's environment, which
/// says where its task list is.
fn claude_plan(hook: &ClaudeHook, env: &dyn Fn(&str) -> Option<String>) -> Option<ReportBody> {
    if hook.hook_event_name != "PostToolUse" {
        return None;
    }
    let caller = crate::plans::Caller {
        env,
        session: hook.session_id.as_deref(),
    };
    crate::plans::plan_of_call(
        AGENT,
        hook.tool_name.as_deref()?,
        hook.tool_input.as_ref()?,
        caller,
    )
}

/// The keys an edit tool's input names its file by, across the agents.
const PATH_KEYS: [&str; 6] = [
    "file_path",
    "path",
    "filePath",
    "notebook_path",
    "absolute_path",
    "Path",
];

/// The keys a patch tool's input holds its patch text in.
const PATCH_KEYS: [&str; 3] = ["patch", "input", "command"];

/// The files `agent`'s `tool` call writes, from its input; nothing for a
/// tool that is not one of the agent's edit tools, so reads and shell
/// commands never mark a file as the agent's.
pub(crate) fn edits(agent: &str, tool: Option<&str>, input: Option<&Value>) -> Vec<PathBuf> {
    match (tool, input) {
        (Some(tool), Some(input)) if crate::install::edit_tools(agent).contains(&tool) => {
            input_paths(input)
        }
        _ => Vec::new(),
    }
}

/// The files an edit tool's input names: its path, or the files a patch in
/// it adds, changes, moves or deletes. An input sent as JSON text is read
/// as the object it holds.
pub(crate) fn input_paths(input: &Value) -> Vec<PathBuf> {
    match input {
        Value::String(text) => match serde_json::from_str::<Value>(text) {
            Ok(object @ Value::Object(_)) => input_paths(&object),
            _ => patch_paths(text),
        },
        Value::Object(map) => {
            let text = |keys: &[&str]| keys.iter().find_map(|k| map.get(*k)?.as_str());
            match text(&PATH_KEYS) {
                Some(path) => vec![PathBuf::from(path)],
                None => text(&PATCH_KEYS).map(patch_paths).unwrap_or_default(),
            }
        }
        _ => Vec::new(),
    }
}

/// The files a patch in the `apply_patch` format names.
fn patch_paths(text: &str) -> Vec<PathBuf> {
    const HEADERS: [&str; 4] = [
        "*** Add File: ",
        "*** Update File: ",
        "*** Delete File: ",
        "*** Move to: ",
    ];
    text.lines()
        .filter_map(|line| {
            HEADERS
                .iter()
                .find_map(|h| line.strip_prefix(h))
                .map(|p| PathBuf::from(p.trim()))
        })
        .collect()
}

/// Checkpoint a shell's working directory before it runs. Only an edit
/// tool's completion can claim individual files as authored.
pub(crate) fn before_tool(
    agent: &str,
    tool: Option<&str>,
    input: Option<&Value>,
    cwd: Option<&Path>,
) -> Option<ReportBody> {
    if tool == Some("Bash") {
        let input = input?;
        let dir = shell::worktree(cwd, input.get("command")?.as_str()?)?;
        return Some(ReportBody::FilesEditing { paths: vec![dir] });
    }
    files_editing(cwd, edits(agent, tool, input))
}

/// A [`ReportBody::FilesEdited`] for the paths written, made absolute
/// against the hook's `cwd`; `None` when no path can be.
pub fn files_edited(
    cwd: Option<&Path>,
    paths: impl IntoIterator<Item = PathBuf>,
) -> Option<ReportBody> {
    absolute(cwd, paths).map(|paths| ReportBody::FilesEdited { paths })
}

/// A [`ReportBody::FilesEditing`] for the paths about to be written, made
/// absolute against the hook's `cwd`; `None` when no path can be.
pub(crate) fn files_editing(
    cwd: Option<&Path>,
    paths: impl IntoIterator<Item = PathBuf>,
) -> Option<ReportBody> {
    absolute(cwd, paths).map(|paths| ReportBody::FilesEditing { paths })
}

/// The paths made absolute against `cwd`, each once; `None` when none can
/// be. A relative path without a `cwd` is dropped: it cannot be placed.
fn absolute(cwd: Option<&Path>, paths: impl IntoIterator<Item = PathBuf>) -> Option<Vec<PathBuf>> {
    let mut out: Vec<PathBuf> = Vec::new();
    for path in paths {
        let full = match cwd {
            _ if path.is_absolute() => path,
            Some(cwd) => cwd.join(path),
            None => continue,
        };
        let real = resolved(&lexical(&full));
        if !out.contains(&real) {
            out.push(real);
        }
    }
    (!out.is_empty()).then_some(out)
}

/// The path with `.` and `..` resolved by name alone.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// The path with its folder's links resolved, so it reads as git names the
/// worktree; a deleted file keeps its name. Unchanged when the folder is
/// gone.
fn resolved(path: &Path) -> PathBuf {
    match (path.parent(), path.file_name()) {
        (Some(folder), Some(name)) => termada_support::fs::canonical(folder)
            .map_or_else(|_| path.to_path_buf(), |real| real.join(name)),
        _ => path.to_path_buf(),
    }
}

/// The request a `PermissionRequest` opens.
fn request(hook: &ClaudeHook) -> ReportBody {
    let tool = hook.tool_name.clone().unwrap_or_default();
    let input = hook.tool_input.clone().unwrap_or(Value::Null);
    let text = |key: &str| input.get(key).and_then(Value::as_str).map(str::to_owned);
    let questions = asked(&input)
        .into_iter()
        .map(|q| Question {
            id: q.question.clone(),
            header: q.header,
            text: q.question,
            options: q.options.into_iter().map(RequestOption::from).collect(),
            multi_select: q.multi_select,
            // Claude Code always offers "Other" with a typed answer.
            free_text: true,
        })
        .collect::<Vec<_>>();
    let (kind, title, body) = match tool.as_str() {
        "AskUserQuestion" => (
            RequestKind::Question,
            questions
                .first()
                .map_or_else(|| tool.clone(), |q| q.text.clone()),
            None,
        ),
        "ExitPlanMode" => (
            RequestKind::Plan,
            "Approve the plan".to_owned(),
            text("plan"),
        ),
        _ => {
            let title = match (text("command"), text("file_path")) {
                (Some(command), _) => {
                    format!("{tool}: {}", command.lines().next().unwrap_or_default())
                }
                (None, Some(path)) => format!("{tool} {path}"),
                (None, None) => tool.clone(),
            };
            (RequestKind::Permission, title, None)
        }
    };
    ReportBody::Request {
        kind,
        title,
        body,
        tool: hook.tool_name.clone(),
        tool_input: hook.tool_input.as_ref().map(Value::to_string),
        questions,
        answer_by: AnswerBy::Reply,
        matcher: matcher(hook),
        wait_s: Some(PERMISSION_WAIT_SECS),
    }
}

/// The questions in `AskUserQuestion`'s input; none for other tools.
fn asked(input: &Value) -> Vec<AskedQuestion> {
    input
        .get("questions")
        .and_then(|q| serde_json::from_value(q.clone()).ok())
        .unwrap_or_default()
}

/// Keys Claude Code adds to `AskUserQuestion`'s input once it is answered.
const ANSWER_KEYS: [&str; 2] = ["answers", "annotations"];

/// The fields that tie a `PermissionRequest` to the `PostToolUse` that
/// follows it. A question's digest leaves out the answers, which only the
/// `PostToolUse` carries.
fn matcher(hook: &ClaudeHook) -> RequestMatch {
    let asked = |input: &Value| match (hook.tool_name.as_deref(), input) {
        (Some("AskUserQuestion"), Value::Object(map)) => digest(&Value::Object(
            map.iter()
                .filter(|(key, _)| !ANSWER_KEYS.contains(&key.as_str()))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        )),
        _ => digest(input),
    };
    RequestMatch {
        agent_session_id: hook.session_id.clone(),
        turn_id: hook.prompt_id.clone(),
        tool: hook.tool_name.clone(),
        input_digest: hook.tool_input.as_ref().map(asked),
    }
}

/// A separately delivered question is matched by the item's ID. Two
/// different calls can ask the same question with the same options.
pub fn question_key(id: &str) -> String {
    digest(&Value::String(id.to_owned()))
}

/// SHA-256 of the input as compact JSON with object keys sorted, in hex, so
/// the same input digests the same whatever order its keys arrive in.
pub(crate) fn digest(input: &Value) -> String {
    let mut canonical = String::new();
    write_canonical(input, &mut canonical);
    termada_support::sign::sha256_hex(canonical.as_bytes())
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, key) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(key.clone()).to_string());
                out.push(':');
                if let Some(v) = map.get(key) {
                    write_canonical(v, out);
                }
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        scalar => out.push_str(&scalar.to_string()),
    }
}

/// Claude Code's reply that adds `text` to the agent's context for the
/// hook event in `payload`, such as a prompt; `None` when the payload does
/// not parse.
pub fn context_reply(payload: &str, text: &str) -> Option<String> {
    let hook: ClaudeHook = serde_json::from_str(payload).ok()?;
    Some(
        json!({
            "hookSpecificOutput": {
                "hookEventName": hook.hook_event_name,
                "additionalContext": text,
            }
        })
        .to_string(),
    )
}

/// Claude Code's reply to a `PermissionRequest` for `decision`; `None` when
/// there is no decision, so the hook prints nothing and Claude Code's own
/// dialog stands.
pub fn answer_reply(payload: &str, decision: Option<&Answer>) -> Option<String> {
    let hook: ClaudeHook = serde_json::from_str(payload).ok()?;
    let decision = match decision? {
        Answer::Allow => json!({ "behavior": "allow" }),
        Answer::Deny { message } => json!({
            "behavior": "deny",
            "message": message.as_deref().unwrap_or(DENIED),
        }),
        Answer::Answers(answers) => {
            let questions = hook
                .tool_input
                .as_ref()
                .and_then(|i| i.get("questions"))
                .cloned()
                .unwrap_or(Value::Null);
            let answers: Map<String, Value> = answers
                .iter()
                .map(|a| (a.id.clone(), Value::String(a.joined())))
                .collect();
            json!({
                "behavior": "allow",
                "updatedInput": { "questions": questions, "answers": answers },
            })
        }
    };
    Some(
        json!({
            "hookSpecificOutput": {
                "hookEventName": "PermissionRequest",
                "decision": decision,
            }
        })
        .to_string(),
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use serde_json::{Value, json};
    use termada_proto::{
        Answer, AnswerBy, PlanStep, QuestionAnswer, RequestKind, ResolvedHow, StepStatus,
    };

    use super::*;

    /// An environment with nothing set.
    fn no_env(_: &str) -> Option<String> {
        None
    }

    fn payload(event: &str, tool: &str, input: Value) -> String {
        json!({
            "session_id": "11111111-2222-3333-4444-555555555555",
            "transcript_path": "/home/dev/.claude/projects/p/s.jsonl",
            "cwd": "/home/dev/project",
            "permission_mode": "default",
            "prompt_id": "prompt-7",
            "hook_event_name": event,
            "tool_name": tool,
            "tool_input": input,
        })
        .to_string()
    }

    fn held(plan: &HookPlan) -> (&RequestKind, &str, &RequestMatch, Option<u32>) {
        match plan.held.as_ref().unwrap() {
            ReportBody::Request {
                kind,
                title,
                matcher,
                answer_by,
                wait_s,
                ..
            } => {
                assert_eq!(*answer_by, AnswerBy::Reply);
                (kind, title.as_str(), matcher, *wait_s)
            }
            other => panic!("held {other:?}"),
        }
    }

    fn reply(payload: &str, answer: &Answer) -> Value {
        serde_json::from_str(&answer_reply(payload, Some(answer)).unwrap()).unwrap()
    }

    #[test]
    fn permission_request_is_held() {
        let p = payload(
            "PermissionRequest",
            "Bash",
            json!({"command": "cargo test", "description": "Run the tests"}),
        );
        let plan = claude_reports(&p, &no_env).unwrap();
        assert!(matches!(
            plan.reports.as_slice(),
            [ReportBody::Agent { state: AgentState::Blocked, permission_mode: Some(m), .. }] if m == "default"
        ));
        let (kind, title, matcher, wait) = held(&plan);
        assert_eq!(*kind, RequestKind::Permission);
        assert_eq!(title, "Bash: cargo test");
        assert_eq!(wait, Some(3900));
        assert_eq!(
            matcher.agent_session_id.as_deref(),
            Some("11111111-2222-3333-4444-555555555555")
        );
        assert_eq!(matcher.turn_id.as_deref(), Some("prompt-7"));
        assert_eq!(matcher.tool.as_deref(), Some("Bash"));
        assert_eq!(matcher.input_digest.as_ref().map(String::len), Some(64));

        let edit = payload(
            "PermissionRequest",
            "Edit",
            json!({"file_path": "src/lib.rs", "old_string": "a", "new_string": "b"}),
        );
        assert_eq!(
            held(&claude_reports(&edit, &no_env).unwrap()).1,
            "Edit src/lib.rs"
        );

        assert_eq!(
            reply(&p, &Answer::Allow),
            json!({"hookSpecificOutput": {"hookEventName": "PermissionRequest", "decision": {"behavior": "allow"}}})
        );
        assert_eq!(
            reply(&p, &Answer::Deny { message: None }),
            json!({"hookSpecificOutput": {"hookEventName": "PermissionRequest", "decision": {"behavior": "deny", "message": "Denied from Termada"}}})
        );
        assert_eq!(answer_reply(&p, None), None);
    }

    #[test]
    fn ask_user_question_reply_uses_question_text() {
        let questions = json!([
            {"question": "Which tone?", "header": "Tone", "multiSelect": false,
             "options": [{"label": "Formal", "description": "Plain and exact"}, {"label": "Casual", "description": "Friendly"}]},
            {"question": "Which parts?", "header": "Parts", "multiSelect": true,
             "options": [{"label": "Intro", "description": "x"}, {"label": "Body", "description": "y"}]}
        ]);
        let p = payload(
            "PermissionRequest",
            "AskUserQuestion",
            json!({ "questions": questions }),
        );
        let plan = claude_reports(&p, &no_env).unwrap();
        let (kind, title, _, _) = held(&plan);
        assert_eq!(*kind, RequestKind::Question);
        assert_eq!(title, "Which tone?");
        let Some(ReportBody::Request { questions: qs, .. }) = &plan.held else {
            panic!()
        };
        assert_eq!(qs.len(), 2);
        assert_eq!(qs[0].id, "Which tone?");
        assert_eq!(qs[0].header.as_deref(), Some("Tone"));
        assert_eq!(qs[0].options[1].label, "Casual");
        assert!(qs[1].multi_select);
        assert!(qs[0].free_text);

        let answer = Answer::Answers(vec![
            QuestionAnswer {
                id: "Which tone?".into(),
                chosen: vec!["Formal".into()],
                text: None,
            },
            QuestionAnswer {
                id: "Which parts?".into(),
                chosen: vec!["Intro".into(), "Body".into()],
                text: None,
            },
        ]);
        let out = reply(&p, &answer);
        let decision = &out["hookSpecificOutput"]["decision"];
        assert_eq!(decision["behavior"], "allow");
        assert_eq!(decision["updatedInput"]["questions"], questions);
        assert_eq!(
            decision["updatedInput"]["answers"],
            json!({"Which tone?": "Formal", "Which parts?": "Intro, Body"})
        );

        let typed = Answer::Answers(vec![QuestionAnswer {
            id: "Which tone?".into(),
            chosen: Vec::new(),
            text: Some("Dry".into()),
        }]);
        assert_eq!(
            reply(&p, &typed)["hookSpecificOutput"]["decision"]["updatedInput"]["answers"],
            json!({"Which tone?": "Dry"})
        );
    }

    #[test]
    fn an_answered_question_resolves_its_request() {
        let questions = json!([{"question": "Which tone?", "header": "Tone", "multiSelect": false,
            "options": [{"label": "Formal", "description": "x"}, {"label": "Casual", "description": "y"}]}]);
        let asked = payload(
            "PermissionRequest",
            "AskUserQuestion",
            json!({ "questions": questions }),
        );
        // Claude Code adds the answers to the input it reports afterwards.
        let done = payload(
            "PostToolUse",
            "AskUserQuestion",
            json!({ "questions": questions, "answers": {"Which tone?": "Formal"}, "annotations": {} }),
        );
        let plan = claude_reports(&asked, &no_env).unwrap();
        let (_, _, matcher, _) = held(&plan);
        let after = claude_reports(&done, &no_env).unwrap();
        let Some(ReportBody::RequestResolved {
            matcher: resolved, ..
        }) = after
            .reports
            .iter()
            .find(|r| matches!(r, ReportBody::RequestResolved { .. }))
        else {
            panic!("{:?}", after.reports)
        };
        assert!(matcher.matches(resolved));
    }

    #[test]
    fn plan_changes_deny_with_feedback() {
        let p = payload(
            "PermissionRequest",
            "ExitPlanMode",
            json!({"plan": "1. Parse\n2. Test", "planFilePath": "/tmp/plan.md"}),
        );
        let plan = claude_reports(&p, &no_env).unwrap();
        let (kind, title, _, _) = held(&plan);
        assert_eq!(*kind, RequestKind::Plan);
        assert_eq!(title, "Approve the plan");
        let Some(ReportBody::Request { body, .. }) = &plan.held else {
            panic!()
        };
        assert_eq!(body.as_deref(), Some("1. Parse\n2. Test"));
        assert_eq!(
            reply(&p, &Answer::Allow)["hookSpecificOutput"]["decision"],
            json!({"behavior": "allow"})
        );
        assert_eq!(
            reply(
                &p,
                &Answer::Deny {
                    message: Some("Add a step for docs".into())
                }
            )["hookSpecificOutput"]["decision"],
            json!({"behavior": "deny", "message": "Add a step for docs"})
        );
    }

    #[test]
    fn post_tool_use_resolves_by_digest() {
        let asked = payload(
            "PermissionRequest",
            "Write",
            json!({"file_path": "a.txt", "content": "hi", "meta": {"z": 1, "a": [1, {"y": 2, "b": 3}]}}),
        );
        // Same input, keys in another order.
        let done = payload(
            "PostToolUse",
            "Write",
            json!({"meta": {"a": [1, {"b": 3, "y": 2}], "z": 1}, "content": "hi", "file_path": "a.txt"}),
        );
        let plan = claude_reports(&asked, &no_env).unwrap();
        let (_, _, matcher, _) = held(&plan);
        let after = claude_reports(&done, &no_env).unwrap();
        assert!(after.held.is_none());
        let [
            ReportBody::FilesEdited { .. },
            ReportBody::RequestResolved {
                matcher: resolved,
                how: ResolvedHow::InAgent,
            },
            ReportBody::Agent {
                state: AgentState::Working,
                ..
            },
        ] = after.reports.as_slice()
        else {
            panic!("{:?}", after.reports)
        };
        assert_eq!(resolved, matcher);
        assert!(matcher.matches(resolved));
    }

    /// The plan report a `PostToolUse` for `tool` makes, if any.
    fn plan_of(tool: &str, input: Value) -> Option<ReportBody> {
        claude_reports(&payload("PostToolUse", tool, input), &no_env)
            .unwrap()
            .reports
            .into_iter()
            .find(|r| matches!(r, ReportBody::Plan { .. }))
    }

    #[test]
    fn todo_write_reports_plan_steps() {
        let input = json!({"todos": [
            {"content": "Read the code", "status": "completed", "activeForm": "Reading"},
            {"content": "Write the test", "status": "in_progress", "activeForm": "Writing"},
            {"content": "Commit", "status": "pending", "activeForm": "Committing"},
        ]});
        let step = |text: &str, status| PlanStep {
            text: text.into(),
            status,
        };
        assert_eq!(
            plan_of("TodoWrite", input),
            Some(ReportBody::Plan {
                text: None,
                steps: Some(vec![
                    step("Read the code", StepStatus::Done),
                    step("Write the test", StepStatus::Active),
                    step("Commit", StepStatus::Pending),
                ]),
            })
        );
        assert_eq!(plan_of("TodoWrite", json!({"todos": "no"})), None);
        assert_eq!(plan_of("Edit", json!({"todos": []})), None);
    }

    /// Claude Code 2.1 keeps its plan as task files; a task tool call
    /// reports the whole list from them, in task order, without the tasks
    /// it keeps for itself.
    #[test]
    fn task_tools_report_the_task_list() {
        let config = tempfile::tempdir().unwrap();
        let list = config
            .path()
            .join("tasks/11111111-2222-3333-4444-555555555555");
        std::fs::create_dir_all(&list).unwrap();
        let task = |id: u32, subject: &str, status: &str, internal: bool| {
            let body = json!({"id": id.to_string(), "subject": subject, "status": status,
                "metadata": if internal { json!({"_internal": true}) } else { json!({}) }});
            std::fs::write(list.join(format!("{id}.json")), body.to_string()).unwrap();
        };
        task(10, "Write the summary", "pending", false);
        task(2, "Find where insights drop", "in_progress", false);
        task(1, "Read the proposal", "completed", false);
        task(3, "Track the turn", "pending", true);
        let dir = config.path().to_string_lossy().into_owned();
        let env = |name: &str| (name == "CLAUDE_CONFIG_DIR").then(|| dir.clone());
        let input = json!({"taskId": "2", "status": "in_progress"});
        let plan = claude_reports(&payload("PostToolUse", "TaskUpdate", input), &env)
            .unwrap()
            .reports
            .into_iter()
            .find(|r| matches!(r, ReportBody::Plan { .. }));
        let step = |text: &str, status| PlanStep {
            text: text.into(),
            status,
        };
        assert_eq!(
            plan,
            Some(ReportBody::Plan {
                text: None,
                steps: Some(vec![
                    step("Read the proposal", StepStatus::Done),
                    step("Find where insights drop", StepStatus::Active),
                    step("Write the summary", StepStatus::Pending),
                ]),
            })
        );
    }

    #[test]
    fn exit_plan_mode_reports_plan_text() {
        assert_eq!(
            plan_of("ExitPlanMode", json!({"plan": "1. Read\n2. Write"})),
            Some(ReportBody::Plan {
                text: Some("1. Read\n2. Write".into()),
                steps: None,
            })
        );
        assert_eq!(plan_of("ExitPlanMode", json!({"plan": ""})), None);
    }

    #[test]
    fn claude_edits_report_their_files() {
        let edited = |tool: &str, input: Value| {
            let plan = claude_reports(&payload("PostToolUse", tool, input), &no_env).unwrap();
            match plan.reports.first() {
                Some(ReportBody::FilesEdited { paths }) => paths.clone(),
                _ => vec![],
            }
        };
        assert_eq!(
            edited(
                "Edit",
                json!({"file_path": "/srv/app/src/a.rs", "old_string": "a"})
            ),
            vec![PathBuf::from("/srv/app/src/a.rs")]
        );
        assert_eq!(
            edited(
                "Write",
                json!({"file_path": "notes/./b.md", "content": "b"})
            ),
            vec![PathBuf::from("/home/dev/project/notes/b.md")]
        );
        assert_eq!(
            edited("NotebookEdit", json!({"notebook_path": "/srv/app/n.ipynb"})),
            vec![PathBuf::from("/srv/app/n.ipynb")]
        );
        assert!(edited("Bash", json!({"command": "touch c.txt"})).is_empty());
    }

    #[test]
    fn rate_limit_is_not_a_failure() {
        let failed = json!({
            "session_id": "s",
            "hook_event_name": "StopFailure",
            "error": "rate_limit",
            "error_details": "Claude usage limit reached|1792440000",
        })
        .to_string();
        let plan = claude_reports(&failed, &no_env).unwrap();
        assert!(
            plan.reports.iter().any(|r| matches!(
                r,
                ReportBody::Usage { usage } if usage.limit_resets_at == Some(1_792_440_000_000)
            )),
            "{plan:?}"
        );
        assert!(
            plan.reports.iter().any(|r| matches!(
                r,
                ReportBody::Turn {
                    phase: TurnPhase::Interrupted,
                    ..
                }
            )),
            "{plan:?}"
        );
        assert!(
            !plan.reports.iter().any(|r| matches!(
                r,
                ReportBody::Turn {
                    phase: TurnPhase::Failed,
                    ..
                }
            )),
            "{plan:?}"
        );
    }

    /// The `CommandRan` a post-tool hook makes, if any.
    fn command_ran(event: &str, input: Value, extra: Value) -> Option<(String, i32)> {
        let mut p: Value = serde_json::from_str(&payload(event, "Bash", input)).unwrap();
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        claude_reports(&p.to_string(), &no_env)
            .unwrap()
            .reports
            .into_iter()
            .find_map(|r| match r {
                ReportBody::CommandRan { command, exit_code } => Some((command, exit_code)),
                _ => None,
            })
    }

    #[test]
    fn bash_success_reports_exit_zero() {
        assert_eq!(
            command_ran(
                "PostToolUse",
                json!({"command": "cargo test"}),
                json!({"tool_response": {"stdout": "ok", "interrupted": false}}),
            ),
            Some(("cargo test".into(), 0))
        );
    }

    #[test]
    fn bash_failure_reports_its_exit_code() {
        let failed = payload(
            "PostToolUseFailure",
            "Bash",
            json!({"command": "cargo test"}),
        );
        let mut p: Value = serde_json::from_str(&failed).unwrap();
        p["error"] = json!("Exit code 101\nerror: test failed");
        let plan = claude_reports(&p.to_string(), &no_env).unwrap();
        assert!(
            plan.reports.iter().any(|r| matches!(
                r,
                ReportBody::CommandRan { command, exit_code: 101 } if command == "cargo test"
            )),
            "{plan:?}"
        );
        assert!(
            plan.reports
                .iter()
                .any(|r| matches!(r, ReportBody::RequestResolved { .. })),
            "{plan:?}"
        );
    }

    #[test]
    fn background_bash_is_not_a_check() {
        let input = json!({"command": "cargo test", "run_in_background": true});
        assert_eq!(command_ran("PostToolUse", input, json!({})), None);
    }

    #[test]
    fn interrupted_bash_is_not_a_check() {
        let input = || json!({"command": "cargo test"});
        let stopped = json!({"tool_response": {"interrupted": true}});
        assert_eq!(command_ran("PostToolUse", input(), stopped), None);
        let failed = json!({"error": "Exit code 130", "is_interrupt": true});
        assert_eq!(command_ran("PostToolUseFailure", input(), failed), None);
        let no_code = json!({"error": "Permission denied"});
        assert_eq!(command_ran("PostToolUseFailure", input(), no_code), None);
    }

    #[test]
    fn a_subagent_waited_on_ends_with_its_tool_call() {
        let result = |status: &str| {
            let mut p: Value = serde_json::from_str(&payload(
                "PostToolUse",
                "Agent",
                json!({"subagent_type": "web-fetch", "prompt": "read a page"}),
            ))
            .unwrap();
            p["tool_response"] = json!({"agentId": "agent-1", "status": status});
            claude_reports(&p.to_string(), &no_env).unwrap().reports
        };
        let ended = ReportBody::Subagent {
            id: "agent-1".into(),
            kind: None,
            worktree: None,
            ended: true,
        };
        assert!(result("completed").contains(&ended));
        // One started in the background goes on after the call returns.
        assert!(
            !result("async_launched")
                .iter()
                .any(|r| matches!(r, ReportBody::Subagent { .. }))
        );
    }

    #[test]
    fn subagent_events_name_the_subagent() {
        let tree = tempfile::tempdir().unwrap();
        let worktree = tree.path().join(".claude/worktrees/feature-x");
        std::fs::create_dir_all(worktree.join("src")).unwrap();
        std::fs::write(worktree.join(".git"), "gitdir: /elsewhere\n").unwrap();
        let sub = |event: &str, cwd: &Path| {
            let mut p: Value =
                serde_json::from_str(&payload(event, "Bash", json!({"command": "ls"}))).unwrap();
            p["agent_id"] = json!("agent-1");
            p["agent_type"] = json!("Explore");
            p["cwd"] = json!(cwd);
            claude_reports(&p.to_string(), &no_env).unwrap().reports
        };
        let named = |worktree: Option<PathBuf>, ended: bool| ReportBody::Subagent {
            id: "agent-1".into(),
            kind: Some("Explore".into()),
            worktree,
            ended,
        };
        let project = Path::new("/home/dev/project");
        assert_eq!(sub("SubagentStart", project), vec![named(None, false)]);
        // A tool call from inside its own worktree says so.
        let tool = sub("PostToolUse", &worktree.join("src"));
        assert_eq!(tool.first(), Some(&named(Some(worktree), false)));
        assert_eq!(sub("SubagentStop", project), vec![named(None, true)]);
        // The main conversation's events name no subagent.
        let main = claude_reports(
            &payload("PostToolUse", "Bash", json!({"command": "ls"})),
            &no_env,
        )
        .unwrap()
        .reports;
        assert!(
            !main
                .iter()
                .any(|r| matches!(r, ReportBody::Subagent { .. }))
        );
    }
}
