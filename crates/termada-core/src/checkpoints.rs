//! The checkpoint worker: one thread that captures worktrees for turns, one
//! capture at a time, off the core task, and posts what it captured as
//! events.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::SystemTime;

use termada_proto::{Checkpoint, Event, FileChange, TurnEdge, TurnId, TurnPlace};
use termada_review::git::GitError;
use termada_review::git::checkpoint::{self, Capture};

use crate::domain::RestoreJob;
use crate::now_ms;
use crate::pane_actor::{Fact, Facts};

/// A capture to make.
#[derive(Debug)]
pub enum Job {
    /// A turn started: capture the worktree of each of `dirs` once.
    Start {
        turn: TurnId,
        /// The pane's folder, then folders of worktrees the session worked
        /// in lately.
        dirs: Vec<PathBuf>,
    },
    /// The turn's agent is about to write in, or just wrote in, `dirs`:
    /// capture each worktree the turn has no place in yet, then answer
    /// `done`.
    Watch {
        turn: TurnId,
        /// The folders of the files.
        dirs: Vec<PathBuf>,
        /// Answered once the captures are taken, when someone waits.
        done: Option<tokio::sync::oneshot::Sender<()>>,
    },
    /// A turn ended: capture and count each of its places.
    End {
        turn: TurnId,
        /// The places the model holds, as recorded yet.
        places: Vec<TurnPlace>,
        /// Files the turn's agent wrote, absolute.
        authored: Vec<PathBuf>,
    },
    /// Write files from a checkpoint commit; `done` hears the point saved
    /// first, if the job asked for one, or why it failed.
    Restore {
        /// What to write.
        job: RestoreJob,
        /// Answered when the files are written.
        done: tokio::sync::oneshot::Sender<Result<Option<Checkpoint>, String>>,
    },
    /// Repack each object folder the checkpoints use from the `kept` ones;
    /// a folder only `dropped` ones use is emptied. Posts
    /// [`Fact::OverCap`] when the objects still take over `cap_bytes`.
    /// Captures go on meanwhile.
    Repack {
        /// This worker's own jobs, for the [`Job::Retire`] of each folder.
        queue: mpsc::Sender<Job>,
        /// When `kept` was read: objects written since then stay.
        read: SystemTime,
        /// Checkpoints the model holds.
        kept: Vec<Checkpoint>,
        /// Checkpoints just pruned.
        dropped: Vec<Checkpoint>,
        /// The size cap.
        cap_bytes: u64,
    },
    /// Remove the files a finished pack replaces, unless a capture since
    /// `read` may use them; `done` hears whether they went.
    Retire {
        packed: checkpoint::Packed,
        /// When the packed checkpoints were read.
        read: SystemTime,
        done: mpsc::Sender<bool>,
    },
}

/// Starts the worker; jobs sent to the returned channel run in order.
pub fn spawn(objects: PathBuf, facts: Facts) -> std::io::Result<mpsc::Sender<Job>> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("checkpoints".into())
        .spawn(move || work(&objects, &rx, &facts))?;
    Ok(tx)
}

fn work(objects: &Path, jobs: &mpsc::Receiver<Job>, facts: &Facts) {
    // Start checkpoints this worker took for each open turn, which may not
    // have reached the model when the turn ends. Jobs run in order, so a
    // turn's starts are always taken before its end.
    let mut started: HashMap<TurnId, Vec<Checkpoint>> = HashMap::new();
    // Checkpoints taken since the last repack. Their events may still be on
    // the way to the core, so a repack's `kept`, read from the model, can
    // lack them.
    let mut fresh: Vec<Checkpoint> = Vec::new();
    // When the newest repack's `kept` was read. `fresh` tells what was taken
    // since then only.
    let mut newest_read = None;
    for job in jobs {
        let events = match job {
            Job::Start { turn, dirs } => {
                let (taken, failed) = start_places(objects, turn, &dirs, &[]);
                fresh.extend(taken.iter().cloned());
                started
                    .entry(turn)
                    .or_default()
                    .extend(taken.iter().cloned());
                starts(turn, taken, failed)
            }
            Job::Watch { turn, dirs, done } => {
                let known = started.get(&turn).cloned().unwrap_or_default();
                let (taken, failed) = start_places(objects, turn, &dirs, &known);
                fresh.extend(taken.iter().cloned());
                started
                    .entry(turn)
                    .or_default()
                    .extend(taken.iter().cloned());
                if let Some(done) = done {
                    let _ = done.send(());
                }
                starts(turn, taken, failed)
            }
            Job::End {
                turn,
                places,
                authored,
            } => {
                let mut begun: Vec<Checkpoint> = started.remove(&turn).unwrap_or_default();
                for place in places {
                    if let Some(start) = place.start
                        && !begun.iter().any(|b| b.top == start.top)
                    {
                        begun.push(start);
                    }
                }
                let mut events = Vec::new();
                let mut failed = false;
                for start in begun {
                    // Without its own repository, a folder can open as a
                    // parent's.
                    let end = take(&start.top, objects, turn).filter(|e| e.top == start.top);
                    let Some(end) = end else {
                        failed = true;
                        continue;
                    };
                    fresh.push(end.clone());
                    let files = summarize(objects, turn, &start, &end, &authored);
                    failed |= files.is_none();
                    let top = end.top.clone();
                    events.push(Event::TurnCheckpointed {
                        turn,
                        edge: TurnEdge::End,
                        checkpoint: end,
                    });
                    events.extend(files.map(|files| Event::TurnSummarized {
                        turn,
                        files,
                        top: Some(top),
                    }));
                }
                events.extend(failed.then_some(Event::TurnChangesUnavailable { turn }));
                events
            }
            Job::Restore { job, done } => {
                let outcome = restore(objects, &job);
                if let Ok(Some(point)) = &outcome {
                    fresh.push(point.clone());
                }
                let _ = done.send(outcome);
                continue;
            }
            Job::Repack {
                queue,
                read,
                mut kept,
                dropped,
                cap_bytes,
            } => {
                newest_read = Some(read);
                kept.extend(fresh.drain(..).filter(|c| !dropped.contains(c)));
                let (objects, facts) = (objects.to_owned(), facts.clone());
                let packing = std::thread::Builder::new()
                    .name("checkpoint-pack".into())
                    .spawn(move || {
                        // Files still waiting to be removed would count as
                        // over the cap, and drop checkpoints for nothing.
                        let Some(size) = repack(&objects, &kept, &dropped, read, &queue) else {
                            return;
                        };
                        if size > cap_bytes {
                            tracing::info!(size, cap_bytes, "checkpoints over the size cap");
                            let _ = facts.send(Fact::OverCap);
                        }
                    });
                if let Err(error) = packing {
                    tracing::warn!(%error, "checkpoints not repacked");
                }
                continue;
            }
            Job::Retire { packed, read, done } => {
                let used = newest_read != Some(read)
                    || fresh.iter().any(|c| {
                        c.repo
                            .as_ref()
                            .is_none_or(|id| packed.folder() == objects.join(id))
                    });
                let retired = !used
                    && checkpoint::prune(&packed, read)
                        .inspect_err(|error| {
                            tracing::warn!(%error, "old checkpoint files not removed");
                        })
                        .is_ok();
                let _ = done.send(retired);
                continue;
            }
        };
        if !events.is_empty() && facts.send(Fact::Events(events)).is_err() {
            return;
        }
    }
}

/// Captures the worktree of each of `dirs` that is not one of `known`'s
/// and not captured already for another of `dirs`. A folder that does not
/// exist yet is placed by its nearest existing parent; one outside a
/// repository is skipped. True when a repository could not be captured.
fn start_places(
    objects: &Path,
    turn: TurnId,
    dirs: &[PathBuf],
    known: &[Checkpoint],
) -> (Vec<Checkpoint>, bool) {
    let mut failed = false;
    let mut taken: Vec<Checkpoint> = Vec::new();
    for dir in dirs {
        let Some(dir) = dir.ancestors().find(|d| d.is_dir()) else {
            continue;
        };
        let Ok(top) = termada_review::git::repo_root(dir) else {
            continue;
        };
        let seen = known.iter().chain(&taken).any(|c| c.top == top);
        if seen {
            continue;
        }
        if let Some(mut checkpoint) = take(&top, objects, turn) {
            if !dir.starts_with(&checkpoint.top) {
                checkpoint.opened_from = Some(dir.to_path_buf());
            }
            taken.push(checkpoint);
        } else {
            failed = true;
        }
    }
    (taken, failed)
}

/// The start events for `taken`, and that a capture `failed`.
fn starts(turn: TurnId, taken: Vec<Checkpoint>, failed: bool) -> Vec<Event> {
    taken
        .into_iter()
        .map(|checkpoint| Event::TurnCheckpointed {
            turn,
            edge: TurnEdge::Start,
            checkpoint,
        })
        .chain(failed.then_some(Event::TurnChangesUnavailable { turn }))
        .collect()
}

/// Repacks each object folder the checkpoints use, keeping the `kept`
/// commits, read at `read`. A worktree that no longer opens is skipped;
/// its folder is left as it is unless another worktree of the repository
/// opens. Returns the bytes those folders take, or `None` when some old
/// files stay for a later repack. Other folders do not count: dropping
/// checkpoints cannot make them smaller.
fn repack(
    objects: &Path,
    kept: &[Checkpoint],
    dropped: &[Checkpoint],
    read: SystemTime,
    queue: &mpsc::Sender<Job>,
) -> Option<u64> {
    remove_read(objects);
    let mut folder_of: HashMap<PathBuf, Option<PathBuf>> = HashMap::new();
    // Each folder, a top that opens it, and the commits it keeps.
    let mut folders: BTreeMap<PathBuf, (PathBuf, Vec<String>)> = BTreeMap::new();
    for (c, keep) in kept
        .iter()
        .map(|c| (c, true))
        .chain(dropped.iter().map(|c| (c, false)))
    {
        let folder = folder_of
            .entry(c.top.clone())
            .or_insert_with(|| checkpoint::object_folder(&c.top, objects).ok());
        let Some(folder) = folder.clone() else {
            continue;
        };
        let (_, commits) = folders
            .entry(folder)
            .or_insert_with(|| (c.top.clone(), Vec::new()));
        if keep && !commits.contains(&c.commit) {
            commits.push(c.commit.clone());
        }
    }
    let mut complete = true;
    for (folder, (top, commits)) in &folders {
        let packed = match checkpoint::pack(top, objects, commits) {
            Ok(packed) => packed,
            Err(e) => {
                tracing::warn!(folder = %folder.display(), error = %e, "checkpoints not repacked");
                complete = false;
                continue;
            }
        };
        let (done, retired) = mpsc::channel();
        // Another repository can have taken the worktree's place meanwhile.
        complete &= packed.folder() == *folder
            && queue.send(Job::Retire { packed, read, done }).is_ok()
            && retired.recv().unwrap_or(false);
    }
    complete.then(|| folders.keys().map(|f| size_of(f)).sum())
}

/// Removes what diffs read, in every repository's folder. What stays
/// because a diff is writing meanwhile goes the next time.
fn remove_read(objects: &Path) {
    for folder in std::fs::read_dir(objects).into_iter().flatten().flatten() {
        let _ = std::fs::remove_dir_all(folder.path().join(checkpoint::READ));
    }
}

/// Bytes of every file under `dir`, without what diffs read.
fn size_of(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| match e.file_type() {
            Ok(_) if e.file_name() == checkpoint::READ => 0,
            Ok(t) if t.is_dir() => size_of(&e.path()),
            Ok(_) => e.metadata().map_or(0, |m| m.len()),
            Err(_) => 0,
        })
        .sum()
}

/// Runs a restore job: saves the worktree first when asked, refusing if a
/// file to be written is too large to save, then writes the files.
fn restore(objects: &Path, job: &RestoreJob) -> Result<Option<Checkpoint>, String> {
    let point = if job.save_first {
        let point = take(&job.top, objects, job.turn)
            .ok_or_else(|| "could not save the current state first".to_owned())?;
        if let Some(big) = job.files.iter().find(|f| point.skipped.contains(f)) {
            return Err(format!(
                "{} is too large to save before restoring",
                big.display()
            ));
        }
        Some(point)
    } else {
        None
    };
    checkpoint::restore(&job.top, objects, &job.commit, &job.files).map_err(|e| {
        tracing::warn!(turn = %job.turn, error = %e, "restore failed");
        format!("the files could not be written ({e})")
    })?;
    Ok(point)
}

/// Captures `dir`; `None` outside a repository, or on a failure, which is
/// logged.
fn take(dir: &Path, objects: &Path, turn: TurnId) -> Option<Checkpoint> {
    match checkpoint::capture(dir, objects) {
        Ok(Capture {
            top,
            commit,
            head,
            skipped,
            repo,
        }) => Some(Checkpoint {
            top,
            commit,
            head,
            captured_ms: now_ms(),
            skipped,
            repo: Some(repo),
            opened_from: None,
        }),
        Err(GitError::NotARepo(_)) => None,
        Err(e) => {
            tracing::warn!(%turn, dir = %dir.display(), error = %e, "checkpoint not taken");
            None
        }
    }
}

/// The files changed between two checkpoints, less those that commits from
/// before the turn brought in (a pull or rebase), unless the turn's agent
/// wrote them. Commits made during the turn are its own work and count.
fn summarize(
    objects: &Path,
    turn: TurnId,
    start: &Checkpoint,
    end: &Checkpoint,
    authored: &[PathBuf],
) -> Option<Vec<FileChange>> {
    let top = &end.top;
    let counted = checkpoint::changes(top, objects, &start.commit, &end.commit);
    let moved = match (&start.head, &end.head) {
        (Some(from), Some(to)) if from != to => {
            checkpoint::imported_files(top, objects, from, to, start.captured_ms)
        }
        _ => Ok(Vec::new()),
    };
    let (counted, moved) = match (counted, moved) {
        (Ok(c), Ok(m)) => (c, m),
        (Err(e), _) | (_, Err(e)) => {
            tracing::warn!(%turn, error = %e, "turn files not counted");
            return None;
        }
    };
    Some(
        counted
            .into_iter()
            .filter(|(path, _, _)| !moved.contains(path) || authored.contains(&top.join(path)))
            .map(|(path, added, removed)| FileChange {
                path,
                added,
                removed,
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::process::Command;

    use super::*;

    /// Runs git in `dir` with a test identity and no global config.
    fn git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    #[test]
    fn a_turn_counts_its_agents_commits_but_not_pulled_ones() {
        let repo = tempfile::tempdir().unwrap();
        let dir = repo.path();
        git(dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("README"), "hello\n").unwrap();
        git(dir, &["add", "README"]);
        git(dir, &["commit", "-q", "-m", "init"]);
        // Someone else's older commit, waiting to be pulled.
        git(dir, &["checkout", "-q", "-b", "upstream"]);
        std::fs::write(dir.join("pulled.txt"), "theirs\n").unwrap();
        git(dir, &["add", "pulled.txt"]);
        let old = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
            .args(["commit", "-q", "-m", "theirs"])
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_COMMITTER_DATE", "2020-01-01T00:00:00Z")
            .status()
            .unwrap();
        assert!(old.success());
        git(dir, &["checkout", "-q", "main"]);
        let objects = tempfile::tempdir().unwrap();
        let turn = TurnId::new();
        let start = take(dir, objects.path(), turn).unwrap();

        // The agent edits from its shell, commits, then pulls.
        std::fs::write(dir.join("README"), "changed\n").unwrap();
        git(dir, &["commit", "-q", "-am", "change"]);
        git(dir, &["merge", "-q", "--no-edit", "upstream"]);
        let end = take(dir, objects.path(), turn).unwrap();

        let files = summarize(objects.path(), turn, &start, &end, &[]).unwrap();
        let paths: Vec<PathBuf> = files.into_iter().map(|f| f.path).collect();
        assert_eq!(paths, [PathBuf::from("README")]);
    }

    #[test]
    fn repack_keeps_a_capture_the_model_has_not_heard_of() {
        let repo = tempfile::tempdir().unwrap();
        git(repo.path(), &["init", "-q", "-b", "main"]);
        std::fs::write(repo.path().join("README"), "hello\n").unwrap();
        git(repo.path(), &["add", "README"]);
        git(repo.path(), &["commit", "-q", "-m", "init"]);
        std::fs::write(repo.path().join("README"), "first\n").unwrap();
        let objects = tempfile::tempdir().unwrap();
        let (facts, mut heard) = tokio::sync::mpsc::unbounded_channel();
        let (jobs, rx) = mpsc::channel();

        // An earlier turn's checkpoint, which the model holds.
        let earlier = take(repo.path(), objects.path(), TurnId::new()).unwrap();
        std::fs::write(repo.path().join("README"), "changed\n").unwrap();
        // The core computes `kept` before the next capture's event reaches
        // it.
        jobs.send(Job::Start {
            turn: TurnId::new(),
            dirs: vec![repo.path().to_path_buf()],
        })
        .unwrap();
        jobs.send(Job::Repack {
            queue: jobs.clone(),
            read: std::time::SystemTime::now(),
            kept: vec![earlier],
            dropped: Vec::new(),
            cap_bytes: u64::MAX,
        })
        .unwrap();
        drop(jobs);
        work(objects.path(), &rx, &facts);

        let Some(Fact::Events(events)) = heard.try_recv().ok() else {
            panic!("no capture");
        };
        let Some(Event::TurnCheckpointed { checkpoint, .. }) = events.first() else {
            panic!("no checkpoint in {events:?}");
        };
        std::fs::write(repo.path().join("README"), "later\n").unwrap();
        checkpoint::restore(
            &checkpoint.top,
            objects.path(),
            &checkpoint.commit,
            &[PathBuf::from("README")],
        )
        .expect("the capture survives the repack");
        let readme = std::fs::read_to_string(repo.path().join("README")).unwrap();
        assert_eq!(readme, "changed\n");
    }
}
