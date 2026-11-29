//! Copy mode drawn over its pane: plain text, the selection reversed, and
//! the cursor highlighted. The mode bar names the mode and its keys.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

use super::{fill, put};
use crate::copy::CopyState;

/// Draws `state` into the pane's rectangle.
pub fn draw(buf: &mut Buffer, rect: Rect, state: &CopyState) {
    fill(buf, rect, " ", Style::reset());
    let cursor_style = Style::new().bg(Color::Yellow).fg(Color::Black);
    let selected = Style::new().add_modifier(Modifier::REVERSED);
    for y in 0..rect.height {
        let row = state.top + usize::from(y);
        let Some(text) = state.lines.get(row) else {
            break;
        };
        let line = Rect {
            y: rect.y + y,
            height: 1,
            ..rect
        };
        let mut x = 0u16;
        for (col, c) in text.chars().enumerate() {
            let style = if state.cursor == (row, col) {
                cursor_style
            } else if state.selected(row, col) {
                selected
            } else {
                Style::new()
            };
            x = put(buf, line, x, c.encode_utf8(&mut [0; 4]), style);
        }
        if state.cursor.0 == row && text.is_empty() {
            put(buf, line, 0, " ", cursor_style);
        }
    }
}
