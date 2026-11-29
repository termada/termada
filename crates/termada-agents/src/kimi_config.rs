//! Termada's hooks in Kimi Code's `config.toml`: one marked block of
//! `[[hooks]]` tables after the user's own settings, which remove cuts out
//! again.
//!
//! Adapted from Herdr's `src/integration/config_edit.rs`
//! (`build_kimi_config_with_hooks`, `remove_kimi_config_block`; Copyright
//! Herdr contributors, Apache-2.0; see NOTICE). Changes: Termada's markers,
//! and the tables passed in rather than built from Herdr's constants.

/// The line that opens Termada's block.
pub const BEGIN: &str = "# >>> termada kimi integration";
/// The line that closes it.
pub const END: &str = "# <<< termada kimi integration";

/// One `[[hooks]]` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TomlHook {
    /// The hook event.
    pub event: &'static str,
    /// A regular expression on the tool name, for tool events.
    pub matcher: Option<String>,
    /// The command the hook runs.
    pub command: String,
    /// Seconds Kimi waits for it.
    pub timeout: u32,
}

/// `text` with Termada's block, holding `hooks`, after everything else; an
/// older block is replaced. Refused when the result would not be valid
/// TOML, or an older block has lost its end.
pub fn with_hooks(text: &str, hooks: &[TomlHook]) -> Result<String, String> {
    let rest = without_hooks(text)?;
    let rest = rest.trim_end_matches('\n');
    let mut out = String::from(rest);
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str(BEGIN);
    out.push('\n');
    for hook in hooks {
        out.push_str("[[hooks]]\n");
        out.push_str(&format!("event = {}\n", basic_string(hook.event)));
        if let Some(matcher) = &hook.matcher {
            out.push_str(&format!("matcher = {}\n", basic_string(matcher)));
        }
        out.push_str(&format!("command = {}\n", basic_string(&hook.command)));
        out.push_str(&format!("timeout = {}\n\n", hook.timeout));
    }
    out.push_str(END);
    out.push('\n');
    toml::from_str::<toml::Table>(&out)
        .map_err(|e| format!("with Termada's hooks it would not be valid TOML: {e}"))?;
    Ok(out)
}

/// `text` without Termada's block, and without the blank lines it left at
/// the end. Text with no block comes back unchanged; a block that has lost
/// its end is refused, since where it ends is unknown.
pub fn without_hooks(text: &str) -> Result<String, String> {
    if !has_hooks(text) {
        return Ok(text.to_owned());
    }
    let mut kept = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        match (inside, line.trim()) {
            (false, BEGIN) => inside = true,
            (true, END) => inside = false,
            (false, _) => kept.push(line),
            (true, _) => {}
        }
    }
    if inside {
        return Err(format!(
            "Termada's hooks block has no `{END}` line; put it back after Termada's tables"
        ));
    }
    let mut out = kept.join("\n");
    if text.ends_with('\n') && !out.is_empty() {
        out.push('\n');
    }
    while out.ends_with("\n\n") {
        out.pop();
    }
    Ok(out)
}

/// Whether `text` holds Termada's block.
pub fn has_hooks(text: &str) -> bool {
    text.lines().any(|l| l.trim() == BEGIN)
}

/// A TOML basic string.
fn basic_string(value: &str) -> String {
    let mut out = String::from('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hook(event: &'static str, matcher: Option<&'static str>) -> TomlHook {
        TomlHook {
            event,
            matcher: matcher.map(str::to_owned),
            command: "sh '/k/it''s.sh' session \"q\"".into(),
            timeout: 10,
        }
    }

    /// Regression: a block whose end marker was lost ran to the end of
    /// the file, so removing or replacing it dropped the user's lines
    /// after it; and the result was written without checking it parsed.
    #[test]
    fn a_block_without_its_end_is_not_edited() {
        let text = format!("{BEGIN}\n[[hooks]]\nevent = \"Stop\"\n\nmodel = \"k2\"\n");
        assert!(without_hooks(&text).is_err());
        assert!(with_hooks(&text, &[hook("Stop", None)]).is_err());
        // Nor is a result that would not parse.
        assert!(with_hooks("hooks = []\n", &[hook("Stop", None)]).is_err());
    }

    #[test]
    fn kimi_tables_parse_and_round_trip() {
        let hooks = [hook("Stop", None), hook("PreToolUse", Some("^A\\d$"))];
        for original in ["", "model = \"k2\"\n", "# only a comment"] {
            let added = with_hooks(original, &hooks).unwrap();
            let value: toml::Value = toml::from_str(&added).unwrap();
            let tables = value["hooks"].as_array().unwrap();
            assert_eq!(tables[1]["matcher"].as_str(), Some("^A\\d$"));
            assert_eq!(
                tables[0]["command"].as_str(),
                Some("sh '/k/it''s.sh' session \"q\"")
            );
            assert_eq!(with_hooks(&added, &hooks).unwrap(), added);
            let restored = without_hooks(&added).unwrap();
            let expected = if original.ends_with('\n') || original.is_empty() {
                original.to_owned()
            } else {
                format!("{original}\n")
            };
            assert_eq!(restored, expected, "{original:?}");
        }
    }
}
