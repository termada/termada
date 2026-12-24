//! Review diffs for the side panel: a pane's worktree diffed for a turn,
//! its uncommitted changes, or its branch against a base, and parsed into
//! the view model. Runs git, so callers keep it off the core.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use termada_proto::{
    BranchReply, BranchStatus, Checkout, Checkpoint, CommandError, DiffFile, DiffReply, DiffScope,
    FileStatus, FileTones, Model, PaneId, ReplyBody, RestorePlan, SessionId, Staged, Turn, TurnId,
    TurnPlace, Withheld,
};
use termada_review::git::GitError;
use termada_review::git::base::{self, BaseError};
use termada_review::git::checkpoint::{self, Change, Listed, WorktreeDiff};
use termada_review::git::stage::{self, IndexState};
use termada_review::highlight::MAX_BYTES;

/// Changed lines a file may have and still be shown.
const FILE_LINES: u32 = 10_000;
/// Changed lines one reply asks git for.
const REPLY_LINES: u32 = 40_000;
/// Bytes of line text one reply carries, well under a protocol message.
const REPLY_BYTES: usize = 4 << 20;

/// The diff `scope` asks for, in the worktree `place` names, else the one
/// [`looked_at`] picks for `pane`: every changed file, with the lines of
/// those `open` names, most wanted first (every file's when `None`), as
/// far as one reply carries them. A pane outside a repository, a turn
/// without a checkpoint, or a base that does not resolve is a `problem`
/// in the reply, not an error.
pub fn diff(
    model: &Model,
    objects: &Path,
    bases: &BTreeMap<PathBuf, String>,
    pane: PaneId,
    ask: DiffAsk<'_>,
) -> Result<DiffReply, CommandError> {
    let DiffAsk {
        scope,
        place,
        open,
        hide_whitespace,
    } = ask;
    let (dir, session) = looked_at(model, pane, place)?;
    let (cwd, _) = self::place(model, pane)?;
    let mut reply = match scope {
        DiffScope::Uncommitted => {
            let mut reply = from_worktree(
                checkpoint::worktree_diff(&dir, objects, None, hide_whitespace, |files| {
                    pick(files, open, None)
                }),
                None,
                open,
            )?;
            if let Some(top) = &reply.top {
                reply.staged = staged(top)?;
            }
            reply
        }
        DiffScope::Branch => match branch(model, bases, &dir, session)? {
            Ok(Branch { top, base, from }) => from_worktree(
                checkpoint::worktree_diff(&top, objects, Some(&from), hide_whitespace, |files| {
                    pick(files, open, None)
                }),
                Some(base),
                open,
            )?,
            Err(reply) => reply,
        },
        DiffScope::Turn(_) | DiffScope::Session => {
            match span(model, session, &scope, &dir, &cwd, place.is_some()) {
                Ok(span) => span_diff(objects, &span, open, hide_whitespace)?,
                Err(problem) => DiffReply {
                    problem: Some(problem),
                    top: termada_review::git::top_of(&dir),
                    ..DiffReply::default()
                },
            }
        }
    };
    if let Some(top) = &reply.top {
        reply.worktrees = checkouts(top);
    }
    Ok(reply)
}

/// What a [`diff`] is asked to show.
#[derive(Debug, Clone, Copy)]
pub struct DiffAsk<'a> {
    /// What to compare.
    pub scope: DiffScope,
    /// The worktree's top folder; absent, the one review follows.
    pub place: Option<&'a Path>,
    /// The files whose lines to send, most wanted first; absent, every
    /// file's.
    pub open: Option<&'a [PathBuf]>,
    /// Leave out changes that only touch whitespace.
    pub hide_whitespace: bool,
}

/// The checkouts of the repository at `top` whose folders still exist;
/// none when git cannot list them, which only hides the other worktrees.
fn checkouts(top: &Path) -> Vec<Checkout> {
    match termada_review::git::list(top) {
        Ok(list) => list
            .into_iter()
            .filter(|w| !w.prunable)
            // Real paths, as worktree tops are elsewhere.
            .map(|w| Checkout {
                top: termada_support::fs::canonical(&w.path).unwrap_or(w.path),
                branch: w.branch,
            })
            .collect(),
        Err(e) => {
            tracing::warn!(top = %top.display(), error = %e, "worktrees not listed");
            Vec::new()
        }
    }
}

/// The files to send lines for: those in `open`, in its order, else every
/// file in git's order; narrowed to `keep` when given. Binary files and
/// those over [`FILE_LINES`] are left out, and so is every file once
/// [`REPLY_LINES`] are taken.
fn pick(files: &[Listed], open: Option<&[PathBuf]>, keep: Option<&[PathBuf]>) -> Vec<PathBuf> {
    let by_path: HashMap<&Path, &Listed> = files.iter().map(|f| (f.path.as_path(), f)).collect();
    let wanted: Vec<&Listed> = match open {
        Some(open) => open
            .iter()
            .filter_map(|p| by_path.get(p.as_path()).copied())
            .collect(),
        None => files.iter().collect(),
    };
    let mut taken = 0;
    wanted
        .into_iter()
        .filter(|f| keep.is_none_or(|k| k.binary_search(&f.path).is_ok()))
        .filter(|f| !f.binary && f.added + f.removed <= FILE_LINES)
        .take_while(|f| {
            taken += f.added + f.removed;
            taken <= REPLY_LINES
        })
        .map(|f| f.path.clone())
        .collect()
}

/// A stretch of one worktree's history that a turn or the session covers.
struct Span {
    top: PathBuf,
    /// The old side.
    start: Checkpoint,
    /// The new side; `None` for the worktree as it is now.
    end: Option<Checkpoint>,
    /// The files to show, relative to `top`; `None` for every changed file.
    keep: Option<Vec<PathBuf>>,
    /// Files the session's agent wrote, absolute, sorted: the rest are
    /// marked as also changed. `None` when an activity turn is in the span,
    /// whose agent's writes are not known.
    authored: Option<Vec<PathBuf>>,
}

/// The span a turn or the session scope covers in the worktree of `dir`,
/// or the problem to show instead.
fn span(
    model: &Model,
    session: SessionId,
    scope: &DiffScope,
    dir: &Path,
    cwd: &Path,
    chosen: bool,
) -> Result<Span, String> {
    match scope {
        DiffScope::Turn(id) => {
            let turn = model.turns.get(id).ok_or_else(|| TURN_GONE.to_owned())?;
            turn_span(turn, dir, cwd, chosen)
        }
        _ => session_span(model, session, dir),
    }
}

/// A turn's span in the worktree of `dir` when it is running or changed
/// files there, shell edits included. Unless the user `chosen` that
/// worktree, a turn that did not moves to where it did in the repository
/// of the pane's folder `cwd`.
fn turn_span(turn: &Turn, dir: &Path, cwd: &Path, chosen: bool) -> Result<Span, String> {
    if let Some(problem) = turn.review_problem() {
        return Err(problem.to_owned());
    }
    let top = termada_review::git::top_of(dir);
    let here = top.as_deref().and_then(|top| turn.place(top));
    let idle = turn.main_place().is_none();
    let place = here
        .filter(|p| p.files.is_none() || p.changed() > 0)
        .or_else(|| turn.followed_place(cwd).filter(|_| !chosen))
        .or(here.filter(|_| idle))
        .or_else(|| turn.places.first().filter(|_| idle && !chosen))
        .cloned();
    let Some(place) = place else {
        return Err(match turn.main_place() {
            None if turn.places.is_empty() => NO_CHECKPOINT.to_owned(),
            None => format!("turn {} changed no files", turn.number),
            Some(_) => elsewhere(turn, dir),
        });
    };
    let start = place
        .start
        .clone()
        .ok_or_else(|| NO_CHECKPOINT.to_owned())?;
    Ok(Span {
        keep: place.files.as_deref().map(paths_of),
        top: place.top,
        start,
        end: place.end,
        authored: turn.reported().then(|| turn.authored.clone()),
    })
}

/// Says that `turn` changed nothing in the worktree of `dir` and names the
/// worktrees it did change files in.
fn elsewhere(turn: &Turn, dir: &Path) -> String {
    let named: Vec<String> = turn
        .places
        .iter()
        .filter(|p| turn.work_in(p) > 0)
        .map(|p| folder_name(&p.top))
        .collect();
    let here =
        termada_review::git::top_of(dir).map_or_else(|| folder_name(dir), |t| folder_name(&t));
    format!(
        "turn {} changed no files in {here}; it changed files in {}: press w to switch",
        turn.number,
        named.join(", ")
    )
}

/// The session's span in the worktree of `dir`: from the first snapshot it
/// keeps there to the last, or to the worktree while a turn runs there.
fn session_span(model: &Model, session: SessionId, dir: &Path) -> Result<Span, String> {
    let top = termada_review::git::top_of(dir)
        .ok_or_else(|| format!("{} is not in a git repository", dir.display()))?;
    let turns = model.turns_of(session);
    // Oldest first.
    let places: Vec<(&Turn, &TurnPlace)> = turns
        .iter()
        .rev()
        .filter_map(|t| t.place(&top).map(|p| (*t, p)))
        .collect();
    // The span ends at the newest turn's last snapshot.
    if let Some((turn, place)) = places.last()
        && place.files.is_none()
        && let Some(problem) = turn.review_problem()
    {
        return Err(problem.to_owned());
    }
    let start = places
        .iter()
        .find_map(|(_, p)| p.start.clone())
        .ok_or_else(|| {
            format!(
                "no turn of this session kept a snapshot of {}",
                folder_name(&top)
            )
        })?;
    let running = places.iter().any(|(t, _)| t.ended_ms.is_none());
    let end = if running {
        None
    } else {
        places.iter().rev().find_map(|(_, p)| p.end.clone())
    };
    let mut authored: Vec<PathBuf> = turns.iter().flat_map(|t| t.authored.clone()).collect();
    authored.sort();
    authored.dedup();
    // Each turn's counted files, so changes pulled in between turns stay
    // out; every file while one is uncounted.
    let counted = places
        .iter()
        .all(|(_, p)| p.files.is_some() || p.start.is_none());
    let keep = (counted && !running).then(|| {
        let mut keep: Vec<PathBuf> = places
            .iter()
            .flat_map(|(_, p)| p.files.iter().flatten().map(|f| f.path.clone()))
            .chain(
                authored
                    .iter()
                    .filter_map(|a| a.strip_prefix(&top).ok().map(Path::to_path_buf)),
            )
            .collect();
        keep.sort();
        keep.dedup();
        keep
    });
    Ok(Span {
        top,
        start,
        end,
        keep,
        authored: places.iter().all(|(t, _)| t.reported()).then_some(authored),
    })
}

/// The diff of `span`, its files narrowed and marked, with the lines of
/// the files `open` names as [`diff`] sends them.
fn span_diff(
    objects: &Path,
    span: &Span,
    open: Option<&[PathBuf]>,
    hide_whitespace: bool,
) -> Result<DiffReply, CommandError> {
    let keep = span.keep.as_deref();
    let picked = |files: &[Listed]| pick(files, open, keep);
    let diff = match &span.end {
        Some(end) => checkpoint::commits_diff(
            &span.top,
            objects,
            (&span.start.commit, &end.commit),
            hide_whitespace,
            picked,
        )
        .map(|diff| WorktreeDiff {
            skipped: end.skipped.clone(),
            ..diff
        }),
        None => checkpoint::worktree_diff(
            &span.top,
            objects,
            Some(&span.start.commit),
            hide_whitespace,
            picked,
        ),
    };
    let mut reply = from_worktree(diff, None, open)?;
    keep_span(&mut reply, span);
    Ok(reply)
}

/// The paths of `files`, sorted.
fn paths_of(files: &[termada_proto::FileChange]) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = files.iter().map(|f| f.path.clone()).collect();
    paths.sort();
    paths
}

/// The last component of `path`, for messages.
fn folder_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// What restoring `turn` in the worktree `place` (absent, the one review
/// follows) would change: the files that differ now from before the turn,
/// which of them changed since, and what it leaves alone.
pub fn restore_plan(
    model: &Model,
    objects: &Path,
    turn: TurnId,
    place: Option<&Path>,
) -> Result<RestorePlan, CommandError> {
    let crate::domain::Restorable {
        start,
        files: candidates,
        authored,
        unreported,
        shared,
    } = crate::domain::restorable(model, turn, place)?;
    let differing = |commit: &str, paths: &[PathBuf]| {
        checkpoint::differing(&start.top, objects, commit, paths).map_err(|e| git_failed(&e))
    };
    let (mut unrestorable, candidates): (Vec<PathBuf>, Vec<PathBuf>) = candidates
        .into_iter()
        .partition(|f| start.skipped.contains(f));
    // A file too large to capture now cannot be saved before it is
    // overwritten, so it cannot be restored either.
    let (files, too_large) = differing(&start.commit, &candidates)?;
    unrestorable.extend(too_large);
    unrestorable.sort();
    let head = checkpoint::current_head(&start.top).map_err(|e| git_failed(&e))?;
    let t = model
        .turns
        .get(&turn)
        .ok_or_else(|| CommandError::not_found("turn", turn))?;
    let edited_since = match crate::domain::last_end(model, t, &start.top) {
        Some(end) => differing(&end.commit, &files)?.0,
        None => Vec::new(),
    };
    Ok(RestorePlan {
        turn,
        unreported: unreported
            .into_iter()
            .filter(|f| files.contains(f))
            .collect(),
        shared: differing(&start.commit, &shared)?.0,
        ignored: checkpoint::ignored(&start.top, &authored).map_err(|e| git_failed(&e))?,
        elsewhere: t
            .places
            .iter()
            .filter(|p| p.top != start.top && t.work_in(p) > 0)
            .map(|p| p.top.clone())
            .collect(),
        edited_since,
        files,
        unrestorable,
        head_moved: head != start.head,
        top: start.top,
    })
}

/// Why a turn shown in the panel has no diff any more.
const TURN_GONE: &str = "this turn is no longer kept: each session keeps its newest 100 turns";

/// Why a turn has no diff.
pub(crate) const NO_CHECKPOINT: &str = "this turn has no checkpoint: its folder is not in a git repository, \
     or the capture failed";

/// The branch scope's repository, base, and merge base.
struct Branch {
    top: PathBuf,
    base: String,
    from: String,
}

/// Resolves the branch scope for the session in `dir`: its chosen base,
/// else the first that resolves. A folder outside a repository or a
/// base that does not resolve is the reply to show.
fn branch(
    model: &Model,
    bases: &BTreeMap<PathBuf, String>,
    dir: &Path,
    session: SessionId,
) -> Result<Result<Branch, DiffReply>, CommandError> {
    let top = match termada_review::git::repo_root(dir) {
        Ok(top) => top,
        Err(e) => return from_worktree(Err(e), None, None).map(Err),
    };
    let chosen = model
        .sessions
        .get(&session)
        .and_then(|s| s.review_base.clone());
    let default = repo_default(bases, &top);
    let base = match base::resolve(&top, chosen.as_deref(), default.as_deref()) {
        Ok(base) => base,
        Err(BaseError::Git(e)) => return Err(git_failed(&e)),
        Err(e) => {
            return Ok(Err(DiffReply {
                problem: Some(e.to_string()),
                top: Some(top),
                base: chosen,
                ..DiffReply::default()
            }));
        }
    };
    let Ok(from) = base::merge_base(&top, &base) else {
        // No commit in common: an unrelated branch, or no commit yet.
        return Ok(Err(DiffReply {
            problem: Some(format!(
                "this branch has no history in common with {base}: choose another base"
            )),
            top: Some(top),
            base: Some(base),
            ..DiffReply::default()
        }));
    };
    Ok(Ok(Branch { top, base, from }))
}

/// Syntax tones for both sides of `path` in the diff `scope` asks for
/// (whole files, not hunks), and the new side's text, in the worktree
/// [`diff`] would use. The old
/// side is `HEAD`, the merge base, or the span's start; the new side the
/// worktree, or the span's end. A missing side, or a scope with a problem,
/// has no tones.
pub fn highlight(
    model: &Model,
    objects: &Path,
    bases: &BTreeMap<PathBuf, String>,
    pane: PaneId,
    scope: DiffScope,
    path: &Path,
    place: Option<&Path>,
) -> Result<FileTones, CommandError> {
    inside(path)?;
    let (dir, session) = looked_at(model, pane, place)?;
    let (cwd, _) = self::place(model, pane)?;
    let (top, old, new) = match scope {
        DiffScope::Uncommitted => match termada_review::git::repo_root(&dir) {
            Ok(top) => (top, Some("HEAD".to_owned()), None),
            Err(GitError::NotARepo(_)) => return Ok(FileTones::default()),
            Err(e) => return Err(git_failed(&e)),
        },
        DiffScope::Branch => match branch(model, bases, &dir, session)? {
            Ok(Branch { top, from, .. }) => (top, Some(from), None),
            Err(_) => return Ok(FileTones::default()),
        },
        DiffScope::Turn(_) | DiffScope::Session => {
            match span(model, session, &scope, &dir, &cwd, place.is_some()) {
                Ok(span) => (
                    span.top,
                    Some(span.start.commit),
                    span.end.map(|e| e.commit),
                ),
                Err(_) => return Ok(FileTones::default()),
            }
        }
    };
    let at = |commit: Option<&str>| -> Result<Option<Vec<u8>>, CommandError> {
        match commit {
            Some(commit) => checkpoint::file_at(&top, objects, commit, path, MAX_BYTES)
                .map_err(|e| git_failed(&e)),
            None => Ok(read_small(&top, path)),
        }
    };
    let side = |bytes: &Option<Vec<u8>>| {
        bytes.as_ref().map_or_else(Vec::new, |b| {
            termada_review::highlight::tones(path, &String::from_utf8_lossy(b))
        })
    };
    let new = at(new.as_deref())?;
    let new_text = new.as_ref().map_or_else(Vec::new, |b| {
        String::from_utf8_lossy(b)
            .lines()
            .map(str::to_owned)
            .collect()
    });
    Ok(FileTones {
        old: side(&at(old.as_deref())?),
        new: side(&new),
        new_text,
    })
}

/// The bytes of `path` in the worktree at `top`, unless it is missing, not
/// a file, a link out of the worktree, or over [`MAX_BYTES`].
fn read_small(top: &Path, path: &Path) -> Option<Vec<u8>> {
    match crate::files::worktree_blob(top, path, MAX_BYTES) {
        termada_review::git::checkpoint::Blob::Bytes(bytes) => Some(bytes),
        _ => None,
    }
}

/// Refuses a path that is absolute or leaves the repository.
pub(crate) fn inside(path: &Path) -> Result<(), CommandError> {
    if path.is_absolute()
        || path
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err(CommandError::Invalid {
            reason: format!("{} is not a path inside the repository", path.display()),
        });
    }
    Ok(())
}

/// The files of the worktree at `top` with staged changes, and whether
/// the worktree has more of each.
fn staged(top: &Path) -> Result<Vec<(PathBuf, Staged)>, CommandError> {
    let IndexState { staged, unstaged } = stage::index_state(top).map_err(|e| git_failed(&e))?;
    Ok(staged
        .into_iter()
        .map(|path| {
            let how = if unstaged.contains(&path) {
                Staged::Part
            } else {
                Staged::All
            };
            (path, how)
        })
        .collect())
}

/// Stages `paths` (`add`), or takes them out of the index, in the
/// repository the folder `dir` is in. Runs git, so callers keep it off the
/// core.
pub fn stage(dir: &Path, paths: &[PathBuf], add: bool) -> Result<ReplyBody, CommandError> {
    let top = termada_review::git::repo_root(dir).map_err(|e| match e {
        GitError::NotARepo(d) => CommandError::Invalid {
            reason: format!("{} is not in a git repository", d.display()),
        },
        other => git_failed(&other),
    })?;
    let done = if add {
        stage::stage(&top, paths)
    } else {
        stage::unstage(&top, paths)
    };
    done.map(|()| ReplyBody::Done).map_err(|e| match e {
        GitError::Git { command, message } => CommandError::Invalid {
            reason: format!("git {command} failed: {message}"),
        },
        other => git_failed(&other),
    })
}

/// Branches of the repository [`diff`] would use, to pick a base from.
pub fn branches(
    model: &Model,
    pane: PaneId,
    place: Option<&Path>,
) -> Result<Vec<String>, CommandError> {
    let (dir, _) = looked_at(model, pane, place)?;
    base::branches(&dir).map_err(|e| match e {
        GitError::NotARepo(_) => CommandError::Invalid {
            reason: format!("{} is not in a git repository", dir.display()),
        },
        other => git_failed(&other),
    })
}

/// The pane's folder and session.
pub(crate) fn place(model: &Model, pane: PaneId) -> Result<(PathBuf, SessionId), CommandError> {
    let p = model
        .panes
        .get(&pane)
        .ok_or_else(|| CommandError::not_found("pane", pane))?;
    Ok((p.cwd.clone(), p.session))
}

/// The folder a review query looks at, and the pane's session: `place`
/// when the user picked a worktree; else where the session's newest turn
/// that changed files in the pane's repository worked; else, when the
/// pane's folder is outside a repository, the newest turn's repository;
/// else the pane's folder.
pub(crate) fn looked_at(
    model: &Model,
    pane: PaneId,
    place: Option<&Path>,
) -> Result<(PathBuf, SessionId), CommandError> {
    let (dir, session) = self::place(model, pane)?;
    let followed = || {
        let turns = model.turns_of(session);
        turns
            .iter()
            .find_map(|t| t.followed_place(&dir))
            .or_else(|| {
                termada_review::git::top_of(&dir).is_none().then(|| {
                    turns
                        .iter()
                        .find_map(|t| t.main_place().or_else(|| t.places.first()))
                })?
            })
            .map(|p| p.top.clone())
            .filter(|top| top.is_dir())
    };
    let dir = match place {
        Some(place) if reviewable(model, session, &dir, place) => place.to_path_buf(),
        Some(place) => {
            return Err(CommandError::Invalid {
                reason: format!("{} is not a worktree of this agent", place.display()),
            });
        }
        None => followed().unwrap_or(dir),
    };
    Ok((dir, session))
}

/// Whether `place` is the pane's folder `cwd`, a worktree the session
/// worked in, or another checkout of one of those repositories.
fn reviewable(model: &Model, session: SessionId, cwd: &Path, place: &Path) -> bool {
    let worked: BTreeSet<&Path> = model
        .turns_of(session)
        .into_iter()
        .flat_map(|t| &t.places)
        .map(|p| p.top.as_path())
        .collect();
    place == cwd
        || worked.contains(place)
        || std::iter::once(cwd)
            .chain(worked.iter().copied())
            .any(|top| checkouts(top).iter().any(|c| c.top == place))
}

/// A reply from a worktree or checkpoint diff; a folder outside a
/// repository is a problem, other git failures errors.
fn from_worktree(
    diff: Result<WorktreeDiff, GitError>,
    base: Option<String>,
    open: Option<&[PathBuf]>,
) -> Result<DiffReply, CommandError> {
    match diff {
        Ok(WorktreeDiff {
            top,
            files,
            text,
            skipped,
        }) => {
            let mut view = termada_proto::DiffView {
                files: with_lines(files, &text),
            };
            trim(&mut view.files, open);
            Ok(DiffReply {
                top: Some(top),
                view,
                base,
                skipped,
                ..DiffReply::default()
            })
        }
        Err(GitError::NotARepo(dir)) => Ok(DiffReply {
            problem: Some(format!("{} is not in a git repository", dir.display())),
            ..DiffReply::default()
        }),
        Err(e) => Err(git_failed(&e)),
    }
}

/// Every listed file, with the lines `text` holds for it; a file without
/// them is withheld.
fn with_lines(files: Vec<Listed>, text: &[u8]) -> Vec<DiffFile> {
    let mut parsed: HashMap<PathBuf, DiffFile> = termada_review::diff::parse(text)
        .files
        .into_iter()
        .map(|f| (f.path.clone(), f))
        .collect();
    files
        .into_iter()
        .map(|listed| {
            let lines = parsed.remove(&listed.path);
            let withheld = match &lines {
                _ if listed.binary => None,
                Some(_) => None,
                None if listed.added + listed.removed > FILE_LINES => Some(Withheld::TooLarge),
                None => Some(Withheld::NotSent),
            };
            DiffFile {
                path: listed.path,
                status: match listed.change {
                    Change::Added => FileStatus::Added,
                    Change::Deleted => FileStatus::Deleted,
                    Change::Modified => FileStatus::Modified,
                },
                binary: listed.binary,
                added: listed.added,
                removed: listed.removed,
                also: false,
                hunks: lines.map(|f| f.hunks).unwrap_or_default(),
                id: listed.blobs,
                withheld,
            }
        })
        .collect()
}

/// Withholds lines past [`REPLY_BYTES`], keeping those of the files `open`
/// wants most (git's order when `None`); a file over the limit on its own
/// is too large.
fn trim(files: &mut [DiffFile], open: Option<&[PathBuf]>) {
    let mut order: Vec<usize> = (0..files.len()).collect();
    if let Some(open) = open {
        let rank: HashMap<&Path, usize> = open
            .iter()
            .enumerate()
            .map(|(i, p)| (p.as_path(), i))
            .collect();
        order.sort_by_key(|i| {
            rank.get(files[*i].path.as_path())
                .copied()
                .unwrap_or(usize::MAX)
        });
    }
    let mut taken = 0;
    for i in order {
        let file = &mut files[i];
        let bytes: usize = file
            .hunks
            .iter()
            .flat_map(|h| &h.lines)
            .map(|l| l.text.len())
            .sum();
        if taken + bytes <= REPLY_BYTES {
            taken += bytes;
        } else {
            file.hunks = Vec::new();
            file.withheld = Some(if bytes > REPLY_BYTES {
                Withheld::TooLarge
            } else {
                Withheld::NotSent
            });
        }
    }
}

/// Keeps the span's own files: those its turns counted (which leaves out
/// files that changed only because `HEAD` moved) or, while a turn runs,
/// every file; the session's authored files first, the rest marked as also
/// changed when the authors are known.
fn keep_span(reply: &mut DiffReply, span: &Span) {
    let files = std::mem::take(&mut reply.view.files);
    let kept = files.into_iter().filter(|f| {
        span.keep
            .as_ref()
            .is_none_or(|keep| keep.binary_search(&f.path).is_ok())
    });
    let (mut mine, mut also): (Vec<_>, Vec<_>) = kept
        .map(|mut f| {
            f.also = span
                .authored
                .as_ref()
                .is_some_and(|a| a.binary_search(&span.top.join(&f.path)).is_err());
            f
        })
        .partition(|f| !f.also);
    mine.append(&mut also);
    reply.view.files = mine;
}

/// The configured base for the repository at `top`: `[review.bases]` keys
/// are folders as written, `~` meaning the home folder.
fn repo_default(bases: &BTreeMap<PathBuf, String>, top: &Path) -> Option<String> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    bases.iter().find_map(|(folder, base)| {
        let full = match (folder.strip_prefix("~"), &home) {
            (Ok(rest), Some(home)) => home.join(rest),
            _ => folder.clone(),
        };
        let real = termada_support::fs::canonical(&full).unwrap_or(full);
        (real == top).then(|| base.clone())
    })
}

pub(crate) fn git_failed(e: &GitError) -> CommandError {
    CommandError::Invalid {
        reason: format!("git failed: {e}"),
    }
}

/// Where the branch of the checkout `pane` looks at stands, for the chat
/// card; a folder outside a repository is the reply's problem.
pub(crate) fn branch_status(
    model: &Model,
    bases: &BTreeMap<PathBuf, String>,
    pane: PaneId,
) -> BranchReply {
    let problem = |reason: String| BranchReply {
        status: None,
        problem: Some(reason),
    };
    let dir = match looked_at(model, pane, None) {
        Ok((dir, _)) => dir,
        Err(e) => return problem(e.to_string()),
    };
    let default = termada_review::git::repo_root(&dir)
        .ok()
        .and_then(|top| repo_default(bases, &top));
    match termada_review::git::branch_state(&dir, default.as_deref()) {
        Ok(s) => BranchReply {
            status: Some(BranchStatus {
                top: s.top,
                branch: s.branch,
                upstream: s.upstream,
                ahead: s.ahead,
                behind: s.behind,
                changed: s.changed,
                staged: s.staged,
                has_remote: s.has_remote,
                base: s.base,
                on_base: s.on_base,
                past_base: s.past_base,
            }),
            problem: None,
        },
        Err(GitError::NotARepo(_)) => problem("not in a git repository".into()),
        Err(e) => problem(e.to_string()),
    }
}
