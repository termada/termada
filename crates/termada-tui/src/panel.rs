//! The review panel's state: which pane and scope it shows, the daemon's
//! last answer, and where the cursor is. Facts stay in the daemon; this is
//! presentation only.

mod diff_rows;
mod files_tab;
mod pr;
mod tones;

use std::collections::{BTreeSet, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use termada_proto::{
    Checkout, Comment, CommentId, DiffFile, DiffReply, DiffScope, DiffSide, FileStatus, FileText,
    FileTones, FilesAt, FilesReply, History, LineKind, PaneId, ToneSpan, Withheld,
};

use crate::file_tree::{self, Row};
pub use diff_rows::{Gap, gap_above, rows, same_place, starts_folded, wanted};
use diff_rows::{gap_key, in_file, keep_lines};
pub use files_tab::{FilesTab, OpenFile};
pub use pr::{
    FeedbackItem, FeedbackKind, PrCodeRow, PrCodeState, PrConfirm, PrPrimaryControl, PrSubTab,
    PrTab, allowed_methods, build_items, initial_method_index, merge_warning, primary_control,
    selected_merge_method,
};
pub use tones::{CACHE_BYTES, ToneCache, fingerprint, tones_size};

/// The most viewed marks a panel keeps; the oldest go first.
pub const VIEWED_MAX: usize = 500;

/// A digest of a file's diff that is the same in every build, so a
/// viewed mark kept in the window's record still matches after an
/// update: FNV-1a over the path and the file's blob IDs, or, from a daemon
/// that sends none, each hunk's header and each line's kind and text.
pub fn digest(file: &DiffFile) -> u64 {
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |bytes: &[u8]| {
        for b in bytes {
            hash ^= u64::from(*b);
            hash = hash.wrapping_mul(PRIME);
        }
    };
    eat(file.path.as_os_str().as_encoded_bytes());
    if !file.id.is_empty() {
        eat(b"\0#");
        eat(file.id.as_bytes());
        return hash;
    }
    for hunk in &file.hunks {
        eat(b"\0@");
        eat(hunk.header.as_bytes());
        for line in &hunk.lines {
            let kind: &[u8] = match line.kind {
                LineKind::Added => b"\0+",
                LineKind::Removed => b"\0-",
                LineKind::Context => b"\0 ",
            };
            eat(kind);
            eat(line.text.as_bytes());
        }
    }
    hash
}

/// How changed lines are laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiffMode {
    /// Old and new lines in one column.
    #[default]
    Unified,
    /// Old lines left, new lines right.
    SideBySide,
}

impl DiffMode {
    /// The layout for the window's side-by-side choice.
    pub fn of_split(split: bool) -> Self {
        if split {
            Self::SideBySide
        } else {
            Self::Unified
        }
    }
}

/// The panel's tabs, in their order on the tab line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelTab {
    /// Changes for a turn, uncommitted, or the branch. A window saved with
    /// the plan tab, which is gone, opens here.
    #[default]
    #[serde(alias = "plan")]
    Diff,
    /// The repository at any turn or commit.
    Files,
    /// The commands running in the chat, with their web pages.
    #[serde(alias = "preview")]
    Processes,
    /// Inline pull request preview; only shown while inspecting a PR.
    PullRequest,
}

impl PanelTab {
    /// Always-visible tabs, in order.
    pub const ALL: [Self; 3] = [Self::Diff, Self::Files, Self::Processes];

    /// The tab's default name on the tab line.
    pub fn label(self) -> &'static str {
        match self {
            Self::Diff => "Diff",
            Self::Files => "Files",
            Self::Processes => "Processes",
            Self::PullRequest => "PR",
        }
    }

    /// The tab `step` places along among `tabs`, wrapping around.
    pub fn step_in(self, tabs: &[Self], step: isize) -> Self {
        let at = tabs.iter().position(|t| *t == self).unwrap_or(0);
        let len = tabs.len().cast_signed();
        tabs[(at.cast_signed() + step).rem_euclid(len).cast_unsigned()]
    }

    /// The tab `step` places along among [`Self::ALL`], wrapping around.
    pub fn step(self, step: isize) -> Self {
        self.step_in(&Self::ALL, step)
    }
}

/// The Processes tab: which command the cursor is on; the list itself is
/// the chat card's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProcessesTab {
    /// The command under the cursor.
    pub cursor: usize,
}

/// The branches and commits to browse at, in the Files tab.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HistoryView {
    /// The daemon's answer.
    pub reply: Option<History>,
    /// The row under the cursor: branches first, then commits.
    pub cursor: usize,
    /// The first row shown.
    pub scroll: usize,
}

impl HistoryView {
    /// Where the row under the cursor browses: a branch by name, a commit
    /// by ID.
    pub fn target(&self) -> Option<FilesAt> {
        let h = self.reply.as_ref()?;
        h.branches
            .get(self.cursor)
            .cloned()
            .or_else(|| {
                h.commits
                    .get(self.cursor.checked_sub(h.branches.len())?)
                    .map(|c| c.id.clone())
            })
            .map(FilesAt::Commit)
    }

    /// Rows listed.
    pub fn len(&self) -> usize {
        self.reply
            .as_ref()
            .map_or(0, |h| h.branches.len() + h.commits.len())
    }

    /// True when nothing is listed.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// One row of the panel's body. Indices point into the reply's files,
/// hunks, and lines, so a row costs a few words however long its line is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelRow {
    /// A file's heading.
    File(usize),
    /// The note shown in place of a file's lines: binary, too large, or
    /// still on its way.
    Note(usize),
    /// A hunk's heading.
    Hunk {
        file: usize,
        /// The hunk in the file.
        hunk: usize,
    },
    /// One line, in unified mode.
    Line {
        file: usize,
        /// The hunk in the file.
        hunk: usize,
        /// The line in the hunk.
        line: usize,
    },
    /// An old line and its new counterpart, in side-by-side mode; either
    /// side is empty when a run of removals and additions differs in length.
    Pair {
        file: usize,
        /// The hunk in the file.
        hunk: usize,
        /// The old line in the hunk.
        old: Option<usize>,
        /// The new line in the hunk.
        new: Option<usize>,
    },
    /// An unchanged line between hunks, shown after its hunk's heading
    /// was opened; both modes show it whole.
    Context {
        file: usize,
        /// Its number in the old file.
        old: u32,
        /// Its number in the new file.
        new: u32,
    },
    /// A comment, after the line it ends on or its file's heading.
    Comment { file: usize, comment: CommentId },
}

impl PanelRow {
    /// The file the row belongs to.
    pub fn file(self) -> usize {
        match self {
            Self::File(file) | Self::Note(file) => file,
            Self::Hunk { file, .. }
            | Self::Line { file, .. }
            | Self::Pair { file, .. }
            | Self::Context { file, .. }
            | Self::Comment { file, .. } => file,
        }
    }
}

/// The open review panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Panel {
    /// The agent pane it reviews.
    pub pane: PaneId,
    /// The tab shown.
    pub tab: PanelTab,
    /// The Files tab.
    pub files: FilesTab,
    /// The Processes tab.
    pub processes: ProcessesTab,
    /// The PR Preview tab, present only while inspecting a pull request.
    pub pr: Option<PrTab>,
    /// What it compares.
    pub scope: DiffScope,
    /// The worktree picked, by its top folder; `None` follows the agent
    /// into the worktree it worked in last.
    pub place: Option<PathBuf>,
    /// The daemon's last answer for `pane`, `scope` and `place`.
    pub reply: Option<DiffReply>,
    /// The repository's checkouts as the last answer of any scope or
    /// worktree named them, so the worktree menu keeps them while a new
    /// answer is on its way.
    pub checkouts: Vec<Checkout>,
    /// Unified or side by side.
    pub mode: DiffMode,
    /// Long lines of code wrap in unified mode, as prose always does.
    pub wrap: bool,
    /// Files start open rather than folded to their heading.
    pub all_open: bool,
    /// The file picked in the tree.
    pub file: usize,
    /// Independent scroll offset of the file tree beside the diff.
    pub tree_scroll: usize,
    /// Folders collapsed in the Diff file tree.
    pub folded_dirs: BTreeSet<PathBuf>,
    /// Active path substring filter in the Diff tab (empty = show all files).
    pub filter: String,
    /// True while typing into the Diff path filter (`/`).
    pub filtering: bool,
    /// The first body row shown.
    pub scroll: usize,
    /// The body row under the cursor.
    pub cursor: usize,
    /// Columns the body is scrolled sideways.
    pub hscroll: u16,
    /// True while the panel has the keys.
    pub focused: bool,
    /// True while a query for it is in flight.
    pub loading: bool,
    /// When it last asked the daemon (Unix milliseconds).
    pub asked_ms: i64,
    /// How long the last answer took (milliseconds).
    pub took_ms: i64,
    /// The files whose lines the last question asked for; `None` when
    /// it asked for every file's.
    pub asked_lines: Option<Vec<PathBuf>>,
    /// The body's rows for `reply` and `mode`; set through [`Panel::show`]
    /// and [`Panel::set_mode`] so drawing and scrolling index into one list.
    pub rows: Vec<PanelRow>,
    /// Syntax tones of files shown in this scope.
    pub tones: ToneCache,
    /// Files whose tones were asked for and not answered yet.
    pub asked: BTreeSet<PathBuf>,
    /// The comments of the pane's session, in every scope, oldest first.
    pub comments: Vec<Comment>,
    /// Where a line selection started; it runs to the cursor.
    pub anchor: Option<usize>,
    /// The error the last refresh of the shown tab failed with, so the
    /// same error is shown once and not again on every refresh.
    pub last_error: Option<String>,
    /// Its session changed while it was not asking (in a tab not shown),
    /// so its answer may be old even for an ended turn.
    pub stale: bool,
    /// It shows the latest turn and moves to each newer one.
    pub follow: bool,
    /// Files folded to their heading, by path, in every scope.
    pub folded: BTreeSet<PathBuf>,
    /// Files that start folded (see [`starts_folded`]) and were unfolded,
    /// by path, in every scope.
    pub opened: BTreeSet<PathBuf>,
    /// Files marked viewed, with the [`digest`] of the diff that was
    /// viewed, oldest first.
    pub viewed: Vec<(PathBuf, u64)>,
    /// Hunk headings opened to show the unchanged lines above them, by
    /// path and the hunk's first new line.
    pub opened_gaps: BTreeSet<(PathBuf, u32)>,
}

/// A closed panel's folds and viewed marks, kept for its tab so a panel
/// opened there again has them back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Marks {
    /// [`Panel::folded`].
    pub folded: BTreeSet<PathBuf>,
    /// [`Panel::opened`].
    pub opened: BTreeSet<PathBuf>,
    /// [`Panel::viewed`].
    pub viewed: Vec<(PathBuf, u64)>,
}

impl Panel {
    /// Its folds and viewed marks, leaving it with none.
    pub fn take_marks(&mut self) -> Marks {
        Marks {
            folded: std::mem::take(&mut self.folded),
            opened: std::mem::take(&mut self.opened),
            viewed: std::mem::take(&mut self.viewed),
        }
    }

    /// Shows what `closed` showed until its own answer comes: the diff and
    /// its colours, where it was scrolled to.
    pub fn resume(&mut self, closed: Self) {
        self.reply = closed.reply;
        self.tones = closed.tones;
        self.checkouts = closed.checkouts;
        self.opened_gaps = closed.opened_gaps;
        self.scroll = closed.scroll;
        self.cursor = closed.cursor;
        self.file = closed.file;
    }

    /// Takes `marks` as its folds and viewed marks; a mark on a file whose
    /// diff has changed goes with the next answer.
    pub fn give_marks(&mut self, marks: Marks) {
        self.folded = marks.folded;
        self.opened = marks.opened;
        self.viewed = marks.viewed;
        self.relayout();
    }

    /// Tabs currently shown on this panel's tab bar (`PR #N` appears only
    /// while inspecting a pull request).
    pub fn tabs(&self) -> Vec<PanelTab> {
        let mut tabs = PanelTab::ALL.to_vec();
        if self.pr.is_some() {
            tabs.push(PanelTab::PullRequest);
        }
        tabs
    }

    /// Label shown on the tab bar for `tab`.
    pub fn tab_label(&self, tab: PanelTab) -> String {
        match tab {
            PanelTab::PullRequest => self
                .pr
                .as_ref()
                .map_or_else(|| "PR".to_owned(), PrTab::tab_label),
            other => other.label().to_owned(),
        }
    }

    /// A panel on `pane` comparing `scope`, waiting for its first answer.
    pub fn new(pane: PaneId, scope: DiffScope) -> Self {
        Self {
            pane,
            tab: PanelTab::Diff,
            files: FilesTab::default(),
            processes: ProcessesTab::default(),
            pr: None,
            scope,
            place: None,
            reply: None,
            checkouts: Vec::new(),
            mode: DiffMode::Unified,
            wrap: true,
            all_open: false,
            file: 0,
            tree_scroll: 0,
            folded_dirs: BTreeSet::new(),
            filter: String::new(),
            filtering: false,
            scroll: 0,
            cursor: 0,
            hscroll: 0,
            focused: false,
            loading: true,
            asked_ms: 0,
            took_ms: 0,
            asked_lines: None,
            rows: Vec::new(),
            tones: ToneCache::new(CACHE_BYTES),
            asked: BTreeSet::new(),
            comments: Vec::new(),
            anchor: None,
            last_error: None,
            stale: false,
            follow: false,
            folded: BTreeSet::new(),
            opened: BTreeSet::new(),
            viewed: Vec::new(),
            opened_gaps: BTreeSet::new(),
        }
    }

    /// Shows `scope` from its top, waiting for its answer: what belongs to
    /// the scope goes, what does not (the worktree, the tab, the other
    /// tabs, the layout, focus and comments) stays. It no longer follows
    /// the latest turn.
    pub fn rescope(&mut self, scope: DiffScope) {
        let mut fresh = Self::new(self.pane, scope);
        fresh.tab = self.tab;
        fresh.files = std::mem::take(&mut self.files);
        fresh.processes = self.processes;
        fresh.pr = self.pr.take();
        fresh.mode = self.mode;
        fresh.wrap = self.wrap;
        fresh.all_open = self.all_open;
        fresh.focused = self.focused;
        fresh.comments = std::mem::take(&mut self.comments);
        fresh.folded = std::mem::take(&mut self.folded);
        fresh.opened = std::mem::take(&mut self.opened);
        fresh.viewed = std::mem::take(&mut self.viewed);
        fresh.folded_dirs = std::mem::take(&mut self.folded_dirs);
        fresh.place = self.place.take();
        fresh.checkouts = std::mem::take(&mut self.checkouts);
        *self = fresh;
    }

    /// Drops every file's lines, to be asked for again.
    pub fn forget_lines(&mut self) {
        if let Some(reply) = &mut self.reply {
            for file in &mut reply.view.files {
                file.hunks.clear();
                file.withheld = Some(Withheld::NotSent);
            }
        }
        self.relayout();
    }

    /// Takes a new answer, keeping the cursor where it fits. A file's tones
    /// stay only while its diff is unchanged.
    pub fn show(&mut self, reply: DiffReply) {
        if let Some(old) = &self.reply {
            let now: HashMap<&Path, u64> = reply
                .view
                .files
                .iter()
                .map(|f| (f.path.as_path(), fingerprint(f)))
                .collect();
            for file in &old.view.files {
                if now.get(file.path.as_path()) != Some(&fingerprint(file)) {
                    self.tones.remove(&file.path);
                }
            }
        }
        // A viewed file whose diff changed is to be looked at again.
        let changed: Vec<PathBuf> = reply
            .view
            .files
            .iter()
            .filter(|f| {
                self.viewed
                    .iter()
                    .any(|(p, d)| *p == f.path && *d != digest(f))
            })
            .map(|f| f.path.clone())
            .collect();
        self.viewed.retain(|(p, _)| !changed.contains(p));
        self.folded.retain(|p| !changed.contains(p));
        self.opened.extend(changed);
        let mut reply = reply;
        // The row under the cursor, by its file's path, as far down the
        // body as it is, so lines arriving above it do not move it.
        let mut was = None;
        if let Some(old) = &self.reply {
            keep_lines(&mut reply, old);
            was = self.rows.get(self.cursor).and_then(|row| {
                let path = &old.view.files.get(row.file())?.path;
                let file = reply.view.files.iter().position(|f| f.path == *path)?;
                Some(in_file(*row, file))
            });
        }
        let down = self.cursor.saturating_sub(self.scroll);
        // Every repository has a checkout: none named means none known.
        if !reply.worktrees.is_empty() {
            self.checkouts.clone_from(&reply.worktrees);
        }
        self.reply = Some(reply);
        self.loading = false;
        self.relayout();
        if let Some(row) = was.and_then(|row| same_place(&self.rows, row)) {
            self.cursor = row;
            self.scroll = row.saturating_sub(down);
        }
    }

    /// True when `file` is marked viewed as it is now.
    pub fn is_viewed(&self, file: &DiffFile) -> bool {
        self.viewed
            .iter()
            .any(|(p, d)| *p == file.path && *d == digest(file))
    }

    /// The shown files marked viewed, and all the shown files.
    pub fn viewed_count(&self) -> (usize, usize) {
        let files = self.reply.as_ref().map_or(&[][..], |r| &r.view.files[..]);
        if self.viewed.is_empty() {
            return (0, files.len());
        }
        let viewed = files.iter().filter(|f| self.is_viewed(f)).count();
        (viewed, files.len())
    }

    /// The file at index `file` of the answer.
    fn file_at(&self, file: usize) -> Option<&DiffFile> {
        self.reply.as_ref()?.view.files.get(file)
    }

    /// True when `file` shows only its heading: folded by hand, or one
    /// that starts folded and was not unfolded.
    pub fn is_folded(&self, file: &DiffFile) -> bool {
        self.folded.contains(&file.path)
            || (starts_folded(file, self.all_open) && !self.opened.contains(&file.path))
    }

    /// Folds `file`, or unfolds it.
    fn set_folded(&mut self, file: &DiffFile, fold: bool) {
        let path = file.path.clone();
        if fold {
            self.opened.remove(&path);
            self.folded.insert(path);
        } else {
            self.folded.remove(&path);
            if starts_folded(file, self.all_open) {
                self.opened.insert(path);
            }
        }
    }

    /// Shows the unchanged lines above hunk `hunk` of file `file`, or hides
    /// them again; nothing when it has none.
    pub fn toggle_gap(&mut self, file: usize, hunk: usize) {
        let Some(key) = self.file_at(file).and_then(|f| gap_key(f, hunk)) else {
            return;
        };
        if !self.opened_gaps.remove(&key) {
            self.opened_gaps.insert(key);
        }
        self.relayout();
    }

    /// True when the lines above hunk `hunk` of `file` are shown.
    pub fn gap_open(&self, file: &DiffFile, hunk: usize) -> bool {
        gap_key(file, hunk).is_some_and(|key| self.opened_gaps.contains(&key))
    }

    /// Folds file `file`, or unfolds it, with the cursor on its heading.
    pub fn toggle_fold(&mut self, file: usize) {
        let Some(found) = self.file_at(file).cloned() else {
            return;
        };
        self.set_folded(&found, !self.is_folded(&found));
        self.relayout_at(file);
    }

    /// Unfolds `file` (if currently folded) and refreshes rows, keeping
    /// cursor on `file`'s heading.
    pub fn unfold(&mut self, file: usize) {
        let Some(found) = self.file_at(file).cloned() else {
            return;
        };
        if self.is_folded(&found) {
            self.set_folded(&found, false);
            self.relayout_at(file);
        }
    }

    /// Toggles fold on `file` while preserving viewport stability: collapsing
    /// via the sticky header lands cleanly on the file's heading at the top,
    /// while toggling a visible heading keeps it at the same screen offset.
    pub fn toggle_fold_stable(&mut self, file: usize, was_sticky: bool, screen_offset: usize) {
        let Some(found) = self.file_at(file).cloned() else {
            return;
        };
        self.set_folded(&found, !self.is_folded(&found));
        self.relayout_at(file);
        if was_sticky {
            self.scroll = self.cursor;
        } else {
            self.scroll = self.cursor.saturating_sub(screen_offset);
        }
    }

    /// Toggles whether `dir` is collapsed in the Diff file tree.
    pub fn toggle_dir_fold(&mut self, dir: PathBuf) {
        if !self.folded_dirs.remove(&dir) {
            self.folded_dirs.insert(dir);
        }
    }

    /// Updates the Diff path filter and rebuilds visible rows.
    pub fn set_filter(&mut self, filter: String) {
        self.filter = filter;
        self.tree_scroll = 0;
        self.scroll = 0;
        self.cursor = 0;
        self.relayout();
    }

    /// True when `file` matches the active path filter (always true when empty).
    pub fn matches_filter(&self, file: &DiffFile) -> bool {
        if self.filter.is_empty() {
            return true;
        }
        let needle = self.filter.to_ascii_lowercase();
        file.path
            .to_string_lossy()
            .to_ascii_lowercase()
            .contains(&needle)
    }

    /// Opens every file, or folds every file, forgetting each file's own
    /// fold but keeping viewed files folded; the cursor stays on its
    /// file's heading.
    pub fn set_all_open(&mut self, all_open: bool) {
        self.all_open = all_open;
        let viewed = &self.viewed;
        self.folded.retain(|p| viewed.iter().any(|(v, _)| v == p));
        self.opened.clear();
        let file = self.rows.get(self.cursor).map_or(self.file, |r| r.file());
        self.relayout_at(file);
    }

    /// Marks file `file` viewed, folding it, or unmarks and unfolds it.
    /// Returns true when it is now viewed.
    pub fn toggle_viewed(&mut self, file: usize) -> bool {
        let Some(found) = self.file_at(file) else {
            return false;
        };
        let found = found.clone();
        let (path, now) = (found.path.clone(), digest(&found));
        let was = self.viewed.iter().any(|(p, d)| *p == path && *d == now);
        self.viewed.retain(|(p, _)| *p != path);
        if !was {
            self.viewed.push((path, now));
            if self.viewed.len() > VIEWED_MAX {
                self.viewed.remove(0);
            }
        }
        self.set_folded(&found, !was);
        self.relayout_at(file);
        !was
    }

    /// Lays the rows out again with the cursor on file `file`'s heading.
    fn relayout_at(&mut self, file: usize) {
        self.anchor = None;
        self.relayout();
        if let Some(row) = self.rows.iter().position(|r| *r == PanelRow::File(file)) {
            self.cursor = row;
            self.file = file;
        }
    }

    /// Takes the session's comments, keeping the cursor where it fits.
    pub fn set_comments(&mut self, comments: Vec<Comment>) {
        if comments != self.comments {
            self.comments = comments;
            self.relayout();
        }
    }

    /// The comments written on this scope that the agent has not taken
    /// yet; once it has, they are part of its conversation.
    pub fn shown_comments(&self) -> Vec<Comment> {
        self.comments
            .iter()
            .filter(|c| {
                c.scope == self.scope && c.status != termada_proto::CommentStatus::Delivered
            })
            .cloned()
            .collect()
    }

    fn relayout(&mut self) {
        let mut laid = self
            .reply
            .as_ref()
            .map_or_else(Vec::new, |r| rows(r, self.mode, &self.shown_comments()));
        if let Some(reply) = &self.reply {
            laid = laid
                .into_iter()
                .flat_map(|row| {
                    let shown = match row {
                        PanelRow::Hunk { file, hunk } => {
                            let f = &reply.view.files[file];
                            gap_above(f, hunk).filter(|_| self.gap_open(f, hunk))
                        }
                        _ => None,
                    };
                    let context = shown.into_iter().flat_map(move |g| {
                        (0..g.count).map(move |i| PanelRow::Context {
                            file: row.file(),
                            old: g.old + i,
                            new: g.new + i,
                        })
                    });
                    std::iter::once(row).chain(context)
                })
                .collect();
        }
        // A folded file keeps its heading and its comments; files filtered out
        // by `/` are hidden from the diff body.
        if let Some(reply) = &self.reply {
            let folded: Vec<bool> = reply.view.files.iter().map(|f| self.is_folded(f)).collect();
            let shown: Vec<bool> = reply
                .view
                .files
                .iter()
                .map(|f| self.matches_filter(f))
                .collect();
            laid.retain(|r| {
                shown[r.file()]
                    && (matches!(r, PanelRow::File(_) | PanelRow::Comment { .. })
                        || !folded[r.file()])
            });
        }
        self.rows = laid;
        self.clamp();
    }

    /// Switches the layout of changed lines.
    pub fn set_mode(&mut self, mode: DiffMode) {
        self.mode = mode;
        self.anchor = None;
        self.relayout();
    }

    fn clamp(&mut self) {
        let last = self.rows.len().saturating_sub(1);
        self.cursor = self.cursor.min(last);
        self.anchor = self.anchor.map(|a| a.min(last));
        self.scroll = self.scroll.min(last);
        let files = self.reply.as_ref().map_or(0, |r| r.view.files.len());
        self.file = self.file.min(files.saturating_sub(1));
    }
}
