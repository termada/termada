//! What archiving needs from an integration: the files that hold a
//! session's transcript, and the base session a fork reads its history
//! from. Each agent that supports it ships an `archive.toml`.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::saved;

/// Longest first line read when looking for a fork's base: Codex's
/// session header carries its instructions, so it can be long.
const FIRST_LINE_LIMIT: u64 = 4 * 1024 * 1024;

/// An integration's `archive.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveSpec {
    /// True when a folder named like the transcript, beside it, belongs to
    /// the session.
    pub companion_folder: bool,
    /// JSON pointers into the transcript's first line that name the base
    /// session a fork reads, tried in order.
    pub base_pointers: Vec<String>,
    /// The file in the agent's home recording how long each conversation is.
    #[serde(default)]
    pub history_index: Option<String>,
    /// The folders in the agent's home a fork's transcript can be in.
    #[serde(default)]
    pub fork_folders: Vec<String>,
}

/// The home of the agent whose conversations fork, as this process's
/// environment names it.
pub fn history_home() -> Option<PathBuf> {
    crate::codex::CodexEnv::from_env().home
}

/// The folders holding the transcripts of `spec`'s forks.
pub fn fork_roots(spec: &ArchiveSpec) -> Vec<PathBuf> {
    history_home().map_or_else(Vec::new, |home| {
        spec.fork_folders.iter().map(|f| home.join(f)).collect()
    })
}

/// The `archive.toml` of `agent`, for the agents that ship one.
pub fn archive_spec(agent: &str) -> Option<ArchiveSpec> {
    let text = match agent {
        "claude" => include_str!("../archive/claude.toml"),
        "codex" => include_str!("../archive/codex.toml"),
        _ => return None,
    };
    toml::from_str(text).ok()
}

/// The files that hold the session whose transcript is `transcript`: the
/// transcript, then every regular file in its companion folder, sorted.
/// Symbolic links are left out, so nothing outside is followed.
pub fn transcript_files(spec: &ArchiveSpec, transcript: &Path) -> Vec<PathBuf> {
    let mut files = vec![transcript.to_path_buf()];
    if spec.companion_folder {
        let folder = transcript.with_extension("");
        let mut found = Vec::new();
        regular_files(&folder, &mut found);
        found.sort();
        files.extend(found);
    }
    files
}

/// Every regular file under `dir`, at any depth, not following links.
fn regular_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(items) = std::fs::read_dir(dir) else {
        return;
    };
    for item in items.flatten() {
        let Ok(kind) = item.file_type() else {
            continue;
        };
        if kind.is_dir() {
            regular_files(&item.path(), out);
        } else if kind.is_file() {
            out.push(item.path());
        }
    }
}

/// The agent session ID of the base a fork reads its history from, when
/// the transcript's first line names one.
pub fn fork_base(spec: &ArchiveSpec, transcript: &Path) -> Option<String> {
    let mut file = saved::Saved::open(transcript).ok()?;
    let text = file.text_from(0).ok()??;
    let mut line = String::new();
    BufReader::new(text.take(FIRST_LINE_LIMIT))
        .read_line(&mut line)
        .ok()?;
    let first: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
    spec.base_pointers.iter().find_map(|pointer| {
        first
            .pointer(pointer)
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
    })
}

/// Every transcript (`*.jsonl`, compressed or not) under `roots`, at any
/// depth, that names a base, grouped by that base's session ID: the forks
/// that read their history from it. Symbolic links are not followed.
pub fn forks_by_base(spec: &ArchiveSpec, roots: &[PathBuf]) -> BTreeMap<String, Vec<PathBuf>> {
    let mut files = Vec::new();
    for root in roots {
        regular_files(root, &mut files);
    }
    files.sort();
    let mut forks: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for file in files {
        if saved::plain(&file)
            .extension()
            .is_some_and(|e| e == "jsonl")
            && let Some(base) = fork_base(spec, &file)
        {
            forks.entry(base).or_default().push(file);
        }
    }
    forks
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[cfg(unix)]
    #[test]
    fn claude_takes_the_transcript_and_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let t = dir.path().join("a.jsonl");
        std::fs::write(&t, "{}\n").unwrap();
        std::fs::create_dir_all(dir.path().join("a/subagents")).unwrap();
        std::fs::create_dir_all(dir.path().join("a/tool-results")).unwrap();
        std::fs::write(dir.path().join("a/tool-results/y.txt"), "y").unwrap();
        std::fs::write(dir.path().join("a/subagents/x.jsonl"), "x").unwrap();
        std::os::unix::fs::symlink(&t, dir.path().join("a/link.jsonl")).unwrap();
        std::fs::write(dir.path().join("b.jsonl"), "other session").unwrap();
        let spec = archive_spec("claude").unwrap();
        assert_eq!(
            transcript_files(&spec, &t),
            [
                t.clone(),
                dir.path().join("a/subagents/x.jsonl"),
                dir.path().join("a/tool-results/y.txt"),
            ]
        );
        assert_eq!(fork_base(&spec, &t), None);
    }

    #[test]
    fn codex_takes_the_rollout_only() {
        let dir = tempfile::tempdir().unwrap();
        let t = dir.path().join("rollout-1.jsonl");
        std::fs::write(&t, "{}\n").unwrap();
        std::fs::create_dir_all(dir.path().join("rollout-1")).unwrap();
        std::fs::write(dir.path().join("rollout-1/x"), "x").unwrap();
        let spec = archive_spec("codex").unwrap();
        assert_eq!(transcript_files(&spec, &t), [t]);
    }

    #[test]
    fn codex_fork_names_its_base() {
        let dir = tempfile::tempdir().unwrap();
        let t = dir.path().join("rollout-2.jsonl");
        std::fs::write(
            &t,
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"t2\",\"history_base\":{\"thread_id\":\"t1\",\"end_byte_offset\":420}}}\n{\"later\":1}\n",
        )
        .unwrap();
        let spec = archive_spec("codex").unwrap();
        assert_eq!(fork_base(&spec, &t).as_deref(), Some("t1"));
    }

    #[test]
    fn sessions_without_a_base_have_none() {
        let dir = tempfile::tempdir().unwrap();
        let spec = archive_spec("codex").unwrap();
        for (n, first) in [
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"t3\"}}\n",
            "",
            "not json\n",
            "{\"history_base\":{\"thread_id\":\"\"}}\n",
        ]
        .into_iter()
        .enumerate()
        {
            let t = dir.path().join(format!("r{n}.jsonl"));
            std::fs::write(&t, first).unwrap();
            assert_eq!(fork_base(&spec, &t), None, "{first:?}");
        }
        assert_eq!(fork_base(&spec, &dir.path().join("missing.jsonl")), None);
    }

    #[test]
    fn forks_are_grouped_by_their_base() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = dir.path().join("sessions/2026/10/19");
        let archived = dir.path().join("archived_sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::create_dir_all(&archived).unwrap();
        let fork =
            |id: &str| format!("{{\"payload\":{{\"history_base\":{{\"thread_id\":\"{id}\"}}}}}}\n");
        std::fs::write(sessions.join("rollout-a.jsonl"), fork("t1")).unwrap();
        std::fs::write(archived.join("rollout-b.jsonl"), fork("t1")).unwrap();
        std::fs::write(sessions.join("rollout-c.jsonl"), fork("t2")).unwrap();
        std::fs::write(
            sessions.join("rollout-d.jsonl"),
            "{\"type\":\"session_meta\"}\n",
        )
        .unwrap();
        std::fs::write(sessions.join("notes.txt"), fork("t1")).unwrap();
        let spec = archive_spec("codex").unwrap();
        let found = forks_by_base(
            &spec,
            &[
                dir.path().join("sessions"),
                archived.clone(),
                dir.path().join("none"),
            ],
        );
        assert_eq!(
            found,
            BTreeMap::from([
                (
                    "t1".to_owned(),
                    vec![
                        archived.join("rollout-b.jsonl"),
                        sessions.join("rollout-a.jsonl")
                    ]
                ),
                ("t2".to_owned(), vec![sessions.join("rollout-c.jsonl")]),
            ])
        );
    }

    #[test]
    fn other_agents_have_no_archive_spec() {
        assert!(archive_spec("gemini").is_none());
        assert!(archive_spec("shell").is_none());
    }
}
