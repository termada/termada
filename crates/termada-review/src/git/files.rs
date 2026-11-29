//! The repository's files for the review panel's Files tab: what is in the
//! worktree or a commit, what changed there, and the history. Read only:
//! nothing here writes the user's index, refs, or objects.

use std::path::{Path, PathBuf};

use crate::git::checkpoint::{objects_env, open, paths, run, text};
use crate::git::worktree::GitError;

/// One commit of the history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    /// Its full ID.
    pub id: String,
    /// The first line of its message.
    pub subject: String,
    /// Its author's name.
    pub author: String,
    /// When it was authored, in Unix seconds.
    pub at_s: i64,
}

/// The files of the worktree `top` is in (`at` `None`): tracked and
/// untracked, less ignored ones and tracked files deleted from disk; or of
/// commit `at`, through Termada's objects so checkpoints resolve. Sorted.
pub fn list(top: &Path, objects_root: &Path, at: Option<&str>) -> Result<Vec<PathBuf>, GitError> {
    let repo = open(top, objects_root)?;
    let env = objects_env(&repo.objects);
    let mut out = match at {
        None => {
            let listed = run(
                &repo.top,
                &[
                    "ls-files",
                    "-z",
                    "--cached",
                    "--others",
                    "--exclude-standard",
                    "--deduplicate",
                ],
                &env,
                None,
            )?;
            paths(&listed)
                .into_iter()
                .filter(|p| std::fs::symlink_metadata(repo.top.join(p)).is_ok())
                .collect()
        }
        Some(rev) => paths(&run(
            &repo.top,
            &[
                "ls-tree",
                "-r",
                "-z",
                "--full-tree",
                "--name-only",
                "--end-of-options",
                rev,
            ],
            &env,
            None,
        )?),
    };
    out.sort();
    Ok(out)
}

/// Files changed in the worktree against `HEAD`, untracked ones included
/// (`at` `None`), or in commit `at` against its parent (every file of a
/// root commit). Sorted.
pub fn changed(
    top: &Path,
    objects_root: &Path,
    at: Option<&str>,
) -> Result<Vec<PathBuf>, GitError> {
    let repo = open(top, objects_root)?;
    let env = objects_env(&repo.objects);
    let mut out: Vec<PathBuf> = match at {
        None => {
            let status = run(
                &repo.top,
                &[
                    "status",
                    "--porcelain=v1",
                    "-z",
                    "--untracked-files=all",
                    "--no-renames",
                ],
                &env,
                None,
            )?;
            // `XY path`, each entry ended by NUL.
            paths(&status)
                .into_iter()
                .filter_map(|entry| {
                    let entry = entry.to_string_lossy().into_owned();
                    entry.get(3..).map(PathBuf::from)
                })
                .collect()
        }
        Some(rev) => paths(&run(
            &repo.top,
            &[
                "diff-tree",
                "--root",
                "--no-commit-id",
                "--no-renames",
                "--name-only",
                "-r",
                "-z",
                "--end-of-options",
                rev,
            ],
            &env,
            None,
        )?),
    };
    out.sort();
    out.dedup();
    Ok(out)
}

/// The short ID and subject of commit `rev`.
pub fn describe(top: &Path, objects_root: &Path, rev: &str) -> Result<(String, String), GitError> {
    let repo = open(top, objects_root)?;
    let out = run(
        &repo.top,
        &["log", "-1", "--format=%h%x1f%s", "--end-of-options", rev],
        &objects_env(&repo.objects),
        None,
    )?;
    let line = text(&out);
    let (short, subject) = line.split_once('\u{1f}').unwrap_or((line.as_str(), ""));
    Ok((short.to_owned(), subject.to_owned()))
}

/// The newest `limit` commits of `HEAD`, newest first; none before the
/// first commit.
pub fn log(top: &Path, limit: usize) -> Result<Vec<LogEntry>, GitError> {
    if crate::git::checkpoint::current_head(top)?.is_none() {
        return Ok(Vec::new());
    }
    let count = limit.to_string();
    let out = crate::git::worktree::git_with(
        top,
        &[
            "log",
            "-n",
            &count,
            "--format=%H%x1f%s%x1f%an%x1f%at%x1e",
            "HEAD",
        ],
        &[],
        None,
    )?
    .map_err(|message| GitError::Git {
        command: "log".into(),
        message,
    })?;
    Ok(String::from_utf8_lossy(&out)
        .split('\u{1e}')
        .filter_map(|record| {
            let mut fields = record.trim_start_matches('\n').split('\u{1f}');
            let id = fields.next().filter(|id| !id.is_empty())?.to_owned();
            Some(LogEntry {
                id,
                subject: fields.next().unwrap_or_default().to_owned(),
                author: fields.next().unwrap_or_default().to_owned(),
                at_s: fields
                    .next()
                    .and_then(|t| t.trim().parse().ok())
                    .unwrap_or(0),
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::git::testing::{git, repo};

    fn rel(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn list_worktree_includes_untracked_not_ignored() {
        let dir = repo();
        let objects = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".gitignore"), "*.log\n").unwrap();
        std::fs::write(dir.path().join("new.txt"), "n\n").unwrap();
        std::fs::write(dir.path().join("out.log"), "x\n").unwrap();
        let got = list(dir.path(), objects.path(), None).unwrap();
        assert_eq!(got, rel(&[".gitignore", "README", "new.txt"]));
    }

    #[test]
    fn list_leaves_out_tracked_files_deleted_from_disk() {
        let dir = repo();
        let objects = tempfile::tempdir().unwrap();
        std::fs::remove_file(dir.path().join("README")).unwrap();
        assert!(list(dir.path(), objects.path(), None).unwrap().is_empty());
    }

    #[test]
    fn list_at_a_commit() {
        let dir = repo();
        let objects = tempfile::tempdir().unwrap();
        let first = git(dir.path(), &["rev-parse", "HEAD"]).trim().to_owned();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "fn x() {}\n").unwrap();
        git(dir.path(), &["add", "src/lib.rs"]);
        git(dir.path(), &["commit", "-q", "-m", "second"]);
        assert_eq!(
            list(dir.path(), objects.path(), Some(&first)).unwrap(),
            rel(&["README"])
        );
        assert_eq!(
            list(dir.path(), objects.path(), Some("main")).unwrap(),
            rel(&["README", "src/lib.rs"])
        );
    }

    #[test]
    fn changed_in_worktree_and_commit() {
        let dir = repo();
        let objects = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("README"), "changed\n").unwrap();
        std::fs::write(dir.path().join("a b.txt"), "n\n").unwrap();
        assert_eq!(
            changed(dir.path(), objects.path(), None).unwrap(),
            rel(&["README", "a b.txt"])
        );
        git(dir.path(), &["add", "README"]);
        git(dir.path(), &["commit", "-q", "-m", "second"]);
        assert_eq!(
            changed(dir.path(), objects.path(), Some("HEAD")).unwrap(),
            rel(&["README"])
        );
        assert_eq!(
            changed(dir.path(), objects.path(), Some("HEAD~1")).unwrap(),
            rel(&["README"])
        );
    }

    #[test]
    fn log_lists_newest_first() {
        let dir = repo();
        std::fs::write(dir.path().join("README"), "two\n").unwrap();
        git(dir.path(), &["commit", "-q", "-am", "second"]);
        let got = log(dir.path(), 10).unwrap();
        let subjects: Vec<&str> = got.iter().map(|e| e.subject.as_str()).collect();
        assert_eq!(subjects, ["second", "first"]);
        assert_eq!(got[0].author, "test");
        assert_eq!(got[0].id.len(), 40);
        assert!(got[0].at_s > 1_600_000_000);
        assert_eq!(log(dir.path(), 1).unwrap().len(), 1);
    }

    #[test]
    fn describe_gives_short_id_and_subject() {
        let dir = repo();
        let objects = tempfile::tempdir().unwrap();
        let (short, subject) = describe(dir.path(), objects.path(), "HEAD").unwrap();
        assert_eq!(short.len(), 7);
        assert_eq!(subject, "first");
        assert!(describe(dir.path(), objects.path(), "nope").is_err());
    }

    #[test]
    fn files_of_an_unborn_repository() {
        let dir = tempfile::tempdir().unwrap();
        let objects = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q", "-b", "main"]);
        std::fs::write(dir.path().join("a.txt"), "a\n").unwrap();
        assert_eq!(
            list(dir.path(), objects.path(), None).unwrap(),
            rel(&["a.txt"])
        );
        assert_eq!(
            changed(dir.path(), objects.path(), None).unwrap(),
            rel(&["a.txt"])
        );
        assert!(log(dir.path(), 10).unwrap().is_empty());
    }
}
