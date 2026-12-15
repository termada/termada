//! The file tree beside the diff.

use super::*;

/// A row of the file list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeRow {
    /// The `also changed` heading.
    Also,
    /// A folder, heading the files in it that follow, with the number of
    /// matching files inside it.
    Folder(PathBuf, usize),
    /// A file, by its index in the answer, under its folder when it has
    /// one.
    File(usize),
}

impl TreeRow {
    /// The file the row shows, if it shows one.
    pub fn file(&self) -> Option<usize> {
        match self {
            Self::File(i) => Some(*i),
            Self::Also | Self::Folder(..) => None,
        }
    }
}

/// The file list's rows: each run of files in one folder under that
/// folder's name, and the files others changed under `also changed`.
pub fn tree_rows(reply: &DiffReply) -> Vec<TreeRow> {
    tree_rows_filtered(reply, &std::collections::BTreeSet::new(), "")
}

/// Builds tree rows respecting collapsed folders (`folded_dirs`) and an
/// optional case-insensitive path substring `filter`.
pub fn tree_rows_filtered(
    reply: &DiffReply,
    folded_dirs: &std::collections::BTreeSet<PathBuf>,
    filter: &str,
) -> Vec<TreeRow> {
    let needle = filter.to_ascii_lowercase();
    let matches = |f: &DiffFile| {
        needle.is_empty()
            || f.path
                .to_string_lossy()
                .to_ascii_lowercase()
                .contains(&needle)
    };
    let mut dir_counts: std::collections::HashMap<PathBuf, usize> =
        std::collections::HashMap::new();
    for file in reply.view.files.iter().filter(|f| matches(f)) {
        if let Some(p) = file.path.parent().filter(|p| !p.as_os_str().is_empty()) {
            *dir_counts.entry(p.to_path_buf()).or_insert(0) += 1;
        }
    }
    let mut out = Vec::new();
    let mut folder: Option<PathBuf> = None;
    let mut seen_also = false;
    for (i, file) in reply.view.files.iter().enumerate() {
        if !matches(file) {
            continue;
        }
        if file.also && !seen_also {
            seen_also = true;
            out.push(TreeRow::Also);
            folder = None;
        }
        let parent = file.path.parent().filter(|p| !p.as_os_str().is_empty());
        if let Some(p) = parent {
            if folder.as_deref() != Some(p) {
                let count = dir_counts.get(p).copied().unwrap_or(1);
                out.push(TreeRow::Folder(p.to_path_buf(), count));
            }
            folder = Some(p.to_path_buf());
            if needle.is_empty() && folded_dirs.contains(p) {
                continue;
            }
        } else {
            folder = None;
        }
        out.push(TreeRow::File(i));
    }
    out
}

/// Splits `area` into `(optional_filter_bar, list_rect)` when `show_filter` is true.
pub fn tree_list_rect(area: Rect, show_filter: bool) -> (Option<Rect>, Rect) {
    if show_filter && area.height >= 2 {
        let bar = Rect { height: 1, ..area };
        let list = Rect {
            y: area.y + 1,
            height: area.height - 1,
            ..area
        };
        (Some(bar), list)
    } else {
        (None, area)
    }
}

/// Effective top offset of `rows` given an independent `scroll` position and
/// viewport `height`.
pub fn clamped_tree_skip(rows_len: usize, scroll: usize, height: u16) -> usize {
    scroll.min(rows_len.saturating_sub(usize::from(height)))
}

/// Tree rows scrolled off the top so `file` shows in `height` rows.
pub fn tree_skip(rows: &[TreeRow], file: usize, height: u16) -> usize {
    let at = rows
        .iter()
        .position(|r| r.file() == Some(file))
        .unwrap_or(0);
    (at + 1).saturating_sub(usize::from(height))
}

pub(in crate::draw) fn tree(
    buf: &mut Buffer,
    area: Rect,
    reply: &DiffReply,
    panel: &Panel,
    cursor: Style,
) {
    let show_filter = panel.filtering || !panel.filter.is_empty();
    let (filter_bar, list) = tree_list_rect(area, show_filter);
    if let Some(bar) = filter_bar {
        let style = if panel.filtering {
            cursor
        } else {
            Style::new().fg(Color::Cyan)
        };
        fill(buf, bar, " ", style);
        let label = if panel.filtering {
            format!("/ {}▏", panel.filter)
        } else {
            format!("/ {}", panel.filter)
        };
        let room = usize::from(bar.width.saturating_sub(2));
        put(buf, bar, 0, &truncate(&label, room), style);
        if !panel.filtering && bar.width >= 4 {
            put(buf, bar, bar.width.saturating_sub(2), "×", dim());
        }
    }
    let rows = tree_rows_filtered(reply, &panel.folded_dirs, &panel.filter);
    let skip = clamped_tree_skip(rows.len(), panel.tree_scroll, list.height);
    let room = usize::from(list.width.saturating_sub(3));
    for (y, row) in (list.y..list.bottom()).zip(rows.iter().skip(skip)) {
        let line = Rect {
            y,
            height: 1,
            ..list
        };
        let i = match row {
            TreeRow::Also => {
                put(buf, line, 0, "also changed", dim());
                continue;
            }
            TreeRow::Folder(folder, count) => {
                let folded = panel.filter.is_empty() && panel.folded_dirs.contains(folder);
                let name = if folded {
                    format!("▸ {}/ ({count})", folder.to_string_lossy())
                } else {
                    format!("{}/", folder.to_string_lossy())
                };
                put(buf, line, 0, &shorten_middle(&name, room), dim());
                continue;
            }
            TreeRow::File(i) => *i,
        };
        let file = &reply.view.files[i];
        let counts = format!("+{} −{}", file.added, file.removed);
        let counts_fit = counts.width() + 1 < room / 2;
        let path_room = if counts_fit {
            room - counts.width() - 1
        } else {
            room
        };
        let (letter, colour) = if panel.is_viewed(file) {
            ("✓", Color::Green)
        } else {
            status(file)
        };
        // A file in a folder sits under the folder's name.
        let indent = if file
            .path
            .parent()
            .is_some_and(|p| !p.as_os_str().is_empty())
        {
            2
        } else {
            0
        };
        put(buf, line, indent, letter, Style::new().fg(colour));
        // A staged mark, when the index has any, takes two columns first.
        let marked = !reply.staged.is_empty();
        let path_col = indent + if marked { 4 } else { 2 };
        let path_room = path_room.saturating_sub(usize::from(path_col - 2));
        match reply.staged.iter().find(|(p, _)| *p == file.path) {
            Some((_, Staged::All)) => {
                put(buf, line, indent + 2, "●", Style::new().fg(Color::Green))
            }
            Some((_, Staged::Part)) => {
                put(buf, line, indent + 2, "◐", Style::new().fg(Color::Yellow))
            }
            None => 0,
        };
        let mut style = if file.also { dim() } else { Style::new() };
        if i == panel.file {
            style = style.patch(cursor);
        }
        let name = file
            .path
            .file_name()
            .map_or_else(|| file.path.to_string_lossy(), |n| n.to_string_lossy());
        put(
            buf,
            line,
            path_col,
            &shorten_middle(&name, path_room),
            style,
        );
        if counts_fit {
            let col = area.width - u16::try_from(counts.width()).unwrap_or(0);
            put(buf, line, col, &counts, dim());
        }
    }
}
