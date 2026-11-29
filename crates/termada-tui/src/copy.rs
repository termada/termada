//! Copy mode: move over a pane's history with vi keys, select, and
//! yank. Pure: a key in, the new state and an outcome out.

use termada_proto::{KeyCode, KeyInput, Mods, PaneId};

/// A search typed with `/` or `?`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Search {
    /// What to find; all lower case matches any case.
    pub query: String,
    /// True for `?`, which searches up.
    pub backward: bool,
    /// True while keys type into the query.
    pub typing: bool,
}

/// Where copy mode opens from a search result: a row of the pane's text,
/// a character column, and the search to keep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Landing {
    /// The row, history then screen.
    pub row: usize,
    /// The character column of the match.
    pub column: usize,
    /// What was searched for.
    pub query: String,
}

/// Copy mode over one pane's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyState {
    pub pane: PaneId,
    /// History then screen, one string per row.
    pub lines: Vec<String>,
    /// Row and character column.
    pub cursor: (usize, usize),
    /// Where the selection started, while selecting.
    pub anchor: Option<(usize, usize)>,
    /// True when the selection covers whole lines (`V`).
    pub line_mode: bool,
    /// The first row shown.
    pub top: usize,
    /// Rows shown.
    pub height: usize,
    /// The last search, or the one being typed.
    pub search: Option<Search>,
}

/// What a key did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyOutcome {
    /// Still in copy mode.
    Stay,
    /// Leave copy mode.
    Exit,
    /// Copy this text to the clipboard and leave.
    Yank(String),
}

impl CopyState {
    /// Copy mode over `text` (rows split by newlines) shown `height` rows
    /// high, with the cursor on the last row that has text.
    pub fn new(pane: PaneId, text: &str, height: usize) -> Self {
        let lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
        let last = lines
            .iter()
            .rposition(|l| !l.trim().is_empty())
            .unwrap_or(0);
        let height = height.max(1);
        let mut state = Self {
            pane,
            top: lines.len().saturating_sub(height),
            lines,
            cursor: (last, 0),
            anchor: None,
            line_mode: false,
            height,
            search: None,
        };
        state.settle();
        state
    }

    fn chars(&self, row: usize) -> Vec<char> {
        self.lines
            .get(row)
            .map(|l| l.chars().collect())
            .unwrap_or_default()
    }

    fn len(&self, row: usize) -> usize {
        self.lines.get(row).map_or(0, |l| l.chars().count())
    }

    fn last_row(&self) -> usize {
        self.lines.len().saturating_sub(1)
    }

    /// The character at `p`; a line's end reads as a newline.
    fn at(&self, p: (usize, usize)) -> char {
        self.lines
            .get(p.0)
            .and_then(|l| l.chars().nth(p.1))
            .unwrap_or('\n')
    }

    fn next(&self, p: (usize, usize)) -> Option<(usize, usize)> {
        if p.1 < self.len(p.0) {
            Some((p.0, p.1 + 1))
        } else if p.0 < self.last_row() {
            Some((p.0 + 1, 0))
        } else {
            None
        }
    }

    fn prev(&self, p: (usize, usize)) -> Option<(usize, usize)> {
        if p.1 > 0 {
            Some((p.0, p.1 - 1))
        } else if p.0 > 0 {
            Some((p.0 - 1, self.len(p.0 - 1)))
        } else {
            None
        }
    }

    /// Shows `height` rows, keeping the cursor on screen.
    pub fn resize(&mut self, height: usize) {
        self.height = height.max(1);
        self.settle();
    }

    /// Puts the cursor on a search match and sets that search, for `n` and
    /// `N`. When the line is no longer at its row, because history moved
    /// since the search, the cursor goes to the nearest row that matches.
    pub fn land(&mut self, landing: &Landing) {
        let rows = self.lines.len();
        let near = (0..rows).flat_map(|d| [landing.row + d, landing.row.wrapping_sub(d)]);
        let found = near.filter(|r| *r < rows).find_map(|r| {
            let hits = termada_proto::smart_matches(&self.lines[r], &landing.query);
            let column = hits
                .into_iter()
                .min_by_key(|c| c.abs_diff(landing.column))?;
            Some((r, column))
        });
        self.cursor = found.unwrap_or((landing.row, landing.column));
        self.search = Some(Search {
            query: landing.query.clone(),
            backward: false,
            typing: false,
        });
        self.settle();
    }

    /// Keeps the cursor on a character and on screen.
    fn settle(&mut self) {
        self.cursor.0 = self.cursor.0.min(self.last_row());
        self.cursor.1 = self.cursor.1.min(self.len(self.cursor.0).saturating_sub(1));
        if self.cursor.0 < self.top {
            self.top = self.cursor.0;
        }
        if self.cursor.0 >= self.top + self.height {
            self.top = self.cursor.0 + 1 - self.height;
        }
        self.top = self.top.min(self.lines.len().saturating_sub(self.height));
    }

    fn word_forward(&self, big: bool) -> (usize, usize) {
        let mut p = self.cursor;
        let start = class(self.at(p), big);
        if start != Class::Space {
            while class(self.at(p), big) == start {
                match self.next(p) {
                    Some(n) => p = n,
                    None => return p,
                }
            }
        }
        while class(self.at(p), big) == Class::Space {
            match self.next(p) {
                Some(n) => p = n,
                None => return p,
            }
        }
        p
    }

    fn word_end(&self, big: bool) -> (usize, usize) {
        let Some(mut p) = self.next(self.cursor) else {
            return self.cursor;
        };
        while class(self.at(p), big) == Class::Space {
            match self.next(p) {
                Some(n) => p = n,
                None => return p,
            }
        }
        let c = class(self.at(p), big);
        while let Some(n) = self.next(p).filter(|n| class(self.at(*n), big) == c) {
            p = n;
        }
        p
    }

    fn word_back(&self, big: bool) -> (usize, usize) {
        let Some(mut p) = self.prev(self.cursor) else {
            return self.cursor;
        };
        while class(self.at(p), big) == Class::Space {
            match self.prev(p) {
                Some(n) => p = n,
                None => return p,
            }
        }
        let c = class(self.at(p), big);
        while let Some(n) = self.prev(p).filter(|n| class(self.at(*n), big) == c) {
            p = n;
        }
        p
    }

    /// The next blank row after (`down`) or before the cursor.
    fn paragraph(&self, down: bool) -> usize {
        let blank = |r: &usize| self.lines[*r].trim().is_empty();
        if down {
            (self.cursor.0 + 1..self.lines.len())
                .find(blank)
                .unwrap_or(self.last_row())
        } else {
            (0..self.cursor.0).rev().find(blank).unwrap_or(0)
        }
    }

    fn page(&mut self, rows: usize, down: bool) {
        if down {
            self.cursor.0 = (self.cursor.0 + rows).min(self.last_row());
            self.top += rows;
        } else {
            self.cursor.0 = self.cursor.0.saturating_sub(rows);
            self.top = self.top.saturating_sub(rows);
        }
    }

    /// Moves to the next match of the last search, up when `backward`.
    fn find(&mut self, backward: bool) {
        let Some(search) = &self.search else {
            return;
        };
        if search.query.is_empty() {
            return;
        }
        let matches = |row: usize| -> Vec<usize> {
            self.lines
                .get(row)
                .map(|line| termada_proto::smart_matches(line, &search.query))
                .unwrap_or_default()
        };
        let (row, col) = self.cursor;
        let rows = self.lines.len();
        let found = if backward {
            (0..=rows).find_map(|step| {
                let r = (row + rows - step % rows) % rows;
                let hits = matches(r);
                if step == 0 {
                    hits.into_iter().rev().find(|c| *c < col)
                } else if step == rows {
                    hits.into_iter().rev().find(|c| *c >= col)
                } else {
                    hits.last().copied()
                }
                .map(|c| (r, c))
            })
        } else {
            (0..=rows).find_map(|step| {
                let r = (row + step) % rows;
                let hits = matches(r);
                if step == 0 {
                    hits.into_iter().find(|c| *c > col)
                } else if step == rows {
                    hits.into_iter().find(|c| *c <= col)
                } else {
                    hits.first().copied()
                }
                .map(|c| (r, c))
            })
        };
        if let Some(p) = found {
            self.cursor = p;
        }
    }

    /// Where the last search stands, as the copy bar counts it: the
    /// 1-based number of the match at the cursor (0 when the cursor is on
    /// none) and how many there are. `None` without a search.
    pub fn match_status(&self) -> Option<(usize, usize)> {
        let query = &self.search.as_ref()?.query;
        if query.is_empty() {
            return None;
        }
        let all: Vec<(usize, usize)> = self
            .lines
            .iter()
            .enumerate()
            .flat_map(|(row, line)| {
                termada_proto::smart_matches(line, query)
                    .into_iter()
                    .map(move |col| (row, col))
            })
            .collect();
        let at = all
            .iter()
            .position(|m| *m == self.cursor)
            .map_or(0, |i| i + 1);
        Some((at, all.len()))
    }

    /// The selected text, else the cursor's line; trailing spaces go.
    pub fn selection(&self) -> String {
        let anchor = self.anchor.unwrap_or(self.cursor);
        let (start, end) = if anchor <= self.cursor {
            (anchor, self.cursor)
        } else {
            (self.cursor, anchor)
        };
        let whole = self.line_mode || self.anchor.is_none();
        (start.0..=end.0)
            .map(|row| {
                let chars = self.chars(row);
                let from = if whole || row != start.0 { 0 } else { start.1 };
                let to = if whole || row != end.0 {
                    chars.len()
                } else {
                    (end.1 + 1).min(chars.len())
                };
                chars
                    .get(from.min(to)..to)
                    .unwrap_or_default()
                    .iter()
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// True when `(row, col)` is selected.
    pub fn selected(&self, row: usize, col: usize) -> bool {
        let Some(anchor) = self.anchor else {
            return false;
        };
        let (start, end) = if anchor <= self.cursor {
            (anchor, self.cursor)
        } else {
            (self.cursor, anchor)
        };
        if self.line_mode {
            (start.0..=end.0).contains(&row)
        } else {
            (start..=end).contains(&(row, col))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Space,
    Word,
    Punct,
}

/// A character's class for word motions; `big` (W, B, E) joins
/// punctuation to words.
fn class(c: char, big: bool) -> Class {
    if c.is_whitespace() {
        Class::Space
    } else if big || c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Punct
    }
}

/// Handles one key in copy mode.
pub fn key(state: &mut CopyState, key: &KeyInput) -> CopyOutcome {
    if let Some(search) = state.search.as_mut().filter(|s| s.typing) {
        match key.code {
            KeyCode::Enter => {
                search.typing = false;
                let backward = search.backward;
                state.find(backward);
            }
            KeyCode::Esc => state.search = None,
            KeyCode::Backspace => {
                search.query.pop();
            }
            KeyCode::Char(c) if !key.mods.contains(Mods::CTRL) => search.query.push(c),
            _ => {}
        }
        state.settle();
        return CopyOutcome::Stay;
    }
    let ctrl = key.mods.contains(Mods::CTRL);
    let page = state.height;
    let half = (state.height / 2).max(1);
    match key.code {
        KeyCode::Char('b') if ctrl => state.page(page, false),
        KeyCode::Char('f') if ctrl => state.page(page, true),
        KeyCode::Char('u') if ctrl => state.page(half, false),
        KeyCode::Char('d') if ctrl => state.page(half, true),
        KeyCode::PageUp => state.page(page, false),
        KeyCode::PageDown => state.page(page, true),
        KeyCode::Char('q') | KeyCode::Esc => return CopyOutcome::Exit,
        KeyCode::Char('y') | KeyCode::Enter => return CopyOutcome::Yank(state.selection()),
        KeyCode::Char('v' | ' ') => {
            state.anchor = match state.anchor {
                Some(_) if !state.line_mode => None,
                _ => Some(state.cursor),
            };
            state.line_mode = false;
        }
        KeyCode::Char('V') => {
            state.anchor = match state.anchor {
                Some(_) if state.line_mode => None,
                _ => Some(state.cursor),
            };
            state.line_mode = state.anchor.is_some();
        }
        KeyCode::Char('h') | KeyCode::Left => state.cursor.1 = state.cursor.1.saturating_sub(1),
        KeyCode::Char('l') | KeyCode::Right => state.cursor.1 += 1,
        KeyCode::Char('j') | KeyCode::Down => state.cursor.0 += 1,
        KeyCode::Char('k') | KeyCode::Up => state.cursor.0 = state.cursor.0.saturating_sub(1),
        KeyCode::Char('g') => state.cursor = (0, 0),
        KeyCode::Char('G') => state.cursor = (state.last_row(), 0),
        KeyCode::Char('0') | KeyCode::Home => state.cursor.1 = 0,
        KeyCode::Char('$') | KeyCode::End => state.cursor.1 = usize::MAX,
        KeyCode::Char('^') => {
            state.cursor.1 = state
                .chars(state.cursor.0)
                .iter()
                .position(|c| !c.is_whitespace())
                .unwrap_or(0);
        }
        KeyCode::Char(c @ ('w' | 'W')) => state.cursor = state.word_forward(c == 'W'),
        KeyCode::Char(c @ ('b' | 'B')) => state.cursor = state.word_back(c == 'B'),
        KeyCode::Char(c @ ('e' | 'E')) => state.cursor = state.word_end(c == 'E'),
        KeyCode::Char('}') => state.cursor = (state.paragraph(true), 0),
        KeyCode::Char('{') => state.cursor = (state.paragraph(false), 0),
        KeyCode::Char(c @ ('/' | '?')) => {
            state.search = Some(Search {
                query: String::new(),
                backward: c == '?',
                typing: true,
            });
        }
        KeyCode::Char(c @ ('n' | 'N')) => {
            if let Some(backward) = state.search.as_ref().map(|s| s.backward) {
                state.find(backward != (c == 'N'));
            }
        }
        _ => {}
    }
    state.settle();
    CopyOutcome::Stay
}

#[cfg(test)]
mod tests {
    use termada_proto::{KeyCode, KeyInput, Mods, PaneId};

    use super::*;

    fn state(lines: &[&str], height: usize) -> CopyState {
        CopyState::new(PaneId::new(), &lines.join("\n"), height)
    }

    fn press(s: &mut CopyState, keys: &str) -> CopyOutcome {
        let mut out = CopyOutcome::Stay;
        for c in keys.chars() {
            let code = match c {
                '\n' => KeyCode::Enter,
                '\x1b' => KeyCode::Esc,
                c => KeyCode::Char(c),
            };
            out = key(s, &KeyInput::press(code));
        }
        out
    }

    fn ctrl(s: &mut CopyState, c: char) {
        key(s, &KeyInput::new(KeyCode::Char(c), Mods::CTRL));
    }

    #[test]
    fn motions_match_herdr() {
        let mut s = state(&["hello world foo.bar", "  second line", "", "last"], 10);
        s.cursor = (0, 0);
        press(&mut s, "w");
        assert_eq!(s.cursor, (0, 6));
        press(&mut s, "w");
        assert_eq!(s.cursor, (0, 12));
        press(&mut s, "w");
        assert_eq!(s.cursor, (0, 15), "punctuation is its own word");
        press(&mut s, "w");
        assert_eq!(s.cursor, (0, 16));
        press(&mut s, "w");
        assert_eq!(s.cursor, (1, 2), "w crosses lines");
        press(&mut s, "b");
        assert_eq!(s.cursor, (0, 16));
        s.cursor = (0, 12);
        press(&mut s, "W");
        assert_eq!(s.cursor, (1, 2), "W skips punctuation inside a WORD");
        press(&mut s, "B");
        assert_eq!(s.cursor, (0, 12));
        s.cursor = (0, 0);
        press(&mut s, "e");
        assert_eq!(s.cursor, (0, 4));
        press(&mut s, "E");
        assert_eq!(s.cursor, (0, 10));
        press(&mut s, "$");
        assert_eq!(s.cursor, (0, 18));
        press(&mut s, "0");
        assert_eq!(s.cursor, (0, 0));
        press(&mut s, "j^");
        assert_eq!(s.cursor, (1, 2));
        press(&mut s, "G");
        assert_eq!(s.cursor, (3, 0));
        press(&mut s, "g");
        assert_eq!(s.cursor, (0, 0));
        press(&mut s, "}");
        assert_eq!(s.cursor, (2, 0), "}} stops at the blank line");
        press(&mut s, "{");
        assert_eq!(s.cursor, (0, 0));
        press(&mut s, "jjl");
        assert_eq!(s.cursor, (2, 0), "l stays on an empty line");
    }

    #[test]
    fn search_forward_and_back_wraps() {
        let mut s = state(&["alpha", "beta", "alpha beta", "gamma"], 10);
        s.cursor = (3, 0);
        press(&mut s, "/alpha\n");
        assert_eq!(s.cursor, (0, 0), "wraps past the end");
        press(&mut s, "n");
        assert_eq!(s.cursor, (2, 0));
        press(&mut s, "n");
        assert_eq!(s.cursor, (0, 0));
        press(&mut s, "?beta\n");
        assert_eq!(s.cursor, (2, 6), "backward wraps past the start");
        press(&mut s, "n");
        assert_eq!(s.cursor, (1, 0));
        press(&mut s, "N");
        assert_eq!(s.cursor, (2, 6), "N reverses");
    }

    #[test]
    fn smart_case_search() {
        let mut s = state(&["Foo", "foo", "FOO"], 10);
        s.cursor = (0, 0);
        press(&mut s, "/foo\n");
        assert_eq!(s.cursor, (1, 0), "lower case matches any case");
        press(&mut s, "n");
        assert_eq!(s.cursor, (2, 0));
        press(&mut s, "/Foo\n");
        assert_eq!(s.cursor, (0, 0), "a capital makes it exact");
        press(&mut s, "n");
        assert_eq!(s.cursor, (0, 0));
    }

    #[test]
    fn line_select_yanks_whole_lines() {
        let mut s = state(&["one  ", "two", "three"], 10);
        s.cursor = (0, 2);
        assert_eq!(press(&mut s, "Vjy"), CopyOutcome::Yank("one\ntwo".into()));
    }

    #[test]
    fn yank_joins_lines_with_newlines_and_trims_trailing_spaces() {
        let mut s = state(&["abc   ", "def"], 10);
        s.cursor = (0, 1);
        assert_eq!(press(&mut s, "vj\n"), CopyOutcome::Yank("bc\nde".into()));
        let mut s = state(&["abc"], 10);
        assert_eq!(press(&mut s, "q"), CopyOutcome::Exit);
        let mut s = state(&["abc"], 10);
        assert_eq!(press(&mut s, "\x1b"), CopyOutcome::Exit);
    }

    #[test]
    fn cursor_stays_visible_when_paging() {
        let lines: Vec<String> = (1..=100).map(|n| n.to_string()).collect();
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let mut s = state(&refs, 10);
        let visible = |s: &CopyState| s.top <= s.cursor.0 && s.cursor.0 < s.top + s.height;
        assert_eq!((s.cursor.0, s.top), (99, 90), "starts at the bottom");
        ctrl(&mut s, 'b');
        assert_eq!(s.cursor.0, 89);
        assert!(visible(&s));
        press(&mut s, "g");
        assert_eq!(s.top, 0);
        ctrl(&mut s, 'f');
        ctrl(&mut s, 'f');
        assert_eq!(s.cursor.0, 20);
        assert!(visible(&s));
        ctrl(&mut s, 'd');
        assert_eq!(s.cursor.0, 25);
        assert!(visible(&s));
        ctrl(&mut s, 'u');
        assert_eq!(s.cursor.0, 20);
        assert!(visible(&s));
        for _ in 0..20 {
            ctrl(&mut s, 'f');
            assert!(visible(&s));
        }
        assert_eq!(s.cursor.0, 99);
    }
}
