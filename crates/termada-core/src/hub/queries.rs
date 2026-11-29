//! Read-only requests answered off the core thread.

use super::*;

/// The model as the store has it.
pub(super) async fn read_model(hub: &Hub) -> Result<Arc<termada_proto::Model>, CommandError> {
    hub.store.model().await.map_err(|e| crate::unreadable(&e))
}

/// Runs git, file, port and chat work off the async threads, as
/// [`crate::blocking`] does, for answers that end in a [`CommandError`].
pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, CommandError> + Send + 'static,
) -> Result<T, CommandError> {
    crate::blocking(move || Ok(work()))
        .await
        .map_err(|reason| CommandError::Invalid { reason })?
}

/// Most lines one pane gives a search.
pub(super) const SEARCH_PER_PANE: usize = 100;

/// Most lines one search answers with.
pub(super) const SEARCH_MAX: usize = 1000;

/// The lines of running panes' text, history included, that hold `query`:
/// the panes of `workspace`, or all, in sidebar order.
pub(super) async fn search_text(
    hub: &Hub,
    query: &str,
    workspace: Option<WorkspaceId>,
) -> Result<QueryReply, CommandError> {
    if query.is_empty() {
        return Err(CommandError::Invalid {
            reason: "give text to search for".into(),
        });
    }
    let model = read_model(hub).await?;
    if let Some(ws) = workspace
        && !model.workspaces.contains_key(&ws)
    {
        return Err(CommandError::not_found("workspace", ws));
    }
    let panes: Vec<PaneId> = model
        .workspace_order
        .iter()
        .filter(|w| workspace.is_none_or(|only| only == **w))
        .filter_map(|w| model.workspaces.get(w))
        .flat_map(|ws| &ws.tabs)
        .filter_map(|t| model.tabs.get(t))
        .flat_map(|t| t.layout.panes())
        .collect();
    let mut matches = Vec::new();
    let mut more = false;
    for pane in panes {
        if hub.panes.get(pane).is_none() {
            continue;
        }
        let read = |reply| PaneCmd::ReadText {
            scrollback: u32::MAX,
            reply,
        };
        // A pane that ends meanwhile is left out.
        let Ok(QueryReply::Text(text)) = ask_text(hub, pane, read).await else {
            continue;
        };
        let (found, cut) = termada_proto::find_lines(pane, &text, query, SEARCH_PER_PANE);
        more |= cut;
        matches.extend(found);
        if matches.len() > SEARCH_MAX {
            matches.truncate(SEARCH_MAX);
            more = true;
            break;
        }
    }
    Ok(QueryReply::Found { matches, more })
}

/// Asks a pane's thread for text, waiting up to 2 s for the answer.
pub(super) async fn ask_text(
    hub: &Hub,
    pane: PaneId,
    make: impl FnOnce(tokio::sync::oneshot::Sender<String>) -> PaneCmd,
) -> Result<QueryReply, CommandError> {
    ask(hub, pane, make).await.map(QueryReply::Text)
}

/// Asks the pane's thread with the command `make` builds, and waits up to
/// 2 s for its answer.
pub(super) async fn ask<T>(
    hub: &Hub,
    pane: PaneId,
    make: impl FnOnce(tokio::sync::oneshot::Sender<T>) -> PaneCmd,
) -> Result<T, CommandError> {
    let handle = running_pane(hub, pane).await?;
    let (reply, answer) = tokio::sync::oneshot::channel();
    if !handle.send(make(reply)) {
        return Err(CommandError::PaneExited);
    }
    match tokio::time::timeout(crate::pane_actor::ANSWER_WAIT, answer).await {
        Ok(Ok(answer)) => Ok(answer),
        Ok(Err(_)) => Err(CommandError::PaneExited),
        Err(_) => Err(CommandError::Invalid {
            reason: format!("pane {pane} did not answer; run `termada doctor`"),
        }),
    }
}

/// The pane's thread, waiting up to 2 s for a pane that is still starting.
pub(super) async fn running_pane(hub: &Hub, pane: PaneId) -> Result<PaneHandle, CommandError> {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        if let Some(handle) = hub.panes.get(pane) {
            return Ok(handle);
        }
        let model = hub.store.model().await.map_err(|e| crate::unreadable(&e))?;
        match model.panes.get(&pane).map(|p| &p.status) {
            None => return Err(CommandError::not_found("pane", pane)),
            Some(PaneStatus::Exited { .. }) => return Err(CommandError::PaneExited),
            Some(_) if tokio::time::Instant::now() >= deadline => {
                return Err(CommandError::Invalid {
                    reason: format!("pane {pane} has not started; see `termada doctor`"),
                });
            }
            Some(_) => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
        }
    }
}
