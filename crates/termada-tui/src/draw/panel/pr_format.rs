//! Lightweight GitHub-flavoured Markdown & HTML formatting for the PR
//! Preview panel (both PR descriptions in Summary and review comments in
//! Timeline).
//!
//! Strips HTML comments (`<!-- ... -->`) and wrapper markup outside code
//! blocks, collapses `<details>` sections into `▸ <summary>` unless expanded,
//! renders pipe tables as clean wrapped rows, places inline diff hunks above
//! review comments, and highlights headings, bold, inline code, links, quotes,
//! and fenced code blocks.

use std::path::Path;

use ratatui::style::{Modifier, Style};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::navigator::age;
use crate::panel::{FeedbackItem, FeedbackKind};
use crate::theme::Palette;

/// One styled line: a sequence of `(text, style)` spans.
pub(super) type StyledLine = Vec<(String, Style)>;

/// Clickable target attached to a rendered Markdown line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum LineAction {
    /// Toggle `<details>` block `usize`.
    Details(usize),
    /// Open a link or check URL in the browser.
    OpenUrl(String),
}

/// One rendered line of Markdown prose with an optional click target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RenderedLine {
    pub spans: StyledLine,
    pub action: Option<LineAction>,
}

impl RenderedLine {
    pub(super) fn plain(spans: StyledLine) -> Self {
        Self {
            spans,
            action: None,
        }
    }

    pub(super) fn blank() -> Self {
        Self {
            spans: Vec::new(),
            action: None,
        }
    }

    pub(super) fn with_action(spans: StyledLine, action: Option<LineAction>) -> Self {
        Self { spans, action }
    }
}

/// Known HTML tag names stripped from prose outside code spans and fences
/// (preserves generics like `Vec<String>`). Kept sorted for binary search.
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

/// Cleaned one-line summary of a comment body for list rows.
pub(super) fn single_line(body: &str) -> String {
    let cleaned = prepare_markdown(body, &|_| false);
    let mut parts = Vec::new();
    for line in cleaned.lines() {
        let line = parse_details_marker(line).map_or(line, |(_, _, title)| title);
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

/// Counts top-level `<details>` blocks in `body`.
pub(super) fn details_count(body: &str) -> usize {
    prepare_markdown(body, &|_| false)
        .lines()
        .filter(|line| parse_details_marker(line).is_some())
        .count()
}

fn parse_details_marker(line: &str) -> Option<(bool, usize, &str)> {
    let (expanded, rest) = if let Some(r) = line.strip_prefix(DETAILS_COLLAPSED) {
        (false, r)
    } else if let Some(r) = line.strip_prefix(DETAILS_EXPANDED) {
        (true, r)
    } else {
        return None;
    };
    let (id_str, title) = rest.split_once(':')?;
    let id = id_str.parse::<usize>().ok()?;
    Some((expanded, id, title))
}

/// Renders Markdown prose (PR description or comment body) into wrapped styled
/// lines with clickable `<details>` toggles and links.
pub(super) fn markdown_lines(
    body: &str,
    width: usize,
    is_expanded: &dyn Fn(usize) -> bool,
    p: &Palette,
) -> Vec<RenderedLine> {
    let width = width.max(8);
    let text = Style::new().fg(p.text);
    let bold = text.add_modifier(Modifier::BOLD);
    let dim = Style::new().fg(p.overlay0);
    let code_bg = Style::new().bg(p.surface0);
    let mut out: Vec<RenderedLine> = Vec::new();

    let prepared = prepare_markdown(body, is_expanded);
    let lines: Vec<&str> = prepared.lines().collect();
    let mut in_fence = false;
    let mut is_diff_fence = false;
    let mut i = 0;

    while i < lines.len() {
        let raw_line = lines[i];
        let trimmed = raw_line.trim();
        if let Some(rest) = trimmed.strip_prefix("```") {
            in_fence = !in_fence;
            is_diff_fence = in_fence && matches!(rest.trim(), "diff" | "suggestion");
            i += 1;
            continue;
        }
        if in_fence {
            let style = if is_diff_fence {
                diff_line_style(raw_line, code_bg, p)
            } else {
                code_bg.fg(p.subtext0)
            };
            for wrapped in wrap_hard(raw_line, width) {
                out.push(RenderedLine::plain(vec![(wrapped, style)]));
            }
            i += 1;
            continue;
        }
        if let Some((expanded, block_id, summary)) = parse_details_marker(raw_line) {
            let label = summary.trim();
            let title = if label.is_empty() { "Details" } else { label };
            let arrow = if expanded { "▾ " } else { "▸ " };
            let spans = vec![
                (arrow.to_owned(), Style::new().fg(p.accent)),
                (
                    title.to_owned(),
                    Style::new().fg(p.subtext0).add_modifier(Modifier::BOLD),
                ),
            ];
            for wrapped in wrap_spans(spans, width) {
                out.push(RenderedLine::with_action(
                    wrapped,
                    Some(LineAction::Details(block_id)),
                ));
            }
            i += 1;
            continue;
        }
        if trimmed.is_empty() {
            if out.last().is_some_and(|l| !l.spans.is_empty()) {
                out.push(RenderedLine::blank());
            }
            i += 1;
            continue;
        }
        // Horizontal rule (`---`, `***`, `___`).
        if trimmed.len() >= 3
            && (trimmed.chars().all(|c| c == '-' || c == ' ')
                || trimmed.chars().all(|c| c == '*' || c == ' ')
                || trimmed.chars().all(|c| c == '_' || c == ' '))
            && trimmed.chars().filter(|c| !c.is_whitespace()).count() >= 3
        {
            out.push(RenderedLine::plain(vec![("─".repeat(width.min(60)), dim)]));
            i += 1;
            continue;
        }
        // Markdown pipe table: header row followed by `|---|---|` separator.
        if is_table_row(trimmed)
            && lines
                .get(i + 1)
                .is_some_and(|next| is_table_sep(next.trim()))
        {
            let mut rows = vec![split_table_cells(trimmed)];
            i += 2;
            while i < lines.len() && is_table_row(lines[i].trim()) {
                rows.push(split_table_cells(lines[i].trim()));
                i += 1;
            }
            render_table(&rows, width, p, &mut out);
            continue;
        }
        if let Some(heading) = strip_heading(trimmed) {
            push_inline_wrapped(Vec::new(), heading, bold, width, p, &mut out);
            i += 1;
            continue;
        }
        if let Some(quoted) = trimmed.strip_prefix('>') {
            push_inline_wrapped(
                vec![("│ ".to_owned(), dim)],
                quoted.trim_start(),
                Style::new().fg(p.subtext0),
                width,
                p,
                &mut out,
            );
            i += 1;
            continue;
        }
        // Task list checkboxes (`- [x] ` / `- [ ] `).
        if let Some(rest) = trimmed
            .strip_prefix("- [x] ")
            .or_else(|| trimmed.strip_prefix("- [X] "))
            .or_else(|| trimmed.strip_prefix("* [x] "))
        {
            push_inline_wrapped(
                vec![("✓ ".to_owned(), Style::new().fg(p.green))],
                rest,
                text,
                width,
                p,
                &mut out,
            );
            i += 1;
            continue;
        }
        if let Some(rest) = trimmed
            .strip_prefix("- [ ] ")
            .or_else(|| trimmed.strip_prefix("* [ ] "))
        {
            push_inline_wrapped(vec![("○ ".to_owned(), dim)], rest, text, width, p, &mut out);
            i += 1;
            continue;
        }
        if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            push_inline_wrapped(vec![("• ".to_owned(), dim)], rest, text, width, p, &mut out);
            i += 1;
            continue;
        }
        push_inline_wrapped(Vec::new(), trimmed, text, width, p, &mut out);
        i += 1;
    }

    out
}

fn push_inline_wrapped(
    prefix: StyledLine,
    line: &str,
    base: Style,
    width: usize,
    p: &Palette,
    out: &mut Vec<RenderedLine>,
) {
    let (mut spans, url) = parse_inline_md(line, base, p);
    if !prefix.is_empty() {
        let mut combined = prefix;
        combined.append(&mut spans);
        spans = combined;
    }
    let action = url.map(LineAction::OpenUrl);
    for wrapped in wrap_spans(spans, width) {
        out.push(RenderedLine::with_action(wrapped, action.clone()));
    }
}

/// Renders the scrollable styled detail lines for one Timeline feedback item.
pub(super) fn detail_lines(
    item: &FeedbackItem,
    now_ms: i64,
    width: usize,
    is_expanded: &dyn Fn(usize) -> bool,
    p: &Palette,
) -> Vec<RenderedLine> {
    let width = width.max(8);
    let dim = Style::new().fg(p.overlay0);
    let code_bg = Style::new().bg(p.surface0);
    let mut out: Vec<RenderedLine> = Vec::new();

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
        out.push(RenderedLine::plain(vec![(meta.join(" · "), dim)]));
    }

    if let FeedbackKind::Inline { hunk, .. } = &item.kind
        && !hunk.is_empty()
    {
        for line in hunk {
            let style = diff_line_style(line, code_bg, p);
            for wrapped in wrap_hard(line, width) {
                out.push(RenderedLine::plain(vec![(wrapped, style)]));
            }
        }
        out.push(RenderedLine::blank());
    }

    out.extend(markdown_lines(&item.body, width, is_expanded, p));

    if let FeedbackKind::Check { .. } = item.kind
        && let Some(url) = &item.url
    {
        out.push(RenderedLine::blank());
        for wrapped in wrap_hard(url, width) {
            out.push(RenderedLine::with_action(
                vec![(wrapped, Style::new().fg(p.blue))],
                Some(LineAction::OpenUrl(url.clone())),
            ));
        }
    }

    out
}

fn is_table_row(line: &str) -> bool {
    line.contains('|') && line.trim_matches('|').contains('|')
}

fn is_table_sep(line: &str) -> bool {
    let inner = line.trim().trim_matches('|');
    !inner.is_empty()
        && inner.contains('-')
        && inner
            .chars()
            .all(|c| matches!(c, '-' | ':' | '|' | ' ' | '\t'))
}

fn split_table_cells(line: &str) -> Vec<String> {
    line.trim()
        .trim_matches('|')
        .split('|')
        .map(|cell| strip_inline_md(cell.trim()))
        .collect()
}

fn render_table(rows: &[Vec<String>], width: usize, p: &Palette, out: &mut Vec<RenderedLine>) {
    let Some(headers) = rows.first() else {
        return;
    };
    let dim = Style::new().fg(p.overlay0);
    let text = Style::new().fg(p.text);
    let bold = text.add_modifier(Modifier::BOLD);
    // Compact stacked key: value rows when narrow; aligned columns when wide enough.
    let cols = headers.len().max(1);
    let col_widths: Vec<usize> = (0..cols)
        .map(|c| {
            rows.iter()
                .filter_map(|r| r.get(c))
                .map(|s| s.width())
                .max()
                .unwrap_or(0)
        })
        .collect();
    let total_width: usize = col_widths.iter().sum::<usize>() + cols.saturating_sub(1) * 3;
    if total_width <= width {
        let fmt_row = |row: &[String], style: Style| -> RenderedLine {
            let mut spans = Vec::new();
            for (c, &w) in col_widths.iter().enumerate() {
                if c > 0 {
                    spans.push((" │ ".to_owned(), dim));
                }
                let cell = row.get(c).map(String::as_str).unwrap_or("");
                let pad = w.saturating_sub(cell.width());
                spans.push((format!("{cell}{}", " ".repeat(pad)), style));
            }
            RenderedLine::plain(spans)
        };
        out.push(fmt_row(headers, bold));
        out.push(RenderedLine::plain(vec![(
            "─".repeat(total_width.min(width)),
            dim,
        )]));
        for row in rows.iter().skip(1) {
            out.push(fmt_row(row, text));
        }
    } else {
        for (idx, row) in rows.iter().skip(1).enumerate() {
            if idx > 0 {
                out.push(RenderedLine::plain(vec![("─".repeat(width.min(24)), dim)]));
            }
            for (c, cell) in row.iter().enumerate() {
                let header = headers.get(c).map(String::as_str).unwrap_or("");
                let mut spans = Vec::new();
                if !header.is_empty() {
                    spans.push((format!("{header}: "), bold));
                }
                spans.push((cell.clone(), text));
                out.extend(
                    wrap_spans(spans, width)
                        .into_iter()
                        .map(RenderedLine::plain),
                );
            }
        }
    }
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

pub(super) fn prepare_markdown(input: &str, is_expanded: &dyn Fn(usize) -> bool) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_fence = false;
    let mut in_comment = false;
    let mut in_inline_code = false;
    let mut details_depth: usize = 0;
    let mut next_block_id: usize = 0;
    let mut current_block_id: usize = 0;
    let mut current_expanded = false;
    let mut summary_emitted = false;
    let mut in_summary = false;
    let mut summary_buf = String::new();

    for raw_line in input.lines() {
        let trimmed = raw_line.trim_start();
        if !in_comment && trimmed.starts_with("```") {
            in_fence = !in_fence;
            in_inline_code = false;
            if details_depth == 0 || current_expanded {
                out.push_str(raw_line);
                out.push('\n');
            }
            continue;
        }
        if in_fence {
            if details_depth == 0 || current_expanded {
                out.push_str(raw_line);
                out.push('\n');
            }
            continue;
        }
        let mut st = ProseState {
            in_comment: &mut in_comment,
            in_inline_code: &mut in_inline_code,
            details_depth: &mut details_depth,
            next_block_id: &mut next_block_id,
            current_block_id: &mut current_block_id,
            current_expanded: &mut current_expanded,
            summary_emitted: &mut summary_emitted,
            in_summary: &mut in_summary,
            summary_buf: &mut summary_buf,
            is_expanded,
        };
        process_prose_line(raw_line, &mut st, &mut out);
        if in_summary {
            summary_buf.push(' ');
        } else if details_depth == 0 || current_expanded {
            out.push('\n');
        }
    }

    collapse_blank_lines(&out)
}

struct ProseState<'a> {
    in_comment: &'a mut bool,
    in_inline_code: &'a mut bool,
    details_depth: &'a mut usize,
    next_block_id: &'a mut usize,
    current_block_id: &'a mut usize,
    current_expanded: &'a mut bool,
    summary_emitted: &'a mut bool,
    in_summary: &'a mut bool,
    summary_buf: &'a mut String,
    is_expanded: &'a dyn Fn(usize) -> bool,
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
        } else if *st.details_depth == 0 || *st.current_expanded {
            out.push(ch);
        }
        i += ch.len_utf8();
    }
}

fn emit_str(s: &str, st: &mut ProseState<'_>, out: &mut String) {
    if *st.in_summary {
        st.summary_buf.push_str(s);
    } else if *st.details_depth == 0 || *st.current_expanded {
        out.push_str(s);
    }
}

fn handle_tag(tag: &ParsedTag, st: &mut ProseState<'_>, out: &mut String) {
    match (tag.name.as_str(), tag.closing) {
        ("details", false) => {
            *st.details_depth += 1;
            if *st.details_depth == 1 {
                let id = *st.next_block_id;
                *st.next_block_id += 1;
                *st.current_block_id = id;
                *st.current_expanded = (st.is_expanded)(id);
                *st.summary_emitted = false;
                st.summary_buf.clear();
            }
        }
        ("details", true) => {
            if *st.details_depth == 1 && !*st.summary_emitted {
                flush_summary(st, out);
            }
            *st.details_depth = st.details_depth.saturating_sub(1);
            if *st.details_depth == 0 {
                *st.current_expanded = false;
            }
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
    *st.summary_emitted = true;
    let prefix = if *st.current_expanded {
        DETAILS_EXPANDED
    } else {
        DETAILS_COLLAPSED
    };
    if !out.ends_with('\n') && !out.is_empty() {
        out.push('\n');
    }
    out.push_str(prefix);
    out.push_str(&st.current_block_id.to_string());
    out.push(':');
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

fn parse_inline_md(line: &str, base: Style, p: &Palette) -> (StyledLine, Option<String>) {
    let bold_style = base.add_modifier(Modifier::BOLD);
    let code_style = Style::new().fg(p.blue).bg(p.surface0);
    let link_style = base.fg(p.blue);
    let mut first_url = None;
    let spans = inline_tokens(line)
        .into_iter()
        .map(|(kind, text)| {
            let style = match kind {
                InlineKind::Plain => base,
                InlineKind::Bold => bold_style,
                InlineKind::Code => code_style,
                InlineKind::Link(url) => {
                    if first_url.is_none()
                        && (url.starts_with("https://") || url.starts_with("http://"))
                    {
                        first_url = Some(url);
                    }
                    link_style
                }
            };
            (text, style)
        })
        .collect();
    (spans, first_url)
}

fn strip_inline_md(s: &str) -> String {
    inline_tokens(s).into_iter().map(|(_, t)| t).collect()
}

#[derive(Clone)]
enum InlineKind {
    Plain,
    Bold,
    Code,
    Link(String),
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
            && let Some((label, url, consumed)) = parse_md_link(&line[i..])
        {
            flush(&mut buf, &mut out);
            out.push((InlineKind::Link(url.to_owned()), label.to_owned()));
            i += consumed;
            continue;
        }
        if (line[i..].starts_with("https://") || line[i..].starts_with("http://"))
            && let Some(url) = parse_bare_url(&line[i..])
        {
            flush(&mut buf, &mut out);
            out.push((InlineKind::Link(url.to_owned()), url.to_owned()));
            i += url.len();
            continue;
        }
        let ch = line[i..].chars().next().unwrap_or(' ');
        buf.push(ch);
        i += ch.len_utf8();
    }
    flush(&mut buf, &mut out);
    out
}

fn parse_md_link(s: &str) -> Option<(&str, &str, usize)> {
    let rest = s.strip_prefix('[')?;
    let close_bracket = rest.find("](")?;
    let label = &rest[..close_bracket];
    let after = &rest[close_bracket + 2..];
    let close_paren = after.find(')')?;
    let url = after[..close_paren].trim();
    if label.is_empty() {
        return None;
    }
    Some((label, url, 1 + close_bracket + 2 + close_paren + 1))
}

fn parse_bare_url(s: &str) -> Option<&str> {
    let end = s
        .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | ')'))
        .unwrap_or(s.len());
    let trimmed = s[..end].trim_end_matches(['.', ',', ';', ':', '!', '?']);
    (trimmed.len() > "https://".len()).then_some(trimmed)
}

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
        let collapsed = prepare_markdown(raw, &|_| false);
        assert!(!collapsed.contains("bot-marker"), "{collapsed}");
        assert!(collapsed.contains("Minor"), "{collapsed}");
        assert!(collapsed.contains("`Vec<String>`"), "{collapsed}");
        assert!(
            collapsed.contains(&format!("{DETAILS_COLLAPSED}0:Prompt to fix issue")),
            "{collapsed}"
        );
        assert!(!collapsed.contains("Hidden details body"), "{collapsed}");
        assert!(
            collapsed.contains("fn parse() -> Option<Vec<String>>"),
            "{collapsed}"
        );

        let expanded = prepare_markdown(raw, &|id| id == 0);
        assert!(
            expanded.contains(&format!("{DETAILS_EXPANDED}0:Prompt to fix issue")),
            "{expanded}"
        );
        assert!(
            expanded.contains("Hidden details body & instructions."),
            "{expanded}"
        );
    }

    #[test]
    fn markdown_table_renders_aligned_when_wide_and_stacked_when_narrow() {
        let md = "| Area | Change |\n| --- | --- |\n| Panel | Add PR preview |";
        let p = crate::theme::palette(
            &termada_config::ThemeConfig::default(),
            crate::theme::HostColors::default(),
            false,
        );
        let wide = markdown_lines(md, 60, &|_| false, &p);
        let wide_text: Vec<String> = wide
            .iter()
            .map(|l| l.spans.iter().map(|(t, _)| t.as_str()).collect())
            .collect();
        assert!(wide_text[0].contains("Area"), "{wide_text:?}");
        assert!(wide_text[0].contains("│"), "{wide_text:?}");
        assert!(wide_text[2].contains("Add PR preview"), "{wide_text:?}");

        let narrow = markdown_lines(md, 20, &|_| false, &p);
        let narrow_text: Vec<String> = narrow
            .iter()
            .map(|l| l.spans.iter().map(|(t, _)| t.as_str()).collect())
            .collect();
        assert!(
            narrow_text.iter().any(|l| l.contains("Area: Panel")),
            "{narrow_text:?}"
        );
        assert!(
            narrow_text.iter().any(|l| l.contains("Change:")),
            "{narrow_text:?}"
        );
    }

    #[test]
    fn details_toggle_independently_and_links_carry_click_urls() {
        let raw = "See [docs](https://example.com/docs).\n\n\
<details><summary>First</summary>\nBody one.\n</details>\n\
<details><summary>Second</summary>\nBody two.\n</details>";
        let p = crate::theme::palette(
            &termada_config::ThemeConfig::default(),
            crate::theme::HostColors::default(),
            false,
        );
        assert_eq!(details_count(raw), 2);
        let lines = markdown_lines(raw, 60, &|id| id == 1, &p);
        assert!(
            lines.iter().any(|l| {
                l.action == Some(LineAction::OpenUrl("https://example.com/docs".into()))
            })
        );
        assert!(lines.iter().any(|l| {
            l.action == Some(LineAction::Details(0))
                && l.spans.iter().any(|(t, _)| t.contains("First"))
        }));
        assert!(lines.iter().any(|l| {
            l.action == Some(LineAction::Details(1))
                && l.spans.iter().any(|(t, _)| t.contains("Second"))
        }));
        let joined: String = lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|(t, _)| t.as_str()))
            .collect();
        assert!(!joined.contains("Body one."), "{joined}");
        assert!(joined.contains("Body two."), "{joined}");
    }
}
