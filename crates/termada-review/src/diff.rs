//! Git diffs parsed into the view model review panels draw.

use std::ops::Range;
use std::path::PathBuf;

use similar::{Algorithm, DiffTag, capture_diff_slices};
use termada_proto::{DiffFile, DiffLine, DiffView, FileStatus, Hunk, LineKind};

/// Lines longer than this many bytes get no word ranges.
pub const WORD_LIMIT: usize = 1000;

/// Parses `git diff` output made with `--no-color --no-renames
/// --src-prefix=a/ --dst-prefix=b/`. Never fails: lines it does not know
/// are skipped.
pub fn parse(diff: &[u8]) -> DiffView {
    let text = String::from_utf8_lossy(diff);
    let mut files: Vec<DiffFile> = Vec::new();
    // The next old and new line numbers in the current hunk.
    let (mut old, mut new) = (0u32, 0u32);
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            files.push(DiffFile {
                path: header_path(rest),
                status: FileStatus::Modified,
                binary: false,
                added: 0,
                removed: 0,
                also: false,
                hunks: Vec::new(),
                id: String::new(),
                withheld: None,
            });
            continue;
        }
        let Some(file) = files.last_mut() else {
            continue;
        };
        let in_hunk = !file.hunks.is_empty();
        if let Some(rest) = line.strip_prefix("@@ ") {
            let Some((ranges, header)) = rest.split_once(" @@") else {
                continue;
            };
            let mut parts = ranges.split(' ');
            old = start(parts.next(), '-');
            new = start(parts.next(), '+');
            file.hunks.push(Hunk {
                header: header.trim().to_owned(),
                lines: Vec::new(),
            });
        } else if !in_hunk {
            if line.starts_with("new file mode") {
                file.status = FileStatus::Added;
            } else if line.starts_with("deleted file mode") {
                file.status = FileStatus::Deleted;
            } else if line.starts_with("Binary files ") || line == "GIT binary patch" {
                file.binary = true;
            } else if let Some(path) = line.strip_prefix("+++ ").and_then(|n| side_path(n, "b/")) {
                file.path = path;
            } else if let Some(path) = line.strip_prefix("--- ").and_then(|n| side_path(n, "a/"))
                && file.status == FileStatus::Deleted
            {
                file.path = path;
            }
        } else if line.starts_with('\\') {
            if let Some(last) = file.hunks.last_mut().and_then(|h| h.lines.last_mut()) {
                last.no_newline = true;
            }
        } else if let Some(hunk) = file.hunks.last_mut() {
            let (kind, body) = match line.split_at_checked(1) {
                Some(("+", body)) => (LineKind::Added, body),
                Some(("-", body)) => (LineKind::Removed, body),
                Some((" ", body)) => (LineKind::Context, body),
                // An empty context line can lose its space.
                None => (LineKind::Context, ""),
                Some(_) => continue,
            };
            let (o, n) = match kind {
                LineKind::Context => (Some(old), Some(new)),
                LineKind::Added => (None, Some(new)),
                LineKind::Removed => (Some(old), None),
            };
            old += u32::from(o.is_some());
            new += u32::from(n.is_some());
            file.added += u32::from(kind == LineKind::Added);
            file.removed += u32::from(kind == LineKind::Removed);
            hunk.lines.push(DiffLine {
                kind,
                old: o,
                new: n,
                text: body.to_owned(),
                words: Vec::new(),
                no_newline: false,
            });
        }
    }
    for hunk in files.iter_mut().flat_map(|f| f.hunks.iter_mut()) {
        mark_words(&mut hunk.lines);
    }
    DiffView { files }
}

/// The path in a `diff --git a/<path> b/<path>` line; `+++` and `---`
/// lines correct it when present.
fn header_path(rest: &str) -> PathBuf {
    if let Some(path) = unquote(rest).and_then(|(_, new)| side_path(new.trim_start(), "b/")) {
        return path;
    }
    let half = rest.len() / 2;
    let path = rest
        .get(half + 1..)
        .and_then(|b| b.strip_prefix("b/"))
        .or_else(|| rest.strip_prefix("a/"))
        .unwrap_or(rest);
    PathBuf::from(path)
}

/// The path in a name as git writes it after `---` or `+++`, without its
/// `prefix`: C-quoted when it holds non-ASCII letters, quote marks or
/// control characters, and followed by a tab when it holds a space.
/// `None` for `/dev/null`.
fn side_path(name: &str, prefix: &str) -> Option<PathBuf> {
    let bytes = match unquote(name) {
        Some((bytes, _)) => bytes,
        None => name.strip_suffix('\t').unwrap_or(name).as_bytes().to_vec(),
    };
    let path = bytes.strip_prefix(prefix.as_bytes())?;
    Some(PathBuf::from(String::from_utf8_lossy(path).into_owned()))
}

/// A name git C-quoted, such as `"a/caf\303\251.txt"`: the bytes it stands
/// for, and the text after its closing quote.
fn unquote(text: &str) -> Option<(Vec<u8>, &str)> {
    let body = text.strip_prefix('"')?;
    let bytes = body.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        at += 1;
        match byte {
            b'"' => return Some((out, body.get(at..)?)),
            b'\\' => {
                let escaped = *bytes.get(at)?;
                at += 1;
                out.push(match escaped {
                    b'a' => 0x07,
                    b'b' => 0x08,
                    b't' => b'\t',
                    b'n' => b'\n',
                    b'v' => 0x0b,
                    b'f' => 0x0c,
                    b'r' => b'\r',
                    b'0'..=b'7' => {
                        let digits = bytes.get(at - 1..at + 2)?;
                        at += 2;
                        u8::from_str_radix(std::str::from_utf8(digits).ok()?, 8).ok()?
                    }
                    other => other,
                });
            }
            other => out.push(other),
        }
    }
    None
}

/// The start line of a hunk range such as `-12,4`.
fn start(range: Option<&str>, sign: char) -> u32 {
    range
        .and_then(|r| r.strip_prefix(sign))
        .and_then(|r| r.split(',').next())
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

/// Pairs each run of removed lines with the run of added lines after it,
/// line by line, and marks the words that differ in each pair.
fn mark_words(lines: &mut [DiffLine]) {
    let mut i = 0;
    while i < lines.len() {
        let removed = run(lines, i, LineKind::Removed);
        let added = run(lines, i + removed, LineKind::Added);
        for k in 0..removed.min(added) {
            let (a, b) = (i + k, i + removed + k);
            if lines[a].text.len() <= WORD_LIMIT && lines[b].text.len() <= WORD_LIMIT {
                let (old, new) = changed_words(&lines[a].text, &lines[b].text);
                lines[a].words = old;
                lines[b].words = new;
            }
        }
        i += (removed + added).max(1);
    }
}

/// How many lines of `kind` follow `from`.
fn run(lines: &[DiffLine], from: usize, kind: LineKind) -> usize {
    lines
        .get(from..)
        .map_or(0, |rest| rest.iter().take_while(|l| l.kind == kind).count())
}

/// Byte ranges in a line, as [`DiffLine::words`] holds them.
type Spans = Vec<(u32, u32)>;

/// Byte ranges of the tokens that differ between two lines, merged where
/// they touch.
fn changed_words(old: &str, new: &str) -> (Spans, Spans) {
    let (a, b) = (tokens(old), tokens(new));
    let texts = |t: &[Range<usize>], s: &str| -> Vec<String> {
        t.iter().map(|r| s[r.clone()].to_owned()).collect()
    };
    let ops = capture_diff_slices(Algorithm::Myers, &texts(&a, old), &texts(&b, new));
    let (mut out_old, mut out_new) = (Vec::new(), Vec::new());
    for op in ops {
        let (tag, o, n) = op.as_tag_tuple();
        if tag == DiffTag::Equal {
            continue;
        }
        push_span(&mut out_old, &a, o);
        push_span(&mut out_new, &b, n);
    }
    (out_old, out_new)
}

/// Adds the byte span of `tokens[range]` to `out`, joining it to the last
/// span when they touch.
fn push_span(out: &mut Spans, tokens: &[Range<usize>], range: Range<usize>) {
    let (Some(first), Some(last)) = (
        tokens.get(range.start),
        tokens.get(range.end.wrapping_sub(1)),
    ) else {
        return;
    };
    let span = (to_u32(first.start), to_u32(last.end));
    match out.last_mut() {
        Some(prev) if prev.1 == span.0 => prev.1 = span.1,
        _ => out.push(span),
    }
}

fn to_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Splits a line into runs of word characters, runs of spaces, and single
/// other characters.
fn tokens(line: &str) -> Vec<Range<usize>> {
    #[derive(PartialEq)]
    enum Class {
        Word,
        Space,
        Other,
    }
    let class = |c: char| {
        if c.is_alphanumeric() || c == '_' {
            Class::Word
        } else if c.is_whitespace() {
            Class::Space
        } else {
            Class::Other
        }
    };
    let mut out: Vec<Range<usize>> = Vec::new();
    let mut last: Option<Class> = None;
    for (i, c) in line.char_indices() {
        let k = class(c);
        let joins = k != Class::Other && last.as_ref() == Some(&k);
        match out.last_mut() {
            Some(prev) if joins => prev.end = i + c.len_utf8(),
            _ => out.push(i..i + c.len_utf8()),
        }
        last = Some(k);
    }
    out
}
