//! How full an agent's context is, and when its usage limit resets, from
//! what Claude Code leaves behind: its transcript, and the text of a
//! rate-limit failure.

use std::path::Path;
use std::sync::LazyLock;

use jiff::civil::Time;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use regex::Regex;
use serde_json::Value;

/// Tokens in the context after Claude Code's last main-conversation reply:
/// its input, cache, and output tokens. A subagent's replies
/// (`isSidechain`) are left out.
pub fn context_tokens(transcript: &Path) -> Option<u64> {
    crate::tail::rows(transcript)?
        .into_iter()
        .rev()
        .filter(|l| l.get("type").and_then(Value::as_str) == Some("assistant"))
        .filter(|l| l.get("isSidechain").and_then(Value::as_bool) != Some(true))
        .find_map(|l| {
            let usage = l.pointer("/message/usage")?;
            let count = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
            Some(
                count("input_tokens")
                    + count("cache_creation_input_tokens")
                    + count("cache_read_input_tokens")
                    + count("output_tokens"),
            )
        })
}

/// `…|1792440000`: the reset as Unix seconds.
static EPOCH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\|(\d{10})\b").unwrap_or_else(|e| unreachable!("{e}")));

/// `resets 3pm`, `resets at 9:30am (Europe/Paris)`.
static RESETS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bresets (?:at )?(\d{1,2})(?::(\d{2}))?\s*(am|pm)(?:\s*\(([^)]+)\))?")
        .unwrap_or_else(|e| unreachable!("{e}"))
});

/// When a usage limit resets, in Unix milliseconds, from the text Claude
/// Code shows: `|<seconds>` at the end of the message, or `resets 3pm` with
/// an optional `(Zone/Name)`, read as the next such time after `now_ms` in
/// that zone, else in `local`. Other text gives `None`.
pub fn reset_time(text: &str, now_ms: i64, local: &TimeZone) -> Option<i64> {
    if let Some(m) = EPOCH.captures(text) {
        return m[1].parse::<i64>().ok()?.checked_mul(1000);
    }
    let m = RESETS.captures(text)?;
    let hour: i8 = m[1].parse().ok()?;
    let minute: i8 = m.get(2).map_or(Some(0), |v| v.as_str().parse().ok())?;
    if !(1..=12).contains(&hour) {
        return None;
    }
    let pm = m[3].eq_ignore_ascii_case("pm");
    let hour = hour % 12 + if pm { 12 } else { 0 };
    let zone = match m.get(4) {
        Some(name) => TimeZone::get(name.as_str()).ok()?,
        None => local.clone(),
    };
    let now = Timestamp::from_millisecond(now_ms).ok()?.to_zoned(zone);
    let at = Time::new(hour, minute, 0, 0).ok()?;
    let today = now.with().time(at).build().ok()?;
    let next = if today > now {
        today
    } else {
        today.checked_add(1.day()).ok()?
    };
    Some(next.timestamp().as_millisecond())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use jiff::Timestamp;
    use jiff::tz::TimeZone;
    use serde_json::json;

    use super::*;

    fn ms(at: &str) -> i64 {
        at.parse::<Timestamp>().unwrap().as_millisecond()
    }

    #[test]
    fn context_tokens_skips_sidechains() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let lines = [
            json!({"type": "user", "message": {"content": "hi"}}),
            json!({"type": "assistant", "message": {"usage": {
                "input_tokens": 100, "cache_creation_input_tokens": 20,
                "cache_read_input_tokens": 3000, "output_tokens": 50}}}),
            json!({"type": "assistant", "isSidechain": true, "message": {"usage": {
                "input_tokens": 9, "output_tokens": 9}}}),
            json!({"type": "assistant", "message": {"content": "no usage"}}),
        ];
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(&path, text).unwrap();
        assert_eq!(context_tokens(&path), Some(3170));
        assert_eq!(context_tokens(&dir.path().join("missing.jsonl")), None);
    }

    #[test]
    fn reset_time_formats() {
        let now = ms("2026-10-19T12:00:00Z");
        let utc = TimeZone::UTC;
        assert_eq!(
            reset_time("limit reached|1792440000", now, &utc),
            Some(1_792_440_000_000)
        );
        assert_eq!(
            reset_time(
                "You've hit your limit · resets 3pm (America/New_York)",
                now,
                &utc
            ),
            Some(ms("2026-10-19T19:00:00Z"))
        );
        assert_eq!(
            reset_time("resets 9:30am", now, &utc),
            Some(ms("2026-10-20T09:30:00Z"))
        );
        assert_eq!(reset_time("try later", now, &utc), None);
        assert_eq!(reset_time("resets 3pm (Not/AZone)", now, &utc), None);
    }
}
