//! Which of your messages an agent pane shows, and the wheel steps that
//! bring one into view.
//!
//! Agents draw your messages in their history with a prompt
//! mark at the start of the row (`❯ `, `› `, or `> ` at the first column).
//! The marked rows on screen are lined up with the chat's messages: the
//! screen shows a run of the chat, so the run whose messages agree with the
//! most marked rows is the one shown. A message whose screen text differs
//! from its transcript (a paste shown as `[Pasted text #1]`) still gets its
//! place from its neighbours.

use crate::layout;
use crate::select::row_text;
use crate::view::PaneView;

/// Characters of a message's first line compared with the screen.
const KEY_CHARS: usize = 24;

/// Wheel steps sent at once while the message is far off screen.
const FAR_STEPS: u32 = 5;

/// What a message is known by on screen: its first line with whitespace
/// collapsed, cut to `KEY_CHARS`.
pub fn key(text: &str) -> String {
    let first = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    first
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(KEY_CHARS)
        .collect()
}

/// The text after a prompt mark at the start of `row`, if it has one.
fn prompt_text(row: &str) -> Option<&str> {
    if let Some(rest) = row.strip_prefix("> ") {
        return Some(rest);
    }
    let row = row.trim_start();
    row.strip_prefix("❯ ").or_else(|| row.strip_prefix("› "))
}

/// A row that is a horizontal rule, as above an input box.
fn is_rule(row: &str) -> bool {
    let row = row.trim();
    row.starts_with('─') && row.chars().filter(|c| *c == '─').count() >= 3
}

/// The marked rows among the `height` rows of `screen` from `top`: their
/// row on screen and key. The input box (a marked row under a rule, or the
/// row holding the cursor) is left out.
pub fn prompts(screen: &PaneView, top: u16, height: u16) -> Vec<(u16, String)> {
    let cursor = screen.cursor.filter(|c| c.visible).map(|c| c.y);
    let first = usize::from(top.saturating_sub(1));
    let mut under_rule = false;
    let mut out = Vec::new();
    for (y, row) in screen
        .rows
        .iter()
        .enumerate()
        .skip(first)
        .take(usize::from(height) + usize::from(top) - first)
    {
        let (text, _) = row_text(row);
        let y = layout::cells(y);
        if y >= top
            && !under_rule
            && Some(y) != cursor
            && let Some(rest) = prompt_text(&text)
        {
            let k = key(rest);
            if !k.is_empty() {
                out.push((y - top, k));
            }
        }
        under_rule = is_rule(&text);
    }
    out
}

/// True when screen text and a message's key name the same message: one
/// starts with the other, as a slash command shows with its arguments.
fn same(screen: &str, message: &str) -> bool {
    !message.is_empty() && (screen.starts_with(message) || message.starts_with(screen))
}

/// The messages on screen and their rows, given the chat's message `keys`
/// and the screen's marked rows. Among equally good runs the one nearest
/// `near` (the message last seen first on screen) wins, else the newest.
/// Empty when no marked row matches any message.
pub fn seen(keys: &[String], prompts: &[(u16, String)], near: Option<usize>) -> Vec<(usize, u16)> {
    let n = isize::try_from(keys.len()).unwrap_or(isize::MAX);
    let k = isize::try_from(prompts.len()).unwrap_or(isize::MAX);
    let at = |j: isize, i: isize| usize::try_from(j + i).ok().filter(|&m| m < keys.len());
    let mut best: Option<(usize, isize)> = None;
    for j in (1 - k)..n {
        let score = (0..k)
            .filter(|&i| at(j, i).is_some_and(|m| same(&prompts[i.unsigned_abs()].1, &keys[m])))
            .count();
        if score == 0 {
            continue;
        }
        // Later runs come later, so a tie in distance goes to the newer.
        let better = match best {
            None => true,
            Some((s, b)) => {
                score > s
                    || (score == s
                        && near.is_none_or(|c| {
                            let c = isize::try_from(c).unwrap_or(isize::MAX);
                            j.abs_diff(c) <= b.abs_diff(c)
                        }))
            }
        };
        if better {
            best = Some((score, j));
        }
    }
    let Some((_, j)) = best else {
        return Vec::new();
    };
    (0..k)
        .filter_map(|i| at(j, i).map(|m| (m, prompts[i.unsigned_abs()].0)))
        .collect()
}

/// The message being read: the first on screen, else the one last seen
/// first, else the newest.
pub fn current(seen: &[(usize, u16)], last: Option<usize>, messages: usize) -> usize {
    seen.first()
        .map(|s| s.0)
        .or(last)
        .unwrap_or(messages.saturating_sub(1))
}

/// The next wheel steps toward `target` on a screen `height` rows high:
/// `None` once its row is in the top half, else whether to scroll up (to
/// older messages) and how many steps. Far off screen it steps
/// `FAR_STEPS` at once, beside a neighbour on screen one.
pub fn step(
    target: usize,
    seen: &[(usize, u16)],
    height: u16,
    current: usize,
) -> Option<(bool, u32)> {
    if let Some(&(_, row)) = seen.iter().find(|(m, _)| *m == target) {
        return (row >= height / 2).then_some((false, 1));
    }
    let up = match (seen.first(), seen.last()) {
        (Some(&(first, _)), _) if target < first => true,
        (_, Some(&(last, _))) if target > last => false,
        _ => target < current,
    };
    let near = seen.iter().any(|(m, _)| m.abs_diff(target) <= 1);
    Some((up, if near { 1 } else { FAR_STEPS }))
}
