//! The build notice at the sidebar's foot, over its quick actions.

use super::*;
use crate::view::UpdateStage;

/// What the notice's button says, when there is something to do here.
pub(super) fn action(view: &ClientView) -> Option<&'static str> {
    (view.update.as_ref()?.stage == UpdateStage::Available).then_some(" Update now ")
}

/// The notice's words, wrapped to a sidebar `width` wide.
pub(super) fn text(view: &ClientView, width: u16) -> Vec<String> {
    let room = width.saturating_sub(TEXT_COL + 1);
    view.update
        .as_ref()
        .map_or_else(Vec::new, |u| crate::draw::panel::wrap_text(&u.text, room))
}

/// Its lines in the sidebar at `area`. Its button, the last, always shows.
pub(super) fn lines(view: &ClientView, area: Rect) -> Vec<Line> {
    let button = action(view).map(|_| Line::UpdateButton);
    let most = usize::from(area.height / 3).saturating_sub(usize::from(button.is_some()));
    let said = text(view, content_width(view, area.width)).len().min(most);
    (0..said)
        .map(|part| Line::Update { part })
        .chain(button)
        .collect()
}

/// Draws line `part` of the notice.
pub(super) fn draw(buf: &mut Buffer, at: Rect, view: &ClientView, part: usize) {
    let p = view.palette;
    let Some(update) = &view.update else {
        return;
    };
    if part == 0 {
        let (mark, colour) = match update.stage {
            UpdateStage::Available => ("↑", p.green),
            UpdateStage::Updating => (crate::draw::bell::spinner(view.now_ms), p.accent),
            UpdateStage::Updated => ("✓", p.green),
            UpdateStage::Differs => ("↑", p.yellow),
        };
        put(buf, at, 1, mark, Style::new().fg(colour));
    }
    if let Some(line) = text(view, at.width).get(part) {
        put(buf, at, TEXT_COL, line, Style::new().fg(p.subtext0));
    }
}

/// The column its words and its button start at.
pub(super) const TEXT_COL: u16 = 3;
