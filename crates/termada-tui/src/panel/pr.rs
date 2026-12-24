//! The review panel's PR Preview tab state: which pull request is open,
//! which sub-tab is active, scroll positions, and the timeline's feedback
//! triage checkboxes.

use std::collections::BTreeSet;
use std::path::PathBuf;

use termada_proto::{
    DiffReply, PrCheckState, PrLifecycleAction, PrMergeMethod, PullRequest, ToneSpan, TrackedPr,
};

/// The primary header state/action derived from a pull request's live GitHub status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrPrimaryControl {
    /// Already merged.
    Merged,
    /// Closed without merging.
    Closed,
    /// Has merge conflicts and cannot be merged until resolved.
    Conflicts,
    /// Draft pull request; primary action is marking ready for review.
    Ready,
    /// GitHub auto-merge is armed; primary action is disabling it.
    AutoMergeArmed(PrMergeMethod),
    /// Open and waiting on checks or rules, with repo auto-merge available.
    EnableAutoMerge,
    /// Open and blocked/pending with auto-merge unavailable; warn before merging.
    BlockedMerge,
    /// Open and ready to merge cleanly.
    Merge,
}

/// Computes the primary header state/action for `pr`.
pub fn primary_control(pr: &PullRequest) -> PrPrimaryControl {
    if pr.state == "MERGED" {
        return PrPrimaryControl::Merged;
    }
    if pr.state != "OPEN" {
        return PrPrimaryControl::Closed;
    }
    if pr.mergeable.as_deref() == Some("CONFLICTING") || pr.merge_state.as_deref() == Some("DIRTY")
    {
        return PrPrimaryControl::Conflicts;
    }
    if pr.draft {
        return PrPrimaryControl::Ready;
    }
    if let Some(method) = pr.auto_merge {
        return PrPrimaryControl::AutoMergeArmed(method);
    }
    let has_failed_checks = pr.checks.iter().any(|c| c.state == PrCheckState::Failed);
    let has_pending_checks = pr.checks.iter().any(|c| c.state == PrCheckState::Pending);
    let blocked_state = matches!(
        pr.merge_state.as_deref(),
        Some("BLOCKED" | "BEHIND" | "UNSTABLE")
    );
    let changes_requested = pr.review.as_deref() == Some("CHANGES_REQUESTED");
    if has_failed_checks || has_pending_checks || blocked_state || changes_requested {
        if pr.auto_merge_allowed {
            PrPrimaryControl::EnableAutoMerge
        } else {
            PrPrimaryControl::BlockedMerge
        }
    } else {
        PrPrimaryControl::Merge
    }
}

/// Returns the merge methods permitted by `pr`'s repository, falling back to all
/// three methods when the repository's capabilities were not reported.
pub fn allowed_methods(pr: &PullRequest) -> Vec<PrMergeMethod> {
    if pr.allowed_merge_methods.is_empty() {
        PrMergeMethod::ALL.to_vec()
    } else {
        pr.allowed_merge_methods.clone()
    }
}

/// Picks the initial merge method index inside `methods`, preferring the user's
/// last choice when permitted.
pub fn initial_method_index(
    methods: &[PrMergeMethod],
    last_selected: Option<PrMergeMethod>,
) -> usize {
    if let Some(last) = last_selected
        && let Some(pos) = methods.iter().position(|m| *m == last)
    {
        return pos;
    }
    0
}

/// Resolves the active merge method for `pr` given the user's last choice,
/// always respecting the repository's allowed merge methods.
pub fn selected_merge_method(
    pr: &PullRequest,
    last_selected: Option<PrMergeMethod>,
) -> PrMergeMethod {
    let methods = allowed_methods(pr);
    let idx = initial_method_index(&methods, last_selected);
    methods[idx]
}

/// Human-readable warning shown inside the merge chooser when a PR is not clean.
pub fn merge_warning(pr: &PullRequest) -> Option<String> {
    let mut reasons: Vec<&'static str> = Vec::new();
    if pr.checks.iter().any(|c| c.state == PrCheckState::Failed) {
        reasons.push("checks failing");
    } else if pr.checks.iter().any(|c| c.state == PrCheckState::Pending) {
        reasons.push("checks still running");
    }
    if pr.review.as_deref() == Some("CHANGES_REQUESTED") {
        reasons.push("changes requested");
    }
    if pr.merge_state.as_deref() == Some("BEHIND") {
        reasons.push("branch is behind base");
    } else if pr.merge_state.as_deref() == Some("BLOCKED") && reasons.is_empty() {
        reasons.push("blocked by branch protection or required review");
    }
    if reasons.is_empty() {
        None
    } else {
        Some(format!("Heads up: {}.", reasons.join(", ")))
    }
}

/// Sub-tabs inside the PR Preview panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PrSubTab {
    /// PR metadata (reviewers, labels) and rendered Markdown description.
    #[default]
    Summary,
    /// Checks, open review threads, conversation comments, and send-to-agent triage.
    Timeline,
    /// Unified diff of the pull request fetched via `gh pr diff`.
    Code,
}

impl PrSubTab {
    /// Every sub-tab, in display order.
    pub const ALL: [Self; 3] = [Self::Summary, Self::Timeline, Self::Code];

    /// Sub-tab display name.
    pub fn label(self) -> &'static str {
        match self {
            Self::Summary => "Summary",
            Self::Timeline => "Timeline",
            Self::Code => "Code",
        }
    }

    /// Moves `step` sub-tabs along, wrapping around.
    pub fn step(self, step: isize) -> Self {
        let at = Self::ALL.iter().position(|t| *t == self).unwrap_or(0);
        let len = Self::ALL.len().cast_signed();
        Self::ALL[(at.cast_signed() + step).rem_euclid(len).cast_unsigned()]
    }
}

/// One row in the PR Preview `Code` diff view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrCodeRow {
    File(usize),
    Note(usize),
    Hunk {
        file: usize,
        hunk: usize,
    },
    Line {
        file: usize,
        hunk: usize,
        line: usize,
    },
}

impl PrCodeRow {
    /// The file index this row belongs to.
    pub fn file(self) -> usize {
        match self {
            Self::File(f) | Self::Note(f) => f,
            Self::Hunk { file, .. } | Self::Line { file, .. } => file,
        }
    }
}

/// Maximum diff lines syntax-highlighted for one PR diff to keep large diffs instant.
const MAX_HIGHLIGHT_LINES: usize = 5_000;

/// Diff viewer state for the PR Preview `Code` sub-tab.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrCodeState {
    /// Parsed PR diff reply from `Query::PullRequestDiff`.
    pub reply: Option<DiffReply>,
    /// True while a `Query::PullRequestDiff` is in flight.
    pub loading: bool,
    /// Files folded to their heading, by path.
    pub folded: BTreeSet<PathBuf>,
    /// Files marked viewed in this PR diff, by path.
    pub viewed: BTreeSet<PathBuf>,
    /// Collapsed folders in the PR Code file tree.
    pub folded_dirs: BTreeSet<PathBuf>,
    /// Independent scroll offset of the PR Code file tree.
    pub tree_scroll: usize,
    /// Active path substring filter in the PR Code sub-tab.
    pub filter: String,
    /// True while typing into the PR Code path filter (`/`).
    pub filtering: bool,
    /// Flattened body rows built from `reply` and `folded`.
    pub rows: Vec<PrCodeRow>,
    /// Highlighted row index in `rows`.
    pub cursor: usize,
    /// First visible row index in `rows`.
    pub scroll: usize,
    /// Active file index for the file tree.
    pub file: usize,
    /// Syntax highlight spans indexed by `[file][hunk][line]`.
    tones: Vec<Vec<Vec<Vec<ToneSpan>>>>,
}

impl PrCodeState {
    /// Applies a loaded [`DiffReply`], auto-folds lockfiles/deleted/massive
    /// files on first load, highlights only unfolded files (lazily highlighting
    /// folded files when expanded), and rebuilds flattened rows.
    pub fn show(&mut self, reply: DiffReply) {
        self.loading = false;
        let first_load = self.reply.is_none();
        if first_load && reply.problem.is_none() {
            for file in &reply.view.files {
                if super::starts_folded(file, true) {
                    self.folded.insert(file.path.clone());
                }
            }
        }
        self.tones = highlight_unfolded(&reply, &self.folded);
        self.reply = Some(reply);
        self.relayout();
    }

    /// Highlights file `fi` lazily on first expansion if not yet highlighted.
    fn ensure_highlighted(&mut self, fi: usize) {
        let Some(reply) = self.reply.as_ref().filter(|r| r.problem.is_none()) else {
            return;
        };
        let Some(file) = reply.view.files.get(fi) else {
            return;
        };
        if file.binary || file.hunks.is_empty() {
            return;
        }
        if self.tones.len() < reply.view.files.len() {
            self.tones.resize_with(reply.view.files.len(), Vec::new);
        }
        if !self.tones[fi].is_empty() {
            return;
        }
        let mut budget = MAX_HIGHLIGHT_LINES;
        self.tones[fi] = highlight_file(file, &mut budget);
    }

    /// True when `file` matches the active path filter (always true when empty).
    pub fn matches_filter(&self, path: &std::path::Path) -> bool {
        if self.filter.is_empty() {
            return true;
        }
        let needle = self.filter.to_ascii_lowercase();
        path.to_string_lossy()
            .to_ascii_lowercase()
            .contains(&needle)
    }

    /// True when file `fi` is marked viewed.
    pub fn is_viewed(&self, fi: usize) -> bool {
        self.reply
            .as_ref()
            .and_then(|r| r.view.files.get(fi))
            .is_some_and(|f| self.viewed.contains(&f.path))
    }

    /// Counts `(viewed, total)` files in the loaded PR diff.
    pub fn viewed_count(&self) -> (usize, usize) {
        let Some(reply) = self.reply.as_ref().filter(|r| r.problem.is_none()) else {
            return (0, 0);
        };
        let viewed = reply
            .view
            .files
            .iter()
            .filter(|f| self.viewed.contains(&f.path))
            .count();
        (viewed, reply.view.files.len())
    }

    /// True when every visible file is currently folded.
    pub fn all_folded(&self) -> bool {
        let Some(reply) = self.reply.as_ref().filter(|r| r.problem.is_none()) else {
            return false;
        };
        let mut any = false;
        for f in &reply.view.files {
            if !self.matches_filter(&f.path) {
                continue;
            }
            any = true;
            if !self.folded.contains(&f.path) {
                return false;
            }
        }
        any
    }

    /// Syntax tones for a single diff line, or an empty slice when unavailable.
    pub fn line_tones(&self, file: usize, hunk: usize, line: usize) -> &[ToneSpan] {
        self.tones
            .get(file)
            .and_then(|f| f.get(hunk))
            .and_then(|h| h.get(line))
            .map_or(&[], Vec::as_slice)
    }

    /// Rebuilds [`Self::rows`] from [`Self::reply`], [`Self::folded`], and [`Self::filter`].
    pub fn relayout(&mut self) {
        self.rows.clear();
        if let Some(reply) = self.reply.as_ref().filter(|r| r.problem.is_none()) {
            for (fi, file) in reply.view.files.iter().enumerate() {
                if !self.matches_filter(&file.path) {
                    continue;
                }
                self.rows.push(PrCodeRow::File(fi));
                if self.folded.contains(&file.path) {
                    continue;
                }
                if file.binary || file.hunks.is_empty() {
                    self.rows.push(PrCodeRow::Note(fi));
                    continue;
                }
                for (hi, hunk) in file.hunks.iter().enumerate() {
                    self.rows.push(PrCodeRow::Hunk { file: fi, hunk: hi });
                    for li in 0..hunk.lines.len() {
                        self.rows.push(PrCodeRow::Line {
                            file: fi,
                            hunk: hi,
                            line: li,
                        });
                    }
                }
            }
        }
        let max_row = self.rows.len().saturating_sub(1);
        self.cursor = self.cursor.min(max_row);
        self.scroll = self.scroll.min(max_row);
        if let Some(row) = self.rows.get(self.cursor) {
            self.file = row.file();
        } else {
            self.file = 0;
        }
    }

    /// Folds or unfolds file `fi` and rebuilds rows.
    pub fn toggle_fold(&mut self, fi: usize) {
        let Some(path) = self
            .reply
            .as_ref()
            .and_then(|r| r.view.files.get(fi))
            .map(|f| f.path.clone())
        else {
            return;
        };
        if !self.folded.remove(&path) {
            self.folded.insert(path);
        }
        self.relayout();
        self.jump_to_file(fi);
    }

    /// Folds or unfolds file `fi` with stable viewport positioning: collapsing
    /// from the sticky header lands on its heading at the top, while toggling a
    /// visible heading keeps it at the same screen offset.
    pub fn toggle_fold_stable(&mut self, fi: usize, was_sticky: bool, screen_offset: usize) {
        let Some(path) = self
            .reply
            .as_ref()
            .and_then(|r| r.view.files.get(fi))
            .map(|f| f.path.clone())
        else {
            return;
        };
        if self.folded.remove(&path) {
            self.ensure_highlighted(fi);
        } else {
            self.folded.insert(path);
        }
        self.relayout();
        if let Some(pos) = self.rows.iter().position(|r| *r == PrCodeRow::File(fi)) {
            self.cursor = pos;
            self.file = fi;
            self.scroll = if was_sticky {
                pos
            } else {
                pos.saturating_sub(screen_offset)
            };
        }
    }

    /// Marks file `fi` viewed and folds it, or unmarks and unfolds it.
    /// Returns true when the file is now viewed.
    pub fn toggle_viewed(&mut self, fi: usize) -> bool {
        let Some(path) = self
            .reply
            .as_ref()
            .and_then(|r| r.view.files.get(fi))
            .map(|f| f.path.clone())
        else {
            return false;
        };
        let now_viewed = if self.viewed.remove(&path) {
            self.folded.remove(&path);
            self.ensure_highlighted(fi);
            false
        } else {
            self.viewed.insert(path.clone());
            self.folded.insert(path);
            true
        };
        self.relayout();
        if let Some(pos) = self.rows.iter().position(|r| *r == PrCodeRow::File(fi)) {
            self.cursor = pos;
            self.file = fi;
            self.scroll = pos;
        }
        now_viewed
    }

    /// Toggles whether `dir` is collapsed in the PR Code file tree.
    pub fn toggle_dir_fold(&mut self, dir: PathBuf) {
        if !self.folded_dirs.remove(&dir) {
            self.folded_dirs.insert(dir);
        }
    }

    /// Updates the PR Code path filter and rebuilds visible rows.
    pub fn set_filter(&mut self, filter: String) {
        self.filter = filter;
        self.tree_scroll = 0;
        self.scroll = 0;
        self.cursor = 0;
        self.relayout();
    }

    /// Folds all files when any is open, or unfolds all files (except viewed
    /// ones) when every file is folded.
    pub fn toggle_all_folds(&mut self) {
        let Some(reply) = self.reply.as_ref().filter(|r| r.problem.is_none()) else {
            return;
        };
        if reply.view.files.is_empty() {
            return;
        }
        if self.all_folded() {
            self.folded = self.viewed.clone();
            if let Some(reply) = self.reply.as_ref() {
                self.tones = highlight_unfolded(reply, &self.folded);
            }
        } else {
            self.folded = reply.view.files.iter().map(|f| f.path.clone()).collect();
        }
        let active = self.file;
        self.relayout();
        self.jump_to_file(active);
    }

    /// Unfolds file `fi` (if folded) and jumps cursor and scroll to its heading.
    pub fn unfold_and_jump(&mut self, fi: usize) {
        if let Some(path) = self
            .reply
            .as_ref()
            .and_then(|r| r.view.files.get(fi))
            .map(|f| f.path.clone())
            && self.folded.remove(&path)
        {
            self.ensure_highlighted(fi);
            self.relayout();
        }
        self.jump_to_file(fi);
    }

    /// Moves cursor to `row`, adjusting `scroll` within `page` rows.
    pub fn move_to(&mut self, row: usize, page: usize) {
        let row = row.min(self.rows.len().saturating_sub(1));
        self.cursor = row;
        if row < self.scroll {
            self.scroll = row;
        } else if row >= self.scroll + page.max(1) {
            self.scroll = row + 1 - page.max(1);
        }
        if let Some(r) = self.rows.get(row) {
            self.file = r.file();
        }
    }

    /// Moves cursor to `row` with a precomputed wrap-aware `scroll` offset.
    pub fn move_to_with_scroll(&mut self, row: usize, scroll: usize) {
        let row = row.min(self.rows.len().saturating_sub(1));
        self.cursor = row;
        self.scroll = scroll.min(row);
        if let Some(r) = self.rows.get(row) {
            self.file = r.file();
        }
    }

    /// Jumps cursor and scroll to file `fi`'s heading.
    pub fn jump_to_file(&mut self, fi: usize) {
        if let Some(pos) = self.rows.iter().position(|r| *r == PrCodeRow::File(fi)) {
            self.cursor = pos;
            self.scroll = pos;
            self.file = fi;
        }
    }
}

/// One actionable item in the PR Preview Timeline (a failing check or review comment).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedbackItem {
    /// Check, inline comment, or conversation comment.
    pub kind: FeedbackKind,
    /// Full body text sent to the agent and shown in the detail preview.
    pub body: String,
    /// When it was written (Unix milliseconds; 0 for checks).
    pub at_ms: i64,
    /// GitHub URL, when available.
    pub url: Option<String>,
    /// Whether this item is selected to send or queue.
    pub checked: bool,
}

impl FeedbackItem {
    /// True when the item is already resolved, outdated, or an automated bot summary.
    pub fn is_settled(&self) -> bool {
        match &self.kind {
            FeedbackKind::Check { .. } => false,
            FeedbackKind::Inline {
                resolved, outdated, ..
            } => *resolved || *outdated,
            FeedbackKind::Conversation { automated, .. } => *automated,
        }
    }
}

/// What kind of item is listed in [`PrTab::items`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedbackKind {
    /// A failing CI check.
    Check { name: String },
    /// An inline review comment on a file and line.
    Inline {
        author: String,
        path: PathBuf,
        line: Option<u32>,
        hunk: Vec<String>,
        resolved: bool,
        outdated: bool,
    },
    /// A PR review body or conversation comment.
    Conversation { author: String, automated: bool },
}

/// Inline confirmation drawer shown inside the PR Preview side panel (below
/// the PR header, never covering the agent's pane).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrConfirm {
    /// Confirm merging (or arming auto-merge on) the pull request.
    Merge {
        url: String,
        number: u64,
        title: String,
        head: String,
        base: String,
        head_oid: Option<String>,
        method: PrMergeMethod,
        methods: Vec<PrMergeMethod>,
        auto: bool,
        auto_allowed: bool,
        warning: Option<String>,
    },
    /// Confirm a lifecycle action (ready, draft, update branch, disable auto-merge, close, reopen).
    Action {
        url: String,
        number: u64,
        action: PrLifecycleAction,
        detail: String,
    },
    /// Confirm asking the pane's agent to resolve merge conflicts.
    ResolveConflicts {
        number: u64,
        head: String,
        base: String,
    },
}

/// State for an open PR Preview inside the review panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrTab {
    /// The GitHub Actions run looked into, over the sub-tab.
    pub(crate) checks: Option<crate::control::checks::Checks>,
    /// Canonical PR URL when inspecting a specific tracked PR; empty when
    /// inspecting the pane's branch PR.
    pub url: String,
    /// Pull request number (0 before first load if unknown).
    pub number: u64,
    /// `owner/repo` slug, parsed from the PR URL when available.
    pub repo: String,
    /// Active sub-tab.
    pub sub_tab: PrSubTab,
    /// Scroll offset in the Summary sub-tab.
    pub summary_scroll: usize,
    /// Expanded `<details>` blocks, keyed by `(stable_item_identity, block_index)`
    /// where `None` is the Summary description and `Some(id)` is a Timeline item.
    pub expanded_details: BTreeSet<(Option<String>, usize)>,
    /// Triage items built from the loaded PR's failing checks and comments.
    pub items: Vec<FeedbackItem>,
    /// Highlighted row among visible Timeline triage items.
    pub cursor: usize,
    /// When false, resolved/outdated threads and automated bot comments are hidden.
    pub show_all: bool,
    /// Vertical scroll offset for the selected Timeline item's detail preview.
    pub detail_scroll: usize,
    /// True while a PR lifecycle or merge job is running for this PR.
    pub merging: bool,
    /// Active inline confirmation drawer inside the PR side panel, if any.
    pub confirm: Option<PrConfirm>,
    /// Full PR diff state for the `Code` sub-tab.
    pub code: PrCodeState,
    /// True after the first `sync_from` so routine refreshes preserve `show_all`
    /// and per-item checkbox selections.
    initialized: bool,
}

impl PrTab {
    /// Starts inspecting a PR (empty `url` for the pane's branch PR).
    pub fn new(url: String, number: u64, repo: String, sub_tab: PrSubTab) -> Self {
        Self {
            url,
            number,
            repo,
            sub_tab,
            checks: None,
            summary_scroll: 0,
            expanded_details: BTreeSet::new(),
            items: Vec::new(),
            cursor: 0,
            show_all: false,
            detail_scroll: 0,
            merging: false,
            confirm: None,
            code: PrCodeState::default(),
            initialized: false,
        }
    }

    fn detail_scope_key(&self, scope: Option<usize>) -> Option<Option<String>> {
        match scope {
            None => Some(None),
            Some(i) => self.items.get(i).map(|item| Some(item_identity(item))),
        }
    }

    /// True when `<details>` block `block` is expanded in `scope` (`None` = Summary,
    /// `Some(item_idx)` = Timeline item `item_idx`).
    pub fn is_detail_expanded(&self, scope: Option<usize>, block: usize) -> bool {
        let Some(key) = self.detail_scope_key(scope) else {
            return false;
        };
        self.expanded_details.contains(&(key, block))
    }

    /// Toggles one `<details>` block in `scope`.
    pub fn toggle_detail(&mut self, scope: Option<usize>, block: usize) {
        let Some(key) = self.detail_scope_key(scope) else {
            return;
        };
        if !self.expanded_details.remove(&(key.clone(), block)) {
            self.expanded_details.insert((key, block));
        }
    }

    /// Expands all `<details>` blocks in `scope` if any is collapsed; otherwise
    /// collapses all of them.
    pub fn toggle_all_details(&mut self, scope: Option<usize>, count: usize) {
        if count == 0 {
            return;
        }
        let Some(key) = self.detail_scope_key(scope) else {
            return;
        };
        let all_open = (0..count).all(|b| self.expanded_details.contains(&(key.clone(), b)));
        if all_open {
            self.expanded_details.retain(|(s, _)| *s != key);
        } else {
            for b in 0..count {
                self.expanded_details.insert((key.clone(), b));
            }
        }
    }

    /// Short label for the panel tab bar (`PR #42` or `PR`).
    pub fn tab_label(&self) -> String {
        if self.number > 0 {
            format!("PR #{}", self.number)
        } else {
            "PR".to_owned()
        }
    }

    /// Updates metadata and triage items from a loaded [`PullRequest`],
    /// preserving the user's checkbox selections and highlighted item across refreshes.
    pub fn sync_from(&mut self, pr: &PullRequest) {
        self.number = pr.number;
        if let Some(tracked) = TrackedPr::from_url(&pr.url, 0) {
            if !tracked.repo.is_empty() {
                self.repo = tracked.repo;
            }
            if self.url.is_empty() {
                self.url = tracked.url;
            }
        }
        let prev_checked: std::collections::HashMap<String, bool> = self
            .items
            .iter()
            .map(|item| (item_identity(item), item.checked))
            .collect();
        let prev_current = self.current().map(item_identity);
        let mut next_items = build_items(pr);
        if self.initialized {
            for item in &mut next_items {
                if let Some(&was_checked) = prev_checked.get(&item_identity(item)) {
                    item.checked = was_checked;
                }
            }
        }
        self.items = next_items;
        if !self.initialized {
            self.show_all =
                !self.items.is_empty() && self.items.iter().all(FeedbackItem::is_settled);
            self.initialized = true;
        }
        if self
            .confirm
            .as_ref()
            .is_some_and(|confirm| !confirm_still_valid(confirm, pr))
        {
            self.confirm = None;
        }
        let visible = self.visible_indices();
        if let Some(id) = prev_current
            && let Some(pos) = visible
                .iter()
                .position(|&i| item_identity(&self.items[i]) == id)
        {
            self.cursor = pos;
        } else {
            self.cursor = self.cursor.min(visible.len().saturating_sub(1));
            self.detail_scroll = 0;
        }
    }

    /// Item index in [`Self::items`] currently highlighted by [`Self::cursor`].
    pub fn current_item_index(&self) -> Option<usize> {
        let visible = self.visible_indices();
        visible.get(self.cursor).copied()
    }

    /// Indices into [`Self::items`] currently visible under [`Self::show_all`].
    pub fn visible_indices(&self) -> Vec<usize> {
        self.items
            .iter()
            .enumerate()
            .filter(|(_, item)| self.show_all || !item.is_settled())
            .map(|(i, _)| i)
            .collect()
    }

    /// The item currently highlighted by [`Self::cursor`].
    pub fn current(&self) -> Option<&FeedbackItem> {
        let visible = self.visible_indices();
        visible.get(self.cursor).and_then(|&i| self.items.get(i))
    }

    /// Number of checked items among currently visible items.
    pub fn checked_visible_count(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.checked && (self.show_all || !item.is_settled()))
            .count()
    }

    /// Number of settled (resolved, outdated, or automated) items.
    pub fn settled_count(&self) -> usize {
        self.items.iter().filter(|item| item.is_settled()).count()
    }
}

/// Stable key for matching a [`FeedbackItem`] across PR refreshes.
fn item_identity(item: &FeedbackItem) -> String {
    if let Some(url) = &item.url {
        return url.clone();
    }
    match &item.kind {
        FeedbackKind::Check { name } => format!("check:{name}"),
        FeedbackKind::Inline {
            author, path, line, ..
        } => format!(
            "inline:{author}:{}:{:?}:{}",
            path.display(),
            line,
            item.at_ms
        ),
        FeedbackKind::Conversation { author, .. } => format!("conv:{author}:{}", item.at_ms),
    }
}

/// Builds the Timeline triage list from a PR's failing checks and comments.
pub fn build_items(pr: &PullRequest) -> Vec<FeedbackItem> {
    let checks = pr
        .checks
        .iter()
        .filter(|c| c.state == PrCheckState::Failed)
        .map(|c| FeedbackItem {
            kind: FeedbackKind::Check {
                name: c.name.clone(),
            },
            body: format!("The check {} failed.", c.name),
            at_ms: 0,
            url: c.url.clone(),
            checked: true,
        });
    let comments = pr.comments.iter().map(|c| {
        let kind = match &c.path {
            Some(path) => FeedbackKind::Inline {
                author: c.author.clone(),
                path: path.clone(),
                line: c.line,
                hunk: c.hunk.clone(),
                resolved: c.resolved,
                outdated: c.outdated,
            },
            None => FeedbackKind::Conversation {
                author: c.author.clone(),
                automated: c.automated,
            },
        };
        FeedbackItem {
            kind,
            body: c.body.clone(),
            at_ms: c.at_ms,
            url: c.url.clone(),
            checked: c.is_open(),
        }
    });
    checks.chain(comments).collect()
}

fn confirm_still_valid(confirm: &PrConfirm, pr: &PullRequest) -> bool {
    let conflicting = pr.mergeable.as_deref() == Some("CONFLICTING")
        || pr.merge_state.as_deref() == Some("DIRTY");
    match confirm {
        PrConfirm::Merge { head_oid, .. } => {
            pr.state == "OPEN" && !pr.draft && !conflicting && *head_oid == pr.head_oid
        }
        PrConfirm::Action { action, .. } => match action {
            PrLifecycleAction::Ready => pr.state == "OPEN" && pr.draft,
            PrLifecycleAction::ConvertToDraft => pr.state == "OPEN" && !pr.draft,
            PrLifecycleAction::UpdateBranch | PrLifecycleAction::Close => pr.state == "OPEN",
            PrLifecycleAction::DisableAutoMerge => pr.state == "OPEN" && pr.auto_merge.is_some(),
            PrLifecycleAction::Reopen => pr.state == "CLOSED",
        },
        PrConfirm::ResolveConflicts { .. } => pr.state == "OPEN" && conflicting,
    }
}

fn highlight_file(file: &termada_proto::DiffFile, budget: &mut usize) -> Vec<Vec<Vec<ToneSpan>>> {
    if file.binary || *budget == 0 {
        return Vec::new();
    }
    file.hunks
        .iter()
        .map(|hunk| {
            if *budget == 0 || hunk.lines.is_empty() {
                return Vec::new();
            }
            if hunk.lines.len() > *budget {
                *budget = 0;
                return Vec::new();
            }
            *budget -= hunk.lines.len();
            let mut text = String::new();
            for line in &hunk.lines {
                text.push_str(line.text.strip_suffix('\r').unwrap_or(&line.text));
                text.push('\n');
            }
            termada_review::highlight::tones(&file.path, &text)
        })
        .collect()
}

fn highlight_unfolded(
    reply: &DiffReply,
    folded: &BTreeSet<PathBuf>,
) -> Vec<Vec<Vec<Vec<ToneSpan>>>> {
    if reply.problem.is_some() {
        return Vec::new();
    }
    let mut budget = MAX_HIGHLIGHT_LINES;
    reply
        .view
        .files
        .iter()
        .map(|file| {
            if folded.contains(&file.path) {
                Vec::new()
            } else {
                highlight_file(file, &mut budget)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use termada_proto::PrCheck;

    fn open_pr() -> PullRequest {
        PullRequest {
            number: 10,
            title: "Add feature".into(),
            url: "https://github.com/acme/app/pull/10".into(),
            state: "OPEN".into(),
            base: "main".into(),
            head: "feat/x".into(),
            ..Default::default()
        }
    }

    #[test]
    fn primary_control_reflects_github_lifecycle_states() {
        let mut pr = open_pr();
        assert_eq!(primary_control(&pr), PrPrimaryControl::Merge);

        pr.draft = true;
        assert_eq!(primary_control(&pr), PrPrimaryControl::Ready);

        pr.mergeable = Some("CONFLICTING".into());
        assert_eq!(primary_control(&pr), PrPrimaryControl::Conflicts);

        pr.draft = false;
        pr.mergeable = Some("MERGEABLE".into());
        pr.auto_merge = Some(PrMergeMethod::Squash);
        assert_eq!(
            primary_control(&pr),
            PrPrimaryControl::AutoMergeArmed(PrMergeMethod::Squash)
        );

        pr.auto_merge = None;
        pr.checks.push(PrCheck {
            name: "ci".into(),
            state: PrCheckState::Pending,
            url: None,
        });
        assert_eq!(primary_control(&pr), PrPrimaryControl::BlockedMerge);
        assert!(merge_warning(&pr).unwrap().contains("checks still running"));

        pr.auto_merge_allowed = true;
        assert_eq!(primary_control(&pr), PrPrimaryControl::EnableAutoMerge);

        pr.state = "MERGED".into();
        assert_eq!(primary_control(&pr), PrPrimaryControl::Merged);

        pr.state = "CLOSED".into();
        assert_eq!(primary_control(&pr), PrPrimaryControl::Closed);
    }

    #[test]
    fn allowed_methods_respects_repo_capabilities_and_last_choice() {
        let mut pr = open_pr();
        assert_eq!(allowed_methods(&pr), PrMergeMethod::ALL.to_vec());

        pr.allowed_merge_methods = vec![PrMergeMethod::Merge, PrMergeMethod::Rebase];
        let methods = allowed_methods(&pr);
        assert_eq!(methods, vec![PrMergeMethod::Merge, PrMergeMethod::Rebase]);
        assert_eq!(
            initial_method_index(&methods, Some(PrMergeMethod::Squash)),
            0
        );
        assert_eq!(
            initial_method_index(&methods, Some(PrMergeMethod::Rebase)),
            1
        );
    }

    #[test]
    fn sync_from_preserves_checkmarks_and_updates_edited_or_resolved_comments() {
        let mut pr = open_pr();
        pr.comments.push(termada_proto::PrComment {
            author: "alice".into(),
            body: "Original text".into(),
            path: Some("src/a.rs".into()),
            line: Some(10),
            hunk: Vec::new(),
            at_ms: 100,
            url: Some("https://github.com/acme/app/pull/10#r1".into()),
            resolved: false,
            outdated: false,
            automated: false,
        });
        let mut tab = PrTab::new(
            pr.url.clone(),
            pr.number,
            "acme/app".into(),
            PrSubTab::Timeline,
        );
        tab.sync_from(&pr);
        assert!(tab.items[0].checked);
        // User unchecks item 0.
        tab.items[0].checked = false;

        // Refresh edits the comment body and adds a second comment: item 0 stays unchecked,
        // its body updates, and the new item starts checked.
        pr.comments[0].body = "Updated text".into();
        pr.comments.push(termada_proto::PrComment {
            author: "bob".into(),
            body: "Second comment".into(),
            path: None,
            line: None,
            hunk: Vec::new(),
            at_ms: 200,
            url: Some("https://github.com/acme/app/pull/10#c2".into()),
            resolved: false,
            outdated: false,
            automated: false,
        });
        tab.sync_from(&pr);
        assert_eq!(tab.items.len(), 2);
        assert_eq!(tab.items[0].body, "Updated text");
        assert!(
            !tab.items[0].checked,
            "existing unchecked selection must survive refresh"
        );
        assert!(
            tab.items[1].checked,
            "new open comment should default to checked"
        );

        // Resolving item 0 (same comment count) updates its settled status immediately.
        pr.comments[0].resolved = true;
        tab.sync_from(&pr);
        assert!(tab.items[0].is_settled());
    }

    #[test]
    fn expanded_details_follow_item_identity_and_stale_confirm_clears_on_sync() {
        let mut pr = open_pr();
        pr.head_oid = Some("aaa111".into());
        pr.comments.push(termada_proto::PrComment {
            author: "alice".into(),
            body: "<details><summary>Log</summary>info</details>".into(),
            path: None,
            line: None,
            hunk: Vec::new(),
            at_ms: 100,
            url: Some("https://github.com/acme/app/pull/10#c1".into()),
            resolved: false,
            outdated: false,
            automated: false,
        });
        let mut tab = PrTab::new(
            pr.url.clone(),
            pr.number,
            "acme/app".into(),
            PrSubTab::Timeline,
        );
        tab.sync_from(&pr);
        tab.toggle_detail(Some(0), 0);
        assert!(tab.is_detail_expanded(Some(0), 0));

        // Open a merge confirmation pinned to head_oid "aaa111".
        tab.confirm = Some(PrConfirm::Merge {
            url: pr.url.clone(),
            number: pr.number,
            title: pr.title.clone(),
            head: pr.head.clone(),
            base: pr.base.clone(),
            head_oid: Some("aaa111".into()),
            method: PrMergeMethod::Squash,
            methods: vec![PrMergeMethod::Squash],
            auto: false,
            auto_allowed: false,
            warning: None,
        });

        // A failing check prepends at index 0 (shifting alice's comment to index 1)
        // and a new push changes head_oid to "bbb222".
        pr.checks.push(PrCheck {
            name: "tests".into(),
            state: PrCheckState::Failed,
            url: None,
        });
        pr.head_oid = Some("bbb222".into());
        tab.sync_from(&pr);

        assert!(
            !tab.is_detail_expanded(Some(0), 0),
            "prepended check must not inherit comment's expanded state"
        );
        assert!(
            tab.is_detail_expanded(Some(1), 0),
            "shifted comment must keep its expanded state"
        );
        assert!(
            tab.confirm.is_none(),
            "stale merge confirm must clear when head_oid changes"
        );
    }
}
