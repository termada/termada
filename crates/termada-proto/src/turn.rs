//! Turns: one prompt and everything an agent did for it, with the
//! checkpoints of each worktree it worked in, at its start and end. An
//! agent whose integration reports its turns says where each begins and
//! ends; for any other, a turn is one stretch of work between idles.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Index;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize, Serializer};

use crate::check::{Check, CheckKind};
use crate::ids::{SessionId, TurnId};
use crate::restore::Restore;

/// Turns kept per session; older ones drop as new ones start.
pub const TURNS_KEPT: usize = 100;

/// How much of a long text in a session's older turns a client gets.
const OPENING_CHARS: usize = 200;

/// One agent turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "TurnRecord")]
pub struct Turn {
    /// Termada's ID; the agent's own turn ID is never a key.
    pub id: TurnId,
    /// The session the turn ran in.
    pub session: SessionId,
    /// Its place among the session's turns, from 1.
    pub number: u32,
    /// The agent's own turn ID, when it reports one.
    pub agent_turn_id: Option<String>,
    /// The prompt, when the agent reports it.
    pub prompt: Option<String>,
    /// When it started (Unix milliseconds).
    pub started_ms: i64,
    /// When it ended; `None` while it runs.
    pub ended_ms: Option<i64>,
    /// How it ended.
    pub outcome: Option<TurnOutcome>,
    /// The agent's last message.
    pub summary: Option<String>,
    /// The worktrees the turn worked in, in the order it reached them:
    /// none outside a repository.
    pub places: Vec<TurnPlace>,
    /// A worktree could not be compared with its start, so `places` may
    /// miss changes.
    pub changes_unavailable: bool,
    /// Files the agent's own edit tools wrote, absolute, sorted, unique.
    pub authored: Vec<PathBuf>,
    /// Test and lint runs, oldest first, the newest `CHECKS_KEPT`.
    pub checks: Vec<Check>,
    /// The last restore of this turn's files, while it can be undone.
    pub restored: Option<Restore>,
    /// What told Termada about the turn.
    pub source: TurnSource,
}

/// What told Termada a turn began and ended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TurnSource {
    /// The agent's integration: it knows the prompt, the last message and
    /// the files the agent wrote.
    #[default]
    Report,
    /// The agent's activity leaving idle and returning to it: it knows only
    /// when the agent worked.
    Activity,
}

/// One worktree a turn worked in: its checkpoints and changed files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnPlace {
    /// The worktree's top folder; empty for a turn saved before turns
    /// had places whose checkpoints were dropped since.
    pub top: PathBuf,
    /// The worktree when the turn started, or just before the agent first
    /// wrote in it; `None` once dropped.
    pub start: Option<Checkpoint>,
    /// The worktree when the turn ended; `None` while it runs or once
    /// dropped.
    pub end: Option<Checkpoint>,
    /// Files changed between the checkpoints, relative to `top`; `None`
    /// until counted, and where `counts` stands in for them.
    pub files: Option<Vec<FileChange>>,
    /// What `files` adds up to, in a model sent to a client. The daemon
    /// keeps the list, which [`crate::Query::Turn`] reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counts: Option<FileCounts>,
}

/// What a worktree's changed files add up to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileCounts {
    /// Files changed.
    pub changed: usize,
    /// How many of them count as the turn's work ([`Turn::work_in`]).
    pub work: usize,
    /// Lines added.
    pub added: u32,
    /// Lines removed.
    pub removed: u32,
}

impl TurnPlace {
    /// A place first captured by `start`.
    pub fn new(start: Checkpoint) -> Self {
        Self {
            top: start.top.clone(),
            start: Some(start),
            end: None,
            files: None,
            counts: None,
        }
    }

    /// Files changed there, once counted.
    pub fn changed(&self) -> usize {
        match (&self.counts, &self.files) {
            (Some(counts), _) => counts.changed,
            (None, files) => files.as_ref().map_or(0, Vec::len),
        }
    }

    /// Lines added and removed there; `None` until counted.
    pub fn lines(&self) -> Option<(u32, u32)> {
        if let Some(counts) = &self.counts {
            return Some((counts.added, counts.removed));
        }
        let files = self.files.as_ref()?;
        Some(files.iter().fold((0u32, 0u32), |(added, removed), f| {
            (
                added.saturating_add(f.added),
                removed.saturating_add(f.removed),
            )
        }))
    }

    fn counted(&self) -> bool {
        self.files.is_some() || self.counts.is_some()
    }

    /// The repository its checkpoints name.
    fn repo(&self) -> Option<&str> {
        self.start
            .as_ref()
            .or(self.end.as_ref())
            .and_then(|c| c.repo.as_deref())
    }
}

impl crate::Model {
    /// This model for a client, which reads the rest of a turn with
    /// [`crate::Query::Turn`]: each turn's changed files as counts, without
    /// the files its checkpoints skipped, and only the opening of the last
    /// message and the check commands of a session's older turns. The two
    /// newest keep theirs: the one before a turn just started may have
    /// ended unseen.
    pub fn for_client(mut self) -> Self {
        let mut newest: HashMap<SessionId, u32> = HashMap::new();
        for turn in self.turns.values() {
            let number = newest.entry(turn.session).or_default();
            *number = turn.number.max(*number);
        }
        for turn in self.turns.values_mut() {
            let counts: Vec<Option<FileCounts>> =
                turn.places.iter().map(|p| turn.counts_in(p)).collect();
            for (place, counts) in turn.places.iter_mut().zip(counts) {
                if counts.is_some() {
                    place.counts = counts;
                    place.files = None;
                }
                for point in [&mut place.start, &mut place.end].into_iter().flatten() {
                    point.skipped.clear();
                }
            }
            if turn.number + 1 < newest[&turn.session] {
                let commands = turn.checks.iter_mut().map(|c| &mut c.command);
                for text in turn.summary.iter_mut().chain(commands) {
                    if let Some((end, _)) = text.char_indices().nth(OPENING_CHARS) {
                        text.truncate(end);
                    }
                }
            }
        }
        self
    }
}

impl Turn {
    /// `place` in numbers, once it is counted.
    fn counts_in(&self, place: &TurnPlace) -> Option<FileCounts> {
        let (added, removed) = place.lines()?;
        Some(FileCounts {
            changed: place.changed(),
            work: self.work_in(place),
            added,
            removed,
        })
    }

    /// Its agent's integration reported it, so `authored` holds every file
    /// the agent wrote; an activity turn knows no author.
    pub fn reported(&self) -> bool {
        self.source == TurnSource::Report
    }

    /// The newest run of `kind`.
    pub fn latest_check(&self, kind: CheckKind) -> Option<&Check> {
        self.checks.iter().rev().find(|c| c.kind == kind)
    }

    /// The place whose top folder is `top`.
    pub fn place(&self, top: &Path) -> Option<&TurnPlace> {
        self.places.iter().find(|p| p.top == top)
    }

    /// The place holding `path` (absolute): the one with the longest top
    /// folder it is under, so a worktree nested in another is its own.
    pub fn place_of(&self, path: &Path) -> Option<&TurnPlace> {
        self.places
            .iter()
            .filter(|p| !p.top.as_os_str().is_empty() && path.starts_with(&p.top))
            .max_by_key(|p| p.top.components().count())
    }

    /// How much the turn did in `place`: the changed files there that its
    /// agent wrote (every changed file for an activity turn, which knows no
    /// author), else, before they are counted, the files its agent wrote
    /// there so far. Files other programs changed never count, so a folder
    /// they keep busy, such as an agent's own settings folder, does not
    /// draw the review away from the agent's work.
    pub fn work_in(&self, place: &TurnPlace) -> usize {
        if let Some(counts) = &place.counts {
            return counts.work;
        }
        match &place.files {
            Some(files) if self.reported() => files
                .iter()
                .filter(|f| {
                    self.authored
                        .binary_search(&place.top.join(&f.path))
                        .is_ok()
                })
                .count(),
            Some(files) => files.len(),
            None => self
                .authored
                .iter()
                .filter(|a| self.place_of(a).is_some_and(|p| p.top == place.top))
                .count(),
        }
    }

    /// The place the turn did most in, the first on a tie; `None` when it
    /// did nothing anywhere.
    pub fn main_place(&self) -> Option<&TurnPlace> {
        self.places
            .iter()
            .rev()
            .max_by_key(|p| self.work_in(p))
            .filter(|p| self.work_in(p) > 0)
    }

    /// The place to review for an agent whose pane is in `cwd`: where it
    /// did most in that repository and its other checkouts, else one of
    /// them that changed. Other repositories, such as an agent's settings
    /// folder, are never picked for a pane inside a repository.
    pub fn followed_place(&self, cwd: &Path) -> Option<&TurnPlace> {
        // Only the machine that captured the checkpoint can resolve the pane's links.
        let alias = self
            .places
            .iter()
            .find(|p| p.start.as_ref().and_then(|c| c.opened_from.as_deref()) == Some(cwd));
        let Some(home) = alias.or_else(|| self.place_of(cwd)) else {
            return self.main_place();
        };
        let own =
            |p: &&TurnPlace| p.top == home.top || (p.repo().is_some() && p.repo() == home.repo());
        self.places
            .iter()
            .rev()
            .filter(own)
            .max_by_key(|p| self.work_in(p))
            .filter(|p| self.work_in(p) > 0)
            .or_else(|| self.places.iter().filter(own).find(|p| p.changed() > 0))
    }

    /// The turn ended and a place with a start checkpoint has no count yet.
    pub fn counting(&self) -> bool {
        self.ended_ms.is_some()
            && !self.changes_unavailable
            && self
                .places
                .iter()
                .any(|p| p.start.is_some() && !p.counted())
    }

    /// Why the turn's changes cannot be shown now; `None` when they can, or
    /// when it has no checkpoint at all.
    pub fn review_problem(&self) -> Option<&'static str> {
        if self.places.is_empty() {
            None
        } else if self.changes_unavailable {
            Some("changes unavailable: its snapshots are incomplete (see the daemon log)")
        } else {
            self.counting().then_some("counting changes…")
        }
    }

    /// Files changed in every place, once each place with a start
    /// checkpoint is counted; `None` before, or when one cannot be.
    pub fn changed(&self) -> Option<usize> {
        if self.changes_unavailable {
            return None;
        }
        let counted = self.places.iter().all(|p| p.counted() || p.start.is_none());
        (counted && self.places.iter().any(TurnPlace::counted))
            .then(|| self.places.iter().map(TurnPlace::changed).sum())
    }

    /// The changed files the session authored, and the rest ("also
    /// changed"): edits by other programs or people during the turn. An
    /// activity turn knows no author, so every file is its own.
    pub fn scope(&self) -> (Vec<&FileChange>, Vec<&FileChange>) {
        let mut mine = Vec::new();
        let mut also = Vec::new();
        for place in &self.places {
            for f in place.files.iter().flatten() {
                if !self.reported()
                    || self
                        .authored
                        .binary_search(&place.top.join(&f.path))
                        .is_ok()
                {
                    mine.push(f);
                } else {
                    also.push(f);
                }
            }
        }
        (mine, also)
    }
}

/// A turn as saved: by this Termada, or by an older one that kept a
/// single worktree's checkpoints and files on the turn itself.
#[derive(Deserialize)]
struct TurnRecord {
    id: TurnId,
    session: SessionId,
    number: u32,
    agent_turn_id: Option<String>,
    prompt: Option<String>,
    started_ms: i64,
    ended_ms: Option<i64>,
    outcome: Option<TurnOutcome>,
    summary: Option<String>,
    #[serde(default)]
    places: Vec<TurnPlace>,
    #[serde(default)]
    start: Option<Checkpoint>,
    #[serde(default)]
    end: Option<Checkpoint>,
    #[serde(default)]
    files: Option<Vec<FileChange>>,
    #[serde(default)]
    changes_unavailable: bool,
    #[serde(default)]
    authored: Vec<PathBuf>,
    #[serde(default)]
    checks: Vec<Check>,
    #[serde(default)]
    restored: Option<Restore>,
    #[serde(default)]
    source: TurnSource,
}

impl From<TurnRecord> for Turn {
    fn from(r: TurnRecord) -> Self {
        let mut places = r.places;
        if places.is_empty() && (r.start.is_some() || r.end.is_some() || r.files.is_some()) {
            let top = r
                .start
                .as_ref()
                .or(r.end.as_ref())
                .map(|c| c.top.clone())
                .unwrap_or_default();
            places.push(TurnPlace {
                top,
                start: r.start,
                end: r.end,
                files: r.files,
                counts: None,
            });
        }
        Self {
            id: r.id,
            session: r.session,
            number: r.number,
            agent_turn_id: r.agent_turn_id,
            prompt: r.prompt,
            started_ms: r.started_ms,
            ended_ms: r.ended_ms,
            outcome: r.outcome,
            summary: r.summary,
            places,
            changes_unavailable: r.changes_unavailable,
            authored: r.authored,
            checks: r.checks,
            restored: r.restored,
            source: r.source,
        }
    }
}

/// How a turn ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TurnOutcome {
    /// The agent finished.
    Finished,
    /// The user stopped it, or another turn began first.
    Interrupted,
    /// The agent reported an error.
    Failed,
}

/// The state of a worktree at one moment, as a commit in Termada's object
/// directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    /// The worktree's top folder.
    pub top: PathBuf,
    /// The checkpoint commit.
    pub commit: String,
    /// The worktree's `HEAD` then; `None` before the first commit.
    pub head: Option<String>,
    /// When it was captured (Unix milliseconds).
    pub captured_ms: i64,
    /// Untracked files left out for their size, relative to `top`.
    pub skipped: Vec<PathBuf>,
    /// Names the repository: every checkout of it has the same one.
    #[serde(default)]
    pub repo: Option<String>,
    /// The folder used to open the checkout when a link puts it outside
    /// Git's reported root. Only `top` is used for reading and writing files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_from: Option<PathBuf>,
}

/// One changed file and its line counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    /// Relative to the checkpoint's `top`.
    pub path: PathBuf,
    /// Lines added; 0 for a binary file.
    pub added: u32,
    /// Lines removed; 0 for a binary file.
    pub removed: u32,
}

/// Which end of a turn a checkpoint belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TurnEdge {
    /// Taken when the turn started.
    Start,
    /// Taken when the turn ended.
    End,
}

/// Turns by ID, grouped by session. Copies share each turn until one of
/// them changes it, so a copy of the model costs the same however much its
/// turns hold, and one session's turns are found without reading another's.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(from = "BTreeMap<TurnId, Arc<Turn>>")]
pub struct Turns {
    by_id: BTreeMap<TurnId, Arc<Turn>>,
    by_session: BTreeMap<SessionId, BTreeSet<TurnId>>,
}

impl Turns {
    /// The turn `id`.
    pub fn get(&self, id: &TurnId) -> Option<&Turn> {
        self.by_id.get(id).map(Arc::as_ref)
    }

    /// The turn `id`, to change anything but its ID and session.
    pub fn get_mut(&mut self, id: &TurnId) -> Option<&mut Turn> {
        self.by_id.get_mut(id).map(Arc::make_mut)
    }

    /// Whether the turn `id` is kept.
    pub fn contains_key(&self, id: &TurnId) -> bool {
        self.by_id.contains_key(id)
    }

    /// How many turns are kept.
    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    /// Whether no turn is kept.
    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    /// Every turn, by ID.
    pub fn values(&self) -> impl Iterator<Item = &Turn> {
        self.by_id.values().map(Arc::as_ref)
    }

    /// Every turn, to change anything but its ID and session.
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut Turn> {
        self.by_id.values_mut().map(Arc::make_mut)
    }

    /// The turns of `session`, by ID.
    pub fn of(&self, session: SessionId) -> impl Iterator<Item = &Turn> {
        let ids = self.by_session.get(&session).into_iter().flatten();
        ids.filter_map(|id| self.get(id))
    }

    /// Every turn as the copies of the model share it.
    pub fn shared(&self) -> &BTreeMap<TurnId, Arc<Turn>> {
        &self.by_id
    }

    /// Keeps `turn`, in place of the one with its ID.
    pub fn insert(&mut self, turn: impl Into<Arc<Turn>>) {
        let turn = turn.into();
        self.remove(&turn.id);
        self.by_session
            .entry(turn.session)
            .or_default()
            .insert(turn.id);
        self.by_id.insert(turn.id, turn);
    }

    /// Drops the turn `id`.
    pub fn remove(&mut self, id: &TurnId) {
        let Some(turn) = self.by_id.remove(id) else {
            return;
        };
        if let Some(ids) = self.by_session.get_mut(&turn.session) {
            ids.remove(id);
            if ids.is_empty() {
                self.by_session.remove(&turn.session);
            }
        }
    }

    /// Drops every turn of `session`.
    pub fn remove_session(&mut self, session: SessionId) {
        for id in self.by_session.remove(&session).into_iter().flatten() {
            self.by_id.remove(&id);
        }
    }
}

impl Index<&TurnId> for Turns {
    type Output = Turn;

    fn index(&self, id: &TurnId) -> &Turn {
        &self.by_id[id]
    }
}

impl Extend<Arc<Turn>> for Turns {
    fn extend<I: IntoIterator<Item = Arc<Turn>>>(&mut self, turns: I) {
        for turn in turns {
            self.insert(turn);
        }
    }
}

impl From<BTreeMap<TurnId, Arc<Turn>>> for Turns {
    fn from(by_id: BTreeMap<TurnId, Arc<Turn>>) -> Self {
        let mut turns = Self::default();
        turns.extend(by_id.into_values());
        turns
    }
}

/// Written as the turns by ID alone, as models always were.
impl Serialize for Turns {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.by_id.serialize(serializer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(top: &str, files: &[&str]) -> TurnPlace {
        TurnPlace {
            top: PathBuf::from(top),
            start: None,
            end: None,
            files: Some(
                files
                    .iter()
                    .map(|f| FileChange {
                        path: PathBuf::from(f),
                        added: 1,
                        removed: 0,
                    })
                    .collect(),
            ),
            counts: None,
        }
    }

    /// Another program writing files in a folder the turn captured (an
    /// agent's own settings folder, say) does not pull the turn there.
    #[test]
    fn the_main_place_is_where_the_agent_wrote() {
        let turn = Turn {
            id: TurnId::new(),
            session: SessionId::new(),
            number: 1,
            agent_turn_id: None,
            prompt: None,
            started_ms: 0,
            ended_ms: Some(1),
            outcome: Some(TurnOutcome::Finished),
            summary: None,
            places: vec![
                place("/repo", &[]),
                place("/wt", &["src/a.rs"]),
                place(
                    "/settings/.agent",
                    &["backup.1", "backup.2", "session.json"],
                ),
            ],
            authored: vec![PathBuf::from("/wt/src/a.rs")],
            checks: Vec::new(),
            changes_unavailable: false,
            restored: None,
            source: TurnSource::Report,
        };
        let main = turn.main_place().map(|p| p.top.clone());
        assert_eq!(main, Some(PathBuf::from("/wt")));
        assert_eq!(turn.work_in(&turn.places[2]), 0);
    }
}
