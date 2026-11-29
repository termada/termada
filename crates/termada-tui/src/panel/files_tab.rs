//! The panel's Files tab.

use super::*;

/// The Files tab: a listing at one place as a tree or a search, with a
/// file or the history open over it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FilesTab {
    /// Where the files are read.
    pub at: FilesAt,
    /// The daemon's last listing for `at`.
    pub reply: Option<FilesReply>,
    /// Typed text to search the paths for; empty shows the tree.
    pub search: String,
    /// True while keys type into the search.
    pub searching: bool,
    /// Show changed files only, every folder open.
    pub changed_only: bool,
    /// The folders opened in the tree.
    pub open_dirs: BTreeSet<PathBuf>,
    /// The rows shown, kept by [`FilesTab::relist`].
    pub rows: Vec<Row>,
    /// The row under the cursor.
    pub cursor: usize,
    /// The first row shown.
    pub scroll: usize,
    /// The file shown over the list.
    pub open: Option<OpenFile>,
    /// The history shown over the list.
    pub history: Option<HistoryView>,
    /// True while a listing is asked for.
    pub loading: bool,
    /// When the listing was last asked for (Unix milliseconds).
    pub asked_ms: i64,
}

impl FilesTab {
    /// The listed files after the changed-only switch, and the changed
    /// ones.
    pub(super) fn listed(&self) -> (Vec<&PathBuf>, &[PathBuf]) {
        let Some(reply) = &self.reply else {
            return (Vec::new(), &[]);
        };
        let files = reply
            .files
            .iter()
            .filter(|f| !self.changed_only || reply.changed.binary_search(f).is_ok())
            .collect();
        (files, &reply.changed)
    }

    /// True when the tree shows, not a search.
    pub(super) fn tree_shown(&self) -> bool {
        self.search.trim().is_empty()
    }

    /// Works out the rows again after the listing, the search, the open
    /// folders or the changed-only switch changed, keeping the cursor on
    /// the same path while it is still shown.
    pub fn relist(&mut self) {
        let at = self.rows.get(self.cursor).map(|r| r.path().to_path_buf());
        let (files, changed) = self.listed();
        let rows = if self.tree_shown() {
            file_tree::tree(&files, changed, &self.open_dirs, self.changed_only)
        } else {
            file_tree::search(&files, changed, &self.search)
        };
        let found = at.and_then(|at| rows.iter().position(|r| r.path() == at));
        self.cursor = found
            .unwrap_or(self.cursor)
            .min(rows.len().saturating_sub(1));
        self.scroll = self.scroll.min(self.cursor);
        self.rows = rows;
    }

    /// The files `n` and `N` step through: the search's results, else
    /// every listed file in the tree's order.
    pub fn sequence(&self) -> Vec<PathBuf> {
        if !self.tree_shown() {
            return self
                .rows
                .iter()
                .filter_map(|r| r.file().map(Path::to_path_buf))
                .collect();
        }
        file_tree::order(&self.listed().0)
    }

    /// What `z` does next, for the tree: `Some(true)` opens every folder,
    /// `Some(false)` closes them; `None` when no tree with folders to open
    /// is shown.
    pub fn opens_all(&self) -> Option<bool> {
        let listing = self.open.is_none() && self.history.is_none() && self.reply.is_some();
        (listing && self.tree_shown() && !self.changed_only).then_some(self.open_dirs.is_empty())
    }

    /// `z`: opens every folder but those of dependencies and build output,
    /// or closes them all when any is open.
    pub fn toggle_all(&mut self) {
        match self.opens_all() {
            Some(true) => self.open_dirs = file_tree::folders(&self.listed().0),
            Some(false) => self.open_dirs.clear(),
            None => return,
        }
        self.relist();
    }

    /// Puts the cursor on `path`'s row, opening the folders holding it.
    pub fn reveal(&mut self, path: &Path) {
        if self.tree_shown() {
            self.open_dirs.extend(file_tree::folders_of(path));
            self.relist();
        }
        if let Some(row) = self.rows.iter().position(|r| r.path() == path) {
            self.cursor = row;
        }
    }
}

/// A file open in the Files tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenFile {
    /// Relative to the repository's top folder.
    pub path: PathBuf,
    /// Its text, once the daemon answers.
    pub text: Option<FileText>,
    /// The line under the cursor, from 0.
    pub cursor: usize,
    /// The first line shown.
    pub scroll: usize,
    /// Its place among the files `n` and `N` step through, from 1, and
    /// how many there are.
    pub number: Option<(usize, usize)>,
}
