//! Finding text in panes: the smart-case rule copy mode and the
//! scrollback search share.

use serde::{Deserialize, Serialize};

use crate::PaneId;

/// One line of a pane's text that holds the query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextMatch {
    pub pane: PaneId,
    /// The line's row in the pane's text, history first, from 0.
    pub row: u32,
    /// The first match's character column.
    pub column: u32,
    pub line: String,
}

/// The character columns where `query` starts in `line`. All lower case
/// matches any case; a capital letter makes the match exact.
pub fn smart_matches(line: &str, query: &str) -> Vec<usize> {
    let exact = query.chars().any(char::is_uppercase);
    let fold = |c: char| {
        if exact {
            c
        } else {
            c.to_lowercase().next().unwrap_or(c)
        }
    };
    let query: Vec<char> = query.chars().map(fold).collect();
    if query.is_empty() {
        return Vec::new();
    }
    let line: Vec<char> = line.chars().map(fold).collect();
    (0..line.len().saturating_sub(query.len() - 1))
        .filter(|i| line[*i..].starts_with(&query))
        .collect()
}

/// The lines of `pane`'s `text` that hold `query`, at most `limit`, and
/// whether more were left out.
pub fn find_lines(pane: PaneId, text: &str, query: &str, limit: usize) -> (Vec<TextMatch>, bool) {
    let mut found = Vec::new();
    for (row, line) in text.split('\n').enumerate() {
        let Some(&column) = smart_matches(line, query).first() else {
            continue;
        };
        if found.len() == limit {
            return (found, true);
        }
        found.push(TextMatch {
            pane,
            row: u32::try_from(row).unwrap_or(u32::MAX),
            column: u32::try_from(column).unwrap_or(u32::MAX),
            line: line.trim_end().to_owned(),
        });
    }
    (found, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smart_case_columns() {
        assert_eq!(smart_matches("Needle and needle", "needle"), [0, 11]);
        assert_eq!(smart_matches("Needle and needle", "Needle"), [0]);
        assert_eq!(smart_matches("ééé needle", "needle"), [4]);
        assert_eq!(smart_matches("aaa", "aa"), [0, 1]);
        assert!(smart_matches("abc", "").is_empty());
        assert!(smart_matches("ab", "abc").is_empty());
    }

    #[test]
    fn lines_by_row_up_to_a_limit() {
        let pane = PaneId::new();
        let (found, more) = find_lines(pane, "x\nan Apple\nnone\napple pie  ", "apple", 5);
        let rows: Vec<(u32, u32, &str)> = found
            .iter()
            .map(|m| (m.row, m.column, m.line.as_str()))
            .collect();
        assert_eq!(rows, [(1, 3, "an Apple"), (3, 0, "apple pie")]);
        assert!(!more);
        let (found, more) = find_lines(pane, "apple\napple\napple", "apple", 2);
        assert_eq!((found.len(), more), (2, true));
    }
}
