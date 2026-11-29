//! The base a branch is reviewed against, and the branches to choose it
//! from.

use std::path::Path;

use crate::git::worktree::{GitError, git, run};

/// Why no base could be chosen.
#[derive(Debug, thiserror::Error)]
pub enum BaseError {
    /// The chosen base names no commit.
    #[error("{0} does not resolve to a commit; choose another base")]
    Unresolved(String),
    /// Nothing in the automatic order resolves.
    #[error(
        "no base found (no gh-merge-base, repository default, origin, main, or master); choose a base"
    )]
    NoBase,
    /// Git failed.
    #[error(transparent)]
    Git(#[from] GitError),
}

/// The base for the branch checked out in `dir`: `chosen` when set (it must
/// resolve); otherwise the first that resolves of the branch's
/// `gh-merge-base`, `repo_default`, the `origin` remote's default branch,
/// `main`, and `master`. Never a silent fallback for a chosen base.
pub fn resolve(
    dir: &Path,
    chosen: Option<&str>,
    repo_default: Option<&str>,
) -> Result<String, BaseError> {
    if let Some(chosen) = chosen {
        return if resolves(dir, chosen)? {
            Ok(chosen.to_owned())
        } else {
            Err(BaseError::Unresolved(chosen.to_owned()))
        };
    }
    let current = output(dir, &["symbolic-ref", "-q", "--short", "HEAD"])?;
    let gh = match &current {
        Some(branch) => output(
            dir,
            &["config", "--get", &format!("branch.{branch}.gh-merge-base")],
        )?,
        None => None,
    };
    let origin = output(
        dir,
        &["symbolic-ref", "-q", "--short", "refs/remotes/origin/HEAD"],
    )?;
    let candidates = [gh, repo_default.map(str::to_owned), origin]
        .into_iter()
        .flatten()
        .chain(["main".to_owned(), "master".to_owned()]);
    for name in candidates {
        if resolves(dir, &name)? {
            return Ok(name);
        }
    }
    Err(BaseError::NoBase)
}

/// Where `HEAD` left `base`: `git merge-base --end-of-options <base> HEAD`.
pub fn merge_base(dir: &Path, base: &str) -> Result<String, GitError> {
    Ok(run(dir, &["merge-base", "--end-of-options", base, "HEAD"])?
        .trim()
        .to_owned())
}

/// Whether the checkout at `dir` holds nothing past `commit`: `HEAD` is
/// `commit` or behind it, and no tracked file differs from `HEAD`. False
/// when `commit` is not known here.
pub fn nothing_past(dir: &Path, commit: &str) -> Result<bool, GitError> {
    let contained = git(dir, &["merge-base", "--is-ancestor", "HEAD", commit])?.is_ok();
    let clean = git(dir, &["diff-index", "--quiet", "HEAD", "--"])?.is_ok();
    Ok(contained && clean)
}

/// Branches to pick a base from: local branches, each followed by its
/// `origin/` copy when there is one, then branches only a remote has.
pub fn branches(dir: &Path) -> Result<Vec<String>, GitError> {
    let list = |prefix: &str| -> Result<Vec<String>, GitError> {
        Ok(run(
            dir,
            &[
                "for-each-ref",
                "--format=%(refname:short)",
                "--sort=refname",
                prefix,
            ],
        )?
        .lines()
        .map(str::to_owned)
        .collect())
    };
    let local = list("refs/heads/")?;
    let remote: Vec<String> = list("refs/remotes/")?
        .into_iter()
        // `origin/HEAD` names another branch; a bare `origin` is how
        // `--format=%(refname:short)` prints it.
        .filter(|r| !r.ends_with("/HEAD") && r.contains('/'))
        .collect();
    let mut out = Vec::new();
    for branch in &local {
        out.push(branch.clone());
        let copy = format!("origin/{branch}");
        if remote.contains(&copy) {
            out.push(copy);
        }
    }
    let only_remote: Vec<String> = remote.into_iter().filter(|r| !out.contains(r)).collect();
    out.extend(only_remote);
    Ok(out)
}

/// True when `name` names a commit.
fn resolves(dir: &Path, name: &str) -> Result<bool, GitError> {
    let spec = format!("{name}^{{commit}}");
    Ok(git(
        dir,
        &["rev-parse", "--verify", "-q", "--end-of-options", &spec],
    )?
    .is_ok())
}

/// A command's trimmed output, or `None` when it fails or prints nothing.
fn output(dir: &Path, args: &[&str]) -> Result<Option<String>, GitError> {
    Ok(git(dir, args)?
        .ok()
        .map(|out| out.trim().to_owned())
        .filter(|out| !out.is_empty()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::git::testing::{git, repo};

    #[test]
    fn bases_resolve_in_order() {
        let repo = repo();
        let dir = repo.path();
        git(dir, &["branch", "dev"]);
        git(dir, &["checkout", "-q", "-b", "work"]);
        assert_eq!(resolve(dir, None, None).unwrap(), "main");
        assert_eq!(resolve(dir, None, Some("dev")).unwrap(), "dev");
        git(dir, &["config", "branch.work.gh-merge-base", "dev"]);
        assert_eq!(resolve(dir, None, Some("main")).unwrap(), "dev");
        assert_eq!(resolve(dir, Some("main"), Some("dev")).unwrap(), "main");
        assert!(matches!(
            resolve(dir, Some("gone"), None),
            Err(BaseError::Unresolved(name)) if name == "gone"
        ));
        // A repository default that does not resolve is passed over.
        git(dir, &["config", "--unset", "branch.work.gh-merge-base"]);
        assert_eq!(resolve(dir, None, Some("gone")).unwrap(), "main");
        let base = merge_base(dir, "main").unwrap();
        assert_eq!(base, git(dir, &["rev-parse", "main"]).trim());
    }

    #[test]
    fn no_base_is_an_error() {
        let repo = repo();
        let dir = repo.path();
        git(dir, &["branch", "-m", "trunk"]);
        assert!(matches!(resolve(dir, None, None), Err(BaseError::NoBase)));
    }

    #[test]
    fn branches_pair_local_and_origin() {
        let upstream = repo();
        git(upstream.path(), &["branch", "old"]);
        let clone = tempfile::tempdir().unwrap();
        git(
            clone.path(),
            &["clone", "-q", upstream.path().to_str().unwrap(), "."],
        );
        git(clone.path(), &["branch", "feature"]);
        assert_eq!(
            branches(clone.path()).unwrap(),
            ["feature", "main", "origin/main", "origin/old"]
        );
        assert_eq!(resolve(clone.path(), None, None).unwrap(), "origin/main");
    }
}
