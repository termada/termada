//! Getting a Claude Code that stopped saving its conversation to save it
//! again. A Claude Code that takes itself for another session's command
//! keeps no transcript; one setting in its `settings.json` makes it save,
//! at once, and a compaction then writes the conversation down as the
//! summary the agent carries on from.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use jsonc_parser::cst::CstInputValue;
use serde::{Deserialize, Serialize};

use crate::install::{InstallError, io_err, parse, root_object, shape_err, write_atomic};

/// The setting that makes Claude Code save its conversation whatever
/// session it takes itself for.
pub const FORCE_SAVING: &str = "CLAUDE_CODE_FORCE_SESSION_PERSISTENCE";

/// The value Termada gives [`FORCE_SAVING`].
const ON: &str = "1";

/// What [`turn_on`] added, so [`turn_off`] takes back exactly that.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavingRecord {
    /// The settings file.
    pub settings: PathBuf,
    /// The file did not exist before.
    pub created_file: bool,
    /// Its `env` object did not exist before.
    pub created_env: bool,
}

/// Turns saving on in the Claude Code settings at `settings` by setting
/// [`FORCE_SAVING`] in its `env`. `None` when it was set already, so
/// nothing is Termada's to take back. Comments and formatting stay.
pub fn turn_on(settings: &Path) -> Result<Option<SavingRecord>, InstallError> {
    let (text, created_file) = match fs::read_to_string(settings) {
        Ok(text) => (text, false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => ("{}\n".to_owned(), true),
        Err(e) => return Err(io_err("read", settings)(e)),
    };
    let root = parse(&text, settings)?;
    let object = root_object(&root, settings)?;
    let (env, created_env) = match object.get("env") {
        Some(prop) => (
            prop.object_value()
                .ok_or_else(|| shape_err(settings, "`env` must be an object"))?,
            false,
        ),
        None => (object.object_value_or_set("env"), true),
    };
    if env.get(FORCE_SAVING).is_some() {
        return Ok(None);
    }
    env.append(FORCE_SAVING, CstInputValue::String(ON.into()));
    write_atomic(settings, &root.to_string())?;
    Ok(Some(SavingRecord {
        settings: settings.to_path_buf(),
        created_file,
        created_env,
    }))
}

/// Takes back what [`turn_on`] added: the setting while it still says
/// what Termada set, then the `env` object and the file it created once
/// they hold nothing else. Anything the user changed since stays.
pub fn turn_off(record: &SavingRecord) -> Result<(), InstallError> {
    let settings = &record.settings;
    let text = match fs::read_to_string(settings) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(io_err("read", settings)(e)),
    };
    let root = parse(&text, settings)?;
    let object = root_object(&root, settings)?;
    let Some(env) = object.get("env").and_then(|prop| prop.object_value()) else {
        return Ok(());
    };
    let Some(setting) = env.get(FORCE_SAVING) else {
        return Ok(());
    };
    if setting.value().and_then(|v| v.to_serde_value()) != Some(ON.into()) {
        return Ok(());
    }
    setting.remove();
    if record.created_env
        && env.properties().is_empty()
        && let Some(prop) = object.get("env")
    {
        prop.remove();
    }
    if record.created_file && object.properties().is_empty() {
        return fs::remove_file(settings).map_err(io_err("remove", settings));
    }
    write_atomic(settings, &root.to_string())
}

/// One line of a Claude Code transcript, as far as its chain goes: each
/// part of the conversation (messages, system notes, attachments) has an
/// ID and its parent's; the file's bookkeeping lines have none.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    uuid: Option<String>,
    parent_uuid: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    subtype: Option<String>,
    timestamp: Option<String>,
}

impl Entry {
    /// True for the start of the conversation a compaction left, made at
    /// or after `since`.
    fn compacted_since(&self, since: Timestamp) -> bool {
        self.kind.as_deref() == Some("system")
            && self.subtype.as_deref() == Some("compact_boundary")
            && self
                .timestamp
                .as_deref()
                .and_then(|t| t.parse::<Timestamp>().ok())
                .is_some_and(|at| at >= since)
    }
}

/// True when the conversation in the Claude Code transcript at `path` is
/// saved from a compaction made at or after `since`: from its last
/// message back to that compaction every message's parent is in the
/// file, so an agent resuming it gets the summary and all that followed.
pub fn compacted_since(path: &Path, since: Timestamp) -> io::Result<bool> {
    // A line the agent is still writing may end inside a character; it
    // is skipped like any line that does not parse.
    let bytes = fs::read(path)?;
    let text = String::from_utf8_lossy(&bytes);
    let entries: Vec<Entry> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Entry>(line).ok())
        .filter(|entry| entry.uuid.is_some())
        .collect();
    let by_id: std::collections::HashMap<&str, &Entry> = entries
        .iter()
        .filter_map(|e| Some((e.uuid.as_deref()?, e)))
        .collect();
    let Some(mut at) = entries.last() else {
        return Ok(false);
    };
    // Each step goes to another entry, so the walk ends within the file.
    for _ in 0..=entries.len() {
        match at.parent_uuid.as_deref() {
            None => return Ok(at.compacted_since(since)),
            Some(parent) => match by_id.get(parent) {
                Some(entry) => at = entry,
                None => return Ok(false),
            },
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression: a transcript read while the agent was still writing a
    /// line, cut inside a character, failed as unreadable, which ended a
    /// save that should have read the complete lines and waited on.
    #[test]
    fn a_line_cut_inside_a_character_reads_as_unwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s1.jsonl");
        let since = Timestamp::now();
        let complete = format!(
            "{}\n{}\n",
            serde_json::json!({"uuid": "a", "parentUuid": null, "type": "system",
                "subtype": "compact_boundary", "timestamp": since.to_string()}),
            serde_json::json!({"uuid": "b", "parentUuid": "a", "type": "user"}),
        );
        let cut = br#"{"uuid":"c","parentUuid":"b","type":"assistant","text":"caf"#;
        fs::write(&path, [complete.as_bytes(), cut, &[0xC3]].concat()).unwrap();
        assert!(compacted_since(&path, since).unwrap());
    }
}
