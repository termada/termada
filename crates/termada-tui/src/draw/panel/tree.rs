//! The file tree beside the diff.

use super::*;

/// A row of the file list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeRow {
    /// The `also changed` heading.
    Also,
    /// A folder, heading the files in it that follow.
    Folder(PathBuf),
    /// A file, by its index in the answer, under its folder when it has
    /// one.
    File(usize),
}

impl TreeRow {
    /// The file the row shows, if it shows one.
    pub fn file(&self) -> Option<usize> {
        match self {
            Self::File(i) => Some(*i),
            Self::Also | Self::Folder(_) => None,
        }
    }
}

/// The file list's rows: each run of files in one folder under that
/// folder's name, and the files others changed under `also changed`.
pub fn tree_rows(reply: &DiffReply) -> Vec<TreeRow> {
    let mut out = Vec::new();
    let mut folder = None;
    for (i, file) in reply.view.files.iter().enumerate() {
        let first_also = file.also && (i == 0 || !reply.view.files[i - 1].also);
        if first_also {
            out.push(TreeRow::Also);
            folder = None;
        }
        let parent = file.path.parent().filter(|p| !p.as_os_str().is_empty());
        if let Some(p) = parent
            && Some(p) != folder.as_deref()
        {
            out.push(TreeRow::Folder(p.to_path_buf()));
        }
        folder = parent.map(Path::to_path_buf);
        out.push(TreeRow::File(i));
    }
    out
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
    let rows = tree_rows(reply);
    let skip = tree_skip(&rows, panel.file, area.height);
    let room = usize::from(area.width.saturating_sub(3));
    for (y, row) in (area.y..area.bottom()).zip(rows.iter().skip(skip)) {
        let line = Rect {
            y,
            height: 1,
            ..area
        };
        let i = match row {
            TreeRow::Also => {
                put(buf, line, 0, "also changed", dim());
                continue;
            }
            TreeRow::Folder(folder) => {
                let name = format!("{}/", folder.to_string_lossy());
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
