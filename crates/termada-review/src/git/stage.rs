//! Staging from the review panel: what the user's index holds against
//! `HEAD` and the worktree, and adding files to it or taking them out.
//! Unlike checkpoints, this writes the user's own index, as asked.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::git::checkpoint::{paths, pathspec, run};
use crate::git::worktree::GitError;

/// The tree with nothing in it, which a repository before its first
/// commit is compared against.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// What the index holds, relative to the top folder.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndexState {
    /// Files whose staged content differs from `HEAD`.
    pub staged: Vec<PathBuf>,
    /// Files whose worktree content differs from what is staged.
    pub unstaged: Vec<PathBuf>,
}

/// Paths are taken as written: no globs, no magic.
fn env() -> [(&'static str, &'static OsStr); 1] {
    [("GIT_LITERAL_PATHSPECS", OsStr::new("1"))]
}

/// True when the repository at `top` has a commit on `HEAD`.
fn born(top: &Path) -> Result<bool, GitError> {
    match run(
        top,
        &["rev-parse", "--verify", "-q", "HEAD^{commit}"],
        &[],
        None,
    ) {
        Ok(_) => Ok(true),
        Err(GitError::Git { .. }) => Ok(false),
        Err(e) => Err(e),
    }
}

/// The index of the worktree at `top`: what is staged, and what differs
/// in the worktree from what is staged. Untracked files are in neither.
pub fn index_state(top: &Path) -> Result<IndexState, GitError> {
    let head = if born(top)? { "HEAD" } else { EMPTY_TREE };
    let env = env();
    let staged = run(
        top,
        &[
            "diff",
            "--cached",
            "--no-renames",
            "--name-only",
            "-z",
            head,
            "--",
        ],
        &env,
        None,
    )?;
    let unstaged = run(
        top,
        &["diff", "--no-renames", "--name-only", "-z", "--"],
        &env,
        None,
    )?;
    Ok(IndexState {
        staged: paths(&staged),
        unstaged: paths(&unstaged),
    })
}

/// Stages `paths`, relative to `top`, as they are in the worktree: new,
/// changed, or deleted. No paths stage nothing.
pub fn stage(top: &Path, paths: &[PathBuf]) -> Result<(), GitError> {
    // Git reads an empty pathspec file as no pathspec: every file.
    if paths.is_empty() {
        return Ok(());
    }
    run(
        top,
        &["add", "-A", "--pathspec-from-file=-", "--pathspec-file-nul"],
        &env(),
        Some(&pathspec(paths)),
    )
    .map(drop)
}

/// Takes `paths`, relative to `top`, out of the index, leaving the
/// worktree as it is. Before the first commit this empties them from the
/// index, as `git reset` does there. No paths unstage nothing.
pub fn unstage(top: &Path, paths: &[PathBuf]) -> Result<(), GitError> {
    if paths.is_empty() {
        return Ok(());
    }
    run(
        top,
        &[
            "reset",
            "-q",
            "--pathspec-from-file=-",
            "--pathspec-file-nul",
        ],
        &env(),
        Some(&pathspec(paths)),
    )
    .map(drop)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::git::testing::git;

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q", "-b", "main"]);
        dir
    }

    fn committed(files: &[&str]) -> tempfile::TempDir {
        let dir = repo();
        for f in files {
            std::fs::write(dir.path().join(f), "one\n").unwrap();
        }
        git(dir.path(), &["add", "-A"]);
        git(dir.path(), &["commit", "-q", "-m", "first"]);
        dir
    }

    fn rel(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn index_state_marks_all_and_part() {
        let dir = committed(&["a.txt", "b.txt", "c.txt"]);
        let top = dir.path();
        std::fs::write(top.join("a.txt"), "two\n").unwrap();
        std::fs::write(top.join("b.txt"), "two\n").unwrap();
        std::fs::write(top.join("c.txt"), "two\n").unwrap();
        stage(top, &rel(&["a.txt", "b.txt"])).unwrap();
        std::fs::write(top.join("b.txt"), "three\n").unwrap();
        let state = index_state(top).unwrap();
        assert_eq!(state.staged, rel(&["a.txt", "b.txt"]));
        assert_eq!(state.unstaged, rel(&["b.txt", "c.txt"]));
    }

    // `*` is not a valid Windows file name.
    #[cfg(unix)]
    #[test]
    fn stage_and_unstage_odd_paths() {
        let dir = committed(&["base.txt"]);
        let top = dir.path();
        let odd = ["a b.txt", "ünï.txt", "-dash.txt", "*.txt"];
        for f in odd {
            std::fs::write(top.join(f), "new\n").unwrap();
        }
        // A glob-looking name stages only itself.
        stage(top, &rel(&["*.txt"])).unwrap();
        assert_eq!(index_state(top).unwrap().staged, rel(&["*.txt"]));
        stage(top, &rel(&odd[..3])).unwrap();
        let mut staged = index_state(top).unwrap().staged;
        staged.sort();
        let mut want = rel(&odd);
        want.sort();
        assert_eq!(staged, want);
        unstage(top, &rel(&odd)).unwrap();
        assert_eq!(index_state(top).unwrap(), IndexState::default());
        assert!(top.join("a b.txt").exists());
    }

    #[test]
    fn staging_works_before_the_first_commit() {
        let dir = repo();
        let top = dir.path();
        std::fs::write(top.join("a.txt"), "one\n").unwrap();
        stage(top, &rel(&["a.txt"])).unwrap();
        assert_eq!(index_state(top).unwrap().staged, rel(&["a.txt"]));
        unstage(top, &rel(&["a.txt"])).unwrap();
        assert_eq!(index_state(top).unwrap(), IndexState::default());
        assert!(top.join("a.txt").exists());
    }

    #[test]
    fn no_paths_stage_and_unstage_nothing() {
        let dir = committed(&["a.txt", "b.txt"]);
        let top = dir.path();
        std::fs::write(top.join("a.txt"), "two\n").unwrap();
        std::fs::write(top.join("b.txt"), "two\n").unwrap();
        stage(top, &[]).unwrap();
        assert_eq!(index_state(top).unwrap().staged, Vec::<PathBuf>::new());
        stage(top, &rel(&["a.txt"])).unwrap();
        unstage(top, &[]).unwrap();
        assert_eq!(index_state(top).unwrap().staged, rel(&["a.txt"]));
    }

    #[test]
    fn staging_a_deleted_file_stages_the_deletion() {
        let dir = committed(&["a.txt"]);
        let top = dir.path();
        std::fs::remove_file(top.join("a.txt")).unwrap();
        stage(top, &rel(&["a.txt"])).unwrap();
        assert_eq!(index_state(top).unwrap().staged, rel(&["a.txt"]));
    }
}
