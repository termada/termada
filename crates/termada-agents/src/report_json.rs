//! JSON-line report wire format: one JSON request per line on the pane socket
//! (`{"id", "method", "params"}`), used by JS/TS/Python agent integrations.
//!
//! Field names follow Herdr's `src/api/schema/panes.rs` (Copyright Herdr
//! contributors, Apache-2.0; see NOTICE). Unknown params are ignored, and
//! metadata's state labels and clear flags are not used. Termada
//! adds `pane.report_turn` and `pane.report_files_edited`, so plugins report
//! turns as hooks do.

use std::collections::HashMap;
use std::path::PathBuf;

use serde::Deserialize;
use serde_json::Value;
use termada_proto::{AgentState, PaneId, PaneReport, ReportBody, TurnPhase};

/// One request line: its `id`, to echo in the reply, and its method.
#[derive(Debug, Deserialize)]
struct Line {
    #[serde(default)]
    id: Value,
    method: String,
    #[serde(default)]
    params: Value,
}

/// The params the report methods share.
#[derive(Debug, Deserialize)]
struct Params {
    pane_id: String,
    /// Required by every method but `pane.clear_agent_authority`.
    #[serde(default)]
    source: String,
    agent: Option<String>,
    state: Option<WireState>,
    message: Option<String>,
    seq: Option<u64>,
    agent_session_id: Option<String>,
    agent_session_path: Option<PathBuf>,
    session_start_source: Option<String>,
    resume_argv: Option<Vec<String>>,
    title: Option<String>,
    display_agent: Option<String>,
    #[serde(default)]
    tokens: HashMap<String, Option<String>>,
    ttl_ms: Option<u64>,
    phase: Option<WirePhase>,
    turn_id: Option<String>,
    prompt: Option<String>,
    summary: Option<String>,
    error: Option<String>,
    paths: Option<Vec<PathBuf>>,
    /// `pane.report_tool`: the tool a finished call ran, and its input.
    tool: Option<String>,
    input: Option<Value>,
}

/// Where a reported turn is.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum WirePhase {
    Start,
    End,
    Failed,
    Interrupted,
}

impl From<WirePhase> for TurnPhase {
    fn from(p: WirePhase) -> Self {
        match p {
            WirePhase::Start => Self::Start,
            WirePhase::End => Self::End,
            WirePhase::Failed => Self::Failed,
            WirePhase::Interrupted => Self::Interrupted,
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum WireState {
    Idle,
    Working,
    Blocked,
    Unknown,
}

impl From<WireState> for AgentState {
    fn from(s: WireState) -> Self {
        match s {
            WireState::Idle => Self::Idle,
            WireState::Working => Self::Working,
            WireState::Blocked => Self::Blocked,
            WireState::Unknown => Self::Unknown,
        }
    }
}

/// A line that could not be read as a report, with the request's `id` when
/// it had one.
#[derive(Debug, Clone, PartialEq)]
pub struct LineError {
    /// The request's `id`, or null.
    pub id: Value,
    /// What was wrong, for the reply.
    pub message: String,
}

/// Reads one request line. `now_ns` is the `seq` for a report that sends
/// none, as Herdr's scripts number reports by the clock.
pub fn parse_line(line: &str, now_ns: u64) -> Result<(Value, PaneReport), LineError> {
    let parsed: Line = serde_json::from_str(line).map_err(|e| LineError {
        id: Value::Null,
        message: format!("not a JSON request: {e}"),
    })?;
    let id = parsed.id;
    let fail = |message: String| LineError {
        id: id.clone(),
        message,
    };
    let p: Params = serde_json::from_value(parsed.params)
        .map_err(|e| fail(format!("{}: {e}", parsed.method)))?;
    let pane: PaneId = p
        .pane_id
        .parse()
        .map_err(|_| fail(format!("{:?} is not a Termada pane ID", p.pane_id)))?;
    let agent = |p: &Params| {
        p.agent
            .clone()
            .filter(|a| !a.is_empty())
            .ok_or_else(|| fail(format!("{} needs an agent", parsed.method)))
    };
    if p.source.is_empty() && parsed.method != "pane.clear_agent_authority" {
        return Err(fail(format!("{} needs a source", parsed.method)));
    }
    let body = match parsed.method.as_str() {
        "pane.report_agent" => ReportBody::Agent {
            agent: agent(&p)?,
            state: p.state.map_or(AgentState::Unknown, AgentState::from),
            message: p.message,
            agent_session_id: p.agent_session_id,
            agent_session_path: p.agent_session_path,
            resume_argv: p.resume_argv,
            permission_mode: None,
        },
        "pane.report_agent_session" => ReportBody::AgentSession {
            agent: agent(&p)?,
            agent_session_id: p.agent_session_id.ok_or_else(|| {
                fail("pane.report_agent_session needs an agent_session_id".into())
            })?,
            agent_session_path: p.agent_session_path,
            session_start_source: p.session_start_source,
            resume_argv: p.resume_argv,
        },
        "pane.release_agent" => ReportBody::Released {
            agent: Some(agent(&p)?),
        },
        "pane.clear_agent_authority" => ReportBody::Released { agent: None },
        "pane.report_metadata" => ReportBody::Metadata {
            title: p.title,
            display_agent: p.display_agent,
            tokens: termada_proto::token_patch(p.tokens).map_err(fail)?,
            ttl_ms: termada_proto::token_expiry(0, p.ttl_ms)
                .map_err(fail)
                .map(|_| p.ttl_ms)?,
        },
        "pane.report_turn" => ReportBody::Turn {
            agent_session_id: p.agent_session_id,
            turn_id: p.turn_id,
            phase: p
                .phase
                .ok_or_else(|| fail("pane.report_turn needs a phase".into()))?
                .into(),
            prompt: p.prompt,
            summary: p.summary,
            error: p.error,
            wakes_itself: false,
        },
        // A relative path cannot be placed: the socket has no folder.
        "pane.report_files_edited" => crate::hooks::files_edited(None, p.paths.unwrap_or_default())
            .ok_or_else(|| fail("pane.report_files_edited needs absolute paths".into()))?,
        // A plugin passes on its agent's plan tool calls; the agent's
        // integration says where each keeps the plan. The socket does not
        // carry the agent's environment, so a plugin agent's plan cannot be
        // a task list kept in files.
        "pane.report_tool" => {
            let agent = agent(&p)?;
            let tool = p
                .tool
                .as_deref()
                .ok_or_else(|| fail("pane.report_tool needs a tool".into()))?;
            let input = p.input.as_ref().unwrap_or(&Value::Null);
            let caller = crate::plans::Caller {
                env: crate::plans::NO_ENV,
                session: None,
            };
            crate::plans::plan_of_call(&agent, tool, input, caller).ok_or_else(|| {
                fail(format!(
                    "{tool} is not a plan tool of {agent}, or holds no plan"
                ))
            })?
        }
        other => return Err(fail(format!("unknown method {other}"))),
    };
    Ok((
        id,
        PaneReport {
            pane,
            source: p.source,
            seq: p.seq.unwrap_or(now_ns),
            body,
            unplaced: None,
        },
    ))
}

/// The reply line for request `id`: Herdr's `{"type":"ok"}` result, or an
/// error with a message.
pub fn reply(id: &Value, result: Result<(), String>) -> String {
    let value = match result {
        Ok(()) => serde_json::json!({ "id": id, "result": { "type": "ok" } }),
        Err(message) => serde_json::json!({ "id": id, "error": { "message": message } }),
    };
    format!("{value}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_report_keeps_herdr_fields() {
        let pane = PaneId::new();
        let line = serde_json::json!({
            "id": 7,
            "method": "pane.report_agent_session",
            "params": {
                "pane_id": pane.to_string(),
                "source": "termada:droid",
                "agent": "droid",
                "agent_session_id": "s-1",
                "session_start_source": "resume",
            },
        });
        let (id, report) = parse_line(&line.to_string(), 42).unwrap();
        assert_eq!(id, serde_json::json!(7));
        assert_eq!(report.seq, 42);
        assert!(matches!(
            report.body,
            ReportBody::AgentSession { ref agent, ref agent_session_id, .. }
                if agent == "droid" && agent_session_id == "s-1"
        ));
    }

    #[test]
    fn bad_lines_name_the_problem() {
        let err = parse_line("not json", 1).unwrap_err();
        assert_eq!(err.id, Value::Null);
        let line = r#"{"id":"a","method":"pane.report_agent","params":{"pane_id":"p1","source":"s","agent":"x"}}"#;
        let err = parse_line(line, 1).unwrap_err();
        assert_eq!(err.id, serde_json::json!("a"));
        assert!(err.message.contains("pane ID"), "{}", err.message);
    }
}
