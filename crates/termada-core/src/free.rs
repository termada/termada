//! Freeing local transcripts: the agent's own files of archived sessions
//! are removed from this machine only when the rule asks, only once a
//! store has a checked copy of the bundle, and only when each file still
//! matches the bundle's copy. A base goes only with every fork that
//! reads its history from it. Reads and removes files, so callers keep it
//! off the core.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use termada_agents::archive::{archive_spec, forks_by_base};
use termada_agents::saved;
use termada_archive::bundle::sha256_file;
use termada_config::ArchiveConfig;
use termada_proto::{ArchivedSession, FreePlan, FreeRefusal, FreeSession, Model, SessionId};

/// [`plan`] with the config file, home folder, and fork folders as they
/// are now.
pub fn plan_now(model: &Model, only: Option<&BTreeSet<SessionId>>) -> FreePlan {
    let settings = crate::panes::settings();
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let fork_roots: Vec<PathBuf> = model
        .archived
        .values()
        .find_map(forking_spec)
        .map(|spec| termada_agents::archive::fork_roots(&spec))
        .unwrap_or_default();
    plan(model, &settings.archive, &home, &fork_roots, only)
}

/// Frees the confirmed sessions in `only` as a plan made now allows.
/// Returns the files and bytes removed per session, and every confirmed
/// session whose files stayed, with the reason.
pub fn free_now(
    model: &Model,
    only: &BTreeSet<SessionId>,
) -> (Vec<(SessionId, u32, u64)>, Vec<FreeRefusal>) {
    let plan = plan_now(model, Some(only));
    let removed = remove(model, &plan);
    let mut refused = plan.refused;
    let unplanned: Vec<FreeRefusal> = only
        .iter()
        .filter(|s| {
            !removed.iter().any(|(r, _, _)| r == *s) && !refused.iter().any(|r| r.session == **s)
        })
        .map(|&session| FreeRefusal {
            session,
            title: model.archived.get(&session).and_then(|a| a.title.clone()),
            reason: "its rule keeps its files, or none are left on this machine".into(),
        })
        .collect();
    refused.extend(unplanned);
    (removed, refused)
}

/// What freeing would remove now: every archived session (or only those
/// in `only`) whose rule says `free_transcripts`, with the files still on
/// this machine, and the ones that must stay with the reason.
/// `fork_roots` are the folders searched for forks.
pub fn plan(
    model: &Model,
    archive: &ArchiveConfig,
    home: &Path,
    fork_roots: &[PathBuf],
    only: Option<&BTreeSet<SessionId>>,
) -> FreePlan {
    let mut refused = Vec::new();
    let mut ready: Vec<(&ArchivedSession, Vec<(PathBuf, u64)>)> = Vec::new();
    // Transcripts sessions open in Termada use, such as a conversation
    // resumed by hand after it was archived.
    let open: BTreeSet<PathBuf> = model
        .sessions
        .values()
        .filter(|s| !model.archived.contains_key(&s.id))
        .filter_map(|s| s.agent_session_path.as_deref())
        .map(|p| canonical(&saved::on_disk(p)))
        .collect();
    for a in model.archived_newest() {
        if only.is_some_and(|only| !only.contains(&a.session.id))
            || !archive.rule_for(&a.project, home).free_transcripts
        {
            continue;
        }
        match on_disk(a, &open) {
            Ok(present) if present.is_empty() => {}
            Ok(present) => ready.push((a, present)),
            Err(reason) => refused.push(refusal(a, reason)),
        }
    }
    keep_families(&mut ready, &mut refused, fork_roots);
    FreePlan {
        sessions: ready
            .into_iter()
            .map(|(a, present)| FreeSession {
                session: a.session.id,
                title: a.title.clone(),
                bytes: present.iter().map(|(_, size)| size).sum(),
                files: present.into_iter().map(|(file, _)| file).collect(),
            })
            .collect(),
        refused,
    }
}

/// Removes the files `plan` lists, then the folders that held only them
/// below the folder of each session's transcript. Returns, per session,
/// the files and bytes removed.
pub fn remove(model: &Model, plan: &FreePlan) -> Vec<(SessionId, u32, u64)> {
    plan.sessions
        .iter()
        .map(|s| {
            let root = model
                .archived
                .get(&s.session)
                .and_then(|a| a.files.first()?.path.parent().map(Path::to_path_buf));
            let (mut files, mut bytes) = (0u32, 0u64);
            for file in &s.files {
                let size = std::fs::metadata(file).map_or(0, |m| m.len());
                match std::fs::remove_file(file) {
                    Ok(()) => {
                        files += 1;
                        bytes += size;
                        if let Some(root) = &root {
                            remove_empty_parents(file, root);
                        }
                    }
                    Err(e) => {
                        tracing::warn!(session = %s.session, file = %file.display(), error = %e, "cannot free a transcript file");
                    }
                }
            }
            (s.session, files, bytes)
        })
        .collect()
}

/// The archived files of `a` still on this machine, each with its size,
/// when they can go: refused when the bundle has no checked copy in any
/// store, a file differs from the bundle's copy, or a session in `open`
/// uses it.
fn on_disk(a: &ArchivedSession, open: &BTreeSet<PathBuf>) -> Result<Vec<(PathBuf, u64)>, String> {
    let files = &a.files;
    if !a.uploads.values().any(|u| u.verified_ms.is_some()) {
        return Err("no store has a checked copy of its bundle yet".into());
    }
    let mut present = Vec::new();
    for f in files {
        match std::fs::symlink_metadata(&f.path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("cannot check {}: {e}", f.path.display())),
            Ok(_) => {}
        }
        if open.contains(&canonical(&f.path)) {
            return Err(format!(
                "{} is open in Termada in another pane: close that session first",
                f.path.display()
            ));
        }
        let (sha, size) =
            sha256_file(&f.path).map_err(|e| format!("cannot read {}: {e}", f.path.display()))?;
        if sha != f.sha256 || size != f.size {
            return Err(format!(
                "{} changed since it was archived, so it holds what the bundle lacks",
                f.path.display()
            ));
        }
        present.push((f.path.clone(), size));
    }
    Ok(present)
}

/// The archive spec of `a`'s agent, when its forks read from their base.
fn forking_spec(a: &ArchivedSession) -> Option<termada_agents::archive::ArchiveSpec> {
    archive_spec(a.session.agent.as_deref()?).filter(|s| !s.base_pointers.is_empty())
}

/// Moves to `refused` each session a fork on this machine still
/// reads its history from, unless that fork's file is freed in the same
/// plan; repeats until nothing more moves, since a base refused may strand
/// nothing but a fork refused may strand its base.
fn keep_families(
    ready: &mut Vec<(&ArchivedSession, Vec<(PathBuf, u64)>)>,
    refused: &mut Vec<FreeRefusal>,
    fork_roots: &[PathBuf],
) {
    let Some(spec) = ready.iter().find_map(|(a, _)| forking_spec(a)) else {
        return;
    };
    let forks = forks_by_base(&spec, fork_roots);
    loop {
        let freed: BTreeSet<PathBuf> = ready
            .iter()
            .flat_map(|(_, present)| present.iter().map(|(file, _)| canonical(file)))
            .collect();
        let stranded = ready.iter().enumerate().find_map(|(i, (a, _))| {
            let id = a
                .session
                .agent_session_id
                .as_ref()
                .filter(|_| forking_spec(a).is_some())?;
            let fork = forks
                .get(id)?
                .iter()
                .find(|f| !freed.contains(&canonical(f)))?;
            Some((i, fork.clone()))
        });
        let Some((i, fork)) = stranded else {
            return;
        };
        let (a, _) = ready.remove(i);
        refused.push(refusal(
            a,
            format!(
                "a fork on this machine reads its history from it ({}): free them together",
                fork.display()
            ),
        ));
    }
}

fn refusal(a: &ArchivedSession, reason: String) -> FreeRefusal {
    FreeRefusal {
        session: a.session.id,
        title: a.title.clone(),
        reason,
    }
}

/// `path` with links resolved, so two names for one file compare equal.
fn canonical(path: &Path) -> PathBuf {
    termada_support::fs::canonical(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Removes the folders above `file` left empty, up to but not including
/// `root`.
fn remove_empty_parents(file: &Path, root: &Path) {
    let mut dir = file.parent();
    while let Some(d) = dir {
        if d == root || !d.starts_with(root) || std::fs::remove_dir(d).is_err() {
            return;
        }
        dir = d.parent();
    }
}
