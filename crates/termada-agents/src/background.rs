//! Work an agent left running in the background, and whether it saves its
//! conversation, read off Claude Code's footer.

use std::sync::LazyLock;

use regex::Regex;

/// Claude Code's count of background shells: `· 3 shells ·` in its footer,
/// or `· 1 shell still running` after a finished turn.
static SHELLS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|·)\s*([1-9]\d{0,3}) shells?(?: still running)?\s*(?:·|$)")
        .unwrap_or_else(|e| unreachable!("{e}"))
});

/// Claude Code's count of subagents running in the background: `← 3
/// agents` in its footer.
static AGENTS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|·)\s*(?:← )?([1-9]\d{0,3}) agents?\s*(?:·|$)")
        .unwrap_or_else(|e| unreachable!("{e}"))
});

/// The background shells Claude Code's footer counts on `screen`: 0 when it
/// shows none, `None` when the footer is not in view. A copy of a terminal
/// drawn taller elsewhere can end above the footer, and that says nothing
/// about the shells.
///
/// The footer is in view when the input box (a rule, the `❯` prompt, a
/// rule) has a line under it. The count is in that line, or in the few
/// lines above the box, where a finished turn says "N shells still running"
/// (a hint line may come between).
pub fn background_shells(screen: &str) -> Option<u16> {
    footer_count(screen, &SHELLS)
}

/// The subagents Claude Code's footer counts on `screen`, read as
/// [`background_shells`] reads shells.
pub fn background_agents(screen: &str) -> Option<u16> {
    footer_count(screen, &AGENTS)
}

/// Claude Code's footer warning that it keeps no transcript of the
/// conversation, which it shows when it takes itself for a command another
/// Claude Code session runs.
const NOT_SAVING: &str = "Transcript saving is off";

/// True when Claude Code's footer on `screen` says it saves no transcript;
/// `None` when the footer is not in view, as for [`background_shells`].
pub fn not_saving(screen: &str) -> Option<bool> {
    Some(near_box(screen)?.iter().any(|l| l.contains(NOT_SAVING)))
}

/// True when Claude Code's input box on `screen` holds no text; `None`
/// when the box is not in view.
pub fn input_empty(screen: &str) -> Option<bool> {
    let lines: Vec<&str> = screen.lines().map(str::trim_end).collect();
    let (open, close) = input_box(&lines)?;
    Some(lines[open + 1..close].iter().all(|line| {
        let text = line.trim_start();
        text.strip_prefix('❯').unwrap_or(text).trim().is_empty()
    }))
}

/// The number `count` finds around Claude Code's input box on `screen`.
fn footer_count(screen: &str, count: &Regex) -> Option<u16> {
    let found = near_box(screen)?
        .iter()
        .find_map(|line| count.captures(line))
        .and_then(|c| c[1].parse().ok());
    Some(found.unwrap_or(0))
}

/// The lines under Claude Code's input box on `screen`, then up to
/// [`ABOVE_BOX`] lines above it, nearest first; `None` when the box with a
/// line under it is not in view.
fn near_box(screen: &str) -> Option<Vec<&str>> {
    let lines: Vec<&str> = screen.lines().map(str::trim_end).collect();
    let (open, close) = input_box(&lines)?;
    let above = lines[..open]
        .iter()
        .rev()
        .filter(|l| !l.is_empty())
        .take(ABOVE_BOX);
    Some(lines[close + 1..].iter().chain(above).copied().collect())
}

/// The rules above and below Claude Code's input box among `lines`, by
/// index; `None` when the box with a line under it is not in view.
fn input_box(lines: &[&str]) -> Option<(usize, usize)> {
    let below = |i: usize| lines[i + 1..].iter().any(|l| !l.is_empty());
    let close = (0..lines.len())
        .rev()
        .find(|&i| is_rule(lines[i]) && below(i))?;
    let open = (0..close).rev().find(|&i| is_rule(lines[i]))?;
    lines[open + 1..close]
        .iter()
        .any(|l| l.trim_start().starts_with('❯'))
        .then_some((open, close))
}

/// How many lines above the input box may hold a finished turn's count.
const ABOVE_BOX: usize = 3;

/// A line that starts as a horizontal rule, as Claude Code draws its input
/// box's edges; the top one may end in a label.
fn is_rule(line: &str) -> bool {
    line.trim_start().starts_with("──────────")
}
