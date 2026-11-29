//! Git worktrees: list, add, and remove checkouts of one repository.
//!
//! Adapted from Herdr's `src/worktree.rs` (Copyright Herdr contributors,
//! Apache-2.0; see NOTICE): its porcelain parser, branch names, folder
//! layout, and the git messages that mean a checkout has changes.

use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The branch prefix for generated names, and the folder name for a branch
/// with no usable characters.
const PREFIX: &str = "worktree";

/// One checkout of a repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    /// Its folder.
    pub path: PathBuf,
    /// Its branch, without `refs/heads/`, unless detached.
    pub branch: Option<String>,
    /// Checked out at a commit rather than a branch.
    pub detached: bool,
    /// Its folder is gone; `git worktree prune` would forget it.
    pub prunable: bool,
}

/// Why a git operation failed.
#[derive(Debug, thiserror::Error)]
pub enum GitError {
    /// The folder is not inside a git repository.
    #[error("{} is not inside a git repository", .0.display())]
    NotARepo(PathBuf),
    /// The folder is the repository's main checkout, which is not removed.
    #[error(
        "{} is the repository's main checkout, not a worktree; close the workspace instead",
        .0.display()
    )]
    MainCheckout(PathBuf),
    /// The checkout has changes or untracked files.
    #[error(
        "{} has changes or untracked files; commit or stash them, or remove with --force to discard them",
        .0.display()
    )]
    Dirty(PathBuf),
    /// Git refused, with its message.
    #[error("git {command} failed: {message}")]
    Git {
        /// The git subcommand.
        command: String,
        /// What git said.
        message: String,
    },
    /// A project's setup command failed in a new checkout.
    #[error("project setup `{command}` failed ({status}){last}; all it printed is in {}", log.display())]
    Setup {
        command: String,
        /// How it ended.
        status: String,
        /// Its last line of output, after `: `, if it printed one.
        last: String,
        /// The file holding all it printed.
        log: PathBuf,
    },
    /// Git could not be run, or its checkout could not be found.
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

/// Runs git in `dir` without prompts and in English, so its messages can
/// be recognised. Returns stdout on success, or what git said on failure.
pub(crate) fn git(dir: &Path, args: &[&str]) -> Result<Result<String, String>, GitError> {
    Ok(git_with(dir, args, &[], None)?.map(|out| String::from_utf8_lossy(&out).into_owned()))
}

/// Keeps git from starting the file monitor a repository's own config
/// names, which would run that program whenever Termada reads its status.
pub const NO_REPO_PROGRAMS: [&str; 2] = ["-c", "core.fsmonitor=false"];

/// [`git`] with extra environment and, when given, `input` on stdin;
/// stdout comes back as bytes.
pub(crate) fn git_with(
    dir: &Path,
    args: &[&str],
    env: &[(&str, &OsStr)],
    input: Option<&[u8]>,
) -> Result<Result<Vec<u8>, String>, GitError> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(NO_REPO_PROGRAMS)
        .args(args)
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .envs(env.iter().copied())
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let (Some(bytes), Some(mut stdin)) = (input, child.stdin.take()) {
        // Written from another thread, so a large input cannot block on a
        // full stdout pipe.
        let bytes = bytes.to_vec();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&bytes);
        });
    }
    let out = child.wait_with_output()?;
    if out.status.success() {
        return Ok(Ok(out.stdout));
    }
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    Ok(Err(match (stderr.is_empty(), stdout.is_empty()) {
        (false, _) => stderr,
        (true, false) => stdout,
        (true, true) => format!("exited with {}", out.status),
    }))
}

/// Like `git`, but a failure is an error naming the subcommand.
pub(crate) fn run(dir: &Path, args: &[&str]) -> Result<String, GitError> {
    git(dir, args)?.map_err(|message| GitError::Git {
        command: args.iter().take(2).copied().collect::<Vec<_>>().join(" "),
        message,
    })
}

/// The top folder of the checkout `dir` is in.
pub fn repo_root(dir: &Path) -> Result<PathBuf, GitError> {
    match git(dir, &["rev-parse", "--show-toplevel"])? {
        Ok(out) => Ok(PathBuf::from(out.trim())),
        Err(_) => Err(GitError::NotARepo(dir.to_path_buf())),
    }
}

/// Every checkout of the repository at `root`, the main one first. A bare
/// repository has no checkout and is left out.
pub fn list(root: &Path) -> Result<Vec<Worktree>, GitError> {
    run(root, &["worktree", "list", "--porcelain"]).map(|out| parse_porcelain(&out))
}

/// Reads `git worktree list --porcelain`.
fn parse_porcelain(output: &str) -> Vec<Worktree> {
    output
        .split("\n\n")
        .filter_map(|block| {
            let mut lines = block.lines();
            let path = lines.next()?.strip_prefix("worktree ")?;
            let mut tree = Worktree {
                path: PathBuf::from(path),
                branch: None,
                detached: false,
                prunable: false,
            };
            for line in lines {
                if line == "bare" {
                    return None;
                } else if let Some(branch) = line.strip_prefix("branch ") {
                    let name = branch.strip_prefix("refs/heads/").unwrap_or(branch);
                    tree.branch = Some(name.to_owned());
                } else if line == "detached" {
                    tree.detached = true;
                } else if line.starts_with("prunable") {
                    tree.prunable = true;
                }
            }
            Some(tree)
        })
        .collect()
}

/// Whether the repository at `root` has a local branch `branch`.
pub fn branch_exists(root: &Path, branch: &str) -> Result<bool, GitError> {
    let reference = format!("refs/heads/{branch}");
    Ok(git(root, &["show-ref", "--verify", "--quiet", &reference])?.is_ok())
}

/// Checks out `branch` at `path`. With `new_branch`, creates it from `base`
/// (or the current commit); otherwise checks out the existing branch.
pub fn add(
    root: &Path,
    path: &Path,
    branch: &str,
    base: Option<&str>,
    new_branch: bool,
) -> Result<(), GitError> {
    let path = path.to_string_lossy();
    let mut args = vec!["worktree", "add"];
    if new_branch {
        args.extend(["-b", branch, &path]);
        args.extend(base);
    } else {
        args.extend([&*path, branch]);
    }
    run(root, &args).map(drop)
}

/// Removes the checkout at `path`, keeping its branch. Without `force`, a
/// checkout with changes or untracked files is refused as `Dirty`.
pub fn remove(root: &Path, path: &Path, force: bool) -> Result<(), GitError> {
    let target = path.to_string_lossy();
    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    args.push(&target);
    match git(root, &args)? {
        Ok(_) => Ok(()),
        Err(message) if is_dirty(&message) => Err(GitError::Dirty(path.to_path_buf())),
        Err(message) => Err(GitError::Git {
            command: "worktree remove".into(),
            message,
        }),
    }
}

/// The main checkout of the repository `dir` is in, which git lists first.
pub fn main_checkout(dir: &Path) -> Result<PathBuf, GitError> {
    let root = repo_root(dir)?;
    list(&root)?
        .into_iter()
        .next()
        .map(|t| t.path)
        .ok_or(GitError::NotARepo(root))
}

/// A new checkout and the branch it is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Created {
    /// Its folder, canonical.
    pub path: PathBuf,
    /// Its branch.
    pub branch: String,
    /// The repository's main checkout, canonical.
    pub main: PathBuf,
    /// How many ignored files it got from the main checkout.
    pub copied: usize,
}

/// The file at a repository's root whose patterns, in `.gitignore`
/// syntax, pick the ignored files a new worktree gets.
const WORKTREE_INCLUDE: &str = ".worktreeinclude";

/// Checks out `branch` (default: a generated name) for the repository
/// `dir` is in, at `path` (relative to the current folder; default:
/// `default_path` under `worktrees_dir`).
/// A branch that does not exist is created from `base`. The new checkout
/// gets the main checkout's ignored files that `copy` names (see
/// [`copy_local_files`]).
pub fn create(
    dir: &Path,
    worktrees_dir: &Path,
    branch: Option<&str>,
    base: Option<&str>,
    path: Option<&Path>,
    copy: &[String],
) -> Result<Created, GitError> {
    let root = repo_root(dir)?;
    let branch = branch.map_or_else(|| generated_branch(seed()), str::to_owned);
    let path = match path {
        // Git runs in the repository, so a relative folder is made
        // absolute from the caller's folder first.
        Some(p) => std::path::absolute(p)?,
        None => {
            let main = main_checkout(&root)?;
            let repo = main
                .file_name()
                .map_or_else(|| PREFIX.to_owned(), |n| n.to_string_lossy().into_owned());
            default_path(worktrees_dir, &repo, &branch)
        }
    };
    let new_branch = !branch_exists(&root, &branch)?;
    add(&root, &path, &branch, base, new_branch)?;
    let path = termada_support::fs::canonical(&path)?;
    let main = termada_support::fs::canonical(main_checkout(&root)?)?;
    let copied = copy_local_files(&main, &path, copy)?;
    Ok(Created {
        path,
        branch,
        main,
        copied,
    })
}

/// The first of the ten ports kept for the checkout at `path`, given to
/// its setup and actions as `TERMADA_PORT`, so servers in two worktrees
/// do not take the same port. Worked out from the folder, so a checkout
/// keeps its ports; one of 1000 blocks from 30000 to 39999.
pub fn port_block(path: &Path) -> u16 {
    // FNV-1a: stable across builds and machines, unlike std's hasher.
    let hash = path
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
        });
    let block = u16::try_from(hash % 1000).unwrap_or(0);
    30_000 + block * 10
}

/// Runs `command`, a project's setup, through the system shell in the new checkout
/// `made`, `TERMADA_ROOT_PATH` set to the main checkout and `TERMADA_PORT`
/// to its [`port_block`]. What it prints
/// goes to `termada-setup.log` in the checkout's git folder, out of the
/// way of its files; a failure names that file and the last line.
pub fn set_up(made: &Created, command: &str) -> Result<(), GitError> {
    let git_dir = run(&made.path, &["rev-parse", "--absolute-git-dir"])?;
    let log = PathBuf::from(git_dir.trim()).join("termada-setup.log");
    let out = std::fs::File::create(&log)?;
    let status = termada_support::process::shell_command("sh", "-c", command)
        .current_dir(&made.path)
        .env("TERMADA_ROOT_PATH", &made.main)
        .env("TERMADA_PORT", port_block(&made.path).to_string())
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out)
        .status()?;
    if status.success() {
        return Ok(());
    }
    let printed = std::fs::read_to_string(&log).unwrap_or_default();
    let last = printed
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map_or_else(String::new, |l| format!(": {l}"));
    Err(GitError::Setup {
        command: command.to_owned(),
        status: status.to_string(),
        last,
        log,
    })
}

/// What to tell the user about `copied` files a new worktree got.
pub fn copied_note(copied: usize) -> String {
    match copied {
        1 => "copied 1 local file into the worktree".to_owned(),
        n => format!("copied {n} local files into the worktree"),
    }
}

/// Copies into checkout `to` the files of checkout `from` that git ignores
/// and that match the patterns of `from`'s `.worktreeinclude`, else
/// `patterns`: what a fresh checkout lacks, such as `.env`. A file already
/// in `to` is kept, and links are not followed. Returns how many it copied.
pub fn copy_local_files(from: &Path, to: &Path, patterns: &[String]) -> Result<usize, GitError> {
    let include = from.join(WORKTREE_INCLUDE);
    let mut args = vec!["ls-files".to_owned(), "-z".into(), "-o".into(), "-i".into()];
    if include.is_file() {
        args.push(format!("--exclude-from={}", include.display()));
    } else if patterns.is_empty() {
        return Ok(0);
    } else {
        args.extend(patterns.iter().map(|p| format!("--exclude={p}")));
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let wanted = run(from, &args)?;
    // What git ignores, with ignored folders named once rather than file
    // by file.
    let ignored = run(
        from,
        &[
            "ls-files",
            "-z",
            "-o",
            "-i",
            "--exclude-standard",
            "--directory",
        ],
    )?;
    let ignored: Vec<&str> = ignored.split('\0').filter(|p| !p.is_empty()).collect();
    let is_ignored = |file: &str| {
        ignored
            .iter()
            .any(|i| *i == file || i.ends_with('/') && file.starts_with(i))
    };
    let mut copied = 0;
    for file in wanted
        .split('\0')
        .filter(|f| !f.is_empty() && is_ignored(f))
    {
        let (source, target) = (from.join(file), to.join(file));
        let is_file = std::fs::symlink_metadata(&source).is_ok_and(|m| m.file_type().is_file());
        if !is_file || std::fs::symlink_metadata(&target).is_ok() {
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&source, &target)?;
        copied += 1;
    }
    Ok(copied)
}

/// A linked worktree that can be removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removal {
    /// The main checkout, to run the removal from.
    pub main: PathBuf,
    /// The worktree's top folder, the one to remove.
    pub top: PathBuf,
}

/// Checks that the checkout `dir` is in can be removed: a linked worktree,
/// and without `force`, one with no changes.
pub fn check_removable(dir: &Path, force: bool) -> Result<Removal, GitError> {
    let main = main_checkout(dir)?;
    let top = repo_root(dir)?;
    if main == top {
        return Err(GitError::MainCheckout(dir.to_path_buf()));
    }
    if !force && has_changes(&top)? {
        return Err(GitError::Dirty(top));
    }
    Ok(Removal { main, top })
}

/// The top folder of the worktree `path` is in: the nearest folder up that
/// holds a `.git`, found without running git. `None` outside git.
pub fn top_of(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .find(|d| d.join(".git").exists())
        .map(Path::to_path_buf)
}

/// Whether `dir` is in a linked worktree, from the `.git` file in it or
/// its nearest parent that has one, without running git.
pub fn is_linked_worktree(dir: &Path) -> bool {
    let Some(top) = top_of(dir) else {
        return false;
    };
    std::fs::read_to_string(top.join(".git")).is_ok_and(|text| {
        text.strip_prefix("gitdir:").is_some_and(|gitdir| {
            Path::new(gitdir.trim())
                .parent()
                .is_some_and(|p| p.ends_with("worktrees"))
        })
    })
}

/// The main checkout of the repository `dir` is in, canonical, found from
/// the files git keeps rather than by running it, so it is cheap enough to
/// look up as a menu draws: the checkout itself, or for a linked worktree
/// the folder holding the repository its `.git` file names.
pub fn main_of(dir: &Path) -> Option<PathBuf> {
    let top = top_of(dir)?;
    let dot_git = top.join(".git");
    if dot_git.is_dir() {
        return termada_support::fs::canonical(top).ok();
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let gitdir = top.join(text.strip_prefix("gitdir:")?.trim());
    // A linked worktree's git folder names the repository's own in
    // `commondir`, relative to itself.
    let common = std::fs::read_to_string(gitdir.join("commondir")).ok()?;
    let common = termada_support::fs::canonical(gitdir.join(common.trim())).ok()?;
    common
        .ends_with(".git")
        .then(|| common.parent().map(Path::to_path_buf))
        .flatten()
}

/// A seed for a generated branch name, different on each call.
fn seed() -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    u64::from(nanos) ^ u64::from(std::process::id()).rotate_left(16)
}

/// Whether the checkout at `path` has changes or untracked files.
pub fn has_changes(path: &Path) -> Result<bool, GitError> {
    run(path, &["status", "--porcelain", "--untracked-files=all"]).map(|out| !out.is_empty())
}

/// Git's messages for a checkout it will not remove without `--force`.
fn is_dirty(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    (lower.contains("contains modified or untracked files")
        && lower.contains("use --force to delete it"))
        || lower.contains("working trees containing submodules cannot be moved or removed")
}

/// A folder name for `branch`: lowercase letters and digits, other runs of
/// characters as one `-`.
pub fn branch_slug(branch: &str) -> String {
    let mut slug = String::new();
    for ch in branch.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        PREFIX.to_owned()
    } else {
        slug.to_owned()
    }
}

/// Where a new checkout of `branch` goes: `<dir>/<repo_name>/<slug>`.
pub fn default_path(dir: &Path, repo_name: &str, branch: &str) -> PathBuf {
    dir.join(repo_name).join(branch_slug(branch))
}

/// A branch name for a worktree the user did not name:
/// `worktree/<adjective>-<noun>-<hex>`.
pub fn generated_branch(seed: u64) -> String {
    const ADJECTIVES: [&str; 8] = [
        "brave", "calm", "clear", "green", "lucky", "quiet", "rapid", "silver",
    ];
    const NOUNS: [&str; 8] = [
        "river", "cloud", "field", "forest", "harbor", "meadow", "stone", "valley",
    ];
    // Both lists have 8 entries, so the casts cannot truncate.
    let adjective = ADJECTIVES[(seed % 8) as usize];
    let noun = NOUNS[((seed / 8) % 8) as usize];
    format!("{PREFIX}/{adjective}-{noun}-{:04x}", seed & 0xffff)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    use crate::git::testing::repo;

    #[test]
    fn worktree_new_creates_branch_and_folder() {
        let repo = repo();
        let root = repo_root(repo.path()).unwrap();
        let place = tempfile::tempdir().unwrap();
        let path = default_path(place.path(), "demo", "feature/Login Form");
        assert!(path.ends_with("demo/feature-login-form"));
        assert!(!branch_exists(&root, "feature/login").unwrap());
        add(&root, &path, "feature/login", Some("main"), true).unwrap();
        assert!(path.join("README").is_file());
        assert!(branch_exists(&root, "feature/login").unwrap());
        let trees = list(&root).unwrap();
        assert_eq!(trees.len(), 2);
        assert_eq!(trees[1].branch.as_deref(), Some("feature/login"));
        assert!(generated_branch(9).starts_with("worktree/calm-cloud-"));
        assert!(is_linked_worktree(&path));
        assert!(!is_linked_worktree(&root));
        let made = create(&root, place.path(), None, None, None, &[]).unwrap();
        assert!(made.branch.starts_with("worktree/"));
        assert!(
            made.path
                .starts_with(termada_support::fs::canonical(place.path()).unwrap())
        );
    }

    #[test]
    fn remove_refuses_dirty() {
        let repo = repo();
        let root = repo_root(repo.path()).unwrap();
        let place = tempfile::tempdir().unwrap();
        let path = place.path().join("wip");
        add(&root, &path, "wip", None, true).unwrap();
        assert!(!has_changes(&path).unwrap());
        std::fs::write(path.join("notes.txt"), "draft\n").unwrap();
        assert!(has_changes(&path).unwrap());
        assert!(matches!(
            remove(&root, &path, false),
            Err(GitError::Dirty(p)) if p == path
        ));
        assert!(matches!(
            check_removable(&path, false),
            Err(GitError::Dirty(_))
        ));
        assert_eq!(check_removable(&path, true).unwrap().main, root);
        assert!(matches!(
            check_removable(&root, true),
            Err(GitError::MainCheckout(_))
        ));
        remove(&root, &path, true).unwrap();
        assert!(!path.exists());
        // The branch stays.
        assert!(branch_exists(&root, "wip").unwrap());
        assert!(matches!(
            repo_root(place.path()),
            Err(GitError::NotARepo(_))
        ));
    }

    #[test]
    fn remove_from_a_subfolder() {
        let repo = repo();
        let root = repo_root(repo.path()).unwrap();
        let place = tempfile::tempdir().unwrap();
        let path = place.path().join("deep");
        add(&root, &path, "deep", None, true).unwrap();
        let src = path.join("src");
        std::fs::create_dir(&src).unwrap();
        assert!(is_linked_worktree(&src));
        assert!(!is_linked_worktree(&root.join("missing")));
        let removal = check_removable(&src, false).unwrap();
        assert_eq!(removal.main, root);
        assert_eq!(removal.top, termada_support::fs::canonical(&path).unwrap());
        remove(&removal.main, &removal.top, false).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn porcelain_lists_branches() {
        let out = "worktree /srv/repo\nHEAD 1111\nbranch refs/heads/main\n\n\
                   worktree /srv/wt/fix\nHEAD 2222\ndetached\n\n\
                   worktree /srv/wt/gone\nHEAD 3333\nbranch refs/heads/old\nprunable gitdir file points to non-existent location\n\n\
                   worktree /srv/bare.git\nbare\n";
        let trees = parse_porcelain(out);
        assert_eq!(trees.len(), 3);
        assert_eq!(trees[0].branch.as_deref(), Some("main"));
        assert!(trees[1].detached && trees[1].branch.is_none());
        assert!(trees[2].prunable);
        assert_eq!(trees[2].path, PathBuf::from("/srv/wt/gone"));
    }
}
