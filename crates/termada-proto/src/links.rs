//! Links in pane text: URLs, and file paths with an optional line and
//! column. Pure.

use std::path::PathBuf;

/// Something a ctrl+click can open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    /// A web or file URL, opened by the host.
    Url(String),
    /// A file, opened in the editor at a line.
    Path {
        /// As written; relative paths are taken from the pane's folder.
        path: PathBuf,
        /// The line, when given.
        line: Option<u32>,
        /// The column, when given.
        col: Option<u32>,
    },
}

/// Characters that open a bracket or quote around a link.
const OPENERS: &[char] = &['(', '[', '{', '<', '"', '\'', '`'];
/// Characters that end a sentence or close a bracket after a link.
const CLOSERS: &[char] = &[
    '.', ',', ';', ':', '!', '?', ')', ']', '}', '>', '"', '\'', '`',
];
/// URL schemes a click opens.
const SCHEMES: &[&str] = &["http://", "https://", "file://"];

/// The link covering character `col` of `row`, if any: the run of
/// non-blank characters around it, without surrounding brackets and
/// trailing punctuation.
pub fn link_at(row: &str, col: usize) -> Option<Link> {
    let token = word_at(row, col)?;
    if SCHEMES.iter().any(|s| token.starts_with(s)) {
        return Some(Link::Url(token));
    }
    path_link(&token)
}

/// The run of non-blank characters around character `col` of `row`,
/// without surrounding brackets and trailing punctuation: what a click
/// there names, link or not.
pub fn word_at(row: &str, col: usize) -> Option<String> {
    let (start, end) = word_span(row, col)?;
    Some(row.chars().skip(start).take(end - start).collect())
}

/// The URL covering character `col` of `row`, with the first and last
/// characters it spans.
pub fn url_at(row: &str, col: usize) -> Option<(String, usize, usize)> {
    let (start, end) = word_span(row, col)?;
    let token: String = row.chars().skip(start).take(end - start).collect();
    SCHEMES
        .iter()
        .any(|s| token.starts_with(s))
        .then_some((token, start, end - 1))
}

/// Where [`word_at`]'s word starts and ends, in characters, end exclusive.
fn word_span(row: &str, col: usize) -> Option<(usize, usize)> {
    let chars: Vec<char> = row.chars().collect();
    if chars.get(col).is_none_or(|c| c.is_whitespace()) {
        return None;
    }
    let mut start = chars[..col]
        .iter()
        .rposition(|c| c.is_whitespace())
        .map_or(0, |i| i + 1);
    let mut end = chars[col..]
        .iter()
        .position(|c| c.is_whitespace())
        .map_or(chars.len(), |i| col + i);
    while start < end && OPENERS.contains(&chars[start]) {
        start += 1;
    }
    while end > start && CLOSERS.contains(&chars[end - 1]) {
        end -= 1;
    }
    if !(start..end).contains(&col) {
        return None;
    }
    Some((start, end))
}

/// `path[:line[:col]]`, when the path looks like a file: it has a folder
/// separator, or a name with an extension that starts with a letter.
fn path_link(token: &str) -> Option<Link> {
    let number = |s: &str| -> Option<(String, u32)> {
        let (head, tail) = s.rsplit_once(':')?;
        Some((head.to_owned(), tail.parse().ok()?))
    };
    let (path, line, col) = match number(token) {
        Some((head, last)) => match number(&head) {
            Some((path, line)) => (path, Some(line), Some(last)),
            None => (head, Some(last), None),
        },
        None => (token.to_owned(), None, None),
    };
    let has_extension = path.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty() && ext.starts_with(|c: char| c.is_ascii_alphabetic())
    });
    (!path.is_empty() && (path.contains('/') || has_extension)).then(|| Link::Path {
        path: path.into(),
        line,
        col,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(p: &str, line: Option<u32>, col: Option<u32>) -> Option<Link> {
        Some(Link::Path {
            path: p.into(),
            line,
            col,
        })
    }

    #[test]
    fn finds_urls_and_trims_punctuation() {
        let row = "see (https://example.com/a?b=1), then";
        let at = row.find("example").unwrap();
        assert_eq!(
            link_at(row, at),
            Some(Link::Url("https://example.com/a?b=1".into()))
        );
        assert_eq!(link_at(row, row.find("then").unwrap()), None);
        let row = "docs at http://x.dev/y.";
        assert_eq!(
            link_at(row, row.len() - 3),
            Some(Link::Url("http://x.dev/y".into()))
        );
        assert_eq!(
            link_at("file:///tmp/a.txt", 3),
            Some(Link::Url("file:///tmp/a.txt".into()))
        );
    }

    #[test]
    fn finds_path_line_col() {
        let row = "error: src/main.rs:42:7: expected item";
        let at = row.find("main").unwrap();
        assert_eq!(link_at(row, at), path("src/main.rs", Some(42), Some(7)));
        assert_eq!(link_at("  ./run.sh:3", 4), path("./run.sh", Some(3), None));
        assert_eq!(link_at("open lib.rs now", 6), path("lib.rs", None, None));
        assert_eq!(
            link_at("~/notes/todo.md", 2),
            path("~/notes/todo.md", None, None)
        );
    }

    #[test]
    fn ignores_plain_words() {
        for (row, col) in [
            ("hello world", 2),
            ("12:30 lunch", 1),
            ("", 0),
            ("a b", 1),
            ("v1.2", 1),
        ] {
            assert_eq!(link_at(row, col), None, "{row:?} at {col}");
        }
    }
}
