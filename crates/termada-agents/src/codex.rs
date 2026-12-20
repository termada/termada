//! Codex hook payloads, turned into pane reports. Codex's hooks never wait
//! on the user here: its permission requests and questions are answered in
//! its own pane, or typed into it after a screen check.
//!
//! Skipping a session started by another thread follows Herdr's Codex hook
//! (`src/integration/assets/codex/herdr-agent-state.sh`, Copyright Herdr
//! contributors, Apache-2.0; see NOTICE).

mod async_questions;

use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;
use termada_proto::{
    AgentState, AnswerBy, Question, ReportBody, RequestKind, RequestMatch, RequestOption,
    ResolvedHow, TurnPhase, Usage,
};

use crate::hooks::{AskedOption, Conversation, HookError, HookPlan, digest};

const AGENT: &str = "codex";

/// The tool Codex waits on for a reply.
const QUESTION_TOOL: &str = "request_user_input";

/// What a Codex hook reads from its environment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodexEnv {
    /// Codex's home folder (`$CODEX_HOME`, else `~/.codex`).
    pub home: Option<PathBuf>,
    /// `$CODEX_THREAD_ID`: set when another thread started this one.
    pub thread_id: Option<String>,
}

impl CodexEnv {
    /// Reads the environment of the hook process. The home is found as
    /// `termada connect` finds it, so `~` in `CODEX_HOME` works.
    pub fn from_env() -> Self {
        let env = |name: &str| std::env::var_os(name);
        let home = crate::install::settings_file("codex", &env)
            .ok()
            .and_then(|settings| crate::install::agent_dir("codex", &settings));
        Self {
            home,
            thread_id: env("CODEX_THREAD_ID")
                .filter(|v| !v.is_empty())
                .and_then(|v| v.into_string().ok()),
        }
    }
}

/// The fields Termada reads from a Codex hook payload. Others are ignored.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct CodexHook {
    hook_event_name: String,
    session_id: Option<String>,
    agent_id: Option<String>,
    turn_id: Option<String>,
    transcript_path: Option<PathBuf>,
    source: Option<String>,
    permission_mode: Option<String>,
    prompt: Option<String>,
    tool_name: Option<String>,
    tool_use_id: Option<String>,
    tool_input: Option<Value>,
    tool_response: Option<Value>,
    cwd: Option<PathBuf>,
    last_assistant_message: Option<String>,
}

/// One question in `request_user_input`'s input.
#[derive(Debug, Deserialize)]
struct AskedQuestion {
    id: String,
    header: Option<String>,
    question: String,
    #[serde(default)]
    options: Vec<AskedOption>,
}

/// The reports one Codex hook event makes, in order.
pub fn reports(payload: &str, env: &CodexEnv) -> Result<Vec<ReportBody>, HookError> {
    Ok(hook_plan(payload, env)?.reports)
}

pub(crate) fn hook_plan(payload: &str, env: &CodexEnv) -> Result<HookPlan, HookError> {
    let hook: CodexHook = serde_json::from_str(payload)?;
    // A child can report work before its start reaches the pane, or after
    // the parent has moved on to another turn.
    let child = hook
        .agent_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .or_else(|| {
            let parent = env.thread_id.as_deref()?;
            hook.session_id
                .as_deref()
                .filter(|id| !id.is_empty() && *id != parent)
        });
    Ok(HookPlan {
        reports: hook_reports(&hook, child),
        held: None,
        parent: env.thread_id.clone(),
        from_subagent: child.is_some(),
    })
}

fn hook_reports(hook: &CodexHook, child: Option<&str>) -> Vec<ReportBody> {
    if let Some(id) = child {
        match hook.hook_event_name.as_str() {
            "SessionStart" | "SessionEnd" => {
                return vec![ReportBody::Subagent {
                    id: id.to_owned(),
                    kind: None,
                    worktree: hook.cwd.as_deref().and_then(crate::hooks::linked_worktree),
                    ended: hook.hook_event_name == "SessionEnd",
                }];
            }
            "Stop" | "Interrupt" => return Vec::new(),
            "UserPromptSubmit" => return async_questions::answers(hook).unwrap_or_default(),
            _ => {}
        }
    }
    let conversation = Conversation {
        agent: AGENT,
        id: hook.session_id.as_ref(),
        transcript: hook.transcript_path.as_ref(),
        mode: hook.permission_mode.as_ref(),
        turn_id: hook.turn_id.as_ref(),
    };
    let agent = |state, message| conversation.state(state, message);
    let turn = |phase, prompt, summary| conversation.turn(phase, prompt, summary);
    let tool = hook.tool_name.as_deref().unwrap_or_default();
    let mut reports = match hook.hook_event_name.as_str() {
        "SessionStart" => conversation
            .started(hook.source.clone())
            .into_iter()
            .collect(),
        "UserPromptSubmit" => async_questions::answers(hook).unwrap_or_else(|| {
            vec![
                turn(TurnPhase::Start, hook.prompt.clone(), None),
                agent(AgentState::Working, None),
            ]
        }),
        "PreToolUse" if tool == QUESTION_TOOL => vec![question(hook)],
        // The checkpoint report waits for capture, so it goes last.
        "PreToolUse" => std::iter::once(agent(AgentState::Working, None))
            .chain(crate::hooks::before_tool(
                AGENT,
                hook.tool_name.as_deref(),
                hook.tool_input.as_ref(),
                hook.cwd.as_deref(),
            ))
            .collect(),
        "PermissionRequest" => vec![
            agent(AgentState::Blocked, hook.tool_name.clone()),
            permission(hook),
        ],
        "PostToolUse" if tool == async_questions::TOOL => {
            async_questions::delivered(hook).unwrap_or_default()
        }
        "PostToolUse" => crate::hooks::files_edited(hook.cwd.as_deref(), patched(hook))
            .into_iter()
            .chain(plan_steps(hook))
            // A missing matcher field is a wildcard. An incomplete hook cannot
            // tell us which pending command or question finished.
            .chain(
                (!tool.trim().is_empty() && hook.tool_input.is_some()).then(|| {
                    ReportBody::RequestResolved {
                        matcher: matcher(hook),
                        how: ResolvedHow::InAgent,
                    }
                }),
            )
            .chain([agent(AgentState::Working, None)])
            .chain(pr_candidates(hook))
            .collect(),
        "Stop" => {
            let summary = hook
                .last_assistant_message
                .clone()
                .filter(|m| !m.trim().is_empty());
            let tail = hook
                .transcript_path
                .as_deref()
                .map(read_tail)
                .unwrap_or_default();
            let plan = summary.is_none().then(|| plan(hook, &tail)).flatten();
            let session_plan = plan.clone().map(|text| ReportBody::Plan {
                text: Some(text),
                steps: None,
            });
            let approve = plan.map(|text| {
                keys_request(
                    hook,
                    RequestKind::Plan,
                    "Approve the plan".to_owned(),
                    Some(text),
                    Vec::new(),
                )
            });
            [
                Some(turn(TurnPhase::End, None, summary)),
                Some(agent(AgentState::Idle, None)),
                usage(&tail),
                approve,
                session_plan,
            ]
            .into_iter()
            .flatten()
            .collect()
        }
        "Interrupt" => vec![turn(TurnPhase::Interrupted, None, None)],
        "SessionEnd" => vec![agent(AgentState::Idle, None)],
        _ => Vec::new(),
    };
    // Keep edits, approvals and PRs on the shared pane. The parent owns
    // its conversation, activity and plan.
    if child.is_some() {
        reports.retain(|body| !matches!(body, ReportBody::Agent { .. } | ReportBody::Plan { .. }));
    }
    reports
}

/// This hook supplies text without an exit code. GitHub verifies the result.
fn pr_candidates(hook: &CodexHook) -> Vec<ReportBody> {
    let Some(output) = hook.tool_response.as_ref().and_then(|v| v.as_str()) else {
        return Vec::new();
    };
    crate::hooks::pr::candidates(
        hook.tool_name.as_deref(),
        hook.tool_input.as_ref(),
        output,
        None,
        hook.cwd.as_deref(),
    )
}

/// The files an `apply_patch` call names, from the patch text: the whole
/// input, or its `command`, `input`, or `patch` field. Best effort: Codex
/// documents no hook for its patch tool.
fn patched(hook: &CodexHook) -> Vec<PathBuf> {
    crate::hooks::edits(AGENT, hook.tool_name.as_deref(), hook.tool_input.as_ref())
}

/// The fields that tie a tool's permission request or question to the
/// `PostToolUse` after it. Codex adds a `description` to a permission
/// request's input only, so the digest leaves it out.
fn matcher(hook: &CodexHook) -> RequestMatch {
    let input = hook.tool_input.clone().map(|mut input| {
        if let Some(map) = input.as_object_mut() {
            map.remove("description");
        }
        input
    });
    RequestMatch {
        agent_session_id: hook.session_id.clone(),
        turn_id: hook.turn_id.clone(),
        tool: hook.tool_name.clone(),
        input_digest: input.as_ref().map(digest),
    }
}

/// A request Codex's own pane answers, which Termada may type into.
fn keys_request(
    hook: &CodexHook,
    kind: RequestKind,
    title: String,
    body: Option<String>,
    questions: Vec<Question>,
) -> ReportBody {
    ReportBody::Request {
        kind,
        title,
        body,
        tool: hook.tool_name.clone(),
        tool_input: hook.tool_input.as_ref().map(Value::to_string),
        questions,
        answer_by: AnswerBy::Keys,
        matcher: matcher(hook),
        wait_s: None,
    }
}

fn permission(hook: &CodexHook) -> ReportBody {
    let input = hook.tool_input.as_ref();
    let text = |key: &str| input.and_then(|i| i.get(key)).and_then(Value::as_str);
    let tool = hook.tool_name.clone().unwrap_or_default();
    let title = match (text("description"), text("command")) {
        (Some(d), _) => d.to_owned(),
        (None, Some(c)) => format!("{tool}: {}", c.lines().next().unwrap_or_default()),
        (None, None) => tool,
    };
    keys_request(hook, RequestKind::Permission, title, None, Vec::new())
}

fn question(hook: &CodexHook) -> ReportBody {
    let asked: Vec<AskedQuestion> = hook
        .tool_input
        .as_ref()
        .and_then(|i| i.get("questions"))
        .and_then(|q| serde_json::from_value(q.clone()).ok())
        .unwrap_or_default();
    let questions: Vec<Question> = asked
        .into_iter()
        .map(|q| Question {
            id: q.id,
            header: q.header,
            text: q.question,
            options: q.options.into_iter().map(RequestOption::from).collect(),
            multi_select: false,
            free_text: false,
        })
        .collect();
    let title = questions
        .first()
        .map_or_else(|| QUESTION_TOOL.to_owned(), |q| q.text.clone());
    keys_request(hook, RequestKind::Question, title, None, questions)
}

/// The `event_msg` payloads at the end of a transcript, oldest first.
fn read_tail(path: &Path) -> Vec<Value> {
    crate::tail::rows(path)
        .unwrap_or_default()
        .into_iter()
        .filter(|l| l.get("type").and_then(Value::as_str) == Some("event_msg"))
        .filter_map(|mut l| l.get_mut("payload").map(Value::take))
        .collect()
}

fn of_type<'a>(tail: &'a [Value], kind: &'a str) -> impl DoubleEndedIterator<Item = &'a Value> {
    tail.iter()
        .filter(move |p| p.get("type").and_then(Value::as_str) == Some(kind))
}

/// The latest token count in the tail.
fn usage(tail: &[Value]) -> Option<ReportBody> {
    let latest = of_type(tail, "token_count").next_back()?;
    let info = latest.get("info");
    Some(ReportBody::Usage {
        usage: Usage {
            context_used: info
                .and_then(|i| i.pointer("/last_token_usage/total_tokens"))
                .and_then(Value::as_u64),
            context_window: info
                .and_then(|i| i.get("model_context_window"))
                .and_then(Value::as_u64),
            limit_resets_at: used_up_until(latest),
        },
    })
}

/// When the usage limit resets, for a rate-limit window that is used up;
/// the later reset when both are.
fn used_up_until(count: &Value) -> Option<i64> {
    ["primary", "secondary"]
        .iter()
        .filter_map(|w| count.pointer(&format!("/rate_limits/{w}")))
        .filter(|w| {
            w.get("used_percent")
                .and_then(Value::as_f64)
                .is_some_and(|p| p >= 100.0)
        })
        .filter_map(|w| w.get("resets_at").and_then(Value::as_i64))
        .max()
        .map(|s| s.saturating_mul(1000))
}

/// The text of the plan the turn ended on, when its last completed item
/// is one.
fn plan(hook: &CodexHook, tail: &[Value]) -> Option<String> {
    let turn = hook.turn_id.as_deref()?;
    let last = of_type(tail, "item_completed")
        .rfind(|p| p.get("turn_id").and_then(Value::as_str) == Some(turn))?;
    let item = last.get("item")?;
    if item.get("type").and_then(Value::as_str) != Some("Plan") {
        return None;
    }
    item.get("text")?.as_str().map(str::to_owned)
}

/// The plan a call of one of Codex's plan tools set. Codex keeps no task
/// list in files, so its environment is not needed.
fn plan_steps(hook: &CodexHook) -> Option<ReportBody> {
    let caller = crate::plans::Caller {
        env: crate::plans::NO_ENV,
        session: hook.session_id.as_deref(),
    };
    crate::plans::plan_of_call(
        AGENT,
        hook.tool_name.as_deref()?,
        hook.tool_input.as_ref()?,
        caller,
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use std::path::Path;

    use serde_json::{Value, json};
    use termada_proto::{
        AgentState, AnswerBy, PlanStep, RequestKind, ResolvedHow, StepStatus, TurnPhase,
    };

    use super::*;

    const SESSION: &str = "0a0b0c0d-1111-2222-3333-444455556666";
    const TURN: &str = "0a0b0c0d-aaaa-bbbb-cccc-ddddeeeeffff";

    fn payload(event: &str, extra: Value) -> String {
        let mut p = json!({
            "session_id": SESSION,
            "turn_id": TURN,
            "transcript_path": "/home/dev/.codex/sessions/rollout.jsonl",
            "cwd": "/home/dev/project",
            "hook_event_name": event,
            "model": "model-x",
            "permission_mode": "default",
        });
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        p.to_string()
    }

    fn env(home: Option<&Path>) -> CodexEnv {
        CodexEnv {
            home: home.map(Path::to_path_buf),
            thread_id: None,
        }
    }

    #[test]
    fn prompt_submit_starts_a_turn() {
        let p = payload("UserPromptSubmit", json!({"prompt": "add a parser"}));
        let made = reports(&p, &env(None)).unwrap();
        let [
            ReportBody::Turn {
                phase: TurnPhase::Start,
                turn_id: Some(turn),
                prompt: Some(prompt),
                ..
            },
            ReportBody::Agent {
                state: AgentState::Working,
                resume_argv: Some(resume),
                permission_mode: Some(mode),
                ..
            },
        ] = made.as_slice()
        else {
            panic!("{made:?}")
        };
        assert_eq!(turn, TURN);
        assert_eq!(prompt, "add a parser");
        assert_eq!(resume, &["codex", "resume", SESSION]);
        assert_eq!(mode, "default");
    }

    #[test]
    fn question_becomes_keys_request() {
        let input = json!({"questions": [{
            "header": "Tone", "id": "tone", "question": "Formal or casual?",
            "options": [{"label": "Formal", "description": "Plain"}, {"label": "Casual", "description": "Friendly"}]
        }]});
        let asked = payload(
            "PreToolUse",
            json!({"tool_name": "request_user_input", "tool_input": input, "tool_use_id": "call_1"}),
        );
        let opened = reports(&asked, &env(None)).unwrap();
        let [
            ReportBody::Request {
                kind: RequestKind::Question,
                title,
                questions,
                answer_by: AnswerBy::Keys,
                matcher,
                wait_s: None,
                ..
            },
        ] = opened.as_slice()
        else {
            panic!("{opened:?}")
        };
        assert_eq!(title, "Formal or casual?");
        assert_eq!(questions[0].id, "tone");
        assert_eq!(questions[0].header.as_deref(), Some("Tone"));
        assert_eq!(questions[0].options[1].label, "Casual");
        assert_eq!(matcher.turn_id.as_deref(), Some(TURN));

        let done = payload(
            "PostToolUse",
            json!({"tool_name": "request_user_input", "tool_input": input, "tool_use_id": "call_1",
                   "tool_response": "{\"answers\":{\"tone\":{\"answers\":[\"Formal\"]}}}"}),
        );
        let resolved = reports(&done, &env(None)).unwrap();
        let [
            ReportBody::RequestResolved {
                matcher: by,
                how: ResolvedHow::InAgent,
            },
            ReportBody::Agent {
                state: AgentState::Working,
                ..
            },
        ] = resolved.as_slice()
        else {
            panic!("{resolved:?}")
        };
        assert!(matcher.matches(by));

        // Other tools only say the agent is working.
        let bash = payload(
            "PreToolUse",
            json!({"tool_name": "Bash", "tool_input": {"command": "ls"}}),
        );
        assert!(matches!(
            reports(&bash, &env(None)).unwrap().as_slice(),
            [ReportBody::Agent {
                state: AgentState::Working,
                ..
            }]
        ));
    }

    #[test]
    fn permission_matches_the_tool_that_runs() {
        // Codex adds a description to the permission request's input only.
        let asked = payload(
            "PermissionRequest",
            json!({"tool_name": "Bash", "tool_input": {"command": "date > stamp.txt", "description": "Allow writing stamp.txt?"}}),
        );
        let opened = reports(&asked, &env(None)).unwrap();
        let [
            ReportBody::Agent {
                state: AgentState::Blocked,
                ..
            },
            ReportBody::Request {
                kind: RequestKind::Permission,
                title,
                answer_by: AnswerBy::Keys,
                wait_s: None,
                matcher,
                ..
            },
        ] = opened.as_slice()
        else {
            panic!("{opened:?}")
        };
        assert_eq!(title, "Allow writing stamp.txt?");
        let ran = payload(
            "PostToolUse",
            json!({"tool_name": "Bash", "tool_input": {"command": "date > stamp.txt"}, "tool_response": ""}),
        );
        let ReportBody::RequestResolved { matcher: by, .. } =
            &reports(&ran, &env(None)).unwrap()[0]
        else {
            panic!()
        };
        assert!(matcher.matches(by));
    }

    #[test]
    fn a_tool_completion_needs_a_name_and_input_to_settle_a_request() {
        let completed = |fields| reports(&payload("PostToolUse", fields), &env(None)).unwrap();
        for fields in [
            json!({}),
            json!({"tool_name":"Bash"}),
            json!({"tool_input":{}}),
            json!({"tool_name":" ", "tool_input":{}}),
        ] {
            let out = completed(fields);
            assert!(
                matches!(
                    out.as_slice(),
                    [ReportBody::Agent {
                        state: AgentState::Working,
                        ..
                    }]
                ),
                "{out:?}"
            );
        }
        // A tool with no arguments still supplies its input.
        let out = completed(json!({"tool_name":"list", "tool_input":{}}));
        assert!(matches!(out.as_slice(), [
            ReportBody::RequestResolved { matcher, .. },
            ReportBody::Agent { state: AgentState::Working, .. }
        ] if matcher.input_digest.is_some()));
    }

    #[test]
    fn codex_patch_reports_its_files() {
        let patch = "*** Begin Patch\n*** Add File: docs/new.md\n+hello\n\
                     *** Update File: src/old.rs\n*** Move to: src/moved.rs\n@@\n-a\n+b\n\
                     *** Delete File: /srv/app/gone.txt\n*** End Patch\n";
        let ran = payload(
            "PostToolUse",
            json!({"tool_name": "apply_patch", "tool_input": {"command": patch}}),
        );
        let out = reports(&ran, &env(None)).unwrap();
        let ReportBody::FilesEdited { paths } = &out[0] else {
            panic!("{out:?}")
        };
        assert_eq!(
            paths,
            &[
                PathBuf::from("/home/dev/project/docs/new.md"),
                PathBuf::from("/home/dev/project/src/old.rs"),
                PathBuf::from("/home/dev/project/src/moved.rs"),
                PathBuf::from("/srv/app/gone.txt"),
            ]
        );
        // The patch as the whole input reads the same.
        let bare = payload(
            "PostToolUse",
            json!({"tool_name": "apply_patch", "tool_input": patch}),
        );
        assert_eq!(reports(&bare, &env(None)).unwrap()[0], out[0]);
        // Other tools report no files.
        let bash = payload(
            "PostToolUse",
            json!({"tool_name": "Bash", "tool_input": {"command": "*** Add File: x"}}),
        );
        assert!(matches!(
            reports(&bash, &env(None)).unwrap()[0],
            ReportBody::RequestResolved { .. }
        ));
    }

    #[test]
    fn stop_reads_usage_and_plan() {
        let dir = tempfile::tempdir().unwrap();
        let rollout = dir.path().join("rollout.jsonl");
        let filler = json!({"type": "event_msg", "payload": {"type": "agent_message", "message": "x".repeat(300_000)}});
        let lines = [
            filler,
            json!({"type": "event_msg", "payload": {"type": "token_count",
                "info": {"last_token_usage": {"total_tokens": 1000}, "model_context_window": 400_000},
                "rate_limits": {"primary": {"used_percent": 3.0, "resets_at": 1_800_000_000}}}}),
            json!({"type": "event_msg", "payload": {"type": "item_completed", "turn_id": "earlier",
                "item": {"type": "Plan", "text": "old plan"}}}),
            json!({"type": "event_msg", "payload": {"type": "token_count",
                "info": {"last_token_usage": {"total_tokens": 62_000}, "model_context_window": 400_000},
                "rate_limits": {"primary": {"used_percent": 5.0, "resets_at": 1_800_000_100}}}}),
            json!({"type": "event_msg", "payload": {"type": "item_completed", "turn_id": TURN,
                "item": {"type": "Plan", "text": "1. Parse\n2. Test"}}}),
        ];
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(&rollout, text).unwrap();
        let stop = |message: Value| {
            payload(
                "Stop",
                json!({"transcript_path": rollout, "last_assistant_message": message, "stop_hook_active": false}),
            )
        };

        let planned = reports(&stop(Value::Null), &env(None)).unwrap();
        let [
            ReportBody::Turn {
                phase: TurnPhase::End,
                summary: None,
                ..
            },
            ReportBody::Agent {
                state: AgentState::Idle,
                ..
            },
            ReportBody::Usage { usage },
            ReportBody::Request {
                kind: RequestKind::Plan,
                body: Some(plan),
                answer_by: AnswerBy::Keys,
                ..
            },
            ReportBody::Plan {
                text: Some(session_plan),
                steps: None,
            },
        ] = planned.as_slice()
        else {
            panic!("{planned:?}")
        };
        assert_eq!(
            *usage,
            Usage {
                context_used: Some(62_000),
                context_window: Some(400_000),
                limit_resets_at: None,
            }
        );
        assert_eq!(plan, "1. Parse\n2. Test");
        // The plan is the session's plan too.
        assert_eq!(session_plan, plan);

        // A turn that ended with a message has no plan to approve.
        let said = reports(&stop(json!("Done.")), &env(None)).unwrap();
        assert!(matches!(
            said.as_slice(),
            [
                ReportBody::Turn { summary: Some(s), .. },
                ReportBody::Agent { .. },
                ReportBody::Usage { .. },
            ] if s == "Done."
        ));
    }

    #[test]
    fn codex_update_plan_reports_steps() {
        let input = json!({"explanation": "why", "plan": [
            {"step": "Parse", "status": "completed"},
            {"step": "Test", "status": "in_progress"},
            {"step": "Ship", "status": "pending"},
        ]});
        let done = payload(
            "PostToolUse",
            json!({"tool_name": "update_plan", "tool_input": input}),
        );
        let out = reports(&done, &env(None)).unwrap();
        let step = |text: &str, status| PlanStep {
            text: text.into(),
            status,
        };
        assert_eq!(
            out.iter().find(|r| matches!(r, ReportBody::Plan { .. })),
            Some(&ReportBody::Plan {
                text: None,
                steps: Some(vec![
                    step("Parse", StepStatus::Done),
                    step("Test", StepStatus::Active),
                    step("Ship", StepStatus::Pending),
                ]),
            })
        );
        // Another tool with the same input holds no plan.
        let other = payload(
            "PostToolUse",
            json!({"tool_name": "Bash", "tool_input": input}),
        );
        assert!(
            !reports(&other, &env(None))
                .unwrap()
                .iter()
                .any(|r| matches!(r, ReportBody::Plan { .. }))
        );
    }

    #[test]
    fn interrupt_ends_the_turn() {
        let p = payload("Interrupt", json!({}));
        assert!(matches!(
            reports(&p, &env(None)).unwrap().as_slice(),
            [ReportBody::Turn {
                phase: TurnPhase::Interrupted,
                turn_id: Some(t),
                ..
            }] if t == TURN
        ));
        let end = payload("SessionEnd", json!({"reason": "exit"}));
        assert!(matches!(
            reports(&end, &env(None)).unwrap().as_slice(),
            [ReportBody::Agent {
                state: AgentState::Idle,
                ..
            }]
        ));
        // A session started by another thread (a subagent) is not the pane's.
        let start = payload("SessionStart", json!({"source": "startup"}));
        let mine = reports(&start, &env(None)).unwrap();
        assert!(matches!(mine.as_slice(), [ReportBody::AgentSession { .. }]));
        let sub = CodexEnv {
            home: None,
            thread_id: Some("parent-thread".into()),
        };
        assert_eq!(
            reports(&start, &sub).unwrap(),
            vec![ReportBody::Subagent {
                id: SESSION.into(),
                kind: None,
                worktree: None,
                ended: false,
            }]
        );
    }

    #[test]
    fn codex_subagent_thread_changes_only_the_list() {
        let sub = CodexEnv {
            home: None,
            thread_id: Some("parent-thread".into()),
        };
        let end = payload("SessionEnd", json!({"reason": "exit"}));
        assert_eq!(
            reports(&end, &sub).unwrap(),
            vec![ReportBody::Subagent {
                id: SESSION.into(),
                kind: None,
                worktree: None,
                ended: true,
            }]
        );
    }

    #[test]
    fn codex_limit_only_when_used_up() {
        let count = |primary: f64, secondary: f64| {
            vec![json!({"type": "token_count", "info": null, "rate_limits": {
                "primary": {"used_percent": primary, "resets_at": 1_800_000_000},
                "secondary": {"used_percent": secondary, "resets_at": 1_800_500_000}}})]
        };
        let resets = |tail: Vec<Value>| match usage(&tail) {
            Some(ReportBody::Usage { usage }) => usage.limit_resets_at,
            other => panic!("{other:?}"),
        };
        assert_eq!(resets(count(40.0, 90.0)), None);
        assert_eq!(resets(count(100.0, 10.0)), Some(1_800_000_000_000));
        assert_eq!(resets(count(100.0, 100.0)), Some(1_800_500_000_000));
    }
}
