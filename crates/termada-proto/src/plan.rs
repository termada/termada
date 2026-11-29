//! The agent's current plan, from its plan tool or plan item, with each
//! step's progress.

use serde::{Deserialize, Serialize};

/// Where a step is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepStatus {
    /// Not started.
    Pending,
    /// Being worked on.
    Active,
    /// Finished.
    Done,
}

impl StepStatus {
    /// The status an agent's word names, in any case and with spaces,
    /// hyphens or underscores: `completed` or `done` is done, `in_progress`
    /// or `active` active, anything else pending.
    pub fn from_word(word: &str) -> Self {
        let word: String = word
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect();
        match word.as_str() {
            "completed" | "complete" | "done" | "finished" => Self::Done,
            "inprogress" | "active" | "running" | "doing" => Self::Active,
            _ => Self::Pending,
        }
    }
}

/// One step of a plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
    /// What the step does.
    pub text: String,
    /// Where it is.
    pub status: StepStatus,
}

/// The agent's plan: its text, its steps, or both.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// The plan as the agent wrote it.
    pub text: Option<String>,
    /// Its steps, in order.
    pub steps: Vec<PlanStep>,
    /// When it last changed (Unix milliseconds).
    pub at_ms: i64,
}

impl Plan {
    /// Steps finished.
    pub fn done(&self) -> usize {
        self.steps
            .iter()
            .filter(|s| s.status == StepStatus::Done)
            .count()
    }
}
