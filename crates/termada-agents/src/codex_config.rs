//! Codex's `config.toml`: turning on `[features] hooks = true`, which Codex
//! needs before it runs any hook, and turning it back off exactly. The file
//! is edited as a TOML document, so `features` written in any form is found
//! and every other line stays byte for byte.
//!
//! Adapted from Herdr's `build_codex_config_with_hooks` in
//! `src/integration/config_edit.rs` (Copyright Herdr contributors,
//! Apache-2.0; see NOTICE). Changes: the edit is recorded so remove can undo
//! it, and the deprecated `codex_hooks` key is left alone.

use serde::{Deserialize, Serialize};
use toml_edit::{DocumentMut, Item, Table, TableLike, Value};

/// The config install writes when there is none.
const NEW_CONFIG: &str = "[features]\nhooks = true\n";

/// What install changed in `config.toml`, so remove can undo just that.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FeatureChange {
    /// There was no config; install wrote one.
    CreatedFile,
    /// There was no `features` table; install added this one.
    Appended {
        /// The table's text as install added it.
        text: String,
    },
    /// Install added `hooks = true` to the existing `features` table.
    InsertedLine,
    /// Install set `hooks`, which read `was` (`hooks = <value>`).
    ReplacedLine {
        /// The key as it read before.
        was: String,
    },
}

/// The config with hooks turned on, and what changed; `Ok(None)` when they
/// are on already. `content` is `None` when there is no config file. A
/// config that is not valid TOML, or whose `features` is not a table, is
/// refused rather than edited.
pub fn enable(content: Option<&str>) -> Result<Option<(String, FeatureChange)>, String> {
    let Some(content) = content else {
        return Ok(Some((NEW_CONFIG.to_owned(), FeatureChange::CreatedFile)));
    };
    let mut doc: DocumentMut = content
        .parse()
        .map_err(|e| format!("it is not valid TOML: {e}"))?;
    let change = match doc.get("features") {
        None => {
            let mut table = Table::new();
            table.insert("hooks", toml_edit::value(true));
            doc.insert("features", Item::Table(table));
            let text = doc.to_string();
            let added = text.strip_prefix(content).unwrap_or(NEW_CONFIG).to_owned();
            return Ok(Some((text, FeatureChange::Appended { text: added })));
        }
        Some(item) => {
            let features = item
                .as_table_like()
                .ok_or("its `features` is not a table")?;
            match features.get("hooks") {
                Some(hooks) if hooks.as_bool() == Some(true) => return Ok(None),
                Some(hooks) => FeatureChange::ReplacedLine {
                    was: format!("hooks = {}", hooks.to_string().trim()),
                },
                None => FeatureChange::InsertedLine,
            }
        }
    };
    features_mut(&mut doc)
        .ok_or("its `features` is not a table")?
        .insert("hooks", toml_edit::value(true));
    Ok(Some((doc.to_string(), change)))
}

/// The config with `change` undone; `None` when the file should be
/// deleted. A `hooks` the user changed since, or a config that no longer
/// parses, is left as it is.
pub fn disable(content: &str, change: &FeatureChange) -> Option<String> {
    let Ok(mut doc) = content.parse::<DocumentMut>() else {
        return Some(content.to_owned());
    };
    let Some(features) = features_mut(&mut doc) else {
        return Some(content.to_owned());
    };
    if features.get("hooks").and_then(Item::as_bool) != Some(true) {
        return Some(content.to_owned());
    }
    let was = match change {
        FeatureChange::ReplacedLine { was } => earlier_value(was),
        _ => None,
    };
    match was {
        Some(value) => {
            features.insert("hooks", Item::Value(value));
        }
        None => {
            features.remove("hooks");
        }
    }
    let made_table = matches!(
        change,
        FeatureChange::CreatedFile | FeatureChange::Appended { .. }
    );
    if made_table && features.is_empty() {
        doc.remove("features");
    }
    let text = doc.to_string();
    match change {
        FeatureChange::CreatedFile if text.trim().is_empty() => None,
        // Appending a table can set off it with a blank line the user's
        // text did not have; give that back too.
        FeatureChange::Appended { text: added } if content.ends_with(added.as_str()) => {
            Some(content[..content.len() - added.len()].to_owned())
        }
        _ => Some(text),
    }
}

/// The top-level `features` table, in whichever form the file writes it.
fn features_mut(doc: &mut DocumentMut) -> Option<&mut dyn TableLike> {
    doc.get_mut("features").and_then(Item::as_table_like_mut)
}

/// The value in a recorded `hooks = <value>`, with any comment after it.
fn earlier_value(was: &str) -> Option<Value> {
    let (_, value) = was.split_once('=')?;
    let value = value.trim();
    value
        .parse()
        .ok()
        .or_else(|| value.split('#').next()?.trim().parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression: `features` written as a dotted key, an inline table, or
    /// a last header with no line break was not seen, so a second
    /// `[features]` table was appended and Codex could not read its config.
    #[test]
    fn features_written_any_way_get_hooks_in_place() {
        for config in [
            "features.web_search = true\n",
            "features = { web_search = true }\n",
            "model = \"m\"\n[features]",
        ] {
            let (text, change) = enable(Some(config))
                .expect("a config it can edit")
                .expect("hooks turned on");
            let parsed: toml::Table = text.parse().expect("valid TOML");
            assert_eq!(parsed["features"]["hooks"].as_bool(), Some(true), "{text}");
            // Undone, only a line break may be added after a last line
            // that had none.
            let restored = disable(&text, &change).expect("the file is kept");
            assert_eq!(
                restored.trim_end_matches('\n'),
                config.trim_end_matches('\n')
            );
        }
    }
}
