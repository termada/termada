//! Archiving a session: its agent transcript, Termada's records, its
//! checkpoints, and a readable transcript in one bundle in this machine's
//! archive folder. Runs off the core; the core records the outcome.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use age::x25519::Identity;
use termada_agents::saved::{self, Saved};
use termada_archive::{bundle, keys, records, secrets, store};
use termada_config::ArchiveConfig;
use termada_proto::{
    AgentFile, ArchiveEntry, ArchivedSession, ArchivedWorktree, Model, SessionId, Upload,
};

use crate::paths::Paths;

/// This machine's secret store.
fn store() -> Result<Box<dyn secrets::SecretStore>, String> {
    secrets::secret_home()
        .map(secrets::open)
        .ok_or_else(|| "cannot find the config folder: set HOME or TERMADA_HOME".to_owned())
}

/// This machine's archive key, or a new one kept now.
pub fn key_or_new() -> Result<Identity, String> {
    let store = store()?;
    keys::stored_or_new(store.as_ref()).map_err(|e| e.to_string())
}

/// This machine's archive key; an error says how to make one.
pub fn key() -> Result<Identity, String> {
    let store = store()?;
    keys::stored(store.as_ref())
        .map_err(|e| e.to_string())?
        .ok_or_else(|| {
            format!(
                "the archive key is missing from {}: put back the recovery key you saved with \
                 `termada archive key --import <file>`",
                store.describe()
            )
        })
}

/// The bundle file of `session` in the archive folder.
pub fn bundle_path(paths: &Paths, session: SessionId) -> PathBuf {
    paths.archive().join(format!("{session}.termada"))
}

/// Writes `session`'s bundle, encrypted to `identity`, and returns what the
/// archive keeps of it, with a waiting upload for each store the project's
/// rule in `archive` sends to. The agent's own files stay where they are.
pub fn build(
    model: &Model,
    session: SessionId,
    paths: &Paths,
    identity: &Identity,
    now_ms: i64,
    archive: &ArchiveConfig,
) -> Result<ArchivedSession, String> {
    let records = records::records(model, session)
        .ok_or_else(|| format!("session {session} is gone; nothing was archived"))?;
    let s = &records.session;
    let project = model
        .panes
        .get(&s.pane)
        .map(|p| p.cwd.clone())
        .ok_or_else(|| format!("session {session} has no pane; nothing was archived"))?;
    let agent = agent_files(s.agent.as_deref(), s.agent_session_path.as_deref());
    let out = bundle_path(paths, session);
    // Diffs are worth keeping but not worth losing the conversation over:
    // a repository since deleted only leaves them out.
    let checkpoints = checkpoint_bundle(model, session, paths, &out).unwrap_or_else(|e| {
        tracing::warn!(%session, error = %e, "archived without checkpoints");
        None
    });
    let input = bundle::BundleInput {
        agent: s.agent.clone(),
        agent_session_id: s.agent_session_id.clone(),
        project: project.clone(),
        session: serde_json::to_value(s).map_err(|e| e.to_string())?,
        created_ms: now_ms,
        agent_root: agent.root.unwrap_or_else(|| project.clone()),
        agent_files: agent.files,
        records: records::to_cbor(&records),
        checkpoints: checkpoints.clone(),
        transcript: records::transcript(&records, &project),
    };
    let written = bundle::write(&input, identity, &out);
    if let Some(file) = &checkpoints {
        let _ = std::fs::remove_file(file);
    }
    let manifest = written.map_err(|e| e.to_string())?;
    let files = manifest
        .files
        .into_iter()
        .filter_map(|f| {
            Some(AgentFile {
                path: f.original?,
                size: f.size,
                sha256: f.sha256,
            })
        })
        .collect();
    let (sha256, size) = bundle::sha256_file(&out).map_err(|e| e.to_string())?;
    let uploads = targets(archive, &project, session);
    let worktree = worktree_of(&project);
    Ok(ArchivedSession {
        session: s.clone(),
        project,
        title: s.title.clone(),
        first_ms: records.turns.first().map(|t| t.started_ms),
        last_ms: records
            .turns
            .last()
            .map(|t| t.ended_ms.unwrap_or(t.started_ms)),
        summary: s.last_summary.clone(),
        turns: u32::try_from(records.turns.len()).unwrap_or(u32::MAX),
        base: agent.base,
        uploads,
        bundle_removed_ms: None,
        files,
        freed_ms: None,
        worktree,
        entry: ArchiveEntry {
            bundle: out,
            size,
            sha256,
            created_ms: now_ms,
        },
    })
}

/// The linked worktree `project` is in, with its main checkout and branch;
/// `None` outside one or on a detached `HEAD`.
fn worktree_of(project: &Path) -> Option<ArchivedWorktree> {
    if !termada_review::git::is_linked_worktree(project) {
        return None;
    }
    let top = termada_review::git::repo_root(project).ok()?;
    let trees = termada_review::git::list(&top).ok()?;
    let main = trees.first()?.path.clone();
    let branch = trees.iter().find(|t| t.path == top)?.branch.clone()?;
    Some(ArchivedWorktree { main, top, branch })
}

/// Checks the removed worktree `w` out again from its branch.
fn check_out_again(w: &ArchivedWorktree) -> Result<String, String> {
    let gone = |what: &str| {
        format!(
            "the worktree {} is gone and {what}: create it again, then unarchive",
            w.top.display()
        )
    };
    if !w.main.is_dir() {
        return Err(gone(&format!("so is its repository {}", w.main.display())));
    }
    if !termada_review::git::branch_exists(&w.main, &w.branch).map_err(|e| e.to_string())? {
        return Err(gone(&format!("so is its branch {}", w.branch)));
    }
    termada_review::git::add(&w.main, &w.top, &w.branch, None, false).map_err(|e| {
        format!(
            "cannot check {} out at {} again: {e}",
            w.branch,
            w.top.display()
        )
    })?;
    Ok(format!(
        "checked {} out at {} again",
        w.branch,
        w.top.display()
    ))
}

/// The stores `project`'s rule sends to, each with the object name the
/// bundle gets there.
fn targets(
    archive: &ArchiveConfig,
    project: &Path,
    session: SessionId,
) -> BTreeMap<String, Upload> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    archive
        .rule_for(project, &home)
        .stores
        .iter()
        .filter_map(|name| {
            let config = archive.store(name)?;
            Some((
                name.clone(),
                Upload::waiting(store::object_key(&config.prefix, session)),
            ))
        })
        .collect()
}

/// The agent's transcript files, the folder they are kept relative to, and
/// the session a fork depends on.
struct AgentFiles {
    root: Option<PathBuf>,
    files: Vec<PathBuf>,
    base: Option<String>,
}

fn agent_files(agent: Option<&str>, transcript: Option<&Path>) -> AgentFiles {
    let found = agent
        .and_then(termada_agents::archive::archive_spec)
        .zip(transcript);
    match found {
        Some((spec, transcript)) => AgentFiles {
            root: transcript.parent().map(Path::to_path_buf),
            files: termada_agents::archive::transcript_files(&spec, &saved::on_disk(transcript)),
            base: termada_agents::archive::fork_base(&spec, transcript),
        },
        None => AgentFiles {
            root: None,
            files: Vec::new(),
            base: None,
        },
    }
}

/// Writes the session's checkpoints beside `out` as a git bundle; `None`
/// when it has none. Only the repository of its newest checkpoint is
/// carried: a session's turns all run in one almost always.
fn checkpoint_bundle(
    model: &Model,
    session: SessionId,
    paths: &Paths,
    out: &Path,
) -> Result<Option<PathBuf>, String> {
    let points: Vec<_> = model
        .turns_of(session)
        .into_iter()
        .flat_map(crate::domain::turn_checkpoints)
        .collect();
    let Some(newest) = points.iter().max_by_key(|p| p.captured_ms) else {
        return Ok(None);
    };
    let commits: Vec<String> = points
        .iter()
        .filter(|p| p.top == newest.top)
        .map(|p| p.commit.clone())
        .collect();
    let mut name = out.as_os_str().to_owned();
    name.push(".checkpoints");
    let file = PathBuf::from(name);
    let _ = std::fs::remove_file(&file);
    let written =
        termada_review::git::checkpoint::bundle(&newest.top, &paths.objects(), &commits, &file)
            .map_err(|e| format!("cannot bundle the session's checkpoints: {e}"))?;
    Ok(written.then_some(file))
}

/// Puts an archived session's agent files back where the agent keeps them
/// and its checkpoints back in the object folder. A file is written only
/// where none exists; one with the archived bytes counts as restored, and
/// any other stops the unarchive with its path. A fork's base comes
/// back first when its file is missing. Returns notes for the user, such
/// as a check that could not run.
pub fn restore(
    archived: &ArchivedSession,
    all: &BTreeMap<SessionId, ArchivedSession>,
    paths: &Paths,
    identity: &Identity,
    history_home: Option<&Path>,
) -> Result<Vec<String>, String> {
    let mut notes = Vec::new();
    if !archived.project.is_dir()
        && let Some(w) = &archived.worktree
    {
        notes.push(check_out_again(w)?);
    }
    if !archived.project.is_dir() {
        return Err(format!(
            "the project folder {} is gone: create it again, then unarchive",
            archived.project.display()
        ));
    }
    if let Some(base) = base_of(archived, all) {
        restore_one(
            base,
            paths,
            identity,
            history_home,
            Existing::Keep,
            &mut notes,
        )?;
    }
    restore_one(
        archived,
        paths,
        identity,
        history_home,
        Existing::Same,
        &mut notes,
    )?;
    Ok(notes)
}

/// The archived session `archived` was forked from, when it is in the
/// archive too and must come back first.
pub fn base_of<'a>(
    archived: &ArchivedSession,
    all: &'a BTreeMap<SessionId, ArchivedSession>,
) -> Option<&'a ArchivedSession> {
    let base = archived.base.as_ref()?;
    all.values().find(|a| {
        a.session.id != archived.session.id
            && a.session.agent == archived.session.agent
            && a.session.agent_session_id.as_ref() == Some(base)
    })
}

/// What to do with an agent file that exists already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Existing {
    /// Leave it, whatever it holds: a base only comes back when missing.
    Keep,
    /// It must hold the archived bytes.
    Same,
}

/// Restores one bundle's agent files and checkpoints.
fn restore_one(
    archived: &ArchivedSession,
    paths: &Paths,
    identity: &Identity,
    history_home: Option<&Path>,
    existing: Existing,
    notes: &mut Vec<String>,
) -> Result<(), String> {
    let entry = &archived.entry;
    let (sha, _) = bundle::sha256_file(&entry.bundle).map_err(|e| e.to_string())?;
    if sha != entry.sha256 {
        return Err(format!(
            "the bundle {} changed since it was archived: put back the copy that was archived",
            entry.bundle.display()
        ));
    }
    let staging = unpack_folder(paths, archived.session.id);
    let result = bundle::unpack(&entry.bundle, identity, &staging)
        .map_err(|e| e.to_string())
        .and_then(|manifest| {
            let written = put_back(&manifest, &staging, existing)?;
            if let Err(e) = history_check(archived, &manifest, history_home, notes) {
                for file in &written {
                    let _ = std::fs::remove_file(file);
                }
                return Err(e);
            }
            let checkpoints = staging.join("termada/checkpoints.bundle");
            if checkpoints.is_file()
                && let Err(e) = termada_review::git::checkpoint::unbundle(
                    &archived.project,
                    &paths.objects(),
                    &checkpoints,
                )
            {
                notes.push(format!(
                    "the turn checkpoints did not come back ({e}); turn diffs are missing"
                ));
            }
            Ok(())
        });
    let _ = std::fs::remove_dir_all(&staging);
    result
}

/// Removes bundles unpacked by a daemon that stopped mid-unarchive: their
/// agent files are decrypted. Run at start, before any unarchive.
pub fn clear_unpacked(paths: &Paths) {
    let Ok(entries) = std::fs::read_dir(paths.archive()) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.')
            && name.contains(".restore-")
            && let Err(e) = std::fs::remove_dir_all(entry.path())
        {
            tracing::warn!(folder = %entry.path().display(), error = %e, "unpacked bundle not removed");
        }
    }
}

/// A new folder name in the archive folder to unpack a bundle into; see
/// [`clear_unpacked`].
fn unpack_folder(paths: &Paths, session: SessionId) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    paths.archive().join(format!(
        ".{session}.restore-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

/// Writes the unpacked agent files to their original paths; returns the
/// files written. Every path is checked before any is written.
fn put_back(
    manifest: &bundle::Manifest,
    staging: &Path,
    existing: Existing,
) -> Result<Vec<PathBuf>, String> {
    let mut todo = Vec::new();
    for file in &manifest.files {
        let Some(original) = &file.original else {
            continue;
        };
        match std::fs::symlink_metadata(original) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                todo.push((staging.join(&file.path), original.clone()));
            }
            Err(e) => return Err(format!("cannot check {}: {e}", original.display())),
            Ok(_) if existing == Existing::Keep => {}
            Ok(_) => {
                let same = bundle::sha256_file(original)
                    .is_ok_and(|(sha, size)| sha == file.sha256 && size == file.size);
                if !same {
                    return Err(taken(original));
                }
            }
        }
    }
    let mut written = Vec::new();
    for (from, to) in todo {
        match place(&from, &to) {
            Ok(()) => written.push(to),
            Err(e) => {
                for file in &written {
                    let _ = std::fs::remove_file(file);
                }
                return Err(e);
            }
        }
    }
    Ok(written)
}

fn taken(path: &Path) -> String {
    format!(
        "{} exists with other contents: move it away, then unarchive again",
        path.display()
    )
}

/// Copies `from` to a temporary name beside `to`, then links it into
/// place, which fails rather than replace a file that appeared since.
fn place(from: &Path, to: &Path) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("cannot restore {}: {e}", to.display());
    let dir = to.parent().ok_or_else(|| taken(to))?;
    std::fs::create_dir_all(dir).map_err(failed)?;
    let name = to.file_name().unwrap_or_default().to_string_lossy();
    let temp = dir.join(format!(".{name}.termada-{}", std::process::id()));
    std::fs::copy(from, &temp).map_err(failed)?;
    let linked = std::fs::hard_link(&temp, to);
    let _ = std::fs::remove_file(&temp);
    match linked {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(taken(to)),
        Err(e) => Err(failed(e)),
    }
}

/// For an agent with a history index, checks that the restored transcript
/// holds at least what the index has recorded of the thread; a shorter copy
/// is stale. An index that cannot be read is noted, not fatal.
fn history_check(
    archived: &ArchivedSession,
    manifest: &bundle::Manifest,
    history_home: Option<&Path>,
    notes: &mut Vec<String>,
) -> Result<(), String> {
    let (Some(agent), Some(thread), Some(home)) = (
        archived.session.agent.as_deref(),
        archived.session.agent_session_id.as_deref(),
        history_home,
    ) else {
        return Ok(());
    };
    let Some(index) = termada_agents::archive::archive_spec(agent).and_then(|s| s.history_index)
    else {
        return Ok(());
    };
    let name = termada_agents::detect::name(agent);
    let Some(rollout) = manifest.files.iter().find_map(|f| f.original.as_ref()) else {
        return Ok(());
    };
    let index = home.join(index);
    if !index.exists() {
        return Ok(());
    }
    let recorded = match history_offset(&index, thread) {
        Ok(Some(offset)) => offset,
        Ok(None) => return Ok(()),
        Err(e) => {
            notes.push(format!(
                "{name}'s history index {} could not be read ({e}); the length of {} was not checked",
                index.display(),
                rollout.display()
            ));
            return Ok(());
        }
    };
    let length = Saved::open(rollout)
        .and_then(|mut f| f.text_len())
        .unwrap_or(0);
    if length < recorded {
        return Err(format!(
            "the archived copy of {} is stale: {name} has recorded {recorded} bytes of this \
             conversation and the copy holds {length}; nothing was restored",
            rollout.display()
        ));
    }
    Ok(())
}

/// How many bytes of `thread`'s transcript the index has recorded, read
/// without writing to the index.
fn history_offset(index: &Path, thread: &str) -> Result<Option<u64>, String> {
    use rusqlite::{Connection, OpenFlags, OptionalExtension};
    let db = Connection::open_with_flags(
        index,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| e.to_string())?;
    let offset: Option<i64> = db
        .query_row(
            "SELECT next_rollout_byte_offset FROM thread_history_projection_state \
             WHERE thread_id = ?1",
            [thread],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    Ok(offset.map(|o| u64::try_from(o).unwrap_or(0)))
}
