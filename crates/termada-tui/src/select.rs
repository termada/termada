//! Mouse selection over a pane's visible rows. Pure.

use termada_proto::{PaneId, Row};

use crate::view::PaneView;

/// A selection in a pane, in the pane's own cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub pane: PaneId,
    /// Where the drag began: (column, row).
    pub anchor: (u16, u16),
    /// Where it is now: (column, row).
    pub head: (u16, u16),
    /// True while the button is held.
    pub dragging: bool,
}

impl Selection {
    /// First and last cell in reading order.
    pub fn span(&self) -> ((u16, u16), (u16, u16)) {
        let key = |(col, row): (u16, u16)| (row, col);
        if key(self.anchor) <= key(self.head) {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    /// True when cell (`col`, `row`) is selected.
    pub fn contains(&self, col: u16, row: u16) -> bool {
        let ((sc, sr), (ec, er)) = self.span();
        (sr, sc) <= (row, col) && (row, col) <= (er, ec)
    }
}

/// The selected text, one line per row, trailing blanks trimmed.
pub fn text(screen: &PaneView, sel: &Selection) -> String {
    let ((sc, sr), (ec, er)) = sel.span();
    (sr..=er)
        .map(|y| {
            let Some(row) = screen.rows.get(usize::from(y)) else {
                return String::new();
            };
            let (text, starts) = row_text(row);
            let from = if y == sr { sc } else { 0 };
            let to = if y == er { ec } else { u16::MAX };
            text.chars()
                .zip(starts)
                .filter(|(_, at)| (from..=to).contains(at))
                .map(|(c, _)| c)
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub use termada_proto::screen_row_text as row_text;

/// Characters that belong to a word for a double-click.
fn word_char(c: char) -> bool {
    c.is_alphanumeric() || "-_./~:@".contains(c)
}

/// The columns of the word under `col`, inclusive.
pub fn word_at(row: &Row, col: u16) -> Option<(u16, u16)> {
    let (text, starts) = row_text(row);
    let chars: Vec<char> = text.chars().collect();
    let at = starts.iter().rposition(|s| *s <= col)?;
    if !word_char(chars[at]) {
        return None;
    }
    let first = chars[..at]
        .iter()
        .rposition(|c| !word_char(*c))
        .map_or(0, |i| i + 1);
    let last = chars[at..]
        .iter()
        .position(|c| !word_char(*c))
        .map_or(chars.len(), |i| at + i)
        - 1;
    let end = starts.get(last + 1).map_or(starts[last], |next| next - 1);
    Some((starts[first], end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use termada_proto::{Cell, Size};

    fn screen(lines: &[&str]) -> PaneView {
        let rows = lines
            .iter()
            .map(|l| {
                l.chars()
                    .map(|c| Cell {
                        text: c.to_string(),
                        width: 1,
                        style: Default::default(),
                    })
                    .collect()
            })
            .collect();
        PaneView {
            size: Size { cols: 20, rows: 3 },
            rows,
            ..Default::default()
        }
    }

    fn sel(anchor: (u16, u16), head: (u16, u16)) -> Selection {
        Selection {
            pane: PaneId::new(),
            anchor,
            head,
            dragging: false,
        }
    }

    #[test]
    fn selection_text_spans_rows() {
        let s = screen(&["first line   ", "second line", "third"]);
        // Dragged backwards: from row 2 col 2 up to row 0 col 6.
        assert_eq!(text(&s, &sel((2, 2), (6, 0))), "line\nsecond line\nthi");
        assert_eq!(text(&s, &sel((0, 1), (5, 1))), "second");
        assert!(sel((2, 2), (6, 0)).contains(0, 1));
        assert!(!sel((2, 2), (6, 0)).contains(3, 2));
    }

    #[test]
    fn word_under_the_click() {
        let s = screen(&["cargo test --workspace"]);
        assert_eq!(word_at(&s.rows[0], 8), Some((6, 9)));
        assert_eq!(word_at(&s.rows[0], 5), None);
    }
}
