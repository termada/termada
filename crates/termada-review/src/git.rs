//! Git for Termada: worktrees that open as workspaces, checkpoints of
//! what an agent changed, and staging from the review panel. Runs the
//! `git` command line, never prompting.

pub mod base;
pub mod checkpoint;
mod clone;
pub mod files;
pub mod stage;
mod status;
mod worktree;

pub use clone::{clone, remote_key, remote_url};
pub use status::{BranchState, branch_state};
pub use worktree::{
    Created, GitError, NO_REPO_PROGRAMS, Removal, Worktree, add, branch_exists, branch_slug,
    check_removable, copied_note, copy_local_files, create, is_linked_worktree, list, main_of,
    port_block, remove, repo_root, set_up, top_of,
};

#[cfg(test)]
pub(crate) mod testing {
    #![allow(clippy::unwrap_used)]

    use std::path::Path;
    use std::process::Command;

    /// Runs git in `dir` with a test identity and no global config.
    pub fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// A repository with one commit on `main`.
    pub fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q", "-b", "main"]);
        std::fs::write(dir.path().join("README"), "hello\n").unwrap();
        git(dir.path(), &["add", "README"]);
        git(dir.path(), &["commit", "-q", "-m", "first"]);
        dir
    }
}
