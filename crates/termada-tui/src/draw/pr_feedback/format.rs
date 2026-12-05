//! Pure GitHub-style comment formatting for the PR feedback overlay.
//!
//! Strips HTML comments (`<!-- ... -->`) and wrapper markup outside code
//! blocks, collapses `<details>` sections into `▸ <summary>` unless expanded,
//! places inline diff hunks above the comment text, and renders lightweight
//! inline Markdown (`**bold**`, `` `code` ``, `[label](url)`, headings, quotes).

use std::path::Path;

use ratatui::style::{Modifier, Style};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::navigator::age;
use crate::theme::Palette;
use crate::view::{FeedbackItem, FeedbackKind};

/// One styled detail line: a sequence of `(text, style)` spans.
pub(super) type StyledLine = Vec<(String, Style)>;

/// Known HTML tag names stripped from prose outside code spans and fences
/// (preserves Rust generics like `Vec<String>`). Kept sorted for binary search.
#[rustfmt::skip]
const HTML_TAGS: &[&str] = &[
    "a", "b", "blockquote", "br", "code", "dd", "del", "details", "div", "dl",
    "dt", "em", "h1", "h2", "h3", "h4", "h5", "h6", "hr", "i", "img", "ins",
    "li", "ol", "p", "picture", "pre", "s", "source", "span", "strong", "sub",
    "summary", "sup", "table", "tbody", "td", "th", "thead", "tr", "u", "ul",
];

/// Block tags whose closing tag introduces a line break. Kept sorted.
#[rustfmt::skip]
const BLOCK_BREAK_TAGS: &[&str] = &[
    "blockquote", "br", "dd", "details", "div", "dl", "dt", "h1", "h2", "h3",
    "h4", "h5", "h6", "hr", "li", "ol", "p", "summary", "table", "tr", "ul",
];

/// Sentinel prefix for a collapsed or expanded `<details>` summary line.
const DETAILS_COLLAPSED: &str = "\x1eC:";
const DETAILS_EXPANDED: &str = "\x1eE:";

pub(super) fn detail_heading(item: &FeedbackItem, narrow: bool) -> String {
    match &item.kind {
        FeedbackKind::Check { name } => format!("Check: {name}"),
        FeedbackKind::Inline {
            author, path, line, ..
        } => format!("@{author} · {}", format_loc(path, *line, narrow)),
        FeedbackKind::Conversation { author, automated } => {
            if *automated {
                format!("@{author} · bot")
            } else {
                format!("@{author} · comment")
            }
        }
    }
}

pub(super) fn format_loc(path: &Path, line: Option<u32>, narrow: bool) -> String {
    let display = if narrow {
        path.file_name()
            .and_then(|n| n.to_str())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| path.to_string_lossy().into_owned())
    } else {
        path.to_string_lossy().into_owned()
    };
    match line {
        Some(n) => format!("{display}:{n}"),
        None => display,
    }
}

/// Cleaned one-line summary of a comment body for list rows (with raw markdown
/// syntax and HTML boilerplate stripped).
pub(super) fn single_line(body: &str) -> String {
    let cleaned = prepare_markdown(body, false);
    let mut parts = Vec::new();
    for line in cleaned.lines() {
        let line = line
            .strip_prefix(DETAILS_COLLAPSED)
            .or_else(|| line.strip_prefix(DETAILS_EXPANDED))
            .unwrap_or(line);
        let stripped = strip_inline_md(line);
        let t = stripped.trim().trim_start_matches('#').trim();
        if !t.is_empty() {
            parts.push(t.to_owned());
        }
    }
    parts
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Renders the scrollable styled detail lines for one feedback item.
pub(super) fn detail_lines(
    item: &FeedbackItem,
    now_ms: i64,
    width: usize,
    expand_details: bool,
    p: &Palette,
) -> Vec<StyledLine> {
    let width = width.max(8);
    let bg = Style::new().bg(p.panel_bg);
    let text = bg.fg(p.text);
    let bold = text.add_modifier(Modifier::BOLD);
    let dim = bg.fg(p.overlay0);
    let code_bg = Style::new().bg(p.surface0);
    let mut out: Vec<StyledLine> = Vec::new();

    // Optional metadata line.
    let mut meta = Vec::new();
    if item.at_ms > 0 {
        meta.push(age(now_ms, item.at_ms));
    }
    match &item.kind {
        FeedbackKind::Inline {
            resolved, outdated, ..
        } => {
            if *resolved {
                meta.push("resolved".to_owned());
            }
            if *outdated {
                meta.push("outdated".to_owned());
            }
        }
        FeedbackKind::Conversation {
            automated: true, ..
        } => meta.push("automated".to_owned()),
        _ => {}
    }
    if !meta.is_empty() {
        out.push(vec![(meta.join(" · "), dim)]);
    }

    // Inline diff hunk on top (like GitHub's inline review box) so the reader
    // sees the code context before the review comment.
    if let FeedbackKind::Inline { hunk, .. } = &item.kind
        && !hunk.is_empty()
    {
        for line in hunk {
            let style = diff_line_style(line, code_bg, p);
            for wrapped in wrap_hard(line, width) {
                out.push(vec![(wrapped, style)]);
            }
        }
        out.push(Vec::new());
    }

    // Cleaned and styled comment body.
    let prepared = prepare_markdown(&item.body, expand_details);
    let mut in_fence = false;
    let mut is_diff_fence = false;
    for raw_line in prepared.lines() {
        let trimmed = raw_line.trim();
        if let Some(rest) = trimmed.strip_prefix("```") {
            in_fence = !in_fence;
            is_diff_fence = in_fence && matches!(rest.trim(), "diff" | "suggestion");
            continue;
        }
        if in_fence {
            let style = if is_diff_fence {
                diff_line_style(raw_line, code_bg, p)
            } else {
                code_bg.fg(p.subtext0)
            };
            for wrapped in wrap_hard(raw_line, width) {
                out.push(vec![(wrapped, style)]);
            }
            continue;
        }
        if let Some(summary) = raw_line.strip_prefix(DETAILS_COLLAPSED) {
            let label = summary.trim();
            let title = if label.is_empty() { "Details" } else { label };
            let spans = vec![
                ("▸ ".to_owned(), bg.fg(p.accent)),
                (title.to_owned(), bg.fg(p.subtext0)),
                ("  (e to expand)".to_owned(), dim),
            ];
            out.extend(wrap_spans(spans, width));
            continue;
        }
        if let Some(summary) = raw_line.strip_prefix(DETAILS_EXPANDED) {
            let label = summary.trim();
            let title = if label.is_empty() { "Details" } else { label };
            let spans = vec![
                ("▾ ".to_owned(), bg.fg(p.accent)),
                (title.to_owned(), bg.fg(p.subtext0)),
                ("  (e to collapse)".to_owned(), dim),
            ];
            out.extend(wrap_spans(spans, width));
            continue;
        }
        if trimmed.is_empty() {
            if out.last().is_some_and(|l| !l.is_empty()) {
                out.push(Vec::new());
            }
            continue;
        }
        if let Some(heading) = strip_heading(trimmed) {
            let spans = parse_inline_md(heading, bold, p);
            out.extend(wrap_spans(spans, width));
            continue;
        }
        if let Some(quoted) = trimmed.strip_prefix('>') {
            let mut spans = vec![("│ ".to_owned(), dim)];
            spans.extend(parse_inline_md(quoted.trim_start(), bg.fg(p.subtext0), p));
            out.extend(wrap_spans(spans, width));
            continue;
        }
        let spans = parse_inline_md(trimmed, text, p);
        out.extend(wrap_spans(spans, width));
    }

    if let FeedbackKind::Check { .. } = item.kind
        && let Some(url) = &item.url
    {
        out.push(Vec::new());
        for wrapped in wrap_hard(url, width) {
            out.push(vec![(wrapped, bg.fg(p.blue))]);
        }
    }

    out
}

fn diff_line_style(line: &str, base: Style, p: &Palette) -> Style {
    if line.starts_with('+') {
        base.fg(p.green)
    } else if line.starts_with('-') {
        base.fg(p.red)
    } else if line.starts_with("@@") {
        base.fg(p.overlay0)
    } else {
        base.fg(p.subtext0)
    }
}

fn strip_heading(line: &str) -> Option<&str> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) && line.as_bytes().get(hashes) == Some(&b' ') {
        Some(line[hashes + 1..].trim())
    } else {
        None
    }
}

/// Strips HTML comments (`<!-- ... -->`) and wrapper tags outside code blocks,
/// collapsing `<details>` blocks into sentinel summary lines unless `expand`
/// is true.
pub(super) fn prepare_markdown(input: &str, expand: bool) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_fence = false;
    let mut in_comment = false;
    let mut in_inline_code = false;
    let mut details_depth: usize = 0;
    let mut in_summary = false;
    let mut summary_buf = String::new();

    for raw_line in input.lines() {
        let trimmed = raw_line.trim_start();
        if !in_comment && trimmed.starts_with("```") {
            in_fence = !in_fence;
            in_inline_code = false;
            if details_depth == 0 || expand {
                out.push_str(raw_line);
                out.push('\n');
            }
            continue;
        }
        if in_fence {
            if details_depth == 0 || expand {
                out.push_str(raw_line);
                out.push('\n');
            }
            continue;
        }
        let mut st = ProseState {
            in_comment: &mut in_comment,
            in_inline_code: &mut in_inline_code,
            details_depth: &mut details_depth,
            in_summary: &mut in_summary,
            summary_buf: &mut summary_buf,
            expand,
        };
        process_prose_line(raw_line, &mut st, &mut out);
        if in_summary {
            summary_buf.push(' ');
        } else if details_depth == 0 || expand {
            out.push('\n');
        }
    }

    collapse_blank_lines(&out)
}

struct ProseState<'a> {
    in_comment: &'a mut bool,
    in_inline_code: &'a mut bool,
    details_depth: &'a mut usize,
    in_summary: &'a mut bool,
    summary_buf: &'a mut String,
    expand: bool,
}

fn process_prose_line(line: &str, st: &mut ProseState<'_>, out: &mut String) {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if *st.in_comment {
            if let Some(end) = line[i..].find("-->") {
                i += end + 3;
                *st.in_comment = false;
            } else {
                return;
            }
            continue;
        }
        if bytes[i] == b'`' {
            *st.in_inline_code = !*st.in_inline_code;
            emit_str("`", st, out);
            i += 1;
            continue;
        }
        if !*st.in_inline_code {
            if line[i..].starts_with("<!--") {
                *st.in_comment = true;
                i += 4;
                continue;
            }
            if bytes[i] == b'<'
                && let Some(tag) = parse_html_tag(&line[i..])
            {
                handle_tag(&tag, st, out);
                i += tag.consumed;
                continue;
            }
            if bytes[i] == b'&'
                && let Some((consumed, decoded)) = decode_entity(&line[i..])
            {
                emit_str(decoded, st, out);
                i += consumed;
                continue;
            }
        }
        let ch = line[i..].chars().next().unwrap_or(' ');
        if *st.in_summary {
            st.summary_buf.push(ch);
        } else if *st.details_depth == 0 || st.expand {
            out.push(ch);
        }
        i += ch.len_utf8();
    }
}

fn emit_str(s: &str, st: &mut ProseState<'_>, out: &mut String) {
    if *st.in_summary {
        st.summary_buf.push_str(s);
    } else if *st.details_depth == 0 || st.expand {
        out.push_str(s);
    }
}

fn handle_tag(tag: &ParsedTag, st: &mut ProseState<'_>, out: &mut String) {
    match (tag.name.as_str(), tag.closing) {
        ("details", false) => {
            *st.details_depth += 1;
            if *st.details_depth == 1 {
                st.summary_buf.clear();
            }
        }
        ("details", true) => {
            if *st.details_depth == 1 && !st.summary_buf.is_empty() {
                flush_summary(st, out);
            }
            *st.details_depth = st.details_depth.saturating_sub(1);
            *st.in_summary = false;
        }
        ("summary", false) if *st.details_depth == 1 => {
            *st.in_summary = true;
            st.summary_buf.clear();
        }
        ("summary", true) if *st.details_depth == 1 => {
            *st.in_summary = false;
            flush_summary(st, out);
        }
        _ => emit_str(tag.replacement, st, out),
    }
}

fn flush_summary(st: &mut ProseState<'_>, out: &mut String) {
    let title = strip_inline_md(st.summary_buf.trim())
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    st.summary_buf.clear();
    let prefix = if st.expand {
        DETAILS_EXPANDED
    } else {
        DETAILS_COLLAPSED
    };
    if !out.ends_with('\n') && !out.is_empty() {
        out.push('\n');
    }
    out.push_str(prefix);
    out.push_str(&title);
    out.push('\n');
}

fn collapse_blank_lines(text: &str) -> String {
    let mut lines: Vec<&str> = Vec::new();
    let mut prev_blank = true;
    for line in text.lines() {
        let trimmed = line.trim_end();
        if trimmed.trim().is_empty() {
            if !prev_blank {
                lines.push("");
                prev_blank = true;
            }
        } else {
            lines.push(trimmed);
            prev_blank = false;
        }
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

struct ParsedTag {
    name: String,
    closing: bool,
    consumed: usize,
    replacement: &'static str,
}

fn parse_html_tag(s: &str) -> Option<ParsedTag> {
    let rest = s.strip_prefix('<')?;
    let (closing, after_slash) = match rest.strip_prefix('/') {
        Some(r) => (true, r),
        None => (false, rest),
    };
    let name_len = after_slash
        .bytes()
        .take_while(u8::is_ascii_alphanumeric)
        .count();
    if name_len == 0 {
        return None;
    }
    let name = &after_slash[..name_len];
    let after_name = &after_slash[name_len..];
    let next = after_name.as_bytes().first().copied()?;
    if !matches!(next, b'>' | b'/' | b' ' | b'\t') {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    if HTML_TAGS.binary_search(&lower.as_str()).is_err() {
        return None;
    }
    let mut quote: Option<u8> = None;
    let mut close_idx = None;
    for (idx, b) in after_name.bytes().enumerate() {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            close_idx = Some(idx);
            break;
        }
    }
    let close_idx = close_idx?;
    let consumed = 1 + usize::from(closing) + name_len + close_idx + 1;
    let replacement = if !closing && lower == "li" {
        "\n- "
    } else if lower == "br"
        || lower == "hr"
        || (closing && BLOCK_BREAK_TAGS.binary_search(&lower.as_str()).is_ok())
    {
        "\n"
    } else {
        ""
    };
    Some(ParsedTag {
        name: lower,
        closing,
        consumed,
        replacement,
    })
}

fn decode_entity(s: &str) -> Option<(usize, &'static str)> {
    for (entity, decoded) in [
        ("&amp;", "&"),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&apos;", "'"),
        ("&nbsp;", " "),
    ] {
        if s.starts_with(entity) {
            return Some((entity.len(), decoded));
        }
    }
    None
}

/// Parses inline Markdown (`**bold**`, `` `code` ``, `[label](url)`) into
/// styled spans.
fn parse_inline_md(line: &str, base: Style, p: &Palette) -> StyledLine {
    let bold_style = base.add_modifier(Modifier::BOLD);
    let code_style = Style::new().fg(p.blue).bg(p.surface0);
    let link_style = base.fg(p.blue);
    inline_tokens(line)
        .into_iter()
        .map(|(kind, text)| {
            let style = match kind {
                InlineKind::Plain => base,
                InlineKind::Bold => bold_style,
                InlineKind::Code => code_style,
                InlineKind::Link => link_style,
            };
            (text, style)
        })
        .collect()
}

fn strip_inline_md(s: &str) -> String {
    inline_tokens(s).into_iter().map(|(_, t)| t).collect()
}

#[derive(Clone, Copy)]
enum InlineKind {
    Plain,
    Bold,
    Code,
    Link,
}

fn inline_tokens(line: &str) -> Vec<(InlineKind, String)> {
    let mut out = Vec::new();
    let mut buf = String::new();
    let bytes = line.as_bytes();
    let mut i = 0;

    let flush = |buf: &mut String, out: &mut Vec<(InlineKind, String)>| {
        if !buf.is_empty() {
            out.push((InlineKind::Plain, std::mem::take(buf)));
        }
    };

    while i < bytes.len() {
        if bytes[i] == b'`'
            && let Some(end) = line[i + 1..].find('`')
        {
            flush(&mut buf, &mut out);
            let inner = &line[i + 1..i + 1 + end];
            if !inner.is_empty() {
                out.push((InlineKind::Code, inner.to_owned()));
            }
            i += end + 2;
            continue;
        }
        if line[i..].starts_with("**")
            && let Some(end) = line[i + 2..].find("**")
        {
            flush(&mut buf, &mut out);
            let inner = line[i + 2..i + 2 + end].trim();
            if !inner.is_empty() {
                out.push((InlineKind::Bold, inner.to_owned()));
            }
            i += end + 4;
            continue;
        }
        if bytes[i] == b'['
            && let Some((label, consumed)) = parse_md_link(&line[i..])
        {
            flush(&mut buf, &mut out);
            out.push((InlineKind::Link, label.to_owned()));
            i += consumed;
            continue;
        }
        let ch = line[i..].chars().next().unwrap_or(' ');
        buf.push(ch);
        i += ch.len_utf8();
    }
    flush(&mut buf, &mut out);
    out
}

fn parse_md_link(s: &str) -> Option<(&str, usize)> {
    let rest = s.strip_prefix('[')?;
    let close_bracket = rest.find("](")?;
    let label = &rest[..close_bracket];
    let after = &rest[close_bracket + 2..];
    let close_paren = after.find(')')?;
    if label.is_empty() {
        return None;
    }
    Some((label, 1 + close_bracket + 2 + close_paren + 1))
}

/// Word-wraps a single logical line of styled spans to `width` display columns.
fn wrap_spans(spans: StyledLine, width: usize) -> Vec<StyledLine> {
    let mut lines: Vec<StyledLine> = Vec::new();
    let mut cur: StyledLine = Vec::new();
    let mut used = 0usize;

    let push_seg = |cur: &mut StyledLine, seg: String, style: Style| {
        if seg.is_empty() {
            return;
        }
        if let Some((last, last_style)) = cur.last_mut()
            && *last_style == style
        {
            last.push_str(&seg);
        } else {
            cur.push((seg, style));
        }
    };

    for (text, style) in spans {
        for chunk in split_preserving_spaces(&text) {
            let cw = chunk.width();
            let is_space = chunk.chars().all(char::is_whitespace);
            if is_space && used == 0 {
                continue;
            }
            if cw > width && !is_space {
                if !cur.is_empty() {
                    lines.push(std::mem::take(&mut cur));
                    used = 0;
                }
                for part in wrap_hard(chunk, width) {
                    let pw = part.width();
                    push_seg(&mut cur, part, style);
                    used = pw;
                    if used >= width {
                        lines.push(std::mem::take(&mut cur));
                        used = 0;
                    }
                }
                continue;
            }
            if used > 0 && used + cw > width {
                lines.push(std::mem::take(&mut cur));
                used = 0;
                if is_space {
                    continue;
                }
            }
            push_seg(&mut cur, chunk.to_owned(), style);
            used += cw;
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

fn split_preserving_spaces(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut prev_ws: Option<bool> = None;
    for (idx, ch) in text.char_indices() {
        let ws = ch.is_whitespace();
        if prev_ws.is_some_and(|p| p != ws) {
            out.push(&text[start..idx]);
            start = idx;
        }
        prev_ws = Some(ws);
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// Hard-wraps a single line at `width` display columns (for code blocks and
/// overlong URLs).
fn wrap_hard(text: &str, width: usize) -> Vec<String> {
    if text.is_empty() {
        return vec![String::new()];
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let cw = ch.width().unwrap_or(0);
        if used + cw > width && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
            used = 0;
        }
        cur.push(ch);
        used += cw;
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_collapse_by_default_and_expand_on_request_preserving_code() {
        let raw = "\
<!-- bot-marker -->
**<picture><img src=\"https://example.com/icon.svg\"></picture> Minor** · Check `Vec<String>`

<details>
<summary><a href=\"https://example.com/issue/1\">Prompt to fix issue</a></summary>
<p>Hidden details body &amp; instructions.</p>
</details>
```rust
fn parse() -> Option<Vec<String>> { None }
```";
        let collapsed = prepare_markdown(raw, false);
        assert!(!collapsed.contains("bot-marker"), "{collapsed}");
        assert!(collapsed.contains("Minor"), "{collapsed}");
        assert!(collapsed.contains("`Vec<String>`"), "{collapsed}");
        assert!(
            collapsed.contains(&format!("{DETAILS_COLLAPSED}Prompt to fix issue")),
            "{collapsed}"
        );
        assert!(
            !collapsed.contains("Hidden details body"),
            "collapsed details body must stay hidden: {collapsed}"
        );
        assert!(
            collapsed.contains("fn parse() -> Option<Vec<String>>"),
            "{collapsed}"
        );

        let expanded = prepare_markdown(raw, true);
        assert!(
            expanded.contains(&format!("{DETAILS_EXPANDED}Prompt to fix issue")),
            "{expanded}"
        );
        assert!(
            expanded.contains("Hidden details body & instructions."),
            "expanded details body must appear: {expanded}"
        );
    }
}
