//! Checkpoints: the state of a worktree written as a git commit into an
//! object directory Termada owns, without touching the user's branch,
//! index, stash, refs, or object store.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use crate::git::worktree::{GitError, git_with};

/// Untracked files larger than this are not captured.
pub const UNTRACKED_LIMIT: u64 = 5 * 1024 * 1024;

/// Options that keep the user's git settings out of what Termada
/// parses.
const DIFF_OPTIONS: [&str; 4] = [
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--no-renames",
];

/// A captured worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capture {
    /// The worktree's top folder.
    pub top: PathBuf,
    /// The checkpoint commit, in Termada's object directory.
    pub commit: String,
    /// The worktree's `HEAD` when captured; `None` before the first commit.
    pub head: Option<String>,
    /// Untracked files left out for their size, relative to `top`.
    pub skipped: Vec<PathBuf>,
    /// Names the repository: every checkout of it has the same one.
    pub repo: String,
}

/// Settings that would make git write beside the user's index or talk to
/// other programs: a split index writes `sharedindex.*` into `.git`.
const NO_HOOKS: [&str; 2] = ["-c", "core.hooksPath=/dev/null"];

const CONFIG: [&str; 4] = [
    "-c",
    "core.splitIndex=false",
    "-c",
    "core.untrackedCache=false",
];

/// A repository's folders as a checkpoint needs them.
pub(crate) struct Repo {
    pub(crate) top: PathBuf,
    pub(crate) objects: PathBuf,
    /// The worktree's own index, read but never written.
    index: PathBuf,
}

/// The folder, inside a repository's object folder, for contents only read
/// to show a diff. They are no checkpoint: any may be removed at any time.
pub const READ: &str = "read";

impl Repo {
    /// This repository with git writing to its [`READ`] folder, where the
    /// checkpoints can be read too.
    fn for_reading(self) -> Result<Self, GitError> {
        let objects = self.objects.join(READ);
        termada_support::fs::create_private_dir(&objects.join("info"), true)?;
        let checkpoints = format!("{}\n", self.objects.display());
        std::fs::write(objects.join("info/alternates"), checkpoints)?;
        Ok(Self { objects, ..self })
    }

    /// An index of the worktree's untracked files as a diff last read them,
    /// so the next one reads only those that changed.
    fn untracked_read(&self) -> PathBuf {
        let mut hasher = DefaultHasher::new();
        self.top.hash(&mut hasher);
        self.objects
            .join(format!("untracked-{:016x}", hasher.finish()))
    }
}

/// Captures the worktree `dir` is in as a commit whose parent is `HEAD`,
/// written to the repository's object directory under `objects_root`.
pub fn capture(dir: &Path, objects_root: &Path) -> Result<Capture, GitError> {
    let repo = open(dir, objects_root)?;
    let head = current_head(&repo.top)?;
    let (commit, skipped) = with_worktree_index(&repo, head.as_deref(), None, |env| {
        let tree = text(&run(&repo.top, &["write-tree"], env, None)?);
        let mut args = vec!["commit-tree", tree.as_str(), "-m", "termada checkpoint"];
        if let Some(head) = &head {
            args.extend(["-p", head]);
        }
        let mut env = env.to_vec();
        env.extend([
            ("GIT_AUTHOR_NAME", OsStr::new("termada")),
            ("GIT_AUTHOR_EMAIL", OsStr::new("termada@localhost")),
            ("GIT_COMMITTER_NAME", OsStr::new("termada")),
            ("GIT_COMMITTER_EMAIL", OsStr::new("termada@localhost")),
        ]);
        Ok(text(&run(&repo.top, &args, &env, None)?))
    })?;
    let name = repo
        .objects
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(Capture {
        top: repo.top,
        commit,
        head,
        skipped,
        repo: name,
    })
}

/// A diff of the worktree as it is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeDiff {
    /// The worktree's top folder.
    pub top: PathBuf,
    /// Every changed file, in git's order.
    pub files: Vec<Listed>,
    /// `git diff` output for the files picked from `files`.
    pub text: Vec<u8>,
    /// Untracked files left out for their size, relative to `top`.
    pub skipped: Vec<PathBuf>,
}

/// What happened to a listed file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// New.
    Added,
    /// Removed.
    Deleted,
    /// Changed, or changed type.
    Modified,
}

/// One changed file as `git diff --raw --numstat` lists it, without its
/// lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    /// Relative to the worktree's top folder.
    pub path: PathBuf,
    /// What happened to it.
    pub change: Change,
    /// Lines added; 0 for a binary file.
    pub added: u32,
    /// Lines removed; 0 for a binary file.
    pub removed: u32,
    /// Git found binary content.
    pub binary: bool,
    /// The old and new blob IDs, which differ whenever its diff does.
    pub blobs: String,
}

/// The files changed from `from` (`HEAD` when `None`, the empty tree
/// before the first commit) to the worktree as it is now, untracked files
/// included, and `git diff` output for the paths `pick` chooses from them
/// (none when it chooses none). Writes no commit, tree, or ref: only blobs
/// of changed files, to the [`READ`] folder.
pub fn worktree_diff(
    dir: &Path,
    objects_root: &Path,
    from: Option<&str>,
    hide_whitespace: bool,
    pick: impl Fn(&[Listed]) -> Vec<PathBuf>,
) -> Result<WorktreeDiff, GitError> {
    let repo = open(dir, objects_root)?.for_reading()?;
    let head = current_head(&repo.top)?;
    let from = match (from, &head) {
        (Some(from), _) => from.to_owned(),
        (None, Some(head)) => head.clone(),
        (None, None) => text(&run(
            &repo.top,
            &["hash-object", "-t", "tree", "--stdin"],
            &[],
            Some(b""),
        )?),
    };
    let read = repo.untracked_read();
    let diff = || {
        with_worktree_index(&repo, head.as_deref(), Some(&read), |env| {
            let sides = ["--cached", from.as_str()];
            listed_and_picked(&repo.top, env, &sides, hide_whitespace, &pick)
        })
    };
    let ((files, text), skipped) = diff().or_else(|_| {
        // The contents read before may have been removed meanwhile.
        open(dir, objects_root)?.for_reading()?;
        remove(&read)?;
        diff()
    })?;
    Ok(WorktreeDiff {
        top: repo.top,
        files,
        text,
        skipped,
    })
}

/// The files changed from checkpoint `from` to checkpoint `to`, and
/// `git diff` output for the paths `pick` chooses from them.
pub fn commits_diff(
    top: &Path,
    objects_root: &Path,
    (from, to): (&str, &str),
    hide_whitespace: bool,
    pick: impl FnOnce(&[Listed]) -> Vec<PathBuf>,
) -> Result<WorktreeDiff, GitError> {
    let repo = open(top, objects_root)?;
    let env = objects_env(&repo.objects);
    let (files, text) = listed_and_picked(&repo.top, &env, &[from, to], hide_whitespace, pick)?;
    Ok(WorktreeDiff {
        top: repo.top,
        files,
        text,
        skipped: Vec::new(),
    })
}

/// Lists the files `git diff <sides>` changes, then runs it for the paths
/// `pick` chooses.
fn listed_and_picked(
    top: &Path,
    env: &[(&str, &OsStr)],
    sides: &[&str],
    hide_whitespace: bool,
    pick: impl FnOnce(&[Listed]) -> Vec<PathBuf>,
) -> Result<(Vec<Listed>, Vec<u8>), GitError> {
    let space: &[&str] = if hide_whitespace { &["-w"] } else { &[] };
    let mut args = vec!["diff", "--raw", "--numstat", "-z", "--no-abbrev"];
    args.extend(DIFF_OPTIONS);
    args.extend(space);
    args.extend(sides);
    args.push("--");
    let files = parse_listing(&run(top, &args, env, None)?);
    let picked = path_args(&pick(&files));
    if picked.is_empty() {
        return Ok((files, Vec::new()));
    }
    let mut args = vec!["diff"];
    args.extend(DIFF_OPTIONS);
    args.extend(space);
    args.extend(["--src-prefix=a/", "--dst-prefix=b/"]);
    args.extend(sides);
    args.push("--");
    args.extend(picked.iter().map(String::as_str));
    Ok((files, run(top, &args, env, None)?))
}

/// Reads `git diff --raw --numstat -z --no-renames` output: every raw
/// record (`:modes ids status`, then the path), then every count record
/// (`added<TAB>removed<TAB>path`, `-` for both when binary) in the same
/// order.
fn parse_listing(out: &[u8]) -> Vec<Listed> {
    let mut files: Vec<Listed> = Vec::new();
    let mut counted = 0;
    let mut fields = out.split(|b| *b == 0).filter(|f| !f.is_empty());
    while let Some(field) = fields.next() {
        let field = String::from_utf8_lossy(field);
        if let Some(raw) = field.strip_prefix(':') {
            let Some(path) = fields.next() else { break };
            let parts: Vec<&str> = raw.split(' ').collect();
            let (Some(old), Some(new), Some(status)) = (parts.get(2), parts.get(3), parts.get(4))
            else {
                continue;
            };
            let change = match status.chars().next() {
                Some('A') => Change::Added,
                Some('D') => Change::Deleted,
                _ => Change::Modified,
            };
            files.push(Listed {
                path: PathBuf::from(String::from_utf8_lossy(path).into_owned()),
                change,
                added: 0,
                removed: 0,
                binary: false,
                blobs: format!("{old}..{new}"),
            });
            continue;
        }
        let mut parts = field.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let at = files
            .get(counted)
            .filter(|f| f.path.as_os_str() == path)
            .map(|_| counted)
            .or_else(|| files.iter().position(|f| f.path.as_os_str() == path));
        if let Some(i) = at {
            counted = i + 1;
            let file = &mut files[i];
            file.binary = added == "-";
            file.added = added.parse().unwrap_or(0);
            file.removed = removed.parse().unwrap_or(0);
        }
    }
    files
}

/// Lines added and removed per file between two commits of the worktree at
/// `top`: `(path, added, removed)`, binary files as 0 and 0.
pub fn changes(
    top: &Path,
    objects_root: &Path,
    from: &str,
    to: &str,
) -> Result<Vec<(PathBuf, u32, u32)>, GitError> {
    let repo = open(top, objects_root)?;
    let mut args = vec!["diff", "--numstat", "-z"];
    args.extend(DIFF_OPTIONS);
    args.extend([from, to, "--"]);
    let out = run(&repo.top, &args, &objects_env(&repo.objects), None)?;
    Ok(out
        .split(|b| *b == 0)
        .filter(|r| !r.is_empty())
        .filter_map(|record| {
            let line = String::from_utf8_lossy(record);
            let mut parts = line.splitn(3, '\t');
            let added = parts.next()?.parse().unwrap_or(0);
            let removed = parts.next()?.parse().unwrap_or(0);
            Some((PathBuf::from(parts.next()?), added, removed))
        })
        .collect())
}

/// Files that commits made before `before_ms` (Unix milliseconds) brought
/// into the worktree at `top` as its `HEAD` moved from `from_head` to
/// `to_head`: what a pull, merge, or rebase brought in. Commits made since
/// are the worktree's own work and count. Merge commits are skipped; the
/// commits they bring are counted on their own.
pub fn imported_files(
    top: &Path,
    objects_root: &Path,
    from_head: &str,
    to_head: &str,
    before_ms: i64,
) -> Result<Vec<PathBuf>, GitError> {
    let repo = open(top, objects_root)?;
    let range = format!("{from_head}..{to_head}");
    let mut args = vec![
        "log",
        "--no-merges",
        "-z",
        "--name-only",
        "--format=%x01%ct",
    ];
    args.extend(DIFF_OPTIONS);
    args.extend([range.as_str(), "--"]);
    let out = run(&repo.top, &args, &objects_env(&repo.objects), None)?;
    // Each commit is `\x01<seconds>` then its files, NUL apart.
    let mut files: Vec<PathBuf> = Vec::new();
    let mut imported = false;
    for token in out.split(|b| *b == 0).filter(|t| !t.is_empty()) {
        if let Some(seconds) = token.strip_prefix(b"\x01") {
            let made_ms = String::from_utf8_lossy(seconds)
                .trim()
                .parse::<i64>()
                .map_or(i64::MAX, |s| s.saturating_mul(1000));
            // Seconds are cut short, so a commit in the turn's first second
            // still counts as the turn's.
            imported = made_ms.saturating_add(1000) <= before_ms;
        } else if imported {
            let name = token.strip_prefix(b"\n").unwrap_or(token);
            let path = PathBuf::from(String::from_utf8_lossy(name).into_owned());
            if !files.contains(&path) {
                files.push(path);
            }
        }
    }
    Ok(files)
}

/// `git diff` from checkpoint `from` to checkpoint `to`, or to the
/// worktree now when `to` is `None`, for `paths` (relative to `top`; all
/// files when empty), with the fixed options and `a/` and `b/` prefixes.
pub fn diff(
    top: &Path,
    objects_root: &Path,
    from: &str,
    to: Option<&str>,
    paths: &[PathBuf],
) -> Result<Vec<u8>, GitError> {
    let repo = open(top, objects_root)?;
    let paths = path_args(paths);
    let mut args = vec!["diff"];
    args.extend(DIFF_OPTIONS);
    args.extend(["--src-prefix=a/", "--dst-prefix=b/", from]);
    args.extend(to);
    args.push("--");
    args.extend(paths.iter().map(String::as_str));
    run(&repo.top, &args, &objects_env(&repo.objects), None)
}

/// A file read from a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Blob {
    /// The commit has no such file.
    Missing,
    /// The file is larger than the limit asked for; its size in bytes.
    Large(u64),
    /// The file's bytes.
    Bytes(Vec<u8>),
}

/// `path` (relative to `top`) in `commit`, read through Termada's object
/// directory, so checkpoint commits resolve too; larger than `limit` bytes
/// it is not read.
pub fn read_at(
    top: &Path,
    objects_root: &Path,
    commit: &str,
    path: &Path,
    limit: usize,
) -> Result<Blob, GitError> {
    let repo = open(top, objects_root)?;
    let env = objects_env(&repo.objects);
    let spec = format!("{commit}:{}\n", path.to_string_lossy());
    let check = run(
        &repo.top,
        &["cat-file", "--batch-check"],
        &env,
        Some(spec.as_bytes()),
    )?;
    // `<oid> blob <size>`, or `<spec> missing`.
    let check = text(&check);
    let mut parts = check.rsplitn(3, ' ');
    let (size, kind) = (parts.next(), parts.next());
    let size = size.and_then(|s| s.parse::<u64>().ok());
    match (kind, size) {
        (Some("blob"), Some(size)) if usize::try_from(size).is_ok_and(|s| s <= limit) => {
            let oid = check.split(' ').next().unwrap_or_default();
            run(&repo.top, &["cat-file", "blob", oid], &env, None).map(Blob::Bytes)
        }
        (Some("blob"), Some(size)) => Ok(Blob::Large(size)),
        _ => Ok(Blob::Missing),
    }
}

/// The bytes of `path` (relative to `top`) in `commit`, read through
/// Termada's object directory, so checkpoint commits resolve too. `None`
/// when the commit has no such file, or it is larger than `limit` bytes.
pub fn file_at(
    top: &Path,
    objects_root: &Path,
    commit: &str,
    path: &Path,
    limit: usize,
) -> Result<Option<Vec<u8>>, GitError> {
    Ok(match read_at(top, objects_root, commit, path, limit)? {
        Blob::Bytes(bytes) => Some(bytes),
        Blob::Missing | Blob::Large(_) => None,
    })
}

/// Of `paths` (relative to `top`), those whose state in the worktree now
/// differs from `commit`: other content or mode, or present on one side
/// only. Untracked files count as present. Also returns those of `paths`
/// that are untracked and over [`UNTRACKED_LIMIT`] now, which cannot be
/// captured or compared; they are not in the first list. Writes only
/// blobs.
pub fn differing(
    top: &Path,
    objects_root: &Path,
    commit: &str,
    paths: &[PathBuf],
) -> Result<(Vec<PathBuf>, Vec<PathBuf>), GitError> {
    if paths.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let repo = open(top, objects_root)?;
    let head = current_head(&repo.top)?;
    let names = path_args(paths);
    let (out, skipped) = with_worktree_index(&repo, head.as_deref(), None, |env| {
        let mut args = vec!["diff", "--cached", "--name-only", "-z"];
        args.extend(DIFF_OPTIONS);
        args.extend([commit, "--"]);
        args.extend(names.iter().map(String::as_str));
        run(&repo.top, &args, env, None)
    })?;
    let mut too_large: Vec<PathBuf> = skipped.into_iter().filter(|p| paths.contains(p)).collect();
    too_large.sort();
    let mut out: Vec<PathBuf> = self::paths(&out)
        .into_iter()
        .filter(|p| !too_large.contains(p))
        .collect();
    out.sort();
    Ok((out, too_large))
}

/// Writes each of `paths` (relative to `top`) into the worktree as it is
/// in `commit`, mode included, and deletes those `commit` lacks. Leaves the
/// user's index alone: git works from a temporary one.
pub fn restore(
    top: &Path,
    objects_root: &Path,
    commit: &str,
    paths: &[PathBuf],
) -> Result<(), GitError> {
    let repo = open(top, objects_root)?;
    let index = repo.objects.join(temp_name("index"));
    let result = (|| {
        let mut env = objects_env(&repo.objects);
        env.push(("GIT_INDEX_FILE", index.as_os_str()));
        run(&repo.top, &["read-tree", commit], &env, None)?;
        let names = path_args(paths);
        let mut args = vec!["ls-files", "-z", "--"];
        args.extend(names.iter().map(String::as_str));
        let present = self::paths(&run(&repo.top, &args, &env, None)?);
        if !present.is_empty() {
            run(
                &repo.top,
                &["checkout-index", "-f", "-z", "--stdin"],
                &env,
                Some(&pathspec(&present)),
            )?;
        }
        for path in paths.iter().filter(|p| !present.contains(p)) {
            match std::fs::remove_file(repo.top.join(path)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => remove_empty_folders(&repo.top, path),
            }
        }
        Ok(())
    })();
    let _ = std::fs::remove_file(&index);
    let _ = std::fs::remove_file(index.with_extension("tmp.lock"));
    result
}

/// Removes the folders holding `path` (relative to `top`) that are now
/// empty, innermost first; `remove_dir` refuses one that is not.
fn remove_empty_folders(top: &Path, path: &Path) {
    for folder in path
        .ancestors()
        .skip(1)
        .take_while(|f| !f.as_os_str().is_empty())
    {
        if std::fs::remove_dir(top.join(folder)).is_err() {
            break;
        }
    }
}

/// Those of `paths` (relative to `top`) that git ignores and does not
/// track.
pub fn ignored(top: &Path, paths: &[PathBuf]) -> Result<Vec<PathBuf>, GitError> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let names = path_args(paths);
    let mut args = vec![
        "ls-files",
        "-z",
        "--others",
        "--ignored",
        "--exclude-standard",
        "--",
    ];
    args.extend(names.iter().map(String::as_str));
    let env = [
        ("GIT_OPTIONAL_LOCKS", OsStr::new("0")),
        ("GIT_LITERAL_PATHSPECS", OsStr::new("1")),
    ];
    Ok(self::paths(&run(top, &args, &env, None)?))
}

/// The object folder under `objects_root` that the repository `dir` is
/// in uses; worktrees of one repository share it.
pub fn object_folder(dir: &Path, objects_root: &Path) -> Result<PathBuf, GitError> {
    open(dir, objects_root).map(|repo| repo.objects)
}

/// An object folder whose kept objects are all in one new pack, beside the
/// files it replaces.
#[derive(Debug)]
pub struct Packed {
    objects: PathBuf,
    new_pack: Option<String>,
}

impl Packed {
    /// An object folder no checkpoint uses, to be emptied.
    pub fn unused(objects: PathBuf) -> Self {
        Self {
            objects,
            new_pack: None,
        }
    }

    /// The object folder.
    pub fn folder(&self) -> &Path {
        &self.objects
    }
}

/// Writes one pack of the objects the `keep` commits reach that are not
/// the own ones of the repository at `top`, and removes nothing. Commits
/// already gone are skipped.
pub fn pack(top: &Path, objects_root: &Path, keep: &[String]) -> Result<Packed, GitError> {
    let repo = open(top, objects_root)?;
    let env = objects_env(&repo.objects);
    let pack_dir = repo.objects.join("pack");
    termada_support::fs::create_private_dir(&pack_dir, true)?;
    let present = present(&repo, keep)?;
    let new_pack = if present.is_empty() {
        None
    } else {
        let mut args = vec!["rev-list", "--objects", "--no-walk"];
        args.extend(present.iter().map(String::as_str));
        let list = run(&repo.top, &args, &env, None)?;
        let base = pack_dir.join("pack");
        let base = base.to_string_lossy();
        let hash = run(
            &repo.top,
            &["pack-objects", "--local", "-q", &base],
            &env,
            Some(&list),
        )?;
        Some(format!("pack-{}.", text(&hash)))
    };
    Ok(Packed {
        objects: repo.objects,
        new_pack,
    })
}

/// Removes the packs and loose objects `packed` replaces that were written
/// before `before`, when the commits to keep were read. What an unbundle or
/// a diff writes meanwhile stays: git gives an object it would write again
/// a new time too. A capture gives none to an object its index already
/// names, so none may have been taken since then. Temporary indexes and
/// `info/` stay.
pub fn prune(packed: &Packed, before: SystemTime) -> Result<(), GitError> {
    let Packed { objects, new_pack } = packed;
    let pack_dir = objects.join("pack");
    let old = |path: &Path| -> Result<bool, GitError> {
        match std::fs::metadata(path).and_then(|m| m.modified()) {
            Ok(time) => Ok(time < before),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    };
    let packs: Vec<String> = match std::fs::read_dir(&pack_dir) {
        Ok(entries) => entries
            .map(|e| Ok(e?.file_name().to_string_lossy().into_owned()))
            .collect::<std::io::Result<_>>()?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e.into()),
    };
    // A pack goes whole, by the time of its `.pack` file.
    let mut stale: Vec<String> = Vec::new();
    for name in &packs {
        if let Some(base) = name.strip_suffix(".pack")
            && name.starts_with("pack-")
            && new_pack.as_deref() != Some(&format!("{base}."))
            && old(&pack_dir.join(name))?
        {
            stale.push(format!("{base}."));
        }
    }
    for name in &packs {
        if stale.iter().any(|base| name.starts_with(base)) {
            remove(&pack_dir.join(name))?;
        }
    }
    for entry in std::fs::read_dir(objects)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let loose = name.len() == 2 && name.bytes().all(|b| b.is_ascii_hexdigit());
        if !loose || !entry.file_type()?.is_dir() {
            continue;
        }
        for object in std::fs::read_dir(entry.path())? {
            let object = object?.path();
            if old(&object)? {
                remove(&object)?;
            }
        }
        // Stays while it holds an object written meanwhile.
        let _ = std::fs::remove_dir(entry.path());
    }
    Ok(())
}

/// Removes the file at `path`, which another process may have removed.
fn remove(path: &Path) -> Result<(), GitError> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// Writes the `commits` present in the object folder of the repository at
/// `top` to a git bundle at `out`. The commits' parents are the bundle's
/// prerequisites, so the repository's own history stays out. Returns false,
/// writing nothing, when none of them is present.
pub fn bundle(
    top: &Path,
    objects_root: &Path,
    commits: &[String],
    out: &Path,
) -> Result<bool, GitError> {
    let repo = open(top, objects_root)?;
    let present = present(&repo, commits)?;
    if present.is_empty() {
        return Ok(false);
    }
    with_scratch_repo(&repo, |scratch, env| {
        let refs: Vec<String> = (0..present.len())
            .map(|i| format!("refs/termada/{i}"))
            .collect();
        for (name, commit) in refs.iter().zip(&present) {
            run(scratch, &["update-ref", name, commit], env, None)?;
        }
        // `<commit> <parent>...`, one line per commit.
        let mut args = vec!["rev-list", "--no-walk", "--parents"];
        args.extend(present.iter().map(String::as_str));
        let listed = String::from_utf8_lossy(&run(scratch, &args, env, None)?).into_owned();
        let mut parents: Vec<&str> = listed
            .lines()
            .flat_map(|l| l.split(' ').skip(1))
            .filter(|p| !present.iter().any(|c| c == p))
            .collect();
        parents.sort_unstable();
        parents.dedup();
        let out = out.to_string_lossy();
        let mut args = vec!["bundle", "create", "-q", out.as_ref()];
        args.extend(refs.iter().map(String::as_str));
        if !parents.is_empty() {
            args.push("--not");
            args.extend(parents);
        }
        run(scratch, &args, env, None)
    })?;
    Ok(true)
}

/// Fetches the commits in the git bundle at `bundle` into the object folder
/// of the repository at `top`, which must have the bundle's prerequisites.
/// Returns the commits the bundle carried.
pub fn unbundle(top: &Path, objects_root: &Path, bundle: &Path) -> Result<Vec<String>, GitError> {
    let repo = open(top, objects_root)?;
    let bundle = bundle.to_string_lossy();
    let out = with_scratch_repo(&repo, |scratch, env| {
        run(scratch, &["bundle", "unbundle", bundle.as_ref()], env, None)
    })?;
    // `<commit> <ref>`, one line per ref.
    Ok(String::from_utf8_lossy(&out)
        .lines()
        .filter_map(|l| l.split(' ').next())
        .map(str::to_owned)
        .collect())
}

/// The `HEAD` commit of the worktree `dir` is in; `None` before the first
/// commit.
pub fn current_head(dir: &Path) -> Result<Option<String>, GitError> {
    Ok(git_with(
        dir,
        &["rev-parse", "--verify", "-q", "HEAD^{commit}"],
        &[],
        None,
    )?
    .ok()
    .map(|out| text(&out)))
}

/// The repository `dir` is in, with its object directory ready: created
/// private, with the repository's own objects as alternates.
pub(crate) fn open(dir: &Path, objects_root: &Path) -> Result<Repo, GitError> {
    let out = git_with(
        dir,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-common-dir",
            "--git-path",
            "index",
        ],
        &[],
        None,
    )?
    .map_err(|_| GitError::NotARepo(dir.to_path_buf()))?;
    let out = text(&out);
    let mut lines = out.lines();
    let (Some(top), Some(common), Some(index)) = (lines.next(), lines.next(), lines.next()) else {
        return Err(GitError::NotARepo(dir.to_path_buf()));
    };
    let id = text(&run(
        dir,
        &["hash-object", "--stdin"],
        &[],
        Some(common.as_bytes()),
    )?);
    let objects = objects_root.join(id);
    termada_support::fs::create_private_dir(&objects.join("info"), true)?;
    termada_support::fs::set_private_dir(objects_root)?;
    let alternates = objects.join("info/alternates");
    let theirs = format!("{common}/objects\n");
    if std::fs::read_to_string(&alternates).ok().as_deref() != Some(theirs.as_str()) {
        std::fs::write(&alternates, theirs)?;
    }
    Ok(Repo {
        top: PathBuf::from(top),
        objects,
        index: PathBuf::from(index),
    })
}

/// The `commits` the object folder can read, in order.
fn present(repo: &Repo, commits: &[String]) -> Result<Vec<String>, GitError> {
    if commits.is_empty() {
        return Ok(Vec::new());
    }
    let asked: String = commits.iter().map(|c| format!("{c}\n")).collect();
    // `<oid> commit <size>`, or `<oid> missing`.
    let out = run(
        &repo.top,
        &["cat-file", "--batch-check"],
        &objects_env(&repo.objects),
        Some(asked.as_bytes()),
    )?;
    Ok(String::from_utf8_lossy(&out)
        .lines()
        .filter(|l| !l.ends_with(" missing"))
        .filter_map(|l| l.split(' ').next())
        .map(str::to_owned)
        .collect())
}

/// Runs `then` in a new, empty bare repository whose objects are the
/// object folder's, so refs can be made without touching the user's
/// repository; removes it whatever happened.
fn with_scratch_repo<T>(
    repo: &Repo,
    then: impl FnOnce(&Path, &[(&str, &OsStr)]) -> Result<T, GitError>,
) -> Result<T, GitError> {
    let scratch = repo.objects.join(temp_name("bundle"));
    // A new folder: one left by an earlier process is never reused.
    termada_support::fs::create_private_dir(&scratch, false)?;
    let result = run(
        &scratch,
        &["init", "--bare", "-q", "--template=", "."],
        &[],
        None,
    )
    .and_then(|_| {
        let mut env = objects_env(&repo.objects);
        env.push(("GIT_DIR", scratch.as_os_str()));
        then(&scratch, &env)
    });
    let _ = std::fs::remove_dir_all(&scratch);
    result
}

/// `paths` as git's NUL-separated input (`-z`, `--pathspec-file-nul`).
pub(crate) fn pathspec(paths: &[PathBuf]) -> Vec<u8> {
    paths
        .iter()
        .flat_map(|p| {
            let mut bytes = p.as_os_str().as_encoded_bytes().to_vec();
            bytes.push(0);
            bytes
        })
        .collect()
}

/// Paths as git arguments.
fn path_args(paths: &[PathBuf]) -> Vec<String> {
    paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect()
}

/// Builds a temporary index of the worktree (`HEAD`, tracked changes, and
/// untracked files within the limit), runs `then` with git's environment
/// pointing at it, and removes it whatever happened. Returns what `then`
/// returned and the untracked files left out. `read` is where a diff keeps
/// [`Repo::untracked_read`]; a capture passes none, since [`prune`] may
/// remove contents that only such an index names.
fn with_worktree_index<T>(
    repo: &Repo,
    head: Option<&str>,
    read: Option<&Path>,
    then: impl FnOnce(&[(&str, &OsStr)]) -> Result<T, GitError>,
) -> Result<(T, Vec<PathBuf>), GitError> {
    let index = repo.objects.join(temp_name("index"));
    let result = build_index(repo, head, read, &index).and_then(|skipped| {
        let mut env = objects_env(&repo.objects);
        env.push(("GIT_INDEX_FILE", index.as_os_str()));
        Ok((then(&env)?, skipped))
    });
    let _ = std::fs::remove_file(&index);
    let _ = std::fs::remove_file(index.with_extension("tmp.lock"));
    result
}

/// Fills the temporary index at `index`; returns the skipped files.
fn build_index(
    repo: &Repo,
    head: Option<&str>,
    read: Option<&Path>,
    index: &Path,
) -> Result<Vec<PathBuf>, GitError> {
    let mut env = objects_env(&repo.objects);
    env.push(("GIT_INDEX_FILE", index.as_os_str()));
    let top = &repo.top;
    match head {
        // Starting from a copy of the user's index lets git skip files
        // whose timestamps show them unchanged, instead of reading every
        // tracked file; `--reset` then sets every entry to `HEAD`. A
        // missing or unreadable index only costs that time.
        Some(head) => {
            copy_index(&repo.index, index);
            run(top, &["read-tree", "--reset", head], &env, None)?
        }
        None => run(top, &["read-tree", "--empty"], &env, None)?,
    };
    run(top, &["add", "-u"], &env, None)?;
    let others = paths(&run(
        top,
        &["ls-files", "-z", "--others", "--exclude-standard"],
        &env,
        None,
    )?);
    // A nested repository is listed as its folder; it is not captured.
    let (small, skipped): (Vec<PathBuf>, Vec<PathBuf>) = others
        .into_iter()
        .filter(|p| !p.as_os_str().to_string_lossy().ends_with('/'))
        .partition(|p| {
            std::fs::symlink_metadata(top.join(p)).is_ok_and(|m| m.len() <= UNTRACKED_LIMIT)
        });
    if small.is_empty() {
        return Ok(skipped);
    }
    match read {
        Some(read) => {
            let entries = read_untracked(repo, read, &small)?;
            let args = ["update-index", "-z", "--index-info"];
            run(top, &args, &env, Some(&entries))?;
        }
        None => add_untracked(top, &env, &small)?,
    }
    Ok(skipped)
}

/// Adds the untracked `files` to the index `env` names. `git add` would
/// match every path against every other, which takes seconds for thousands.
fn add_untracked(top: &Path, env: &[(&str, &OsStr)], files: &[PathBuf]) -> Result<(), GitError> {
    let args = ["update-index", "--add", "--remove", "-z", "--stdin"];
    run(top, &args, env, Some(&pathspec(files))).map(drop)
}

/// The index entries of the untracked `files`, reading only those changed
/// since `read` was written, and `read` brought up to date. It is replaced
/// whole, so diffs of one worktree at the same time do not disturb it.
fn read_untracked(repo: &Repo, read: &Path, files: &[PathBuf]) -> Result<Vec<u8>, GitError> {
    let index = repo.objects.join(temp_name("index"));
    copy_index(read, &index);
    let mut env = objects_env(&repo.objects);
    env.push(("GIT_INDEX_FILE", index.as_os_str()));
    let entries = (|| {
        let wanted: HashSet<&PathBuf> = files.iter().collect();
        let gone: Vec<PathBuf> = paths(&run(&repo.top, &["ls-files", "-z"], &env, None)?)
            .into_iter()
            .filter(|p| !wanted.contains(p))
            .collect();
        if !gone.is_empty() {
            let args = ["update-index", "--force-remove", "-z", "--stdin"];
            run(&repo.top, &args, &env, Some(&pathspec(&gone)))?;
        }
        add_untracked(&repo.top, &env, files)?;
        run(&repo.top, &["ls-files", "-s", "-z"], &env, None)
    })();
    if entries.is_err() || std::fs::rename(&index, read).is_err() {
        let _ = std::fs::remove_file(&index);
    }
    entries
}

/// Copies the user's index to `to` with its modification time. Git trusts
/// an entry's timestamps only when the entry is older than the index file;
/// a fresh time on the copy would hide a same-size edit made in the clock
/// tick the user's index was written in. When the copy or its time fails,
/// git starts from an empty index and reads every file, which is only
/// slower.
fn copy_index(from: &Path, to: &Path) {
    let Ok(modified) = std::fs::metadata(from).and_then(|m| m.modified()) else {
        return;
    };
    if std::fs::copy(from, to).is_err() {
        return;
    }
    let kept = std::fs::File::options()
        .write(true)
        .open(to)
        .and_then(|f| f.set_modified(modified));
    if kept.is_err() {
        // A copy with a fresh time can miss an edit; start from nothing.
        let _ = std::fs::remove_file(to);
    }
}

/// The environment that points git at Termada's object directory and
/// keeps it from refreshing the user's index.
pub(crate) fn objects_env(objects: &Path) -> Vec<(&'static str, &OsStr)> {
    vec![
        ("GIT_OBJECT_DIRECTORY", objects.as_os_str()),
        ("GIT_OPTIONAL_LOCKS", OsStr::new("0")),
        ("GIT_LITERAL_PATHSPECS", OsStr::new("1")),
    ]
}

/// Runs git; a failure is an error naming the subcommand.
pub(crate) fn run(
    dir: &Path,
    args: &[&str],
    env: &[(&str, &OsStr)],
    input: Option<&[u8]>,
) -> Result<Vec<u8>, GitError> {
    // Hooks must not run for an index only Termada sees.
    let private = env.iter().any(|(name, _)| *name == "GIT_INDEX_FILE");
    let hooks: &[&str] = if private { &NO_HOOKS } else { &[] };
    let full: Vec<&str> = CONFIG.iter().chain(hooks).chain(args).copied().collect();
    git_with(dir, &full, env, input)?.map_err(|message| GitError::Git {
        command: args.first().copied().unwrap_or_default().to_owned(),
        message,
    })
}

/// NUL-separated paths.
pub(crate) fn paths(out: &[u8]) -> Vec<PathBuf> {
    out.split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| PathBuf::from(String::from_utf8_lossy(p).into_owned()))
        .collect()
}

/// Output as one trimmed line.
pub(crate) fn text(out: &[u8]) -> String {
    String::from_utf8_lossy(out).trim().to_owned()
}

/// A file name starting with `kind` that no other capture or bundle uses
/// at the same time.
fn temp_name(kind: &str) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!(
        "{kind}-{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::git::testing::{git, repo};

    /// Files under `dir`, relative and sorted.
    fn tree_of(dir: &Path) -> Vec<PathBuf> {
        fn walk(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(root, &path, out);
                } else {
                    out.push(path.strip_prefix(root).unwrap().to_path_buf());
                }
            }
        }
        let mut out = Vec::new();
        walk(dir, dir, &mut out);
        out.sort();
        out
    }

    /// Everything about the repository a checkpoint must leave alone.
    fn untouched_state(dir: &Path) -> (Vec<u8>, String, String, Vec<PathBuf>) {
        (
            std::fs::read(dir.join(".git/index")).unwrap(),
            git(dir, &["for-each-ref"]),
            git(dir, &["stash", "list"]),
            tree_of(&dir.join(".git/objects")),
        )
    }

    /// `git show <commit>:<path>` with Termada's objects.
    fn show(top: &Path, objects: &Path, rev: &str) -> String {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(top)
            .args(["show", rev])
            .env("GIT_OBJECT_DIRECTORY", objects)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn object_dir(root: &Path) -> PathBuf {
        let dirs: Vec<PathBuf> = std::fs::read_dir(root)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(dirs.len(), 1, "{dirs:?}");
        dirs[0].clone()
    }

    #[test]
    fn capture_leaves_the_repository_untouched() {
        let repo = repo();
        let dir = repo.path();
        std::fs::write(dir.join("README"), "hello\nchanged\n").unwrap();
        std::fs::write(dir.join("staged.txt"), "staged\n").unwrap();
        git(dir, &["add", "staged.txt"]);
        std::fs::write(dir.join("new.txt"), "new\n").unwrap();
        let before = untouched_state(dir);
        let root = tempfile::tempdir().unwrap();

        let cap = capture(dir, root.path()).unwrap();

        assert_eq!(untouched_state(dir), before);
        assert_eq!(cap.top, termada_support::fs::canonical(dir).unwrap());
        assert!(cap.head.is_some());
        assert!(cap.skipped.is_empty());
        let objects = object_dir(root.path());
        assert_eq!(
            show(&cap.top, &objects, &format!("{}:README", cap.commit)),
            "hello\nchanged\n"
        );
        assert_eq!(
            show(&cap.top, &objects, &format!("{}:new.txt", cap.commit)),
            "new\n"
        );
        assert_eq!(
            show(&cap.top, &objects, &format!("{}:staged.txt", cap.commit)),
            "staged\n"
        );
    }

    /// An edit of the same size, in the same clock tick as the user's last
    /// index write, matches the index's stat data; git checks such "racily
    /// clean" entries only when the index file is no older than them.
    #[test]
    fn an_edit_in_the_same_tick_as_the_index_is_captured() {
        let repo = repo();
        let dir = repo.path();
        // ctime cannot be set back, so only mtime and size decide.
        git(dir, &["config", "core.trustctime", "false"]);
        let file = dir.join("README");
        let set = |path: &Path, at: std::time::SystemTime| {
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(at)
                .unwrap();
        };
        // The index records README at an old time, written well after it,
        // so git keeps the entry's stat data as it is.
        let tick = std::time::SystemTime::now() - std::time::Duration::from_secs(100);
        set(&file, tick);
        git(dir, &["update-index", "--refresh"]);
        // Then README changes within that tick, and the index was written
        // in it too.
        std::fs::write(&file, "split\n").unwrap();
        set(&file, tick);
        // Git itself would look again: the entry is no older than its index.
        set(&dir.join(".git/index"), tick);
        let root = tempfile::tempdir().unwrap();

        let cap = capture(dir, root.path()).unwrap();

        let objects = object_dir(root.path());
        assert_eq!(
            show(&cap.top, &objects, &format!("{}:README", cap.commit)),
            "split\n"
        );
    }

    #[test]
    fn split_index_repositories_are_untouched() {
        let repo = repo();
        let dir = repo.path();
        git(dir, &["config", "core.splitIndex", "true"]);
        git(dir, &["update-index", "--split-index"]);
        std::fs::write(dir.join("README"), "split\n").unwrap();
        let before = tree_of(&dir.join(".git"));
        let index = std::fs::read(dir.join(".git/index")).unwrap();
        let root = tempfile::tempdir().unwrap();

        let cap = capture(dir, root.path()).unwrap();

        assert_eq!(tree_of(&dir.join(".git")), before);
        assert_eq!(std::fs::read(dir.join(".git/index")).unwrap(), index);
        let objects = object_dir(root.path());
        assert_eq!(
            show(&cap.top, &objects, &format!("{}:README", cap.commit)),
            "split\n"
        );
    }

    #[test]
    fn a_diff_asked_again_shows_what_changed_among_untracked_files() {
        let repo = repo();
        let dir = repo.path();
        let root = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
        let shown = || {
            let all = |files: &[Listed]| files.iter().map(|f| f.path.clone()).collect();
            let out = worktree_diff(dir, root.path(), None, false, all).unwrap();
            let text = String::from_utf8(out.text).unwrap();
            text.lines()
                .filter(|l| l.starts_with('+') && !l.starts_with("+++"))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        for name in ["edited", "ignored", "kept", "removed"] {
            write(name, &format!("{name} one\n"));
        }
        assert_eq!(
            shown(),
            ["+edited one", "+ignored one", "+kept one", "+removed one"]
        );

        write("edited", "edited two\n");
        write("new", "new one\n");
        std::fs::remove_file(dir.join("removed")).unwrap();
        write(".git/info/exclude", "ignored\n");
        assert_eq!(shown(), ["+edited two", "+kept one", "+new one"]);

        // Contents removed under it are read again.
        for entry in std::fs::read_dir(object_dir(root.path()).join(READ)).unwrap() {
            let path = entry.unwrap().path();
            if path.file_name().unwrap().len() == 2 {
                std::fs::remove_dir_all(path).unwrap();
            }
        }
        assert_eq!(shown(), ["+edited two", "+kept one", "+new one"]);
    }

    #[test]
    fn worktree_diff_includes_untracked_and_writes_no_commit() {
        let repo = repo();
        let dir = repo.path();
        std::fs::write(dir.join("README"), "hello\nagain\n").unwrap();
        std::fs::write(dir.join("fresh.txt"), "fresh\n").unwrap();
        let before = untouched_state(dir);
        let root = tempfile::tempdir().unwrap();

        let out = worktree_diff(dir, root.path(), None, false, |files| {
            files.iter().map(|f| f.path.clone()).collect()
        })
        .unwrap();

        assert_eq!(untouched_state(dir), before);
        assert_eq!(out.top, termada_support::fs::canonical(dir).unwrap());
        let text = String::from_utf8(out.text).unwrap();
        assert!(
            text.contains("+++ b/README") && text.contains("+again"),
            "{text}"
        );
        assert!(text.contains("+++ b/fresh.txt"), "{text}");
        // Only objects stored in Termada's folder, not those reached
        // through alternates.
        let objects = object_dir(root.path()).join(READ);
        let kinds: Vec<String> = tree_of(&objects)
            .iter()
            .filter(|p| p.components().count() == 2 && !p.starts_with("info"))
            .map(|p| {
                let sha = p.to_string_lossy().replace(['/', '\\'], "");
                let out = std::process::Command::new("git")
                    .arg("-C")
                    .arg(dir)
                    .args(["cat-file", "-t", &sha])
                    .env("GIT_OBJECT_DIRECTORY", &objects)
                    .output()
                    .unwrap();
                String::from_utf8_lossy(&out.stdout).trim().to_owned()
            })
            .collect();
        assert!(!kinds.is_empty());
        assert!(kinds.iter().all(|k| k == "blob"), "{kinds:?}");

        // Limited to one path, from an unborn repository.
        let unborn = tempfile::tempdir().unwrap();
        git(unborn.path(), &["init", "-q", "-b", "main"]);
        std::fs::write(unborn.path().join("a.txt"), "a\n").unwrap();
        std::fs::write(unborn.path().join("b.txt"), "b\n").unwrap();
        let out = worktree_diff(unborn.path(), root.path(), None, false, |_| {
            vec!["a.txt".into()]
        })
        .unwrap();
        let listed: Vec<(&str, Change, u32)> = out
            .files
            .iter()
            .map(|f| (f.path.to_str().unwrap(), f.change, f.added))
            .collect();
        assert_eq!(
            listed,
            [("a.txt", Change::Added, 1), ("b.txt", Change::Added, 1)]
        );
        let text = String::from_utf8(out.text).unwrap();
        assert!(
            text.contains("+++ b/a.txt") && !text.contains("b.txt"),
            "{text}"
        );
    }

    #[test]
    fn large_untracked_files_are_skipped() {
        let repo = repo();
        let dir = repo.path();
        let big = vec![b'x'; usize::try_from(UNTRACKED_LIMIT).unwrap() + 1];
        std::fs::write(dir.join("big.bin"), big).unwrap();
        let root = tempfile::tempdir().unwrap();
        let cap = capture(dir, root.path()).unwrap();
        assert_eq!(cap.skipped, [PathBuf::from("big.bin")]);
        let changed = changes(
            &cap.top,
            root.path(),
            cap.head.as_deref().unwrap(),
            &cap.commit,
        )
        .unwrap();
        assert!(changed.is_empty(), "{changed:?}");
    }

    #[test]
    fn unborn_and_linked_worktrees() {
        let empty = tempfile::tempdir().unwrap();
        git(empty.path(), &["init", "-q", "-b", "main"]);
        std::fs::write(empty.path().join("first.txt"), "one\n").unwrap();
        let root = tempfile::tempdir().unwrap();
        let cap = capture(empty.path(), root.path()).unwrap();
        assert_eq!(cap.head, None);
        let objects = object_dir(root.path());
        assert_eq!(
            show(&cap.top, &objects, &format!("{}:first.txt", cap.commit)),
            "one\n"
        );

        let repo = repo();
        let place = tempfile::tempdir().unwrap();
        let linked = place.path().join("linked");
        git(
            repo.path(),
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "side",
                linked.to_str().unwrap(),
            ],
        );
        let shared = tempfile::tempdir().unwrap();
        capture(repo.path(), shared.path()).unwrap();
        let cap = capture(&linked, shared.path()).unwrap();
        // One object folder for the repository and its worktrees.
        object_dir(shared.path());
        assert_eq!(cap.top, termada_support::fs::canonical(&linked).unwrap());
    }

    #[test]
    fn changes_count_lines_and_imported_files() {
        let repo = repo();
        let dir = repo.path();
        let root = tempfile::tempdir().unwrap();
        let start = capture(dir, root.path()).unwrap();
        std::fs::write(dir.join("README"), "hi\nthere\n").unwrap();
        std::fs::write(dir.join("pulled.txt"), "from upstream\n").unwrap();
        git(dir, &["add", "pulled.txt"]);
        git(dir, &["commit", "-q", "-m", "pulled"]);
        let end = capture(dir, root.path()).unwrap();
        let mut changed = changes(&end.top, root.path(), &start.commit, &end.commit).unwrap();
        changed.sort();
        assert_eq!(
            changed,
            [
                (PathBuf::from("README"), 2, 1),
                (PathBuf::from("pulled.txt"), 1, 0)
            ]
        );
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| i64::try_from(d.as_millis()).unwrap())
            .unwrap();
        let imported = |before_ms| {
            imported_files(
                &end.top,
                root.path(),
                start.head.as_deref().unwrap(),
                end.head.as_deref().unwrap(),
                before_ms,
            )
            .unwrap()
        };
        // Made before a turn that starts later: brought in.
        assert_eq!(imported(now_ms + 60_000), [PathBuf::from("pulled.txt")]);
        // Made during a turn that started earlier: its own.
        assert_eq!(imported(now_ms - 60_000), Vec::<PathBuf>::new());
    }

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn differing_lists_changed_added_and_removed() {
        let repo = repo();
        let dir = repo.path();
        std::fs::write(dir.join("b"), "b\n").unwrap();
        std::fs::write(dir.join("same"), "same\n").unwrap();
        git(dir, &["add", "b", "same"]);
        git(dir, &["commit", "-q", "-m", "two"]);
        std::fs::write(dir.join("a"), "a\n").unwrap();
        let root = tempfile::tempdir().unwrap();
        let cap = capture(dir, root.path()).unwrap();
        std::fs::write(dir.join("a"), "a2\n").unwrap();
        std::fs::write(dir.join("new"), "new\n").unwrap();
        std::fs::remove_file(dir.join("b")).unwrap();

        std::fs::write(dir.join("big"), vec![b'x'; 6 * 1024 * 1024]).unwrap();

        let (got, too_large) = differing(
            &cap.top,
            root.path(),
            &cap.commit,
            &paths(&["a", "new", "b", "same", "big"]),
        )
        .unwrap();

        assert_eq!(got, paths(&["a", "b", "new"]));
        assert_eq!(too_large, paths(&["big"]));
    }

    #[test]
    fn restore_writes_start_contents() {
        let repo = repo();
        let dir = repo.path();
        std::fs::write(dir.join("other"), "other\n").unwrap();
        let root = tempfile::tempdir().unwrap();
        let cap = capture(dir, root.path()).unwrap();
        std::fs::write(dir.join("README"), "changed\n").unwrap();
        std::fs::write(dir.join("other"), "kept\n").unwrap();
        let index = std::fs::read(dir.join(".git/index")).unwrap();

        restore(&cap.top, root.path(), &cap.commit, &paths(&["README"])).unwrap();

        assert_eq!(
            std::fs::read_to_string(dir.join("README")).unwrap(),
            "hello\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("other")).unwrap(),
            "kept\n"
        );
        assert_eq!(std::fs::read(dir.join(".git/index")).unwrap(), index);
    }

    #[test]
    fn restore_deletes_files_the_start_lacked() {
        let repo = repo();
        let dir = repo.path();
        let root = tempfile::tempdir().unwrap();
        let cap = capture(dir, root.path()).unwrap();
        std::fs::create_dir(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/new.rs"), "new\n").unwrap();

        restore(
            &cap.top,
            root.path(),
            &cap.commit,
            &paths(&["src/new.rs", "gone"]),
        )
        .unwrap();

        assert!(!dir.join("src/new.rs").exists());
    }

    #[cfg(unix)]
    #[test]
    fn restore_keeps_the_executable_bit() {
        let repo = repo();
        let dir = repo.path();
        let script = dir.join("run.sh");
        std::fs::write(&script, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        git(dir, &["add", "run.sh"]);
        git(dir, &["commit", "-q", "-m", "script"]);
        let root = tempfile::tempdir().unwrap();
        let cap = capture(dir, root.path()).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::write(&script, "#!/bin/sh\nexit 1\n").unwrap();

        restore(&cap.top, root.path(), &cap.commit, &paths(&["run.sh"])).unwrap();

        let mode = std::fs::metadata(&script).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
        assert_eq!(std::fs::read_to_string(&script).unwrap(), "#!/bin/sh\n");
    }

    /// Whether `oid` is readable with Termada's objects.
    fn has_object(top: &Path, objects: &Path, oid: &str) -> bool {
        std::process::Command::new("git")
            .arg("-C")
            .arg(top)
            .args(["cat-file", "-e", oid])
            .env("GIT_OBJECT_DIRECTORY", objects)
            .status()
            .unwrap()
            .success()
    }

    /// Loose object folders and pack files in `objects`.
    fn stored(objects: &Path) -> (usize, usize) {
        let names = |dir: &Path| -> Vec<String> {
            std::fs::read_dir(dir)
                .map(|d| {
                    d.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default()
        };
        let loose = names(objects).iter().filter(|n| n.len() == 2).count();
        let packs = names(&objects.join("pack"))
            .iter()
            .filter(|n| n.ends_with(".pack"))
            .count();
        (loose, packs)
    }

    fn repack(
        top: &Path,
        root: &Path,
        keep: &[String],
        before: SystemTime,
    ) -> Result<(), GitError> {
        prune(&pack(top, root, keep)?, before)
    }

    #[test]
    fn repack_keeps_kept_and_drops_the_rest() {
        let repo = repo();
        let dir = repo.path();
        std::fs::write(dir.join("one.txt"), "first unique\n").unwrap();
        let root = tempfile::tempdir().unwrap();
        let first = capture(dir, root.path()).unwrap();
        std::fs::remove_file(dir.join("one.txt")).unwrap();
        std::fs::write(dir.join("two.txt"), "second unique\n").unwrap();
        let second = capture(dir, root.path()).unwrap();
        let objects = object_dir(root.path());
        let blob = git(dir, &["hash-object", "two.txt"]).trim().to_owned();
        assert!(has_object(&second.top, &objects, &blob));

        repack(
            &first.top,
            root.path(),
            std::slice::from_ref(&first.commit),
            SystemTime::now(),
        )
        .unwrap();

        let one = file_at(
            &first.top,
            root.path(),
            &first.commit,
            Path::new("one.txt"),
            100,
        );
        assert_eq!(one.unwrap().as_deref(), Some(&b"first unique\n"[..]));
        assert!(!has_object(&second.top, &objects, &blob));
        assert!(!has_object(&second.top, &objects, &second.commit));
        assert_eq!(stored(&objects), (0, 1));
        // The repository's own objects are never touched.
        assert!(has_object(dir, &objects, "HEAD:README"));

        repack(&first.top, root.path(), &[], SystemTime::now()).unwrap();
        assert_eq!(stored(&objects), (0, 0));
        let gone = file_at(
            &first.top,
            root.path(),
            &first.commit,
            Path::new("one.txt"),
            100,
        );
        assert_eq!(gone.unwrap(), None);
    }

    #[test]
    fn repack_keeps_what_is_written_after_its_keep_list() {
        let repo = repo();
        let dir = repo.path();
        let root = tempfile::tempdir().unwrap();
        let first = capture(dir, root.path()).unwrap();
        // File times run on the clock that stamps the next capture.
        let clock = tempfile::tempdir().unwrap();
        std::fs::write(clock.path().join("now"), "").unwrap();
        let before = std::fs::metadata(clock.path().join("now"))
            .unwrap()
            .modified()
            .unwrap();
        std::fs::write(dir.join("two.txt"), "written meanwhile\n").unwrap();
        let second = capture(dir, root.path()).unwrap();

        repack(
            &first.top,
            root.path(),
            std::slice::from_ref(&first.commit),
            before,
        )
        .unwrap();

        let objects = object_dir(root.path());
        assert!(has_object(&second.top, &objects, &second.commit));
        assert!(has_object(&first.top, &objects, &first.commit));
    }

    #[test]
    fn repack_skips_commits_already_gone() {
        let repo = repo();
        let dir = repo.path();
        let root = tempfile::tempdir().unwrap();
        let cap = capture(dir, root.path()).unwrap();
        let missing = "0123456789abcdef0123456789abcdef01234567".to_owned();
        repack(
            &cap.top,
            root.path(),
            &[cap.commit.clone(), missing],
            SystemTime::now(),
        )
        .unwrap();
        assert!(has_object(&cap.top, &object_dir(root.path()), &cap.commit));
    }

    const MISSING: &str = "0123456789abcdef0123456789abcdef01234567";

    /// The prerequisite commits a bundle's header names.
    fn prerequisites(bundle: &Path) -> Vec<String> {
        let bytes = std::fs::read(bundle).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        text.lines()
            .skip(1)
            .take_while(|l| !l.is_empty())
            .filter_map(|l| l.strip_prefix('-'))
            .map(|l| l.split(' ').next().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn checkpoints_round_trip_through_a_bundle() {
        let repo = repo();
        let dir = repo.path();
        std::fs::write(dir.join("one.txt"), "first\n").unwrap();
        let root = tempfile::tempdir().unwrap();
        let first = capture(dir, root.path()).unwrap();
        std::fs::write(dir.join("one.txt"), "second\n").unwrap();
        let second = capture(dir, root.path()).unwrap();
        let out = tempfile::tempdir().unwrap();
        let file = out.path().join("checkpoints.bundle");
        let commits = [
            first.commit.clone(),
            MISSING.to_owned(),
            second.commit.clone(),
        ];
        let before = untouched_state(dir);

        assert!(bundle(dir, root.path(), &commits, &file).unwrap());
        repack(dir, root.path(), &[], SystemTime::now()).unwrap();
        assert!(diff(dir, root.path(), &first.commit, Some(&second.commit), &[]).is_err());

        let mut back = unbundle(dir, root.path(), &file).unwrap();
        back.sort();
        let mut want = vec![first.commit.clone(), second.commit.clone()];
        want.sort();
        assert_eq!(back, want);
        let text = diff(dir, root.path(), &first.commit, Some(&second.commit), &[]).unwrap();
        let text = String::from_utf8_lossy(&text);
        assert!(
            text.contains("-first") && text.contains("+second"),
            "{text}"
        );
        assert_eq!(untouched_state(dir), before);
        // Nothing is left behind beside the objects.
        let objects = object_dir(root.path());
        let left: Vec<String> = std::fs::read_dir(&objects)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn bundle_leaves_out_the_repository_history() {
        let repo = repo();
        let dir = repo.path();
        // History the repository already has: about 400 KB that does not
        // compress.
        let noise: String = (0..20_000u64)
            .map(|i| format!("{:019}\n", i.wrapping_mul(0x9E37_79B9_7F4A_7C15)))
            .collect();
        std::fs::write(dir.join("big.txt"), noise).unwrap();
        git(dir, &["add", "big.txt"]);
        git(dir, &["commit", "-q", "-m", "big"]);
        let head = git(dir, &["rev-parse", "HEAD"]).trim().to_owned();
        std::fs::write(dir.join("small.txt"), "small\n").unwrap();
        let root = tempfile::tempdir().unwrap();
        let cap = capture(dir, root.path()).unwrap();
        let out = tempfile::tempdir().unwrap();
        let ours = out.path().join("ours.bundle");
        let full = out.path().join("full.bundle");

        assert!(bundle(dir, root.path(), std::slice::from_ref(&cap.commit), &ours).unwrap());
        git(
            dir,
            &["bundle", "create", "-q", full.to_str().unwrap(), "HEAD"],
        );

        assert_eq!(prerequisites(&ours), vec![head]);
        let (ours, full) = (
            std::fs::metadata(&ours).unwrap().len(),
            std::fs::metadata(&full).unwrap().len(),
        );
        assert!(ours * 10 < full, "ours {ours} bytes, full {full} bytes");
    }

    #[test]
    fn bundle_of_missing_commits_writes_nothing() {
        let repo = repo();
        let dir = repo.path();
        let root = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        let file = out.path().join("checkpoints.bundle");
        assert!(!bundle(dir, root.path(), &[MISSING.to_owned()], &file).unwrap());
        assert!(!bundle(dir, root.path(), &[], &file).unwrap());
        assert!(!file.exists());
    }
}
