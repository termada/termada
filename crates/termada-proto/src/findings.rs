//! What is wrong with the agents' panes, each with what repairs it: what
//! `termada doctor` lists and `--fix` repairs, and what the triage facts
//! carry.

use std::path::Path;

use serde::Serialize;

use crate::Ability;
use crate::{Model, PaneId, PaneStatus};

/// One thing wrong with a pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub pane: PaneId,
    /// What is wrong.
    pub problem: Problem,
    /// What it means for the user, in a sentence.
    pub why: String,
    /// The command that repairs it, when one does; Termada's own guards
    /// refuse it while the agent is busy or would lose its conversation.
    pub repair: Option<String>,
    /// `doctor --fix` runs the repair: it changes nothing the user did.
    pub safe: bool,
}

/// Kinds of [`Finding`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    /// Another pane's agent resumed the same conversation.
    SharedConversation,
    /// The agent is the pane's own program, with no shell under it.
    NoShell,
    /// The agent is not saving its conversation.
    NotSaving,
    /// The agent's conversation file is gone.
    ConversationGone,
}

impl Problem {
    /// What is wrong, in a few words after the agent's name.
    pub fn summary(self) -> &'static str {
        match self {
            Self::SharedConversation => "shares its conversation with another pane",
            Self::NoShell => "runs with no shell under it",
            Self::NotSaving => "is not saving its conversation",
            Self::ConversationGone => "lost its conversation file",
        }
    }

    /// It can lose the user's work, rather than only getting in the way.
    pub fn loses_work(self) -> bool {
        !matches!(self, Self::NoShell)
    }
}

/// What is wrong with the panes of `model` that run here, in pane order;
/// `exists` says whether a file is there.
pub fn findings(
    model: &Model,
    exists: impl Fn(&Path) -> bool,
    can: impl Fn(&str, Ability) -> bool,
) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut panes: Vec<_> = model.panes.values().collect();
    panes.sort_by_key(|p| p.id);
    for p in panes {
        let Some(s) = model.sessions.get(&p.session) else {
            continue;
        };
        let Some(agent) = s.agent.as_deref() else {
            continue;
        };
        if !matches!(p.status, PaneStatus::Running { .. }) {
            continue;
        }
        let mut add = |problem, why: String, repair: Option<String>, safe| {
            out.push(Finding {
                pane: p.id,
                problem,
                why,
                repair,
                safe,
            });
        };
        let others = model.sharing(p.id);
        if let Some(other) = others.first() {
            // One split repairs a pair: the pane that keeps the
            // conversation leaves it to another pane running here.
            let splits =
                can(agent, Ability::SplitConversations) && model.own_conversation(p.id).is_none();
            add(
                Problem::SharedConversation,
                format!(
                    "pane {other}'s agent resumed this same conversation; each writes its own \
                     thread into it, and starting either again opens only the one written last"
                ),
                splits.then(|| format!("termada agent split {}", p.id)),
                splits,
            );
        }
        if !p.argv.is_empty() && others.is_empty() {
            add(
                Problem::NoShell,
                "its agent runs with no shell under it, so quitting it or Ctrl+Z leaves the \
                 pane with nothing to go back to"
                    .to_owned(),
                Some(format!("termada pane restart {}", p.id)),
                true,
            );
        }
        if s.not_saving {
            add(
                Problem::NotSaving,
                "its agent is not saving this conversation, so ending the agent loses it"
                    .to_owned(),
                can(agent, Ability::SaveOnRequest).then(|| format!("termada pane save {}", p.id)),
                false,
            );
        }
        if s.last_finished_ms.is_some()
            && let Some(path) = &s.agent_session_path
            && !exists(path)
        {
            add(
                Problem::ConversationGone,
                format!(
                    "its conversation file {} is gone, so its agent would start again on an \
                     empty conversation",
                    path.display()
                ),
                None,
                false,
            );
        }
    }
    out
}
