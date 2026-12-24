//! Checkpoints of a turn's files: restoring them, and pruning old ones.

use std::path::{Path, PathBuf};

use termada_proto::{
    Checkpoint, Command, CommandError, Event, Model, Restore, SessionId, Turn, TurnId, TurnPlace,
};

use super::invalid;

/// Refuses while the turn's agent is in another turn: it may be writing
/// the files.
pub(super) fn not_working(model: &Model, turn: TurnId) -> Result<(), CommandError> {
    let session = model.turns.get(&turn).map(|t| t.session);
    match session.and_then(|s| model.open_turn(s)) {
        Some(_) => Err(invalid("the agent is working; restore once its turn ends")),
        None => Ok(()),
    }
}

/// What restoring a turn may write in one worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restorable {
    /// The worktree before the turn.
    pub start: Checkpoint,
    /// The files, relative to the checkpoint's top folder, sorted.
    pub files: Vec<PathBuf>,
    /// Those the agent's edit tools wrote.
    pub authored: Vec<PathBuf>,
    /// Those a turn reporting its edits changed some other way.
    pub unreported: Vec<PathBuf>,
    /// Changed files left out because another agent worked there too.
    pub shared: Vec<PathBuf>,
}

/// The start checkpoint of a turn in the worktree `place` (absent, the one
/// review follows) and what restoring it may write: every file it and the
/// session's later turns changed there. With another agent in the same
/// worktree, only those the agent's own edit tools wrote and the other did
/// not, since the rest may be the other agent's.
pub fn restorable(
    model: &Model,
    turn: TurnId,
    place: Option<&Path>,
) -> Result<Restorable, CommandError> {
    let t = model
        .turns
        .get(&turn)
        .ok_or_else(|| CommandError::not_found("turn", turn))?;
    let chosen = match place {
        Some(top) => t.place(top),
        None => match model
            .sessions
            .get(&t.session)
            .and_then(|s| model.panes.get(&s.pane))
        {
            Some(pane) => t.followed_place(&pane.cwd),
            None => t.main_place(),
        },
    };
    let start = match chosen {
        Some(p) => p.start.clone(),
        None if t.places.iter().any(|p| p.start.is_some()) => {
            return Err(invalid("this turn changed no files here"));
        }
        None => None,
    }
    .ok_or_else(|| invalid("this turn has no checkpoint to restore from"))?;
    let later: Vec<&Turn> = model
        .turns
        .values()
        .filter(|o| o.session == t.session && o.number >= t.number)
        .collect();
    // The restore deletes files the checkpoint lacks, so nothing that
    // leaves the worktree may be on the list.
    let within = |p: &PathBuf| crate::review::inside(p).is_ok();
    let mut authored: Vec<PathBuf> = later
        .iter()
        .flat_map(|o| {
            o.authored
                .iter()
                .filter(|a| o.place_of(a).is_none_or(|p| p.top == start.top))
        })
        .filter_map(|p| p.strip_prefix(&start.top).ok().map(Path::to_path_buf))
        .filter(within)
        .collect();
    authored.sort();
    authored.dedup();
    let mut counted: Vec<PathBuf> = later
        .iter()
        .filter_map(|o| o.place(&start.top))
        .flat_map(|p| p.files.iter().flatten())
        .map(|f| f.path.clone())
        .filter(within)
        .filter(|p| authored.binary_search(p).is_err())
        .collect();
    counted.sort();
    counted.dedup();
    let others: Vec<(&Turn, &TurnPlace)> = sharing_turns(model, t, &start.top).collect();
    let (mut files, mut shared): (Vec<PathBuf>, Vec<PathBuf>) = authored
        .iter()
        .cloned()
        .partition(|path| !others.iter().any(|(o, place)| may_write(o, place, path)));
    let mut unreported = Vec::new();
    if others.is_empty() {
        files.extend(counted.iter().cloned());
        files.sort();
        if t.reported() {
            unreported = counted;
        }
    } else {
        shared.extend(counted);
        shared.sort();
    }
    Ok(Restorable {
        start,
        files,
        authored,
        unreported,
        shared,
    })
}

/// Turns of other sessions that changed files in the worktree at `top`, or
/// are at work there, since `t` started, each with its place there.
fn sharing_turns<'a>(
    model: &'a Model,
    t: &'a Turn,
    top: &'a Path,
) -> impl Iterator<Item = (&'a Turn, &'a TurnPlace)> {
    model
        .turns
        .values()
        .filter(|o| o.session != t.session && o.ended_ms.is_none_or(|end| end >= t.started_ms))
        .filter_map(move |o| Some((o, o.place(top)?)))
        .filter(|(_, place)| place.files.is_none() || place.changed() > 0)
}

/// Whether `turn` may have written `path` in its `place`. Its counted files
/// include what others wrote there meanwhile, so they decide only when its
/// agent does not report its own edits.
fn may_write(turn: &Turn, place: &TurnPlace, path: &Path) -> bool {
    if turn.reported() {
        return turn.authored.binary_search(&place.top.join(path)).is_ok();
    }
    place
        .files
        .as_ref()
        .is_none_or(|files| files.iter().any(|f| f.path == path))
}

/// The newest end checkpoint of `turn` and its session's later turns in
/// the worktree at `top`.
pub fn last_end<'a>(model: &'a Model, turn: &Turn, top: &Path) -> Option<&'a Checkpoint> {
    model
        .turns
        .values()
        .filter(|o| o.session == turn.session && o.number >= turn.number)
        .filter_map(|o| Some((o.number, o.place(top)?.end.as_ref()?)))
        .max_by_key(|(number, _)| *number)
        .map(|(_, end)| end)
}

/// Files to write from a checkpoint commit, for a restore or its undo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreJob {
    pub turn: TurnId,
    /// The worktree's top folder.
    pub top: PathBuf,
    /// The commit to write the files from.
    pub commit: String,
    /// The files, relative to `top`.
    pub files: Vec<PathBuf>,
    /// Capture the worktree first, so the restore can be undone; false for
    /// an undo.
    pub save_first: bool,
}

/// The job an accepted [`Command::TurnRestore`] or
/// [`Command::TurnRestoreUndo`] runs; `None` for other commands.
pub fn restore_job(model: &Model, command: &Command) -> Option<RestoreJob> {
    match command {
        Command::TurnRestore { turn, files, place } => {
            let start = restorable(model, *turn, place.as_deref()).ok()?.start;
            Some(RestoreJob {
                turn: *turn,
                top: start.top,
                commit: start.commit,
                files: files.clone(),
                save_first: true,
            })
        }
        Command::TurnRestoreUndo { turn } => {
            let r = model.turns.get(turn)?.restored.as_ref()?;
            Some(RestoreJob {
                turn: *turn,
                top: r.point.top.clone(),
                commit: r.point.commit.clone(),
                files: r.files.clone(),
                save_first: false,
            })
        }
        _ => None,
    }
}

/// Files a restore notice names; the rest are counted.
const NOTICE_FILES: usize = 20;

/// The events of a finished restore job: the restore with its saved
/// `point`, or the undo when `point` is `None`; and for an agent that takes
/// notices, one its next prompt carries.
pub fn restored(
    model: &Model,
    job: &RestoreJob,
    point: Option<Checkpoint>,
    now_ms: i64,
) -> Vec<Event> {
    let Some(t) = model.turns.get(&job.turn) else {
        return Vec::new();
    };
    let named = job
        .files
        .iter()
        .take(NOTICE_FILES)
        .map(|f| f.to_string_lossy())
        .collect::<Vec<_>>()
        .join(", ");
    let list = match job.files.len().saturating_sub(NOTICE_FILES) {
        0 => named,
        more => format!("{named}, and {more} more"),
    };
    let (event, text) = match point {
        Some(point) => {
            let n = job.files.len();
            let text = format!(
                "Termada restored {n} file{} in {} to how they were before turn {}, at the \
                 user's request: {list}. Read them again before relying on what you remember \
                 of them.",
                if n == 1 { "" } else { "s" },
                job.top.display(),
                t.number,
            );
            // A restore on top of one not undone keeps the first point, so
            // undo returns to before both.
            let (point, files) = match &t.restored {
                Some(before) => {
                    let mut files = before.files.clone();
                    files.extend(job.files.iter().cloned());
                    files.sort();
                    files.dedup();
                    (before.point.clone(), files)
                }
                None => (point, job.files.clone()),
            };
            let restore = Restore {
                point,
                files,
                at_ms: now_ms,
            };
            (
                Event::TurnRestored {
                    turn: job.turn,
                    restore,
                },
                text,
            )
        }
        None => (
            Event::TurnRestoreUndone {
                turn: job.turn,
                at_ms: now_ms,
            },
            format!(
                "Termada undid that restore at the user's request; these files are back as \
                 they were before it: {list}."
            ),
        ),
    };
    let takes_notices = model
        .sessions
        .get(&t.session)
        .and_then(|s| s.agent.as_deref())
        .is_some_and(|a| termada_agents::can(a, termada_proto::Ability::TakeNotices));
    let notice = takes_notices.then_some(Event::SessionNoticed {
        session: t.session,
        text,
    });
    [event].into_iter().chain(notice).collect()
}

/// Whether a turn still holds any checkpoint.
fn holds_checkpoints(t: &Turn) -> bool {
    t.restored.is_some()
        || t.places
            .iter()
            .any(|p| p.start.is_some() || p.end.is_some())
}

fn pruned(turns: Vec<TurnId>) -> Vec<Event> {
    if turns.is_empty() {
        Vec::new()
    } else {
        vec![Event::CheckpointsPruned { turns }]
    }
}

/// Drops the checkpoints of turns that ended more than `days` days before
/// `now_ms`. Open turns keep theirs.
pub fn prune_by_age(model: &Model, now_ms: i64, days: u32) -> Vec<Event> {
    let cutoff = now_ms - i64::from(days) * 86_400_000;
    let mut old: Vec<&Turn> = model
        .turns
        .values()
        .filter(|t| holds_checkpoints(t) && t.ended_ms.is_some_and(|e| e < cutoff))
        .collect();
    old.sort_by_key(|t| (t.ended_ms, t.id));
    pruned(old.into_iter().map(|t| t.id).collect())
}

/// Drops the checkpoints of the oldest quarter, at least one, of the
/// finished turns holding any, for the size cap. A session's newest
/// finished turn and every open turn keep theirs, so the turn just done
/// can still be reviewed and restored.
pub fn prune_for_size(model: &Model) -> Vec<Event> {
    let mut newest: std::collections::HashMap<SessionId, u32> = std::collections::HashMap::new();
    for t in model.turns.values().filter(|t| t.ended_ms.is_some()) {
        let n = newest.entry(t.session).or_insert(t.number);
        *n = (*n).max(t.number);
    }
    let mut eligible: Vec<&Turn> = model
        .turns
        .values()
        .filter(|t| {
            holds_checkpoints(t)
                && t.ended_ms.is_some()
                && newest.get(&t.session) != Some(&t.number)
        })
        .collect();
    eligible.sort_by_key(|t| (t.ended_ms, t.id));
    let take = (eligible.len() / 4).max(1).min(eligible.len());
    pruned(eligible.into_iter().take(take).map(|t| t.id).collect())
}

/// A turn's checkpoints: each place's start and end, and its restore
/// point.
pub fn turn_checkpoints(t: &Turn) -> Vec<Checkpoint> {
    t.places
        .iter()
        .flat_map(|p| [p.start.as_ref(), p.end.as_ref()])
        .chain([t.restored.as_ref().map(|r| &r.point)])
        .flatten()
        .cloned()
        .collect()
}

/// Every checkpoint the model holds.
pub fn checkpoints_of(model: &Model) -> Vec<Checkpoint> {
    model.turns.values().flat_map(turn_checkpoints).collect()
}
