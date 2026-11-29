//! Syntax tones for Termada's diff view: tree-sitter for the main
//! languages, the TextMate grammar set from two-face through syntect for
//! the rest. Pure: text in, per-line tone spans out. Whole files are
//! read, so a string or comment opened above a hunk colours inside it.

mod grammars;

use std::path::Path;
use std::sync::OnceLock;

use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;
use termada_proto::{Tone, ToneSpan};
use tree_sitter_highlight::{HighlightEvent, Highlighter};

use crate::highlight::grammars::{CAPTURES, Lang};

/// Files larger than this stay plain.
pub const MAX_BYTES: usize = 1 << 20;

/// `text`'s tones, one entry per line (as [`str::lines`] splits it).
/// Every entry is empty when the file is over [`MAX_BYTES`], holds a NUL
/// byte, or no grammar knows it. Colour is decoration: a grammar that
/// fails leaves the file plain.
pub fn tones(path: &Path, text: &str) -> Vec<Vec<ToneSpan>> {
    let lines = line_ranges(text);
    let plain = || vec![Vec::new(); lines.len()];
    if text.len() > MAX_BYTES || text.contains('\0') {
        return plain();
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    if let Some(config) = ext
        .as_deref()
        .and_then(Lang::by_extension)
        .and_then(Lang::config)
    {
        return tree_sitter(config, text, &lines).unwrap_or_else(plain);
    }
    match textmate_syntax(path, ext.as_deref(), text) {
        Some(syntax) => textmate(syntax, text, &lines).unwrap_or_else(plain),
        None => plain(),
    }
}

/// Each line's byte range in `text`, newline (and a `\r` before it)
/// excluded.
fn line_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0;
    for line in text.lines() {
        out.push((start, start + line.len()));
        start += line.len();
        let rest = &text.as_bytes()[start..];
        start += match rest {
            [b'\r', b'\n', ..] => 2,
            [b'\n', ..] => 1,
            _ => 0,
        };
    }
    out
}

/// Adds `tone` over `text[from..to]`, split at line ends.
fn paint(out: &mut [Vec<ToneSpan>], lines: &[(usize, usize)], from: usize, to: usize, tone: Tone) {
    let first = lines.partition_point(|(_, end)| *end <= from);
    for (i, (start, end)) in lines.iter().enumerate().skip(first) {
        if *start >= to {
            break;
        }
        let (a, b) = (from.max(*start), to.min(*end));
        if a < b {
            let offset = |n: usize| u32::try_from(n - start).unwrap_or(u32::MAX);
            out[i].push(ToneSpan {
                start: offset(a),
                end: offset(b),
                tone,
            });
        }
    }
}

fn tree_sitter(
    config: &tree_sitter_highlight::HighlightConfiguration,
    text: &str,
    lines: &[(usize, usize)],
) -> Option<Vec<Vec<ToneSpan>>> {
    let mut out = vec![Vec::new(); lines.len()];
    let mut highlighter = Highlighter::new();
    let events = highlighter
        .highlight(config, text.as_bytes(), None, |_| None)
        .ok()?;
    let mut stack: Vec<Tone> = Vec::new();
    for event in events {
        match event.ok()? {
            HighlightEvent::HighlightStart(h) => stack.push(CAPTURES.get(h.0)?.1),
            HighlightEvent::HighlightEnd => {
                stack.pop();
            }
            HighlightEvent::Source { start, end } => {
                if let Some(tone) = stack.last() {
                    paint(&mut out, lines, start, end, *tone);
                }
            }
        }
    }
    Some(out)
}

fn syntaxes() -> &'static SyntaxSet {
    static SET: OnceLock<SyntaxSet> = OnceLock::new();
    SET.get_or_init(two_face::syntax::extra_newlines)
}

/// The TextMate grammar for a file: by extension, then by its name
/// (`Makefile`), then by its first line (`#!/usr/bin/env ruby`).
fn textmate_syntax(path: &Path, ext: Option<&str>, text: &str) -> Option<&'static SyntaxReference> {
    let set = syntaxes();
    let name = path.file_name().and_then(|n| n.to_str());
    ext.and_then(|e| set.find_syntax_by_extension(e))
        .or_else(|| name.and_then(|n| set.find_syntax_by_extension(n)))
        .or_else(|| set.find_syntax_by_first_line(text.lines().next()?))
        .filter(|s| s.name != "Plain Text")
}

/// TextMate scope prefixes and their tones, the most specific first.
fn scope_tones() -> &'static [(Scope, Tone)] {
    static TONES: OnceLock<Vec<(Scope, Tone)>> = OnceLock::new();
    TONES.get_or_init(|| {
        [
            ("punctuation.definition.string", Tone::String),
            ("punctuation.definition.comment", Tone::Comment),
            ("comment", Tone::Comment),
            ("string", Tone::String),
            ("constant.numeric", Tone::Number),
            ("constant", Tone::Constant),
            ("keyword.operator", Tone::Operator),
            ("keyword", Tone::Keyword),
            ("storage", Tone::Keyword),
            ("entity.name.function", Tone::Function),
            ("support.function", Tone::Function),
            ("entity.name.type", Tone::Type),
            ("entity.name.class", Tone::Type),
            ("support.type", Tone::Type),
            ("support.class", Tone::Type),
            ("entity.name.tag", Tone::Tag),
            ("entity.other.attribute-name", Tone::Attribute),
            ("markup.heading", Tone::Heading),
            ("markup.underline.link", Tone::Link),
            ("variable.other.member", Tone::Property),
            ("variable.language", Tone::Keyword),
            ("punctuation", Tone::Punctuation),
        ]
        .into_iter()
        .filter_map(|(name, tone)| Some((Scope::new(name).ok()?, tone)))
        .collect()
    })
}

/// The tone of the innermost scope that has one.
fn scope_tone(stack: &ScopeStack) -> Option<Tone> {
    stack.as_slice().iter().rev().find_map(|scope| {
        scope_tones()
            .iter()
            .find(|(prefix, _)| prefix.is_prefix_of(*scope))
            .map(|(_, tone)| *tone)
    })
}

fn textmate(
    syntax: &SyntaxReference,
    text: &str,
    lines: &[(usize, usize)],
) -> Option<Vec<Vec<ToneSpan>>> {
    let set = syntaxes();
    let mut out = vec![Vec::new(); lines.len()];
    let mut state = ParseState::new(syntax);
    let mut stack = ScopeStack::new();
    let mut base = 0;
    for line in LinesWithEndings::from(text) {
        let ops = state.parse_line(line, set).ok()?;
        let mut at = 0;
        for (offset, op) in ops {
            if let Some(tone) = scope_tone(&stack) {
                paint(&mut out, lines, base + at, base + offset, tone);
            }
            stack.apply(&op).ok()?;
            at = offset;
        }
        if let Some(tone) = scope_tone(&stack) {
            paint(&mut out, lines, base + at, base + line.len(), tone);
        }
        base += line.len();
    }
    Some(out)
}
