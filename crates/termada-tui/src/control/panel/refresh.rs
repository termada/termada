//! Fresh diffs and syntax colours arriving from jobs.

use super::*;

/// A diff answer: shown when the panel still shows that pane and scope,
/// dropped otherwise. A branch answer that finds no base says so in the
/// panel, with how to pick one; nothing opens by itself.
pub(in crate::control) fn on_diff(
    view: &mut ClientView,
    (pane, scope, place): (PaneId, DiffScope, Option<PathBuf>),
    result: Result<QueryReply, CommandError>,
) -> Vec<Effect> {
    let now = view.now_ms;
    let Some(panel) = view
        .panels
        .values_mut()
        .find(|p| p.pane == pane && p.scope == scope && p.place == place)
    else {
        return Vec::new();
    };
    panel.took_ms = now - panel.asked_ms;
    match result {
        Ok(QueryReply::Diff(reply)) => {
            panel.show(reply);
            panel.last_error = None;
            let mut effects = ask_lines(view);
            effects.extend(ask_tones(view));
            return effects;
        }
        Ok(other) => {
            panel.loading = false;
            refreshed(view, pane, Some(format!("unexpected answer: {other:?}")));
        }
        Err(e) => {
            panel.loading = false;
            refreshed(view, pane, Some(e.to_string()));
        }
    }
    Vec::new()
}

/// Notes how a refresh of `pane`'s panel went: an error is shown once,
/// and only while that panel is the one on screen, and not again while
/// each refresh fails the same way; a success forgets it.
pub(in crate::control) fn refreshed(view: &mut ClientView, pane: PaneId, error: Option<String>) {
    let shown = view.panel().is_some_and(|p| p.pane == pane);
    let Some(panel) = view.panels.values_mut().find(|p| p.pane == pane) else {
        return;
    };
    match error {
        Some(e) if panel.last_error.as_ref() != Some(&e) => {
            panel.last_error = Some(e.clone());
            if shown {
                view.message = Some(e);
            }
        }
        Some(_) => {}
        None => panel.last_error = None,
    }
}

/// Colours the code near the top of the body shown: a pull request's here,
/// the worktree's by asking the daemon, which can read the whole files.
pub(in crate::control) fn colour(view: &mut ClientView) -> Vec<Effect> {
    match view.panel_mut() {
        Some(panel) if panel.tab == PanelTab::PullRequest => {
            if let Some(tab) = &mut panel.pr {
                tab.code.colour_near();
            }
            Vec::new()
        }
        _ => ask_tones(view),
    }
}

/// Asks for the tones of each text file with a row near the top of the
/// body that has none and no question out (colour arrives after the
/// plain view).
pub(in crate::control) fn ask_tones(view: &mut ClientView) -> Vec<Effect> {
    let Some(panel) = view.panel_mut() else {
        return Vec::new();
    };
    let Some(reply) = panel.reply.as_ref().filter(|r| r.problem.is_none()) else {
        return Vec::new();
    };
    // Only files showing lines; a folded file shows its heading alone.
    let mut files: Vec<usize> = panel
        .rows
        .iter()
        .skip(panel.scroll.min(panel.cursor))
        .take(ASK_ROWS)
        .filter(|r| {
            matches!(
                r,
                PanelRow::Hunk { .. }
                    | PanelRow::Line { .. }
                    | PanelRow::Pair { .. }
                    | PanelRow::Context { .. }
            )
        })
        .map(|r| r.file())
        .collect();
    files.dedup();
    let (pane, scope, place) = (panel.pane, panel.scope, shown_top(panel));
    let mut out = Vec::new();
    for file in files.into_iter().filter_map(|f| reply.view.files.get(f)) {
        if file.binary {
            continue;
        }
        if panel.tones.get(&file.path).is_some() {
            panel.tones.touch(&file.path);
            continue;
        }
        if panel.asked.insert(file.path.clone()) {
            let path = file.path.clone();
            out.push(Effect::Query(
                Query::Highlight {
                    pane,
                    scope,
                    path: path.clone(),
                    place: place.clone(),
                },
                QueryFor::Highlight {
                    pane,
                    scope,
                    path,
                    file: fingerprint(file),
                },
            ));
        }
    }
    out
}

/// A file's tones arrived: kept when the panel still shows that pane and
/// scope and the file's diff is unchanged since the question; otherwise
/// dropped, and asked again if the file is still on screen. A failure
/// leaves the file plain rather than asking forever.
pub(in crate::control) fn on_highlight(
    view: &mut ClientView,
    (pane, scope): (PaneId, DiffScope),
    path: PathBuf,
    asked: u64,
    result: Result<QueryReply, CommandError>,
) -> Vec<Effect> {
    let Some(panel) = view.panel_on(pane).filter(|p| p.scope == scope) else {
        return Vec::new();
    };
    panel.asked.remove(&path);
    let now = panel
        .reply
        .as_ref()
        .and_then(|r| r.view.files.iter().find(|f| f.path == path))
        .map(fingerprint);
    match result {
        Ok(QueryReply::Highlight(tones)) if now == Some(asked) => {
            panel.tones.insert(path, trim(tones));
        }
        Ok(QueryReply::Highlight(_)) => {}
        Ok(other) => {
            panel.tones.insert(path, FileTones::default());
            view.message = Some(format!("unexpected answer: {other:?}"));
        }
        Err(e) => {
            panel.tones.insert(path, FileTones::default());
            view.message = Some(e.to_string());
        }
    }
    ask_tones(view)
}

/// A side without a single span is stored empty, so the panel draws that
/// side as it does without tones (an unknown file keeps its red and green
/// text) and the cache holds nothing for it.
pub(in crate::control) fn trim(tones: FileTones) -> FileTones {
    let side = |lines: Vec<Vec<termada_proto::ToneSpan>>| {
        if lines.iter().all(Vec::is_empty) {
            Vec::new()
        } else {
            lines
        }
    };
    FileTones {
        old: side(tones.old),
        new: side(tones.new),
        new_text: tones.new_text,
    }
}
