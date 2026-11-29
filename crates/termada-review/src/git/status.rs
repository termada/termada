//! Where a checkout's branch stands: its upstream, the commits each side
//! has that the other lacks, what is changed but not committed, and the
//! commits it has that its base does not. Read from one `git status` and
//! a few small queries; nothing is written.

use std::path::{Path, PathBuf};

use crate::git::base;
use crate::git::worktree::{GitError, git, repo_root, run};

/// Where a checkout's branch stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BranchState {
    /// The checkout's top folder.
    pub top: PathBuf,
    /// The branch checked out; `None` when `HEAD` is detached.
    pub branch: Option<String>,
    /// The branch's upstream, such as `origin/fix`.
    pub upstream: Option<String>,
    /// Commits the branch has that its upstream does not.
    pub ahead: u32,
    /// Commits the upstream has that the branch does not.
    pub behind: u32,
    /// Files changed, staged or not, untracked included.
    pub changed: u32,
    /// Files with staged changes.
    pub staged: u32,
    /// True when the repository has a remote.
    pub has_remote: bool,
    /// The branch it is compared against, as the review panel picks it.
    pub base: Option<String>,
    /// True when the branch is its base, such as `main` against
    /// `origin/main`.
    pub on_base: bool,
    /// Commits the branch has that its base does not.
    pub past_base: u32,
}

/// Reads where the branch checked out in `dir` stands; `repo_default` is
/// the repository's own default base, when one is set.
pub fn branch_state(dir: &Path, repo_default: Option<&str>) -> Result<BranchState, GitError> {
    let top = repo_root(dir)?;
    let porcelain = run(
        &top,
        &[
            // A status read every few seconds beside an agent's own git
            // must not take the index lock to refresh it.
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=normal",
        ],
    )?;
    let mut state = parse(&porcelain);
    state.top = top;
    let remotes = run(&state.top, &["remote"])?;
    let remotes: Vec<&str> = remotes.lines().filter(|r| !r.is_empty()).collect();
    state.has_remote = !remotes.is_empty();
    state.base = base::resolve(&state.top, None, repo_default).ok();
    if let (Some(base), Some(branch)) = (&state.base, &state.branch) {
        state.on_base = base == branch || remotes.iter().any(|r| *base == format!("{r}/{branch}"));
        if !state.on_base {
            let range = format!("{base}..HEAD");
            state.past_base = git(
                &state.top,
                &["rev-list", "--count", "--end-of-options", &range],
            )?
            .ok()
            .and_then(|n| n.trim().parse().ok())
            .unwrap_or(0);
        }
    }
    Ok(state)
}

/// Reads `git status --porcelain=v2 --branch -z`: the branch headers, then
/// one entry per changed path. A renamed entry is followed by its old path
/// as a field of its own.
fn parse(porcelain: &str) -> BranchState {
    let mut state = BranchState::default();
    let mut fields = porcelain.split('\0');
    while let Some(field) = fields.next() {
        if let Some(header) = field.strip_prefix("# ") {
            let (key, value) = header.split_once(' ').unwrap_or((header, ""));
            match key {
                "branch.head" if value != "(detached)" => state.branch = Some(value.to_owned()),
                "branch.upstream" => state.upstream = Some(value.to_owned()),
                "branch.ab" => {
                    for count in value.split(' ') {
                        if let Some(n) = count.strip_prefix('+') {
                            state.ahead = n.parse().unwrap_or(0);
                        } else if let Some(n) = count.strip_prefix('-') {
                            state.behind = n.parse().unwrap_or(0);
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        let mut kind = field.chars();
        match kind.next() {
            Some(c @ ('1' | '2' | 'u')) => {
                state.changed += 1;
                // `<kind> <XY> ...`: X is the index's side.
                if field.as_bytes().get(2).is_some_and(|x| *x != b'.') {
                    state.staged += 1;
                }
                if c == '2' {
                    fields.next();
                }
            }
            Some('?') => state.changed += 1,
            _ => {}
        }
    }
    state
}
