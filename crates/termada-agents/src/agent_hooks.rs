//! Hook payloads from every agent with hooks but Claude Code and Codex, which
//! have their own readers. The shared hook script runs `termada pane hook
//! <agent> [action]` with the hook's JSON on stdin; the install table's
//! action word says what the event means, so this module only reads fields.
//!
//! Adapted from Herdr's hook scripts in `src/integration/assets/` (Copyright
//! Herdr contributors, Apache-2.0; see NOTICE). Changes: the field rules of
//! each script in one pure function, with no `devin list` fallback, and turns
//! and the files written in them.

use std::path::PathBuf;
use std::str::FromStr;

use serde_json::{Map, Value};
use termada_proto::{AgentState, ReportBody, TurnPhase};

use crate::hooks::{
    Conversation, edits, files_edited, files_editing, input_paths, pr_reports_from_gh_pr,
};
use crate::plans::Caller;

/// Agents whose hooks report every state change, so their reports own the
/// state; for the others the screen tells it.
const STATE_AGENTS: [&str; 2] = ["kimi", "mastracode"];

/// What the hook entry that ran says happened, as its command's last word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookAction {
    /// A conversation started or is in use.
    Session,
    /// The agent is working.
    Working,
    /// The agent is at its prompt.
    Idle,
    /// The agent waits on the user.
    Blocked,
    /// The user sent a prompt: a turn starts.
    Prompt,
    /// An edit tool is about to write a file.
    Editing,
    /// A call of an edit tool, or of a plan tool, finished.
    Edited,
    /// The agent finished its turn, or stopped it for the reason the
    /// event gives.
    Stop,
    /// The agent's turn failed (an API error).
    Failed,
    /// The user stopped the agent mid-turn.
    Interrupted,
}

impl FromStr for HookAction {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|a| a.word() == s)
            .ok_or_else(|| {
                let words: Vec<&str> = Self::ALL.iter().map(|a| a.word()).collect();
                format!(
                    "unknown hook action {s:?}; expected one of {}",
                    words.join(", ")
                )
            })
    }
}

impl HookAction {
    const ALL: [Self; 10] = [
        Self::Session,
        Self::Working,
        Self::Idle,
        Self::Blocked,
        Self::Prompt,
        Self::Editing,
        Self::Edited,
        Self::Stop,
        Self::Failed,
        Self::Interrupted,
    ];

    /// The word a hook entry's command ends in for this action.
    pub fn word(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Working => "working",
            Self::Idle => "idle",
            Self::Blocked => "blocked",
            Self::Prompt => "prompt",
            Self::Editing => "editing",
            Self::Edited => "edited",
            Self::Stop => "stop",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
        }
    }

    /// The state the event puts an agent in, for agents whose hooks report
    /// it; a failure's state comes from the failed turn it reports.
    fn state(self) -> Option<AgentState> {
        match self {
            Self::Working | Self::Prompt => Some(AgentState::Working),
            Self::Idle | Self::Stop | Self::Interrupted => Some(AgentState::Idle),
            Self::Blocked => Some(AgentState::Blocked),
            Self::Session | Self::Editing | Self::Edited | Self::Failed => None,
        }
    }
}

/// The reports one hook event of `agent` makes. `env` reads the hook's
/// environment. Nothing is reported for a payload that is not a JSON object.
pub fn reports(
    agent: &str,
    action: Option<HookAction>,
    payload: &str,
    env: &dyn Fn(&str) -> Option<String>,
) -> Vec<ReportBody> {
    let Ok(Value::Object(hook)) = serde_json::from_str::<Value>(payload) else {
        return Vec::new();
    };
    // Claude Code's and Codex's hooks have readers of their own.
    let Some(agent) =
        crate::install::hook_agents().find(|a| *a == agent && !matches!(*a, "claude" | "codex"))
    else {
        return Vec::new();
    };
    let id = session_id(agent, &hook, env);
    let turn_id = text(&hook, &["promptId", "prompt_id"]);
    let conversation = Conversation {
        agent,
        id: id.as_ref(),
        transcript: None,
        mode: None,
        turn_id: turn_id.as_ref(),
    };
    let cwd = text(&hook, &["cwd", "working_directory"]).map(PathBuf::from);
    // A subagent's events say nothing of the user's turn or the agent's
    // state; only its edits count.
    let own = hook.get("subagentType").is_none_or(Value::is_null);
    let turn = match action {
        // Antigravity runs its prompt hook before every model call of a
        // turn, counting them from 0.
        Some(HookAction::Prompt)
            if hook
                .get("invocationNum")
                .and_then(Value::as_u64)
                .is_some_and(|n| n > 0) =>
        {
            None
        }
        Some(HookAction::Prompt) => match prompt(&hook) {
            // Qwen repeats its prompt event, empty, after each round of
            // tools.
            Some(text) if text.is_empty() => None,
            text => Some(conversation.turn(TurnPhase::Start, text, None)),
        },
        Some(HookAction::Stop) => {
            stop(&hook).map(|(phase, closing)| conversation.turn(phase, None, closing))
        }
        // Letta says a turn failed only in a notification at level error.
        Some(HookAction::Failed) if text(&hook, &["level"]).is_none_or(|l| l == "error") => {
            Some(conversation.turn(TurnPhase::Failed, None, failure(&hook)))
        }
        Some(HookAction::Interrupted) => {
            Some(conversation.turn(TurnPhase::Interrupted, None, text(&hook, &["reason"])))
        }
        Some(HookAction::Editing) => files_editing(cwd.as_deref(), edited(agent, &hook)),
        Some(HookAction::Edited) => files_edited(cwd.as_deref(), edited(agent, &hook)),
        _ => None,
    }
    .filter(|report| own || !matches!(report, ReportBody::Turn { .. }));
    let failed = matches!(
        turn,
        Some(ReportBody::Turn {
            phase: TurnPhase::Failed,
            ..
        })
    );
    let state = if failed {
        Some(AgentState::Failed)
    } else {
        action.and_then(HookAction::state)
    }
    .filter(|_| own && STATE_AGENTS.contains(&agent))
    .map(|state| conversation.state(state, None));
    let session = match action {
        Some(HookAction::Session) | None => session(agent, &hook, id.clone()),
        _ => None,
    };
    // A subagent's plan is not the one the pane shows.
    let plan = match action {
        Some(HookAction::Edited) if own => {
            let caller = crate::plans::Caller {
                env,
                session: id.as_deref(),
            };
            plan(agent, &hook, caller)
        }
        _ => None,
    };
    let prs = if matches!(action, Some(HookAction::Edited)) {
        let (_, input) = tool_call(&hook);
        let call = hook.get("toolCall").and_then(Value::as_object);
        let response = hook
            .get("tool_response")
            .or_else(|| hook.get("tool_output"))
            .or_else(|| hook.get("output"))
            .or_else(|| hook.get("result"))
            .or_else(|| call.and_then(|c| c.get("response").or_else(|| c.get("output"))));
        pr_reports_from_gh_pr(input, response)
    } else {
        Vec::new()
    };
    turn.into_iter()
        .chain(state)
        .chain(session)
        .chain(plan)
        .chain(prs)
        .collect()
}

/// The conversation named, for a hook that names it; Copilot runs its one
/// session hook for other events too.
fn session(
    agent: &'static str,
    hook: &Map<String, Value>,
    id: Option<String>,
) -> Option<ReportBody> {
    if agent == "copilot" && !copilot_session_start(hook) {
        return None;
    }
    id.map(|id| ReportBody::AgentSession {
        agent: agent.to_owned(),
        agent_session_id: id,
        agent_session_path: None,
        session_start_source: start_source(agent, hook),
        resume_argv: None,
    })
}

/// The files an edit event names: those of the tool call it reports, or
/// its own file when the event is an edit itself (Cursor's
/// `afterFileEdit`).
fn edited(agent: &str, hook: &Map<String, Value>) -> Vec<PathBuf> {
    let (tool, input) = tool_call(hook);
    match tool {
        Some(tool) => edits(agent, Some(&tool), input),
        None => input_paths(&Value::Object(hook.clone())),
    }
}

/// The tool call a hook reports, its name and input, as far as it names
/// them. Antigravity nests the call as `toolCall { name, args }`.
fn tool_call(hook: &Map<String, Value>) -> (Option<String>, Option<&Value>) {
    let call = hook.get("toolCall").and_then(Value::as_object);
    let tool = text(hook, &["tool_name"]).or_else(|| call.and_then(|c| text(c, &["name"])));
    let input = hook
        .get("tool_input")
        .or_else(|| call.and_then(|c| c.get("args")));
    (tool, input)
}

/// The plan a finished call of one of `agent`'s plan tools holds.
fn plan(agent: &str, hook: &Map<String, Value>, caller: Caller<'_>) -> Option<ReportBody> {
    let (tool, input) = tool_call(hook);
    crate::plans::plan_of_call(agent, &tool?, input?, caller)
}

/// The user's prompt: text, or the text parts of a list of parts (Kimi's).
fn prompt(hook: &Map<String, Value>) -> Option<String> {
    ["prompt", "user_message", "lastUserInput"]
        .iter()
        .find_map(|k| match hook.get(*k)? {
            Value::String(text) => Some(text.clone()),
            Value::Array(parts) => {
                let texts: Vec<&str> = parts
                    .iter()
                    .filter_map(|p| p.get("text")?.as_str())
                    .collect();
                (!texts.is_empty()).then(|| texts.join("\n"))
            }
            _ => None,
        })
}

/// How a stop event ends the turn, by the reason it gives, and its closing
/// text; nothing for a stop that ends the session instead (Grok's).
fn stop(hook: &Map<String, Value>) -> Option<(TurnPhase, Option<String>)> {
    match text(
        hook,
        &["status", "stop_reason", "reason", "terminationReason"],
    )
    .as_deref()
    {
        Some("aborted" | "USER_CANCELED") => Some((TurnPhase::Interrupted, None)),
        Some("error" | "ERROR") => Some((TurnPhase::Failed, failure(hook))),
        Some("channel_closed" | "shutdown") => None,
        _ => Some((TurnPhase::End, closing(hook))),
    }
}

/// The agent's last message, where its stop event holds it. Gemini sends
/// `[no response text]` when the turn wrote none.
fn closing(hook: &Map<String, Value>) -> Option<String> {
    text(
        hook,
        &[
            "last_assistant_message",
            "lastAssistantMessage",
            "assistant_message",
            "prompt_response",
        ],
    )
    .filter(|m| m != "[no response text]")
}

/// Why the turn failed, where the agent says.
fn failure(hook: &Map<String, Value>) -> Option<String> {
    text(
        hook,
        &[
            "error_message",
            "error_details",
            "errorDetails",
            "error",
            "message",
        ],
    )
}

/// The first of `keys` holding a non-empty string.
fn text(hook: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| hook.get(*k)?.as_str().filter(|s| !s.is_empty()))
        .map(str::to_owned)
}

/// The conversation's ID, by each agent's own fields.
fn session_id(
    agent: &str,
    hook: &Map<String, Value>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    match agent {
        "copilot" | "devin" => text(hook, &["session_id", "sessionId"]),
        "cursor" => text(
            hook,
            &[
                "session_id",
                "sessionId",
                "conversation_id",
                "conversationId",
            ],
        ),
        "agy" => text(hook, &["conversationId"]),
        "grok" => env("GROK_SESSION_ID")
            .filter(|s| !s.is_empty())
            .or_else(|| text(hook, &["session_id", "sessionId"])),
        "letta" => match text(hook, &["conversation_id"])?.as_str() {
            "default" => text(hook, &["agent_id"]).map(|a| format!("default:{a}")),
            id => Some(id.to_owned()),
        },
        _ => text(hook, &["session_id"]),
    }
}

/// Why the session started, where the agent says.
fn start_source(agent: &str, hook: &Map<String, Value>) -> Option<String> {
    match agent {
        "qwen" => text(hook, &["source"]).filter(|s| {
            matches!(
                s.as_str(),
                "startup" | "resume" | "clear" | "compact" | "branch"
            )
        }),
        "letta" => Some(
            if hook.get("is_new_session").and_then(Value::as_bool) == Some(true) {
                "new"
            } else {
                "resume"
            }
            .to_owned(),
        ),
        _ => None,
    }
}

/// Copilot runs its one hook for other events too; only a session start
/// names the conversation.
fn copilot_session_start(hook: &Map<String, Value>) -> bool {
    match text(hook, &["hook_event_name", "hookEventName"]) {
        Some(event) => {
            event
                .chars()
                .filter(|c| !matches!(c, '_' | '-'))
                .collect::<String>()
                .to_lowercase()
                == "sessionstart"
        }
        None => {
            !hook.contains_key("prompt")
                && text(
                    hook,
                    &[
                        "tool_name",
                        "toolName",
                        "notification_type",
                        "notificationType",
                        "stop_reason",
                        "stopReason",
                        "reason",
                    ],
                )
                .is_none()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: &str) -> Option<String> {
        None
    }

    fn session(agent: &str, id: &str, source: Option<&str>) -> ReportBody {
        ReportBody::AgentSession {
            agent: agent.to_owned(),
            agent_session_id: id.to_owned(),
            agent_session_path: None,
            session_start_source: source.map(str::to_owned),
            resume_argv: None,
        }
    }

    #[test]
    fn letta_default_conversation_names_the_agent() {
        let payload = r#"{"conversation_id":"default","agent_id":"a1","is_new_session":true}"#;
        assert_eq!(
            reports("letta", Some(HookAction::Session), payload, &none),
            vec![session("letta", "default:a1", Some("new"))]
        );
        let payload = r#"{"conversation_id":"c2"}"#;
        assert_eq!(
            reports("letta", Some(HookAction::Session), payload, &none),
            vec![session("letta", "c2", Some("resume"))]
        );
    }

    #[test]
    fn copilot_reports_only_session_start() {
        let start = r#"{"hookEventName":"session_start","sessionId":"s"}"#;
        assert_eq!(
            reports("copilot", None, start, &none),
            vec![session("copilot", "s", None)]
        );
        let stop = r#"{"hook_event_name":"Stop","session_id":"s"}"#;
        assert!(reports("copilot", None, stop, &none).is_empty());
        let tool = r#"{"toolName":"bash","sessionId":"s"}"#;
        assert!(reports("copilot", None, tool, &none).is_empty());
        let bare = r#"{"sessionId":"s"}"#;
        assert_eq!(reports("copilot", None, bare, &none).len(), 1);
    }

    #[test]
    fn kimi_action_reports_state() {
        assert_eq!(
            reports(
                "kimi",
                Some(HookAction::Blocked),
                r#"{"session_id":"k"}"#,
                &none
            ),
            vec![ReportBody::Agent {
                agent: "kimi".into(),
                state: AgentState::Blocked,
                message: None,
                agent_session_id: Some("k".into()),
                agent_session_path: None,
                // The same command the daemon would make from the ID.
                resume_argv: Some(vec!["kimi".into(), "--session".into(), "k".into()]),
                permission_mode: None,
            }]
        );
        // A state without a session ID still reports the state.
        let idle = reports("mastracode", Some(HookAction::Idle), "{}", &none);
        assert!(matches!(
            idle.as_slice(),
            [ReportBody::Agent {
                state: AgentState::Idle,
                agent_session_id: None,
                ..
            }]
        ));
        // Agents that report only sessions ignore state actions.
        let payload = r#"{"session_id":"d"}"#;
        assert!(reports("droid", Some(HookAction::Working), payload, &none).is_empty());
    }

    #[test]
    fn ids_come_from_each_agents_fields() {
        let cases = [
            ("devin", r#"{"sessionId":"d1"}"#, "d1"),
            ("cursor", r#"{"conversationId":"c1"}"#, "c1"),
            ("agy", r#"{"conversationId":"g1","session_id":"x"}"#, "g1"),
            ("qodercli", r#"{"session_id":"q1"}"#, "q1"),
        ];
        for (agent, payload, id) in cases {
            assert_eq!(
                reports(agent, Some(HookAction::Session), payload, &none),
                vec![session(agent, id, None)],
                "{agent}"
            );
        }
        assert_eq!(
            reports(
                "qwen",
                Some(HookAction::Session),
                r#"{"session_id":"w","source":"resume"}"#,
                &none
            ),
            vec![session("qwen", "w", Some("resume"))]
        );
        let odd = r#"{"session_id":"w","source":"elsewhere"}"#;
        assert_eq!(
            reports("qwen", Some(HookAction::Session), odd, &none),
            vec![session("qwen", "w", None)]
        );
    }

    #[test]
    fn grok_prefers_its_env() {
        let env = |name: &str| (name == "GROK_SESSION_ID").then(|| "e".to_owned());
        assert_eq!(
            reports(
                "grok",
                Some(HookAction::Session),
                r#"{"session_id":"p"}"#,
                &env
            ),
            vec![session("grok", "e", None)]
        );
    }

    /// The phase, prompt and closing text of each turn report in `made`.
    fn turns(made: &[ReportBody]) -> Vec<(TurnPhase, Option<String>, Option<String>)> {
        made.iter()
            .filter_map(|r| match r {
                ReportBody::Turn {
                    phase,
                    prompt,
                    summary,
                    error,
                    ..
                } => Some((*phase, prompt.clone(), summary.clone().or(error.clone()))),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn edits_count_under_the_tool_names_agents_send() {
        for agent in ["copilot", "kimi"] {
            for tool in ["Write", "Edit"] {
                let payload = format!(
                    r#"{{"session_id":"s","cwd":"/r","tool_name":"{tool}","tool_input":{{"path":"/r/a.txt"}}}}"#
                );
                assert_eq!(
                    reports(agent, Some(HookAction::Edited), &payload, &none),
                    vec![ReportBody::FilesEdited {
                        paths: vec![PathBuf::from("/r/a.txt")]
                    }],
                    "{agent} {tool}"
                );
            }
        }
    }

    #[test]
    fn prompts_come_from_text_parts_and_empty_ones_start_nothing() {
        let kimi = r#"{"session_id":"k","prompt":[{"type":"text","text":"fix it"}]}"#;
        assert_eq!(
            turns(&reports("kimi", Some(HookAction::Prompt), kimi, &none)),
            vec![(TurnPhase::Start, Some("fix it".into()), None)]
        );
        // Qwen repeats its prompt event, empty, after each round of tools.
        let qwen = r#"{"session_id":"w","prompt":"","prompt_id":"p1"}"#;
        assert!(turns(&reports("qwen", Some(HookAction::Prompt), qwen, &none)).is_empty());
    }

    // Uses Unix absolute paths.
    #[cfg(unix)]
    #[test]
    fn antigravity_turns_carry_the_prompt_and_its_edits() {
        // Trimmed from Antigravity CLI 1.4.12's own payloads.
        let call = |n: u32| {
            format!(
                r#"{{"conversationId":"g1","invocationNum":{n},"lastUserInput":"two to deux"}}"#
            )
        };
        let prompt = Some(HookAction::Prompt);
        assert_eq!(
            turns(&reports("agy", prompt, &call(0), &none)),
            vec![(TurnPhase::Start, Some("two to deux".into()), None)]
        );
        // The hook runs before every model call of a turn.
        assert!(turns(&reports("agy", prompt, &call(1), &none)).is_empty());
        let tool = |name: &str| {
            format!(
                r#"{{"conversationId":"g1","error":"","toolCall":{{"name":"{name}","args":{{"Path":"/r/ag2.txt","Target":"two","Replacement":"deux"}}}}}}"#
            )
        };
        let edited = Some(HookAction::Edited);
        assert_eq!(
            reports("agy", edited, &tool("edit_file"), &none),
            vec![ReportBody::FilesEdited {
                paths: vec![PathBuf::from("/r/ag2.txt")]
            }]
        );
        assert!(reports("agy", edited, &tool("read_file"), &none).is_empty());
        let stopped = |reason: &str, error: &str| {
            let stop = format!(
                r#"{{"conversationId":"g1","error":"{error}","fullyIdle":true,"terminationReason":"{reason}"}}"#
            );
            turns(&reports("agy", Some(HookAction::Stop), &stop, &none))
        };
        assert_eq!(
            stopped("NO_TOOL_CALL", ""),
            vec![(TurnPhase::End, None, None)]
        );
        assert_eq!(
            stopped("ERROR", "quota exhausted"),
            vec![(TurnPhase::Failed, None, Some("quota exhausted".into()))]
        );
        assert_eq!(
            stopped("USER_CANCELED", ""),
            vec![(TurnPhase::Interrupted, None, None)]
        );
    }

    #[test]
    fn failures_end_the_turn_as_failed() {
        let failed = "failed".parse().ok();
        let kimi = r#"{"session_id":"k","error_type":"api","error_message":"400 bad request"}"#;
        let made = reports("kimi", failed, kimi, &none);
        assert_eq!(
            turns(&made),
            vec![(TurnPhase::Failed, None, Some("400 bad request".into()))]
        );
        assert!(
            made.iter().any(|r| matches!(
                r,
                ReportBody::Agent {
                    state: AgentState::Failed,
                    ..
                }
            )),
            "{made:?}"
        );
        let qwen = r#"{"session_id":"w","error":"api_error","error_details":"400 nope"}"#;
        assert_eq!(
            turns(&reports("qwen", failed, qwen, &none)),
            vec![(TurnPhase::Failed, None, Some("400 nope".into()))]
        );
    }

    #[test]
    fn bad_payloads_report_nothing() {
        for agent in crate::install::hook_agents() {
            for payload in ["", "nope", "{}", "[1]", r#"{"session_id":""}"#] {
                let made = reports(agent, Some(HookAction::Session), payload, &none);
                assert!(made.is_empty(), "{agent} {payload:?}: {made:?}");
            }
        }
        assert!(reports("claude", None, r#"{"session_id":"s"}"#, &none).is_empty());
    }
}
