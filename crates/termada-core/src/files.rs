//! The review panel's Files tab: a pane's repository listed at the
//! worktree, a turn, or a commit, one file's text, and the history.
//! Runs git, so callers keep it off the core.

use std::path::{Path, PathBuf};

use termada_proto::{
    CommandError, CommitInfo, FILES_LIMIT, FileText, FilesAt, FilesReply, History, Model, PaneId,
};
use termada_review::git::GitError;
use termada_review::git::checkpoint::{self, Blob};
use termada_review::git::files::{self as git_files, LogEntry};
use termada_review::highlight::MAX_BYTES;

use crate::review::{NO_CHECKPOINT, git_failed, inside, looked_at};

/// How many commits the history lists.
const HISTORY_COMMITS: usize = 200;

/// Bytes read to tell a binary file from text, as git does.
const SNIFF_BYTES: usize = 8_000;

/// Where `at` reads from: the repository's top folder, the commit (`None`
/// for the worktree), and its label; or the reply to show instead.
struct Place {
    top: PathBuf,
    rev: Option<String>,
    label: String,
    /// The files a turn changed, when `at` is a turn.
    turn_files: Option<Vec<PathBuf>>,
}

/// Resolves `at` for the pane's folder `dir`; a folder outside a
/// repository or a turn without a checkpoint is a problem to show.
fn resolve(model: &Model, dir: &Path, at: &FilesAt) -> Result<Result<Place, String>, CommandError> {
    let top = |dir: &Path| match termada_review::git::repo_root(dir) {
        Ok(top) => Ok(Ok(top)),
        Err(GitError::NotARepo(d)) => {
            Ok(Err(format!("{} is not in a git repository", d.display())))
        }
        Err(e) => Err(git_failed(&e)),
    };
    Ok(match at {
        FilesAt::Worktree => top(dir)?.map(|top| Place {
            top,
            rev: None,
            label: "worktree".into(),
            turn_files: None,
        }),
        FilesAt::Commit(rev) => top(dir)?.map(|top| Place {
            top,
            rev: Some(rev.clone()),
            label: String::new(),
            turn_files: None,
        }),
        FilesAt::Turn(id) => {
            let turn = model
                .turns
                .get(id)
                .ok_or_else(|| CommandError::not_found("turn", id))?;
            // The turn's place in the pane's worktree, else where it changed
            // most.
            let place = termada_review::git::top_of(dir)
                .and_then(|top| turn.place(&top))
                .or(turn.main_place())
                .or(turn.places.first())
                .filter(|p| p.start.is_some());
            match place {
                None => Err(NO_CHECKPOINT.to_owned()),
                Some(place) => {
                    let n = turn.number;
                    let (rev, label) = match &place.end {
                        Some(end) => (Some(end.commit.clone()), format!("turn {n}")),
                        None => (None, format!("turn {n} (running)")),
                    };
                    Ok(Place {
                        top: place.top.clone(),
                        rev,
                        label,
                        turn_files: place
                            .files
                            .as_ref()
                            .map(|files| files.iter().map(|f| f.path.clone()).collect()),
                    })
                }
            }
        }
    })
}

/// The files of the repository `pane` is in at `at`, at most
/// [`FILES_LIMIT`] of them, with those changed there.
pub fn files(
    model: &Model,
    objects: &Path,
    pane: PaneId,
    at: FilesAt,
) -> Result<FilesReply, CommandError> {
    let (dir, _) = looked_at(model, pane, None)?;
    let mut place = match resolve(model, &dir, &at)? {
        Ok(place) => place,
        Err(problem) => {
            return Ok(FilesReply {
                at,
                problem: Some(problem),
                ..FilesReply::default()
            });
        }
    };
    if let FilesAt::Commit(rev) = at.clone() {
        place.label = match git_files::describe(&place.top, objects, &rev) {
            Ok(_) if is_branch(&place.top, &rev) => rev,
            Ok((short, subject)) => format!("{short} {subject}"),
            Err(_) => {
                return Ok(FilesReply {
                    top: Some(place.top),
                    at,
                    problem: Some(format!("{rev} is not a commit in this repository")),
                    ..FilesReply::default()
                });
            }
        };
    }
    let mut files =
        git_files::list(&place.top, objects, place.rev.as_deref()).map_err(|e| git_failed(&e))?;
    let truncated = files.len() > FILES_LIMIT;
    files.truncate(FILES_LIMIT);
    let mut changed = match place.turn_files.take().filter(|_| place.rev.is_some()) {
        Some(turn_files) => turn_files,
        None => git_files::changed(&place.top, objects, place.rev.as_deref())
            .map_err(|e| git_failed(&e))?,
    };
    changed.sort();
    changed.dedup();
    Ok(FilesReply {
        top: Some(place.top),
        at,
        label: place.label,
        files,
        truncated,
        changed,
        problem: None,
    })
}

/// True when `name` is a local or remote branch of the repository at
/// `top`, so the label shows it as picked.
fn is_branch(top: &Path, name: &str) -> bool {
    termada_review::git::base::branches(top).is_ok_and(|b| b.iter().any(|n| n == name))
}

/// The text of `path` in the repository `pane` is in at `at`, with its
/// tones; a binary, large, or missing file has a note instead.
pub fn file_text(
    model: &Model,
    objects: &Path,
    pane: PaneId,
    at: FilesAt,
    path: &Path,
) -> Result<FileText, CommandError> {
    inside(path)?;
    let (dir, _) = looked_at(model, pane, None)?;
    let place = match resolve(model, &dir, &at)? {
        Ok(place) => place,
        Err(problem) => return Ok(noted(problem)),
    };
    let blob = match &place.rev {
        Some(rev) => checkpoint::read_at(&place.top, objects, rev, path, MAX_BYTES)
            .map_err(|e| git_failed(&e))?,
        None if leaves(&place.top, path) => {
            return Ok(noted("a link to a file outside the repository, not shown"));
        }
        None => worktree_blob(&place.top, path, MAX_BYTES),
    };
    let bytes = match blob {
        Blob::Missing if place.rev.is_none() => return Ok(noted("not in the worktree")),
        Blob::Missing => return Ok(noted(format!("not in {}", place.label))),
        Blob::Large(_) => return Ok(noted("over 1 MiB, not shown")),
        Blob::Bytes(bytes) => bytes,
    };
    if bytes.iter().take(SNIFF_BYTES).any(|b| *b == 0) {
        return Ok(noted("binary file"));
    }
    let text = String::from_utf8_lossy(&bytes);
    Ok(FileText {
        lines: text.lines().map(str::to_owned).collect(),
        tones: termada_review::highlight::tones(path, &text),
        note: None,
    })
}

fn noted(note: impl Into<String>) -> FileText {
    FileText {
        note: Some(note.into()),
        ..FileText::default()
    }
}

/// Whether `path` in the worktree at `top` is a link that resolves
/// outside it.
fn leaves(top: &Path, path: &Path) -> bool {
    match (
        termada_support::fs::canonical(top),
        termada_support::fs::canonical(top.join(path)),
    ) {
        (Ok(root), Ok(real)) => !real.starts_with(root),
        _ => false,
    }
}

/// The bytes of `path` in the worktree at `top`, unless it is missing, not
/// a file, a link out of the worktree, or over `limit` bytes.
pub(crate) fn worktree_blob(top: &Path, path: &Path, limit: usize) -> Blob {
    if leaves(top, path) {
        return Blob::Missing;
    }
    let path = top.join(path);
    let Ok(meta) = std::fs::metadata(&path) else {
        return Blob::Missing;
    };
    if !meta.is_file() {
        return Blob::Missing;
    }
    if usize::try_from(meta.len()).map_or(true, |len| len > limit) {
        return Blob::Large(meta.len());
    }
    std::fs::read(&path).map_or(Blob::Missing, Blob::Bytes)
}

/// The branches and newest commits of the repository `pane` is in.
pub fn history(model: &Model, pane: PaneId) -> Result<History, CommandError> {
    let (dir, _) = looked_at(model, pane, None)?;
    let top = termada_review::git::repo_root(&dir).map_err(|e| match e {
        GitError::NotARepo(d) => CommandError::Invalid {
            reason: format!("{} is not in a git repository", d.display()),
        },
        other => git_failed(&other),
    })?;
    let branches = termada_review::git::base::branches(&top).map_err(|e| git_failed(&e))?;
    let commits = git_files::log(&top, HISTORY_COMMITS)
        .map_err(|e| git_failed(&e))?
        .into_iter()
        .map(
            |LogEntry {
                 id,
                 subject,
                 author,
                 at_s,
             }| CommitInfo {
                id,
                subject,
                author,
                at_ms: at_s.saturating_mul(1000),
            },
        )
        .collect();
    Ok(History { branches, commits })
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process::Command;

    use termada_proto::{
        Command as ProtoCommand, DiffScope, Event, FilesAt, Model, ReplyBody, Turn, TurnId,
        TurnPlace,
    };

    use super::*;
    use crate::review::{DiffAsk, diff};

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .expect("git");
        assert!(out.status.success(), "git {args:?} failed: {out:?}");
    }

    #[test]
    fn files_and_diff_follow_the_sessions_repo_when_pane_cwd_is_outside_git() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let outside = tmp.path().join("home");
        let repo = tmp.path().join("app");
        let objects = tmp.path().join("objects");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&objects).unwrap();

        git(&repo, &["init", "-q"]);
        git(&repo, &["config", "user.name", "Test"]);
        git(&repo, &["config", "user.email", "test@example.com"]);
        std::fs::write(repo.join("README.md"), "hello\n").unwrap();
        git(&repo, &["add", "README.md"]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        std::fs::write(repo.join("README.md"), "hello world\n").unwrap();

        let mut model = Model::default();
        let d = crate::domain::decide(
            &model,
            &ProtoCommand::WorkspaceNew {
                label: None,
                cwd: outside,
                argv: vec![],
            },
            1,
        )
        .unwrap();
        for e in &d.events {
            model.apply(e);
        }
        let ReplyBody::Workspace { pane, .. } = d.reply else {
            panic!("expected workspace reply");
        };
        let session = model.session_in(pane).unwrap().id;
        model.apply(&Event::TurnStarted {
            turn: Turn {
                id: TurnId::new(),
                session,
                number: 1,
                agent_turn_id: None,
                prompt: Some("edit README".into()),
                started_ms: 2,
                ended_ms: None,
                outcome: None,
                summary: None,
                places: vec![TurnPlace {
                    top: repo,
                    start: None,
                    end: None,
                    files: None,
                    counts: None,
                }],
                authored: Vec::new(),
                checks: Vec::new(),
                changes_unavailable: false,
                restored: None,
                source: termada_proto::TurnSource::default(),
            },
        });

        let listed = files(&model, &objects, pane, FilesAt::Worktree).expect("files");
        assert_eq!(listed.problem, None, "unexpected files problem");
        assert!(listed.files.iter().any(|p| p == Path::new("README.md")));

        let diff_reply = diff(
            &model,
            &objects,
            &std::collections::BTreeMap::new(),
            pane,
            DiffAsk {
                scope: DiffScope::Uncommitted,
                place: None,
                open: None,
                hide_whitespace: false,
            },
        )
        .expect("diff");
        assert_eq!(diff_reply.problem, None, "unexpected diff problem");
        assert_eq!(diff_reply.view.files.len(), 1);
    }
}
