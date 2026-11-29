//! Agents that save no transcript of their conversation: a mark on each
//! one's row, and a sidebar button that gets them to save it.

use ratatui::style::Color;
use termada_proto::{Model, PaneId};

use crate::view::ClientView;

/// A row's mark while its agent saves no transcript.
pub fn mark(view: &ClientView, pane: PaneId) -> Option<(String, Color)> {
    view.model
        .session_in(pane)
        .filter(|s| s.not_saving)
        .map(|_| ("⚠ not saving".into(), view.palette.red))
}

/// The sidebar's button while any agent saves no transcript.
pub fn label(model: &Model) -> Option<String> {
    let n = model.not_saving().len();
    (n > 0).then(|| format!("⚠ {n} not saving"))
}
