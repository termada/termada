//! Pure formatting and HTML-boilerplate cleanup for PR feedback comments.
//!
//! GitHub bot and review comments frequently begin with multi-line HTML
//! comments (`<!-- ... -->`) and wrapper tags (`<details>`, `<summary>`,
//! `<picture>`, `<a href="...">`). This module strips known HTML markup
//! outside code spans and fenced code blocks so both list snippets and detail
//! previews show the actual comment text immediately, while keeping Rust
//! generics (`Vec<String>`) and code examples intact.

use std::path::Path;

use ratatui::style::Style;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::navigator::age;
use crate::theme::Palette;
use crate::view::{FeedbackItem, FeedbackKind};

/// HTML tag names stripped from prose outside code spans and fences.
const HTML_TAGS: &[&str] = &[
    "a",
    "b",
    "blockquote",
    "br",
    "code",
    "dd",
    "del",
    "details",
    "div",
    "dl",
    "dt",
    "em",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "i",
    "img",
    "ins",
    "li",
    "ol",
    "p",
    "picture",
    "pre",
    "s",
    "source",
    "span",
    "strong",
    "sub",
    "summary",
    "sup",
    "table",
    "tbody",
    "td",
    "th",
    "thead",
    "tr",
    "u",
    "ul",
];

/// Block tags whose boundary should introduce a line break in plain text.
const BLOCK_BREAK_TAGS: &[&str] = &[
    "blockquote",
    "br",
    "dd",
    "details",
    "div",
    "dl",
    "dt",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "li",
    "ol",
    "p",
    "summary",
    "table",
    "tr",
    "ul",
];

pub(super) fn detail_heading(item: &FeedbackItem, narrow: bool) -> String {
    match &item.kind {
        FeedbackKind::Check { name } => format!("Check: {name}"),
        FeedbackKind::Inline {
            author, path, line, ..
        } => format!("@{author} · {}", format_loc(path, *line, narrow)),
        FeedbackKind::Conversation { author } => format!("@{author} · comment"),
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

/// Cleaned one-line summary of a comment body for list rows.
pub(super) fn single_line(body: &str) -> String {
    clean_comment_text(body)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Renders the scrollable detail lines for one feedback item.
pub(super) fn detail_lines(
    item: &FeedbackItem,
    now_ms: i64,
    width: usize,
    p: &Palette,
) -> Vec<(String, Style)> {
    let width = width.max(8);
    let bg = Style::new().bg(p.panel_bg);
    let text = bg.fg(p.text);
    let dim = bg.fg(p.overlay0);
    let mut out: Vec<(String, Style)> = Vec::new();

    // Optional metadata line.
    let mut meta = Vec::new();
    if item.at_ms > 0 {
        meta.push(age(now_ms, item.at_ms));
    }
    if let FeedbackKind::Inline {
        resolved, outdated, ..
    } = item.kind
    {
        if resolved {
            meta.push("resolved".to_owned());
        }
        if outdated {
            meta.push("outdated".to_owned());
        }
    }
    if !meta.is_empty() {
        out.push((meta.join(" · "), dim));
    }

    // Cleaned and wrapped comment body, preserving paragraph breaks and code fences.
    let cleaned = clean_comment_text(&item.body);
    let mut in_fence = false;
    for raw_line in cleaned.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            out.push((trimmed.to_owned(), dim));
            continue;
        }
        if in_fence {
            for wrapped in wrap_hard(raw_line, width) {
                out.push((wrapped, bg.fg(p.subtext0)));
            }
            continue;
        }
        if trimmed.is_empty() {
            if out.last().is_some_and(|(l, _)| !l.is_empty()) {
                out.push((String::new(), text));
            }
            continue;
        }
        let style = if trimmed.starts_with('#') {
            bg.fg(p.text).add_modifier(ratatui::style::Modifier::BOLD)
        } else {
            text
        };
        for wrapped in wrap_words(trimmed, width) {
            out.push((wrapped, style));
        }
    }

    // Inline diff hunk preview.
    if let FeedbackKind::Inline { hunk, .. } = &item.kind
        && !hunk.is_empty()
    {
        if !out.is_empty() {
            out.push((String::new(), dim));
        }
        for line in hunk {
            let style = if line.starts_with('+') {
                bg.fg(p.green)
            } else if line.starts_with('-') {
                bg.fg(p.red)
            } else if line.starts_with("@@") {
                dim
            } else {
                bg.fg(p.subtext0)
            };
            for wrapped in wrap_hard(line, width) {
                out.push((wrapped, style));
            }
        }
    }

    if let FeedbackKind::Check { .. } = item.kind
        && let Some(url) = &item.url
    {
        out.push((String::new(), dim));
        for wrapped in wrap_hard(url, width) {
            out.push((wrapped, bg.fg(p.blue)));
        }
    }

    out
}

/// Strips HTML comments (`<!-- ... -->`) and known HTML wrapper tags outside
/// fenced code blocks and inline code spans, decodes basic HTML entities, and
/// collapses excessive blank lines.
pub(super) fn clean_comment_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_fence = false;
    let mut in_comment = false;
    let mut in_inline_code = false;

    for raw_line in input.lines() {
        let trimmed = raw_line.trim_start();
        if !in_comment && trimmed.starts_with("```") {
            in_fence = !in_fence;
            in_inline_code = false;
            out.push_str(raw_line);
            out.push('\n');
            continue;
        }
        if in_fence {
            out.push_str(raw_line);
            out.push('\n');
            continue;
        }
        clean_prose_line(raw_line, &mut in_comment, &mut in_inline_code, &mut out);
        out.push('\n');
    }

    // Collapse runs of blank lines to at most one and trim ends.
    let mut final_lines: Vec<&str> = Vec::new();
    let mut prev_blank = true;
    for line in out.lines() {
        let trimmed = line.trim_end();
        if trimmed.trim().is_empty() {
            if !prev_blank {
                final_lines.push("");
                prev_blank = true;
            }
        } else {
            final_lines.push(trimmed);
            prev_blank = false;
        }
    }
    while final_lines.last().is_some_and(|l| l.is_empty()) {
        final_lines.pop();
    }
    final_lines.join("\n")
}

fn clean_prose_line(
    line: &str,
    in_comment: &mut bool,
    in_inline_code: &mut bool,
    out: &mut String,
) {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if *in_comment {
            if let Some(end) = line[i..].find("-->") {
                i += end + 3;
                *in_comment = false;
            } else {
                return;
            }
            continue;
        }
        if bytes[i] == b'`' {
            *in_inline_code = !*in_inline_code;
            out.push('`');
            i += 1;
            continue;
        }
        if !*in_inline_code {
            if line[i..].starts_with("<!--") {
                *in_comment = true;
                i += 4;
                continue;
            }
            if bytes[i] == b'<'
                && let Some((consumed, replacement)) = parse_html_tag(&line[i..])
            {
                out.push_str(replacement);
                i += consumed;
                continue;
            }
            if bytes[i] == b'&'
                && let Some((consumed, decoded)) = decode_entity(&line[i..])
            {
                out.push_str(decoded);
                i += consumed;
                continue;
            }
        }
        let ch = line[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
}

/// If `s` begins with a recognized HTML tag (`<tag ...>`, `</tag>`, `<br/>`),
/// returns `(byte_len, replacement_text)`. Unknown angle-bracketed text like
/// `Vec<String>` or `<placeholder>` returns `None`.
fn parse_html_tag(s: &str) -> Option<(usize, &'static str)> {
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
    // Next character after the tag name must end the tag or separate attributes.
    let next = after_name.as_bytes().first().copied()?;
    if !matches!(next, b'>' | b'/' | b' ' | b'\t') {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    if HTML_TAGS.binary_search(&lower.as_str()).is_err() {
        return None;
    }
    // Find closing `>`, respecting quoted attribute strings.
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
    Some((consumed, replacement))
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

/// Wraps prose words to `width` columns, breaking overlong tokens (such as
/// URLs) across lines instead of clipping them at the margin.
fn wrap_words(text: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let ww = word.width();
        if ww > width {
            if !line.is_empty() {
                out.push(std::mem::take(&mut line));
            }
            out.extend(wrap_hard(word, width));
            continue;
        }
        if !line.is_empty() && line.width() + 1 + ww > width {
            out.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

/// Hard-wraps a single line at `width` display columns (used for code blocks
/// and overlong URLs).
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
    fn clean_comment_text_strips_html_boilerplate_while_preserving_code_and_generics() {
        let raw = "\
<!-- bot-marker -->
<details>
<summary><a href=\"https://example.com/issue/1\">Fix long title &amp; edge case</a></summary>
<p>
Use `Vec<String>` and avoid `<details>` inside inline code.
</p>
<ul><li>First item</li><li>Second item</li></ul>
</details>
```rust
fn parse() -> Option<Vec<String>> { None }
```";
        let cleaned = clean_comment_text(raw);
        assert!(
            !cleaned.contains("bot-marker"),
            "HTML comments must be stripped: {cleaned}"
        );
        assert!(
            !cleaned.contains("<summary>") && !cleaned.contains("https://example.com"),
            "wrapper HTML tags must be stripped: {cleaned}"
        );
        assert!(
            cleaned.contains("Fix long title & edge case"),
            "anchor text and entities must survive: {cleaned}"
        );
        assert!(
            cleaned.contains("`Vec<String>`") && cleaned.contains("`<details>`"),
            "inline code must remain untouched: {cleaned}"
        );
        assert!(
            cleaned.contains("fn parse() -> Option<Vec<String>>"),
            "fenced code blocks must remain untouched: {cleaned}"
        );
        assert!(
            cleaned.contains("- First item") && cleaned.contains("- Second item"),
            "list items should format cleanly: {cleaned}"
        );
    }
}
