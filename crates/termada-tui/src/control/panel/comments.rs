//! Comments on diff lines.

use super::*;

/// Each panel's session's comments, from the model.
pub(in crate::control) fn refresh_comments(view: &mut ClientView) {
    for panel in view.panels.values_mut() {
        let comments = view
            .model
            .session_in(panel.pane)
            .map(|s| view.model.comments_of(s.id).into_iter().cloned().collect())
            .unwrap_or_default();
        panel.set_comments(comments);
    }
}

/// What `c` writes on: the comment under the cursor; else the selected
/// lines of the cursor's file (on the new side unless every one is a
/// removed line); else, with no lines, the whole file.
pub(in crate::control) fn comment_target(view: &ClientView) -> Option<CommentTarget> {
    let panel = view.panel()?;
    let reply = panel.reply.as_ref()?;
    let row = *panel.rows.get(panel.cursor)?;
    if let PanelRow::Comment { comment, .. } = row {
        return Some(CommentTarget::Edit(comment));
    }
    let session = view.model.session_in(panel.pane)?.id;
    let file = reply.view.files.get(row.file())?;
    let (from, to) = match panel.anchor {
        Some(a) => (a.min(panel.cursor), a.max(panel.cursor)),
        None => (panel.cursor, panel.cursor),
    };
    let chosen: Vec<&DiffLine> = panel.rows[from..=to]
        .iter()
        .filter(|r| r.file() == row.file())
        .flat_map(|r| row_lines(file, *r))
        .collect();
    let removed_only = chosen.iter().all(|l| l.kind == LineKind::Removed);
    let numbers: Vec<u32> = chosen
        .iter()
        .filter_map(|l| if removed_only { l.old } else { l.new })
        .collect();
    let lines = match (numbers.iter().min(), numbers.iter().max()) {
        (Some(&start), Some(&end)) => Some(LineRange {
            side: if removed_only {
                DiffSide::Old
            } else {
                DiffSide::New
            },
            start,
            end,
        }),
        _ => None,
    };
    let excerpt = if lines.is_some() {
        chosen.iter().map(|l| l.quoted()).collect()
    } else {
        Vec::new()
    };
    Some(CommentTarget::New {
        session,
        scope: panel.scope,
        top: reply.top.clone()?,
        path: file.path.clone(),
        lines,
        excerpt,
    })
}

/// The diff lines a row shows: a pair's context line once.
pub(in crate::control) fn row_lines(file: &DiffFile, row: PanelRow) -> Vec<&DiffLine> {
    match row {
        PanelRow::Line { hunk, line, .. } => vec![&file.hunks[hunk].lines[line]],
        PanelRow::Pair { hunk, old, new, .. } => {
            let mut at: Vec<usize> = old.into_iter().chain(new).collect();
            at.dedup();
            at.into_iter().map(|i| &file.hunks[hunk].lines[i]).collect()
        }
        _ => Vec::new(),
    }
}

/// Typing a comment: characters append, Backspace deletes, alt+enter starts
/// a new line, Enter saves (empty text saves nothing), Esc cancels.
pub(in crate::control) fn comment_key(
    view: &mut ClientView,
    target: CommentTarget,
    mut text: String,
    key: &KeyInput,
) -> Vec<Effect> {
    if key.kind == KeyKind::Release {
        view.overlay = Some(Overlay::Comment { target, text });
        return Vec::new();
    }
    match key.code {
        KeyCode::Esc => {
            view.overlay = None;
            return Vec::new();
        }
        KeyCode::Enter if key.mods.contains(Mods::ALT) => text.push('\n'),
        KeyCode::Enter => {
            view.overlay = None;
            if let Some(panel) = view.panel_mut() {
                panel.anchor = None;
            }
            if text.trim().is_empty() {
                return Vec::new();
            }
            let command = match target {
                CommentTarget::New {
                    session,
                    scope,
                    top,
                    path,
                    lines,
                    excerpt,
                } => Command::CommentAdd {
                    session,
                    scope,
                    top,
                    path,
                    lines,
                    excerpt,
                    text,
                },
                CommentTarget::Edit(comment) => Command::CommentEdit { comment, text },
            };
            return vec![Effect::Command(command, After::Nothing)];
        }
        KeyCode::Backspace => {
            text.pop();
        }
        KeyCode::Tab => text.push('\t'),
        KeyCode::Char(c) if !key.mods.contains(Mods::CTRL) => text.push(c),
        _ => {}
    }
    view.overlay = Some(Overlay::Comment { target, text });
    Vec::new()
}

/// The comment note for the panel's footer: how many are queued, and what
/// is on its way.
pub fn comment_note(panel: &Panel) -> Option<String> {
    let count =
        |status: CommentStatus| panel.comments.iter().filter(|c| c.status == status).count();
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    let mut parts = Vec::new();
    let queued = count(CommentStatus::Queued);
    if queued > 0 {
        parts.push(format!("{queued} comment{} · S send", plural(queued)));
    }
    let sending = count(CommentStatus::Sending);
    if sending > 0 {
        parts.push(format!("{sending} sending when the agent is idle"));
    }
    let sent = count(CommentStatus::Sent);
    if sent > 0 {
        parts.push(format!("{sent} sent, waiting for the agent"));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}
