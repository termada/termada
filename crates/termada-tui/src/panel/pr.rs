//! The review panel's PR Preview tab state: which pull request is open,
//! which sub-tab is active, scroll positions, and the timeline's feedback
//! triage checkboxes.

use std::collections::BTreeSet;
use std::path::PathBuf;

use termada_proto::{DiffReply, PrCheckState, PullRequest, TrackedPr};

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

/// Diff viewer state for the PR Preview `Code` sub-tab.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrCodeState {
    /// Parsed PR diff reply from `Query::PullRequestDiff`.
    pub reply: Option<DiffReply>,
    /// True while a `Query::PullRequestDiff` is in flight.
    pub loading: bool,
    /// Files folded to their heading, by path.
    pub folded: BTreeSet<PathBuf>,
    /// Flattened body rows built from `reply` and `folded`.
    pub rows: Vec<PrCodeRow>,
    /// Highlighted row index in `rows`.
    pub cursor: usize,
    /// First visible row index in `rows`.
    pub scroll: usize,
    /// Active file index for the file tree.
    pub file: usize,
}

impl PrCodeState {
    /// Applies a loaded [`DiffReply`] and rebuilds flattened rows.
    pub fn show(&mut self, reply: DiffReply) {
        self.loading = false;
        self.reply = Some(reply);
        self.relayout();
    }

    /// Rebuilds [`Self::rows`] from [`Self::reply`] and [`Self::folded`].
    pub fn relayout(&mut self) {
        self.rows.clear();
        if let Some(reply) = self.reply.as_ref().filter(|r| r.problem.is_none()) {
            for (fi, file) in reply.view.files.iter().enumerate() {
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

/// State for an open PR Preview inside the review panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrTab {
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
    /// Whether `<details>` blocks are expanded in Markdown rendering.
    pub expand_details: bool,
    /// Triage items built from the loaded PR's failing checks and comments.
    pub items: Vec<FeedbackItem>,
    /// Highlighted row among visible Timeline triage items.
    pub cursor: usize,
    /// When false, resolved/outdated threads and automated bot comments are hidden.
    pub show_all: bool,
    /// Vertical scroll offset for the selected Timeline item's detail preview.
    pub detail_scroll: usize,
    /// True while a `Job::PrMerge` is running for this PR.
    pub merging: bool,
    /// Full PR diff state for the `Code` sub-tab.
    pub code: PrCodeState,
    /// Signature `(url, failed_checks, comments_len)` of the last synced PR
    /// so background refreshes preserve checkbox selections when unchanged.
    synced: Option<(String, usize, usize)>,
}

impl PrTab {
    /// Starts inspecting a PR (empty `url` for the pane's branch PR).
    pub fn new(url: String, number: u64, repo: String, sub_tab: PrSubTab) -> Self {
        Self {
            url,
            number,
            repo,
            sub_tab,
            summary_scroll: 0,
            expand_details: false,
            items: Vec::new(),
            cursor: 0,
            show_all: false,
            detail_scroll: 0,
            merging: false,
            code: PrCodeState::default(),
            synced: None,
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
    /// preserving the user's checkbox selections across routine refreshes.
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
        let failed = pr
            .checks
            .iter()
            .filter(|c| c.state == PrCheckState::Failed)
            .count();
        let sig = (pr.url.clone(), failed, pr.comments.len());
        if self.synced.as_ref() == Some(&sig) {
            return;
        }
        self.synced = Some(sig);
        self.items = build_items(pr);
        self.show_all = !self.items.is_empty() && self.items.iter().all(FeedbackItem::is_settled);
        let vis_len = self.visible_indices().len();
        self.cursor = self.cursor.min(vis_len.saturating_sub(1));
        self.detail_scroll = 0;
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
