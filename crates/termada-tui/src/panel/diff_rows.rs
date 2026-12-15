//! Builds the diff's rows and folds.

use super::*;

/// The unchanged lines between a hunk and the one before it, or the
/// file's start: `count` lines from `old` in the old file and `new` in the
/// new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gap {
    /// The first line's number in the old file.
    pub old: u32,
    /// The first line's number in the new file.
    pub new: u32,
    /// How many lines.
    pub count: u32,
}

/// What [`Panel::opened_gaps`] holds for the gap above hunk `hunk` of
/// `file`: its path and the hunk's first new line, so it stays open
/// across refreshes until the lines above the hunk move.
pub(super) fn gap_key(file: &DiffFile, hunk: usize) -> Option<(PathBuf, u32)> {
    gap_above(file, hunk)?;
    let first = file.hunks[hunk].lines.iter().find_map(|l| l.new)?;
    Some((file.path.clone(), first))
}

/// The gap above hunk `hunk` of `file`; none for a hunk with no old or no
/// new lines, as in an added or deleted file.
pub fn gap_above(file: &DiffFile, hunk: usize) -> Option<Gap> {
    let h = file.hunks.get(hunk)?;
    let old_first = h.lines.iter().find_map(|l| l.old)?;
    let new_first = h.lines.iter().find_map(|l| l.new)?;
    let old_before = hunk
        .checked_sub(1)
        .and_then(|p| file.hunks[p].lines.iter().rev().find_map(|l| l.old))
        .unwrap_or(0);
    let count = old_first.saturating_sub(old_before + 1);
    (count > 0).then(|| Gap {
        old: old_first - count,
        new: new_first.saturating_sub(count),
        count,
    })
}

/// True for a file shown folded until it is unfolded: every file unless
/// `all_open`, and even then a deleted file, a lock file, or a massive diff
/// (> 400 changed lines) so one generated/snapshot file never hijacks scrolling.
pub fn starts_folded(file: &DiffFile, all_open: bool) -> bool {
    const LOCKS: [&str; 10] = [
        "Cargo.lock",
        "package-lock.json",
        "npm-shrinkwrap.json",
        "pnpm-lock.yaml",
        "yarn.lock",
        "bun.lock",
        "go.sum",
        "poetry.lock",
        "uv.lock",
        "Gemfile.lock",
    ];
    const HUGE_DIFF_LINES: u32 = 400;
    !all_open
        || file.status == FileStatus::Deleted
        || file.added.saturating_add(file.removed) > HUGE_DIFF_LINES
        || file
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| LOCKS.contains(&n))
}

/// The body's rows for `reply` laid out in `mode`: each file's heading,
/// then a note for a binary file, or each hunk's heading and its lines.
/// Each of `comments` on `reply`'s worktree follows the line its range ends
/// on, or its file's heading for a whole-file comment or a line no longer in
/// the diff; comments on files not in the diff are left out.
pub fn rows(reply: &DiffReply, mode: DiffMode, comments: &[Comment]) -> Vec<PanelRow> {
    let base = diff_rows(reply, mode);
    let mut after: Vec<Vec<CommentId>> = vec![Vec::new(); base.len()];
    for c in comments
        .iter()
        .filter(|c| reply.top.as_ref() == Some(&c.top))
    {
        let heading = base
            .iter()
            .position(|r| matches!(r, PanelRow::File(f) if reply.view.files[*f].path == c.path));
        let Some(heading) = heading else { continue };
        let line = c.lines.and_then(|range| {
            base.iter()
                .enumerate()
                .skip(heading)
                .take_while(|(i, r)| *i == heading || !matches!(r, PanelRow::File(_)))
                .find(|(_, r)| ends_on(reply, **r, range.side, range.end))
                .map(|(i, _)| i)
        });
        after[line.unwrap_or(heading)].push(c.id);
    }
    let mut out = Vec::with_capacity(base.len() + comments.len());
    for (row, ids) in base.into_iter().zip(after) {
        out.push(row);
        out.extend(ids.into_iter().map(|comment| PanelRow::Comment {
            file: row.file(),
            comment,
        }));
    }
    out
}

/// Whether `row` shows line `n` of `side`.
pub(super) fn ends_on(reply: &DiffReply, row: PanelRow, side: DiffSide, n: u32) -> bool {
    let number = |file: usize, hunk: usize, line: usize| {
        let l = &reply.view.files[file].hunks[hunk].lines[line];
        match side {
            DiffSide::Old => l.old,
            DiffSide::New => l.new,
        }
    };
    match row {
        PanelRow::Line { file, hunk, line } => number(file, hunk, line) == Some(n),
        PanelRow::Pair {
            file,
            hunk,
            old,
            new,
        } => {
            let at = match side {
                DiffSide::Old => old,
                DiffSide::New => new,
            };
            at.is_some_and(|line| number(file, hunk, line) == Some(n))
        }
        _ => false,
    }
}

/// The row of `rows` that shows what `was` showed: one holding the same
/// line, else its hunk's heading, else its file's.
pub fn same_place(rows: &[PanelRow], was: PanelRow) -> Option<usize> {
    // Headings, comments and lines shown between hunks are the same row in
    // both layouts.
    if let Some(row) = rows.iter().position(|r| *r == was) {
        return Some(row);
    }
    let lines = |row: &PanelRow| match *row {
        PanelRow::Line { file, hunk, line } => Some((file, hunk, [Some(line), None])),
        PanelRow::Pair {
            file,
            hunk,
            old,
            new,
        } => Some((file, hunk, [old, new])),
        _ => None,
    };
    if let Some((file, hunk, shown)) = lines(&was) {
        let same = |row: &PanelRow| {
            lines(row).is_some_and(|(f, h, has)| {
                f == file && h == hunk && shown.iter().flatten().any(|l| has.contains(&Some(*l)))
            })
        };
        if let Some(row) = rows.iter().position(same) {
            return Some(row);
        }
        if let Some(row) = rows
            .iter()
            .position(|r| *r == PanelRow::Hunk { file, hunk })
        {
            return Some(row);
        }
    }
    rows.iter().position(|r| *r == PanelRow::File(was.file()))
}

/// `row` moved to file `file`, for the same file in another answer.
pub(super) fn in_file(row: PanelRow, file: usize) -> PanelRow {
    match row {
        PanelRow::File(_) => PanelRow::File(file),
        PanelRow::Note(_) => PanelRow::Note(file),
        PanelRow::Hunk { hunk, .. } => PanelRow::Hunk { file, hunk },
        PanelRow::Line { hunk, line, .. } => PanelRow::Line { file, hunk, line },
        PanelRow::Pair { hunk, old, new, .. } => PanelRow::Pair {
            file,
            hunk,
            old,
            new,
        },
        PanelRow::Context { old, new, .. } => PanelRow::Context { file, old, new },
        PanelRow::Comment { comment, .. } => PanelRow::Comment { file, comment },
    }
}

/// Gives each file of `reply` whose lines were not sent this time the
/// lines `old` had for it, while its blob IDs show the same diff.
pub(super) fn keep_lines(reply: &mut DiffReply, old: &DiffReply) {
    let had: HashMap<(&Path, &str), &DiffFile> = old
        .view
        .files
        .iter()
        .filter(|f| !f.id.is_empty() && f.withheld.is_none())
        .map(|f| ((f.path.as_path(), f.id.as_str()), f))
        .collect();
    for file in &mut reply.view.files {
        if file.withheld == Some(Withheld::NotSent)
            && let Some(was) = had.get(&(file.path.as_path(), file.id.as_str()))
        {
            file.hunks.clone_from(&was.hunks);
            file.withheld = None;
        }
    }
}

/// The open files whose lines the panel wants and does not hold, most
/// wanted first: the cursor's, then those not yet sent that show among
/// the `page` rows from the top shown, then the rest from the top shown
/// on, then those above it.
pub fn wanted(panel: &Panel, page: usize) -> Vec<PathBuf> {
    let Some(reply) = &panel.reply else {
        return Vec::new();
    };
    let files = &reply.view.files;
    let file_at = |row: usize| panel.rows.get(row).map(|r| r.file());
    let top = file_at(panel.scroll).unwrap_or(0);
    let cursor = file_at(panel.cursor).and_then(|f| files.get(f));
    let shown = panel
        .rows
        .iter()
        .skip(panel.scroll)
        .take(page)
        .filter_map(|r| match r {
            PanelRow::Note(f) => files.get(*f),
            _ => None,
        })
        .filter(|f| f.withheld == Some(Withheld::NotSent));
    let mut out: Vec<PathBuf> = Vec::new();
    let all = cursor
        .into_iter()
        .chain(shown)
        .chain(files.iter().skip(top))
        .chain(files.iter().take(top));
    // Lines held for a file's blob IDs stay right while the IDs do, and
    // the answer's listing says when they change.
    let held = |f: &DiffFile| f.withheld.is_none() && !f.id.is_empty();
    for file in all.filter(|f| !f.binary && !held(f) && !panel.is_folded(f)) {
        if !out.contains(&file.path) {
            out.push(file.path.clone());
        }
    }
    out
}

pub(super) fn diff_rows(reply: &DiffReply, mode: DiffMode) -> Vec<PanelRow> {
    let mut out = Vec::new();
    for (f, file) in reply.view.files.iter().enumerate() {
        out.push(PanelRow::File(f));
        if file.binary || file.withheld.is_some() {
            out.push(PanelRow::Note(f));
            continue;
        }
        for (h, hunk) in file.hunks.iter().enumerate() {
            out.push(PanelRow::Hunk { file: f, hunk: h });
            match mode {
                DiffMode::Unified => out.extend((0..hunk.lines.len()).map(|line| PanelRow::Line {
                    file: f,
                    hunk: h,
                    line,
                })),
                DiffMode::SideBySide => pair(&mut out, f, h, &hunk.lines),
            }
        }
    }
    out
}

/// Side-by-side rows for one hunk: a context line on both sides, and each
/// run of removed lines beside the run of added lines that follows it.
pub(super) fn pair(
    out: &mut Vec<PanelRow>,
    file: usize,
    hunk: usize,
    lines: &[termada_proto::DiffLine],
) {
    let row = |old, new| PanelRow::Pair {
        file,
        hunk,
        old,
        new,
    };
    let mut i = 0;
    while i < lines.len() {
        if lines[i].kind == LineKind::Context {
            out.push(row(Some(i), Some(i)));
            i += 1;
            continue;
        }
        let run = |from: usize, kind: LineKind| {
            from + lines[from..].iter().take_while(|l| l.kind == kind).count()
        };
        let removed_end = run(i, LineKind::Removed);
        let added_end = run(removed_end, LineKind::Added);
        let removed = i..removed_end;
        let added = removed_end..added_end;
        for k in 0..removed.len().max(added.len()) {
            let old = (k < removed.len()).then(|| removed.start + k);
            let new = (k < added.len()).then(|| added.start + k);
            out.push(row(old, new));
        }
        i = added_end;
    }
}
