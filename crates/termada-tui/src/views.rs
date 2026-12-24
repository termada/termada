//! Views: one client window or split on this device, remembered in a
//! folder under the device's state so it comes back showing the same
//! machine and workspace after the device restarts.
//!
//! A view's folder holds `view.toml` (what it shows), `lock` (held while a
//! client shows it), `showing` (present from attach until a deliberate
//! detach, so a hangup leaves it), and `screens.cbor` (the last screens).

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use termada_proto::attention::{Filter, Sort};
use termada_proto::{DiffScope, PaneId, TabId, TurnId, WorkspaceId};

use crate::last_screens::{self, LastScreens};
use crate::navigator::Section;
use crate::panel::{DiffMode, Panel, PanelTab, VIEWED_MAX};
use crate::view::ClientView;

/// How long an unshown view is kept.
pub const KEEP_FOR_MS: i64 = 14 * 24 * 3600 * 1000;

const RECORD: &str = "view.toml";
const LOCK: &str = "lock";
const SHOWING: &str = "showing";

/// A view's name: 8 random base32 characters.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ViewId(String);

impl ViewId {
    /// A new random ID.
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        let text = ulid::Ulid::new().to_string().to_lowercase();
        // The last 16 characters of a ULID are random.
        Self(text[18..].to_owned())
    }

    /// The ID `text` names, if it is one.
    pub fn parse(text: &str) -> Result<Self, ViewError> {
        let fits = text.len() == 8
            && text
                .chars()
                .all(|c| c.is_ascii_digit() || c.is_ascii_lowercase());
        if fits {
            Ok(Self(text.to_owned()))
        } else {
            Err(ViewError::BadId(text.to_owned()))
        }
    }

    /// The ID as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for ViewId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// What a view shows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// The machine it attaches to, as `--remote` takes it, or `local`.
    pub machine: String,
    /// The workspace shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<WorkspaceId>,
    /// The tab shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<TabId>,
    /// The focused pane.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<PaneId>,
    /// The workspace's label, for the picker.
    #[serde(default)]
    pub label: String,
    /// The machine's name for people, for the picker.
    #[serde(default)]
    pub machine_name: String,
    /// When a client last showed it, in milliseconds since the epoch.
    #[serde(default)]
    pub shown_ms: i64,
    /// The sidebar width dragged to, when it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidebar_width: Option<u16>,
    /// The Termada build the window ran, so the next one knows it was
    /// updated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    /// The sidebar as the person left it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidebar: Option<Sidebar>,
    /// The review panels as the person left them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<Review>,
    /// The agent New chat starts, such as `claude`; a new window takes the
    /// last one's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// New chat starts a project's chat in a new worktree; a new window
    /// takes the last one's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_worktree: Option<bool>,
    /// The tab line shows; a new window takes the last one's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_bar: Option<bool>,
}

/// The review panels as the person left them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Review {
    /// Changed lines side by side; a new window takes the last one's.
    #[serde(default)]
    pub split: bool,
    /// The panel with the keys covers the panes; a new window takes the
    /// last one's.
    #[serde(default)]
    pub full: bool,
    /// The panels leave out their list of files; a new window takes the
    /// last one's.
    #[serde(default)]
    pub files_hidden: bool,
    /// Long lines of code are cut instead of wrapped; a new window takes the
    /// last one's.
    #[serde(default)]
    pub unwrap: bool,
    /// Changes that only touch whitespace are left out; a new window takes
    /// the last one's.
    #[serde(default)]
    pub hide_whitespace: bool,
    /// Every file shows open; a new window takes the last one's.
    #[serde(default)]
    pub all_open: bool,
    /// The share of the pane area, in thousandths, the panel was dragged
    /// to; a new window takes the last one's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share: Option<u16>,
    /// Last merge strategy selected in PR Preview (`squash`, `merge`, `rebase`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_merge_method: Option<termada_proto::PrMergeMethod>,
    /// Each tab's open panel, by tab.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub panels: Vec<SavedPanel>,
}

/// One tab's review panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedPanel {
    /// The tab it belongs to.
    pub tab: TabId,
    /// The pane it reviews.
    pub pane: PaneId,
    /// The panel tab it showed.
    #[serde(default)]
    pub panel_tab: PanelTab,
    /// What it compared.
    pub scope: SavedScope,
    /// The worktree picked; none when it followed the agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<PathBuf>,
    /// Files marked viewed, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub viewed: Vec<Viewed>,
}

/// What a kept panel compared. Its own type, so the record does not
/// change when the daemon's protocol does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SavedScope {
    /// The latest turn, moving to each newer one.
    Latest,
    /// One turn.
    Turn(TurnId),
    /// Uncommitted changes.
    Uncommitted,
    /// Changes against the branch's base.
    Branch,
    /// Every turn of the session.
    Session,
}

/// A file marked viewed and the digest of the diff that was viewed, in
/// hexadecimal: the record's integers stop short of 64 bits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Viewed {
    /// The file, from the worktree's top.
    pub path: PathBuf,
    /// [`crate::panel::digest`] of its diff.
    pub digest: String,
}

impl Review {
    /// The panels `view` has open, in tab order so an unchanged window
    /// gives an equal record.
    fn of(view: &ClientView) -> Self {
        let mut panels: Vec<SavedPanel> = view
            .panels
            .iter()
            .map(|(tab, panel)| SavedPanel::of(*tab, panel))
            .collect();
        panels.sort_by_key(|p| p.tab);
        Self {
            split: view.review_split,
            full: view.review_full,
            files_hidden: view.review_files_hidden,
            unwrap: !view.review_wrap,
            hide_whitespace: view.review_hide_whitespace,
            all_open: view.review_all_open,
            share: view.panel_share,
            pr_merge_method: view.last_pr_merge_method,
            panels,
        }
    }
}

impl SavedPanel {
    fn of(tab: TabId, panel: &Panel) -> Self {
        let scope = match panel.scope {
            DiffScope::Turn(_) if panel.follow => SavedScope::Latest,
            DiffScope::Turn(turn) => SavedScope::Turn(turn),
            DiffScope::Uncommitted => SavedScope::Uncommitted,
            DiffScope::Branch => SavedScope::Branch,
            DiffScope::Session => SavedScope::Session,
        };
        Self {
            tab,
            pane: panel.pane,
            panel_tab: match panel.tab {
                PanelTab::PullRequest => PanelTab::Diff,
                other => other,
            },
            scope,
            place: panel.place.clone(),
            viewed: panel
                .viewed
                .iter()
                .map(|(path, digest)| Viewed {
                    path: path.clone(),
                    digest: format!("{digest:016x}"),
                })
                .collect(),
        }
    }

    /// The panel again, unfocused, with its viewed files folded; `None`
    /// when its pane is gone or has moved to another tab. A turn no longer
    /// known gives the latest turn.
    fn panel(&self, view: &ClientView) -> Option<Panel> {
        view.model
            .panes
            .get(&self.pane)
            .filter(|p| p.tab == self.tab)?;
        let kept = match self.scope {
            SavedScope::Turn(turn) if view.model.turns.contains_key(&turn) => {
                Some(DiffScope::Turn(turn))
            }
            SavedScope::Turn(_) | SavedScope::Latest => None,
            SavedScope::Uncommitted => Some(DiffScope::Uncommitted),
            SavedScope::Branch => Some(DiffScope::Branch),
            SavedScope::Session => Some(DiffScope::Session),
        };
        let latest = crate::control::latest_turn(view, self.pane, self.place.as_deref());
        let scope = kept
            .or(latest.map(DiffScope::Turn))
            .unwrap_or(DiffScope::Uncommitted);
        let mut panel = Panel::new(self.pane, scope);
        panel.place = self.place.clone();
        panel.follow = kept.is_none() && latest.is_some();
        panel.tab = match self.panel_tab {
            PanelTab::PullRequest => PanelTab::Diff,
            other => other,
        };
        panel.mode = DiffMode::of_split(view.review_split);
        panel.wrap = view.review_wrap;
        panel.all_open = view.review_all_open;
        let from = self.viewed.len().saturating_sub(VIEWED_MAX);
        panel.viewed = self.viewed[from..]
            .iter()
            .filter_map(|v| Some((v.path.clone(), u64::from_str_radix(&v.digest, 16).ok()?)))
            .collect();
        panel.folded = panel.viewed.iter().map(|(p, _)| p.clone()).collect();
        Some(panel)
    }
}

/// The sidebar as the person left it: whether it shows, its tab
/// and filter, the machine or project it narrows to, and what they folded.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sidebar {
    /// Folded to the narrow strip.
    #[serde(default)]
    pub hidden: bool,
    /// The open tab.
    #[serde(default)]
    pub sort: Sort,
    /// Which agents it shows.
    #[serde(default)]
    pub filter: Filter,
    /// The one machine it shows, by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// The one project it shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<WorkspaceId>,
    /// Projects whose agents are folded away.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub folded_projects: BTreeSet<WorkspaceId>,
    /// Sections folded or unfolded against how they start; names of
    /// sections there are no longer, such as the old `Idle`, are dropped.
    #[serde(
        default,
        skip_serializing_if = "BTreeSet::is_empty",
        deserialize_with = "known_sections"
    )]
    pub sections: BTreeSet<Section>,
    /// Projects showing all their agents.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub expanded_projects: BTreeSet<WorkspaceId>,
    /// Projects showing their settled agents.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub open_settled: BTreeSet<WorkspaceId>,
    /// Groups of chats folded in the inbox.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub folded_groups: BTreeSet<termada_proto::GroupId>,
    /// The Archived group unfolded.
    #[serde(default)]
    pub archived_open: bool,
}

/// The sections in a saved list that are sections now.
fn known_sections<'de, D: serde::Deserializer<'de>>(
    names: D,
) -> Result<BTreeSet<Section>, D::Error> {
    let names: Vec<String> = Vec::deserialize(names)?;
    Ok(names
        .into_iter()
        .filter_map(|name| {
            Section::deserialize(serde::de::value::StringDeserializer::<D::Error>::new(name)).ok()
        })
        .collect())
}

impl Sidebar {
    /// The sidebar `view` shows.
    fn of(view: &ClientView) -> Self {
        let nav = &view.nav;
        Self {
            hidden: !view.sidebar,
            sort: nav.sort,
            filter: nav.filter,
            machine: nav.machine.clone(),
            project: nav.project,
            folded_projects: nav.collapsed.iter().copied().collect(),
            sections: nav.toggled.iter().copied().collect(),
            expanded_projects: nav.more.iter().copied().collect(),
            open_settled: nav.settled_open.iter().copied().collect(),
            folded_groups: nav.folded_groups.iter().copied().collect(),
            archived_open: nav.archived_open,
        }
    }

    /// Shows this sidebar in `view`.
    fn apply(&self, view: &mut ClientView) {
        view.show_sidebar(!self.hidden);
        let nav = &mut view.nav;
        // Recent, an order of its own before, is the inbox too.
        nav.sort = match self.sort {
            Sort::Recent => Sort::Attention,
            sort => sort,
        };
        nav.filter = self.filter;
        nav.machine = self.machine.clone();
        nav.project = self.project;
        nav.collapsed = self.folded_projects.iter().copied().collect();
        nav.toggled = self.sections.iter().copied().collect();
        nav.more = self.expanded_projects.iter().copied().collect();
        nav.settled_open = self.open_settled.iter().copied().collect();
        nav.folded_groups = self.folded_groups.iter().copied().collect();
        nav.archived_open = self.archived_open;
    }
}

/// One view found on this device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    /// Its ID.
    pub id: ViewId,
    /// What it shows.
    pub record: Record,
    /// A client shows it now.
    pub held: bool,
    /// It was showing when its client last ended without detaching.
    pub showing: bool,
}

/// Why a view could not be used.
#[derive(Debug, thiserror::Error)]
pub enum ViewError {
    /// Another client shows it.
    #[error("view {0} is showing in another window")]
    Held(ViewId),
    /// Not a view ID.
    #[error("{0:?} is not a view ID: it has 8 lowercase letters and digits")]
    BadId(String),
    /// The view's folder could not be used.
    #[error("{what} {path}: {source}")]
    Io {
        /// What was being done.
        what: &'static str,
        /// The file or folder.
        path: PathBuf,
        /// Why.
        source: io::Error,
    },
}

/// A view this client shows: its folder, locked until dropped.
#[derive(Debug)]
pub struct Claim {
    id: ViewId,
    dir: PathBuf,
    _lock: File,
}

/// Takes view `id` in `views`, making its folder if it is new.
pub fn claim(views: &Path, id: &ViewId) -> Result<Claim, ViewError> {
    let dir = views.join(id.as_str());
    let io = |what, path: &Path| {
        let path = path.to_path_buf();
        move |source| ViewError::Io { what, path, source }
    };
    fs::create_dir_all(&dir).map_err(io("cannot make the view folder", &dir))?;
    let file = dir.join(LOCK);
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&file)
        .map_err(io("cannot open the view's lock", &file))?;
    match lock.try_lock() {
        Ok(()) => Ok(Claim {
            id: id.clone(),
            dir,
            _lock: lock,
        }),
        Err(fs::TryLockError::WouldBlock) => Err(ViewError::Held(id.clone())),
        Err(fs::TryLockError::Error(e)) => Err(io("cannot lock the view", &file)(e)),
    }
}

/// Whether a client holds the view in `dir`.
fn held(dir: &Path) -> bool {
    File::options()
        .write(true)
        .open(dir.join(LOCK))
        .is_ok_and(|lock| matches!(lock.try_lock(), Err(fs::TryLockError::WouldBlock)))
}

fn read_record(dir: &Path) -> Option<Record> {
    toml::from_str(&fs::read_to_string(dir.join(RECORD)).ok()?).ok()
}

/// Every view folder in `views`, with its ID.
fn folders(views: &Path) -> Vec<(ViewId, PathBuf)> {
    let Ok(entries) = fs::read_dir(views) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|e| {
            let id = ViewId::parse(e.file_name().to_str()?).ok()?;
            Some((id, e.path()))
        })
        .collect()
}

/// Reading saved settings must never take a window's lock.
fn records(views: &Path) -> Vec<(ViewId, Record)> {
    let mut found: Vec<_> = folders(views)
        .into_iter()
        .filter_map(|(id, dir)| Some((id, read_record(&dir)?)))
        .collect();
    found.sort_by_key(|(_, r)| std::cmp::Reverse(r.shown_ms));
    found
}

/// Every view in `views` with a record, most recently shown first.
pub fn list(views: &Path) -> Vec<Listed> {
    records(views)
        .into_iter()
        .map(|(id, record)| {
            let dir = views.join(id.as_str());
            Listed {
                id,
                record,
                held: held(&dir),
                showing: dir.join(SHOWING).exists(),
            }
        })
        .collect()
}

/// Removes views in `views` that no client shows and none showed in
/// [`KEEP_FOR_MS`]; returns how many.
pub fn prune(views: &Path, now_ms: i64) -> usize {
    folders(views)
        .into_iter()
        .filter(|(id, dir)| {
            // Windows reopen together after an upgrade. Taking a fresh view's
            // lock would tell its own window that someone else is showing it.
            let expired = || {
                let shown = read_record(dir).map_or(0, |r| r.shown_ms);
                now_ms.saturating_sub(shown) > KEEP_FOR_MS
            };
            if !expired() {
                return false;
            }
            let Ok(claim) = claim(views, id) else {
                return false;
            };
            // A window may have saved the view between the check and the lock.
            expired() && claim.forget().is_ok()
        })
        .count()
}

impl Claim {
    /// The view's ID.
    pub fn id(&self) -> &ViewId {
        &self.id
    }

    /// The view's folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// What the view showed last, if it has a record.
    pub fn record(&self) -> Option<Record> {
        read_record(&self.dir)
    }

    /// Replaces the record, whole or not at all.
    pub fn save(&self, record: &Record) -> io::Result<()> {
        let text = toml::to_string(record).map_err(io::Error::other)?;
        termada_support::fs::write_private(&self.dir.join(RECORD), text.as_bytes())
    }

    /// Marks the view as showing.
    pub fn showing(&self) -> io::Result<()> {
        File::create(self.dir.join(SHOWING)).map(drop)
    }

    /// Clears the mark: the client ended on purpose.
    pub fn unshowing(&self) -> io::Result<()> {
        match fs::remove_file(self.dir.join(SHOWING)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }

    /// Deletes the view.
    pub fn forget(self) -> io::Result<()> {
        fs::remove_dir_all(&self.dir)
    }
}

/// How long after a change the record is rewritten.
const SAVE_AFTER: Duration = Duration::from_millis(250);
/// How long a start waits for the view's workspace to appear before
/// showing what there is.
const RESTORE_WAIT: Duration = Duration::from_secs(10);
/// The last screens are written at most this often while connected.
const SCREENS_EVERY: Duration = Duration::from_secs(5);

/// The view a running client shows.
#[derive(Debug)]
pub(crate) struct Shown {
    claim: Claim,
    saved: Record,
    /// The panels the record kept, until the workspace arrives to put
    /// them back in.
    panels: Vec<SavedPanel>,
    /// When the changed record is due to be written.
    due: Option<Instant>,
    /// Focus came back from the record, or the person moved first; until
    /// then the record is not rewritten.
    restored: bool,
    started: Instant,
    /// When the last screens were last considered for writing.
    screens_at: Instant,
    /// The fingerprint of the last screens written.
    screens_written: Option<u64>,
    /// The last screens being written, off the UI thread; it gives the
    /// fingerprint of what the file holds.
    screens_writing: Option<JoinHandle<io::Result<u64>>>,
    /// Quit forgets the view instead of keeping it.
    pub forget: bool,
}

/// What restoring focus came to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Restored {
    /// Still waiting for the workspace to arrive.
    Waiting,
    /// Shown, or nothing to show.
    Done,
    /// The workspace is gone.
    Gone,
}

impl Shown {
    /// Starts showing `claim`'s view: marks it showing.
    pub(crate) fn start(claim: Claim) -> (Self, io::Result<()>) {
        let marked = claim.showing();
        let saved = claim.record().unwrap_or_default();
        let shown = Self {
            restored: saved.workspace.is_none(),
            panels: saved
                .review
                .as_ref()
                .map(|r| r.panels.clone())
                .unwrap_or_default(),
            saved,
            claim,
            due: None,
            started: Instant::now(),
            screens_at: Instant::now(),
            screens_written: None,
            screens_writing: None,
            forget: false,
        };
        (shown, marked)
    }

    /// The sidebar width the window was dragged to, if it was.
    pub(crate) fn sidebar_width(&self) -> Option<u16> {
        self.saved.sidebar_width
    }

    /// Shows the sidebar, the review panels' layout choices and width as
    /// this view left them, or, for a view new on this device, as the
    /// window shown last left them.
    pub(crate) fn restore_settings(&self, view: &mut ClientView) {
        // Only missing preferences need the other windows. Read them once.
        let saved =
            std::cell::LazyCell::new(|| self.claim.dir().parent().map(records).unwrap_or_default());
        let others = || {
            saved
                .iter()
                .filter_map(|(id, r)| (id != self.claim.id()).then_some(r))
        };
        if let Some(sidebar) = self
            .saved
            .sidebar
            .as_ref()
            .or_else(|| others().find_map(|r| r.sidebar.as_ref()))
        {
            sidebar.apply(view);
        }
        let review = self
            .saved
            .review
            .as_ref()
            .or_else(|| others().find_map(|r| r.review.as_ref()));
        if let Some(review) = review {
            view.review_split = review.split;
            view.review_full = review.full;
            view.review_files_hidden = review.files_hidden;
            view.review_wrap = !review.unwrap;
            view.review_hide_whitespace = review.hide_whitespace;
            view.review_all_open = review.all_open;
            view.last_pr_merge_method = review.pr_merge_method;
        }
        view.panel_share = match &self.saved.review {
            Some(review) => review.share,
            None => others().find_map(|r| r.review.as_ref()?.share),
        };
        let agent = self
            .saved
            .agent
            .as_deref()
            .or_else(|| others().find_map(|r| r.agent.as_deref()));
        if let Some(agent) = agent.and_then(crate::action::AgentKind::named) {
            view.agent = Some(agent);
        }
        let new_worktree = self
            .saved
            .new_worktree
            .or_else(|| others().find_map(|r| r.new_worktree));
        view.new_worktree = new_worktree.unwrap_or(false);
        let tab_bar = self
            .saved
            .tab_bar
            .or_else(|| others().find_map(|r| r.tab_bar));
        view.tab_bar = tab_bar.unwrap_or(false);
    }

    /// Puts the kept review panels back, unfocused, once the record's
    /// workspace has arrived or the wait for it is over; a tab that has a
    /// panel already keeps it. The tick then asks for each shown one's
    /// changes.
    pub(crate) fn restore_panels(&mut self, view: &mut ClientView) {
        if self.panels.is_empty() {
            return;
        }
        let arrived = self
            .saved
            .workspace
            .is_some_and(|w| view.model.workspaces.contains_key(&w));
        if !arrived && self.started.elapsed() < RESTORE_WAIT {
            return;
        }
        for saved in std::mem::take(&mut self.panels) {
            if let Some(panel) = saved.panel(view) {
                view.panels.entry(saved.tab).or_insert(panel);
            }
        }
    }

    /// True when this view's window last ran another build: it was just
    /// updated. A record a window wrote without its build came from a build
    /// older than the ones that write it; a new view has shown nothing yet.
    pub(crate) fn just_updated(&self) -> bool {
        match &self.saved.build {
            Some(build) => build != termada_proto::BUILD,
            None => self.saved.workspace.is_some(),
        }
    }

    /// The person acted before focus came back: keep what they chose.
    pub(crate) fn touched(&mut self) {
        self.restored = true;
    }

    /// Shows the record's pane, tab, or workspace once `view` has it.
    pub(crate) fn restore(&mut self, view: &mut ClientView) -> Restored {
        if self.restored {
            return Restored::Done;
        }
        let r = &self.saved;
        if let Some(pane) = r.pane.filter(|p| view.model.panes.contains_key(p)) {
            view.reveal(pane);
        } else if let Some(ws) = r
            .workspace
            .filter(|w| view.model.workspaces.contains_key(w))
        {
            view.show_workspace(ws);
            if let Some(tab) = r
                .tab
                .filter(|t| view.model.tabs.get(t).is_some_and(|t| t.workspace == ws))
            {
                view.active_tab.insert(ws, tab);
            }
        } else if self.started.elapsed() < RESTORE_WAIT {
            return Restored::Waiting;
        } else {
            self.restored = true;
            return Restored::Gone;
        }
        self.restored = true;
        Restored::Done
    }

    /// Rewrites the record [`SAVE_AFTER`] after what `view` shows changed;
    /// `machine_name` names the shown workspace's machine.
    pub(crate) fn keep(&mut self, view: &ClientView, machine_name: String) -> io::Result<()> {
        // A record written before the panels are back would drop them.
        if !self.restored || !self.panels.is_empty() {
            return Ok(());
        }
        let now = Record {
            shown_ms: self.saved.shown_ms,
            ..record_of(view, &self.saved.machine, machine_name)
        };
        if now == self.saved {
            self.due = None;
            return Ok(());
        }
        let due = *self.due.get_or_insert_with(|| Instant::now() + SAVE_AFTER);
        if Instant::now() < due {
            return Ok(());
        }
        self.due = None;
        self.write(now)
    }

    /// Whether [`SCREENS_EVERY`] has passed since the last screens were
    /// last written.
    pub(crate) fn screens_due(&self) -> bool {
        self.screens_at.elapsed() >= SCREENS_EVERY
    }

    /// Writes `last` as the view's last screens, unless they are what the
    /// file already holds, on a thread of its own. A write still running
    /// skips this one; a failed one is reported here.
    pub(crate) fn keep_screens(&mut self, last: LastScreens) -> io::Result<()> {
        self.screens_at = Instant::now();
        if self
            .screens_writing
            .as_ref()
            .is_some_and(|w| !w.is_finished())
        {
            return Ok(());
        }
        self.screens_kept()?;
        let dir = self.claim.dir().to_path_buf();
        let written = self.screens_written;
        let writing = std::thread::Builder::new()
            .name("last screens".into())
            .spawn(move || last_screens::keep(&dir, last, written))?;
        self.screens_writing = Some(writing);
        Ok(())
    }

    /// Waits for the last screens being written, if any.
    fn screens_kept(&mut self) -> io::Result<()> {
        let Some(writing) = self.screens_writing.take() else {
            return Ok(());
        };
        let kept = writing
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("writing them failed")));
        self.screens_written = kept.as_ref().ok().copied();
        kept.map(drop)
    }

    /// The last screens the view's folder holds.
    pub(crate) fn last_screens(&self) -> io::Result<LastScreens> {
        last_screens::load(self.claim.dir())
    }

    /// The view's folder.
    pub(crate) fn dir(&self) -> &Path {
        self.claim.dir()
    }

    /// The view's ID.
    pub(crate) fn id(&self) -> &ViewId {
        self.claim.id()
    }

    /// When the record is next due, if a change waits.
    pub(crate) fn due(&self) -> Option<Instant> {
        self.due
    }

    fn write(&mut self, record: Record) -> io::Result<()> {
        let record = Record {
            shown_ms: crate::app::now_ms(),
            ..record
        };
        self.claim.save(&record)?;
        self.saved = record;
        Ok(())
    }

    /// The client is ending. On purpose (`deliberate`), the showing mark
    /// goes, or the whole view when it is forgotten; otherwise the mark
    /// stays so `termada restore` reopens it. The last screens' write
    /// finishes first.
    pub(crate) fn end(mut self, deliberate: bool) -> io::Result<()> {
        let screens = self.screens_kept();
        if deliberate && self.forget {
            return self.claim.forget();
        }
        if self.restored {
            let record = self.saved.clone();
            self.write(record)?;
        }
        if deliberate {
            self.claim.unshowing()?;
        }
        screens
    }
}

/// The OSC 7 sequence that reports `dir` as the working directory, so a
/// terminal that restores windows starts the shell there. The host is
/// `localhost`, which terminals take as their own without comparing names.
pub(crate) fn folder_report(dir: &Path) -> String {
    let mut path = String::new();
    for &b in &uri_path_bytes(dir) {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            path.push(char::from(b));
        } else {
            path.push_str(&format!("%{b:02X}"));
        }
    }
    format!("\x1b]7;file://localhost{path}\x07")
}

/// `dir`'s bytes as a `file:` URI's path has them.
#[cfg(unix)]
fn uri_path_bytes(dir: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    dir.as_os_str().as_bytes().to_vec()
}

/// `dir`'s bytes as a `file:` URI's path has them: `C:\\x` is `/C:/x`.
#[cfg(windows)]
fn uri_path_bytes(dir: &Path) -> Vec<u8> {
    format!("/{}", dir.to_string_lossy().replace('\\', "/")).into_bytes()
}

/// What `view` shows, as a record of a view attached to `machine`.
fn record_of(view: &ClientView, machine: &str, machine_name: String) -> Record {
    let workspace = view.workspace;
    Record {
        machine: machine.to_owned(),
        workspace,
        tab: view.tab().map(|t| t.id),
        pane: view.focused(),
        label: workspace
            .and_then(|w| view.model.workspaces.get(&w))
            .map(|w| w.label.clone())
            .unwrap_or_default(),
        machine_name,
        shown_ms: 0,
        sidebar_width: view.sidebar_width,
        build: Some(termada_proto::BUILD.to_owned()),
        sidebar: Some(Sidebar::of(view)),
        review: Some(Review::of(view)),
        agent: view.agent.map(|a| a.name().to_owned()),
        new_worktree: Some(view.new_worktree),
        tab_bar: Some(view.tab_bar),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(shown_ms: i64) -> Record {
        Record {
            machine: "local".into(),
            label: format!("ws{shown_ms}"),
            shown_ms,
            ..Default::default()
        }
    }

    #[test]
    fn ids_are_eight_base32_characters() {
        let id = ViewId::new();
        assert_eq!(ViewId::parse(id.as_str()).unwrap(), id);
        assert_ne!(ViewId::new(), id);
        assert!(ViewId::parse("ABCDEFGH").is_err());
        assert!(ViewId::parse("abc").is_err());
        assert!(ViewId::parse("../../x1").is_err());
    }

    #[test]
    fn a_view_shown_in_one_window_cannot_be_taken_by_another() {
        let views = tempfile::tempdir().unwrap();
        let id = ViewId::new();
        let first = claim(views.path(), &id).unwrap();
        assert!(matches!(claim(views.path(), &id), Err(ViewError::Held(_))));
        drop(first);
        assert!(claim(views.path(), &id).is_ok());
    }

    #[test]
    fn views_list_newest_first_with_held_and_showing() {
        let views = tempfile::tempdir().unwrap();
        let (old, new) = (ViewId::new(), ViewId::new());
        let a = claim(views.path(), &old).unwrap();
        a.save(&record(1)).unwrap();
        a.showing().unwrap();
        drop(a);
        let b = claim(views.path(), &new).unwrap();
        b.save(&record(2)).unwrap();
        let found = list(views.path());
        let summary: Vec<_> = found
            .iter()
            .map(|l| (l.id.clone(), l.record.shown_ms, l.held, l.showing))
            .collect();
        assert_eq!(summary, vec![(new, 2, true, false), (old, 1, false, true)]);
        b.unshowing().unwrap();
        b.forget().unwrap();
        assert_eq!(list(views.path()).len(), 1);
    }

    #[test]
    fn a_window_that_starts_again_keeps_its_sidebar() {
        use crate::layout::WidthClass;
        use crate::navigator::Section;
        use termada_proto::attention::{Filter, Sort};

        let views = tempfile::tempdir().unwrap();
        let id = ViewId::new();
        let mut before = ClientView::new(Default::default(), WidthClass::Docked, "h".into());
        before.nav.sort = Sort::Attention;
        before.nav.filter = Filter::Working;
        before.nav.toggled.insert(Section::Settled);
        before.nav.archived_open = true;
        before.sidebar = false;
        let window = claim(views.path(), &id).unwrap();
        window
            .save(&record_of(&before, "local", "mac".into()))
            .unwrap();

        // The window started again reads the record from the view's folder.
        let (shown, _) = Shown::start(window);
        let mut after = ClientView::new(Default::default(), WidthClass::Docked, "h".into());
        assert_eq!(after.nav.sort, Sort::Manual, "the config's order to start");
        shown.restore_settings(&mut after);
        assert_eq!(after.nav.sort, Sort::Attention);
        assert_eq!(after.nav.filter, Filter::Working);
        assert!(after.nav.toggled.contains(&Section::Settled));
        assert!(after.nav.archived_open);
        assert!(!after.sidebar);
    }

    /// Regression: a window that had opened the old Idle group, saved as
    /// `sections = ["Idle"]`, came back with the Settled shelf open.
    #[test]
    fn the_old_idle_fold_leaves_settled_folded() {
        let sidebar: Sidebar = toml::from_str("sections = [\"Idle\"]\n").unwrap();
        assert!(sidebar.sections.is_empty(), "{sidebar:?}");
    }

    #[test]
    fn a_recent_window_can_reopen_while_another_restores_its_settings() {
        use crate::layout::WidthClass;

        let views = tempfile::tempdir().unwrap();
        let id = ViewId::new();
        let now = 2 * KEEP_FOR_MS;
        claim(views.path(), &id)
            .unwrap()
            .save(&record(now))
            .unwrap();

        let other = claim(views.path(), &ViewId::new()).unwrap();
        let (shown, marked) = Shown::start(other);
        marked.unwrap();
        std::thread::scope(|scope| {
            let restoring = scope.spawn(|| {
                let mut view =
                    ClientView::new(Default::default(), WidthClass::Docked, "local".into());
                for _ in 0..128 {
                    assert_eq!(prune(views.path(), now), 0);
                    shown.restore_settings(&mut view);
                }
            });
            while !restoring.is_finished() {
                drop(claim(views.path(), &id).unwrap());
            }
        });
    }

    #[test]
    fn pruning_keeps_views_shown_now_or_lately() {
        let views = tempfile::tempdir().unwrap();
        let now = 100 * KEEP_FOR_MS;
        let ids: Vec<ViewId> = (0..3).map(|_| ViewId::new()).collect();
        let shown = [now - KEEP_FOR_MS - 1, now - KEEP_FOR_MS - 1, now - 1000];
        let mut claims: Vec<Claim> = ids
            .iter()
            .zip(shown)
            .map(|(id, at)| {
                let c = claim(views.path(), id).unwrap();
                c.save(&record(at)).unwrap();
                c
            })
            .collect();
        // The first is old but shown now; the second is old and unshown.
        claims.truncate(1);
        assert_eq!(prune(views.path(), now), 1);
        let left: Vec<ViewId> = list(views.path()).into_iter().map(|l| l.id).collect();
        assert!(left.contains(&ids[0]) && left.contains(&ids[2]), "{left:?}");
        assert_eq!(left.len(), 2);
    }
}
