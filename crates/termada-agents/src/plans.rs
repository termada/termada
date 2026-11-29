//! Each agent's plan, read from the tool calls that write it.
//!
//! An agent's integration ([`crate::install`]) names its plan tools and
//! where their input keeps the plan. This module reads a finished call to
//! any of them into the one plan report every agent shares, so hooks,
//! plugins and the Plan tab treat every agent alike, and adding an agent's
//! plan is a line in its integration.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde_json::Value;
use termada_proto::{PlanStep, ReportBody, StepStatus};

/// Where a plan tool's input keeps the plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanShape {
    /// The whole step list: an array at `list`, each item's text at `text`
    /// and its progress word at `status`.
    Steps {
        list: &'static str,
        text: &'static str,
        status: &'static str,
    },
    /// The plan as the agent wrote it, at `field`.
    Text { field: &'static str },
    /// Calls that change one task of a list the agent keeps as a folder of
    /// JSON files, one per task named by its number: the whole list is read
    /// from the folder after each call, each task's text at `text` and its
    /// progress word at `status`. The list is `<folder>/<list>` in the
    /// agent's own folder, the list named by the `list_env` variable, else
    /// by the conversation, with anything but letters, digits, `-` and `_`
    /// made `-`.
    TaskFiles {
        folder: &'static str,
        list_env: &'static str,
        text: &'static str,
        status: &'static str,
    },
}

/// A tool whose finished call holds the agent's plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanTool {
    /// The tool's name, as the agent's hooks or plugin give it.
    pub name: &'static str,
    /// Where its input keeps the plan.
    pub shape: PlanShape,
}

/// Where a finished tool call ran, as far as its report tells: the agent's
/// environment and its conversation, which locate a task list kept in
/// files.
#[derive(Clone, Copy)]
pub struct Caller<'a> {
    /// A variable of the agent's environment.
    pub env: &'a dyn Fn(&str) -> Option<String>,
    /// The conversation the call was in.
    pub session: Option<&'a str>,
}

impl std::fmt::Debug for Caller<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Caller")
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

/// An environment that says nothing, for a report from outside the
/// agent's process.
pub const NO_ENV: &dyn Fn(&str) -> Option<String> = &|_| None;

/// Whether `agent` tells Termada its plan.
pub fn shares_plan(agent: &str) -> bool {
    !crate::install::plan_tools(agent).is_empty()
}

/// The plan report a finished call of `tool` with `input` makes, for one of
/// `agent`'s plan tools, made by `caller`. An input sent as JSON text is
/// read as the object it holds.
pub fn plan_of_call(
    agent: &str,
    tool: &str,
    input: &Value,
    caller: Caller<'_>,
) -> Option<ReportBody> {
    let shape = crate::install::plan_tools(agent)
        .iter()
        .find(|t| t.name == tool)?
        .shape;
    let parsed;
    let input = match input {
        Value::String(text) => {
            parsed = serde_json::from_str::<Value>(text).ok()?;
            &parsed
        }
        other => other,
    };
    match shape {
        PlanShape::Steps { list, text, status } => {
            let items = input.get(list)?.as_array()?;
            Some(ReportBody::Plan {
                text: None,
                steps: Some(items.iter().filter_map(|i| step(i, text, status)).collect()),
            })
        }
        PlanShape::Text { field } => {
            let plan = input.get(field)?.as_str()?.trim();
            (!plan.is_empty()).then(|| ReportBody::Plan {
                text: Some(plan.to_owned()),
                steps: None,
            })
        }
        PlanShape::TaskFiles {
            folder,
            list_env,
            text,
            status,
        } => {
            let dir = task_dir(agent, folder, list_env, caller)?;
            Some(ReportBody::Plan {
                text: None,
                steps: Some(task_files(&dir, text, status)?),
            })
        }
    }
}

/// A step from `item`, with its text at `text`; none without text.
fn step(item: &Value, text: &str, status: &str) -> Option<PlanStep> {
    let words = item.get(text)?.as_str()?.trim();
    (!words.is_empty()).then(|| PlanStep {
        text: words.to_owned(),
        status: StepStatus::from_word(item.get(status).and_then(Value::as_str).unwrap_or("")),
    })
}

/// The folder of the task list `caller` works on, as [`PlanShape::TaskFiles`]
/// places it.
fn task_dir(agent: &str, folder: &str, list_env: &str, caller: Caller<'_>) -> Option<PathBuf> {
    let env = |name: &str| (caller.env)(name).map(OsString::from);
    let settings = crate::install::settings_file(agent, &env).ok()?;
    let home = crate::install::agent_dir(agent, &settings)?;
    let list = (caller.env)(list_env)
        .filter(|l| !l.trim().is_empty())
        .or_else(|| caller.session.map(str::to_owned))?;
    let list: String = list
        .trim()
        .chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' => c,
            _ => '-',
        })
        .collect();
    Some(home.join(folder).join(list))
}

/// The tasks in `dir`, in the order of their file numbers, leaving out the
/// ones the agent marks as its own (`metadata._internal`); `None` when the
/// folder cannot be read.
fn task_files(dir: &Path, text: &str, status: &str) -> Option<Vec<PlanStep>> {
    let mut numbered: Vec<(u64, PathBuf)> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let number = path.file_name()?.to_str()?.strip_suffix(".json")?;
            Some((number.parse().ok()?, path))
        })
        .collect();
    numbered.sort_unstable_by_key(|(n, _)| *n);
    Some(
        numbered
            .iter()
            .filter_map(|(_, path)| {
                let task: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
                let internal = task
                    .pointer("/metadata/_internal")
                    .is_some_and(|v| !v.is_null() && v != &Value::Bool(false));
                (!internal).then(|| step(&task, text, status)).flatten()
            })
            .collect(),
    )
}
