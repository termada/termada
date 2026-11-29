//! Getting agents that save no transcript to save their conversations:
//! the sidebar's `⚠ not saving` button asks first.

use termada_proto::{Command, PaneId};

use super::{After, Effect};
use crate::view::{ClientView, Confirmed, Prompt};

/// Asks before getting the agents that save no transcript to save their
/// conversations.
pub fn ask(view: &mut ClientView) -> Vec<Effect> {
    let all = view.model.not_saving();
    if all.is_empty() {
        return Vec::new();
    }
    let question = if all.len() == 1 {
        "Save this agent's conversation? Termada turns saving on in its \
         Claude Code settings, waits until it is idle, and has it compact \
         its conversation (/compact), which saves it as a summary. Then it \
         starts again on that, and the setting comes off."
            .to_owned()
    } else {
        format!(
            "Save the conversations of {} agents? Termada turns saving on in their \
             Claude Code settings, waits until each is idle, and has it \
             compact its conversation (/compact), which saves it as a \
             summary. Then each starts again on that, and the setting comes \
             off.",
            all.len(),
        )
    };
    view.prompt = Some(Prompt::Confirm {
        question,
        on_yes: Confirmed::SaveNotSaving(all),
    });
    Vec::new()
}

/// The effects that get `panes`' agents to save their conversations.
pub fn save(panes: Vec<PaneId>) -> Vec<Effect> {
    panes
        .into_iter()
        .map(|pane| Effect::Command(Command::SessionSave { pane }, After::Nothing))
        .collect()
}
