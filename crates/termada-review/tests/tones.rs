//! Tones from real grammars on small files.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use termada_proto::{Tone, ToneSpan};
use termada_review::highlight::{MAX_BYTES, tones};

/// The tone over the first byte of `needle` in `text`.
fn tone_at(spans: &[ToneSpan], text: &str, needle: &str) -> Option<Tone> {
    let at = u32::try_from(text.find(needle).unwrap()).unwrap();
    spans
        .iter()
        .find(|s| s.start <= at && at < s.end)
        .map(|s| s.tone)
}

#[test]
fn rust_lines_get_tones() {
    let text = "fn main() {\n    // note\n    let s = \"first\n second\";\n}\n";
    let lines: Vec<&str> = text.lines().collect();
    let t = tones(Path::new("src/main.rs"), text);
    assert_eq!(t.len(), 5);
    assert_eq!(tone_at(&t[0], lines[0], "fn"), Some(Tone::Keyword));
    let comment = t[1].iter().find(|s| s.tone == Tone::Comment).unwrap();
    assert_eq!((comment.start, comment.end), (4, 11));
    // The string opened on line 3 colours line 4: the whole file was read.
    assert_eq!(tone_at(&t[3], lines[3], "second"), Some(Tone::String));
}

#[test]
fn kotlin_uses_textmate() {
    let text = "fun main() {}\n";
    let t = tones(Path::new("app/a.kt"), text);
    assert_eq!(tone_at(&t[0], text, "fun"), Some(Tone::Keyword));
}

#[test]
fn plain_when_unknown_big_or_binary() {
    let plain = |t: Vec<Vec<ToneSpan>>| t.iter().all(Vec::is_empty);
    assert!(plain(tones(Path::new("a.unknownext"), "hello\n")));
    let big = format!("// {}\n", "a".repeat(MAX_BYTES));
    assert!(plain(tones(Path::new("a.rs"), &big)));
    assert!(plain(tones(Path::new("a.rs"), "fn a() {}\0\n")));
}

#[test]
fn every_grammar_builds() {
    let cases = [
        ("main.rs", "fn a() {}"),
        ("a.ts", "let a: number = 1;"),
        ("a.tsx", "const a = <div />;"),
        ("a.js", "const a = 1;"),
        ("a.py", "def a(): pass"),
        ("a.go", "package main"),
        ("a.swift", "let a = 1"),
        ("a.json", "{\"a\": 1}"),
        ("a.yaml", "a: 1"),
        ("a.toml", "a = 1"),
        ("a.sh", "echo hi"),
        ("a.sql", "select 1;"),
        ("a.html", "<p>hi</p>"),
        ("a.css", "a { color: red; }"),
        ("a.md", "# Title"),
    ];
    for (name, line) in cases {
        let t = tones(Path::new(name), &format!("{line}\n"));
        assert_eq!(t.len(), 1, "{name}");
        if matches!(name, "main.rs" | "a.json" | "a.yaml") {
            assert!(!t[0].is_empty(), "{name} has no tones");
        }
    }
}
