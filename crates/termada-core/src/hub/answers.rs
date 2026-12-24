//! Answers one client request.

use super::*;

/// Answers `query` from a client of protocol `minor`.
pub(super) async fn answer(
    hub: &Hub,
    query: Query,
    minor: u16,
) -> Result<QueryReply, CommandError> {
    match query {
        Query::Attached => {
            let mut attached: Vec<String> = hub.attached.names().into_iter().collect();
            attached.sort();
            Ok(QueryReply::Attached(attached))
        }
        Query::Shown => Ok(QueryReply::Shown(
            hub.shown.lock().map(|shown| *shown).unwrap_or_default(),
        )),
        Query::Model => hub
            .store
            .model_at()
            .await
            .map(|(model, seq)| QueryReply::Model {
                seq,
                model: model_for(minor, model),
            })
            .map_err(|e| crate::unreadable(&e)),
        Query::Turn(id) => read_model(hub)
            .await?
            .turns
            .get(&id)
            .map(|turn| QueryReply::Turn(Box::new(turn.clone())))
            .ok_or_else(|| CommandError::Invalid {
                reason: format!("turn {id} is no longer kept; list turns again"),
            }),
        Query::PaneText { pane, scrollback } => {
            ask_text(hub, pane, |reply| PaneCmd::ReadText { scrollback, reply }).await
        }
        Query::PaneAnsi { pane, scrollback } => {
            ask_text(hub, pane, |reply| PaneCmd::ReadAnsi { scrollback, reply }).await
        }
        Query::AgentExplain { pane } => ask(hub, pane, |reply| PaneCmd::Explain { reply })
            .await?
            .map(|explain| QueryReply::Explain(Box::new(explain)))
            .ok_or_else(|| CommandError::Invalid {
                reason: format!("pane {pane} runs no agent"),
            }),
        Query::AgentHistory { pane } => {
            let model = read_model(hub).await?;
            let session = model
                .panes
                .get(&pane)
                .ok_or_else(|| CommandError::Invalid {
                    reason: format!("no pane {pane}"),
                })?
                .session;
            let events = hub
                .store
                .events_about([pane.to_string(), session.to_string()])
                .await
                .map_err(|e| crate::unreadable(&e))?;
            Ok(QueryReply::AgentHistory(crate::history::lines(&events)))
        }
        Query::PaneLink { pane, x, y } => ask(hub, pane, |reply| PaneCmd::LinkAt { x, y, reply })
            .await
            .map(QueryReply::Link),
        Query::Image { pane, image } => ask(hub, pane, |reply| PaneCmd::Image { image, reply })
            .await
            .map(QueryReply::Image),
        Query::HyperlinkAt { pane, x, y } => {
            ask_text(hub, pane, |reply| PaneCmd::HyperlinkAt { x, y, reply }).await
        }
        Query::Diff {
            pane,
            scope,
            place,
            open,
            hide_whitespace,
        } => {
            let model = read_model(hub).await?;
            let objects = hub.objects.clone();
            let bases = crate::panes::settings().review.bases;
            blocking(move || {
                crate::review::diff(
                    &model,
                    &objects,
                    &bases,
                    pane,
                    crate::review::DiffAsk {
                        scope,
                        place: place.as_deref(),
                        open: open.as_deref(),
                        hide_whitespace,
                    },
                )
            })
            .await
            .map(QueryReply::Diff)
        }
        Query::Branches { pane, place } => {
            let model = read_model(hub).await?;
            blocking(move || crate::review::branches(&model, pane, place.as_deref()))
                .await
                .map(QueryReply::Branches)
        }
        Query::Highlight {
            pane,
            scope,
            path,
            place,
        } => {
            let model = read_model(hub).await?;
            let objects = hub.objects.clone();
            let bases = crate::panes::settings().review.bases;
            blocking(move || {
                crate::review::highlight(
                    &model,
                    &objects,
                    &bases,
                    pane,
                    scope,
                    &path,
                    place.as_deref(),
                )
            })
            .await
            .map(QueryReply::Highlight)
        }
        Query::RestorePlan { turn, place } => {
            let model = read_model(hub).await?;
            let objects = hub.objects.clone();
            blocking(move || crate::review::restore_plan(&model, &objects, turn, place.as_deref()))
                .await
                .map(QueryReply::RestorePlan)
        }
        Query::Files { pane, at } => {
            let model = read_model(hub).await?;
            let objects = hub.objects.clone();
            blocking(move || crate::files::files(&model, &objects, pane, at))
                .await
                .map(QueryReply::Files)
        }
        Query::FileText { pane, at, path } => {
            let model = read_model(hub).await?;
            let objects = hub.objects.clone();
            blocking(move || crate::files::file_text(&model, &objects, pane, at, &path))
                .await
                .map(QueryReply::FileText)
        }
        Query::History { pane } => {
            let model = read_model(hub).await?;
            blocking(move || crate::files::history(&model, pane))
                .await
                .map(QueryReply::History)
        }
        Query::Processes { pane } => {
            let model = read_model(hub).await?;
            let agent = hub.panes.get(pane).and_then(|handle| handle.agent_pid());
            blocking(move || crate::processes::processes(&model, pane, agent, crate::now_ms()))
                .await
                .map(QueryReply::Processes)
        }
        Query::Branch { pane } => {
            let model = read_model(hub).await?;
            let bases = crate::panes::settings().review.bases;
            blocking(move || Ok(crate::review::branch_status(&model, &bases, pane)))
                .await
                .map(QueryReply::Branch)
        }
        Query::PullRequest { pane } => {
            let model = read_model(hub).await?;
            let snapshot = model.clone();
            let reply = blocking(move || {
                let (dir, _) = crate::review::looked_at(&model, pane, None)?;
                Ok(crate::pull_request::pull_request(
                    &dir,
                    OsStr::new("gh"),
                    GH_LIMIT,
                ))
            })
            .await?;
            refresh_tracked_pr(hub, &snapshot, pane, &reply);
            Ok(QueryReply::PullRequest(reply))
        }
        Query::PullRequestByUrl { pane, url } => {
            let model = read_model(hub).await?;
            let snapshot = model.clone();
            let reply = blocking(move || {
                let fallback_top = crate::review::looked_at(&model, pane, None)
                    .ok()
                    .map(|(dir, _)| dir);
                let mut reply = crate::pull_request::pull_request_by_url(
                    &url,
                    fallback_top,
                    OsStr::new("gh"),
                    GH_LIMIT,
                );
                if let Some(pr) = &reply.pr
                    && let Some(matched) = worktree_for_branch(&model, pane, &pr.head)
                {
                    reply.top = Some(matched);
                }
                Ok(reply)
            })
            .await?;
            refresh_tracked_pr(hub, &snapshot, pane, &reply);
            Ok(QueryReply::PullRequest(reply))
        }
        Query::PrChecks { pane, target, step } => {
            if !read_model(hub).await?.panes.contains_key(&pane) {
                return Err(CommandError::Invalid {
                    reason: "the pane has closed".into(),
                });
            }
            blocking(move || {
                crate::pull_request::checks::read(&target, step)
                    .map_err(|reason| CommandError::Invalid { reason })
            })
            .await
            .map(QueryReply::PrChecks)
        }
        Query::PullRequestDiff { pane, url } => {
            let model = read_model(hub).await?;
            blocking(move || {
                let dir = model
                    .panes
                    .get(&pane)
                    .map(|p| p.cwd.clone())
                    .unwrap_or_else(std::env::temp_dir);
                Ok(crate::pull_request::pull_request_diff(
                    &dir,
                    &url,
                    OsStr::new("gh"),
                    GH_LIMIT,
                ))
            })
            .await
            .map(QueryReply::Diff)
        }
        Query::Archived => {
            let model = read_model(hub).await?;
            let newest = model.archived_newest().into_iter().cloned().collect();
            Ok(QueryReply::Archived(newest))
        }
        Query::ArchiveFreePlan => {
            let model = read_model(hub).await?;
            blocking(move || Ok(crate::free::plan_now(&model, None)))
                .await
                .map(QueryReply::FreePlan)
        }
        Query::SearchText { query, workspace } => search_text(hub, &query, workspace).await,
        Query::Chat { pane } => {
            let model = read_model(hub).await?;
            let Some(session) = model.session_in(pane).cloned() else {
                return Ok(QueryReply::Chat(Vec::new()));
            };
            let chats = hub.chats.clone();
            let agent = hub.panes.get(pane).and_then(|handle| handle.agent_pid());
            let env = move || agent.and_then(termada_agents::environ);
            blocking(move || Ok(chats.messages(&session, env)))
                .await
                .map(QueryReply::Chat)
        }
        Query::Sessions(filter) => {
            let model = read_model(hub).await?;
            let chats = hub.chats.clone();
            blocking(move || {
                let indexing = !crate::conversations::refresh(&chats, &model);
                let (hits, more) = crate::conversations::sessions(&chats, &model, &filter);
                Ok(QueryReply::Sessions {
                    hits,
                    more,
                    indexing,
                })
            })
            .await
        }
        Query::SessionTurns { id, from, count } => {
            let model = read_model(hub).await?;
            let chats = hub.chats.clone();
            blocking(move || {
                crate::conversations::turns(&chats, &model, &id, from, count)
                    .map(QueryReply::SessionTurns)
                    .map_err(|reason| CommandError::Invalid { reason })
            })
            .await
        }
        Query::Briefing { since_ms } => {
            let model = read_model(hub).await?;
            let now = crate::now_ms();
            let since = since_ms
                .or(model.briefing_seen_ms)
                .unwrap_or(now - termada_proto::BRIEFING_DEFAULT_MS);
            let exits = hub
                .store
                .events_of_kind_since("pane.exited", since)
                .await
                .map_err(|e| CommandError::Invalid {
                    reason: format!("the daemon could not read its event log ({e})"),
                })?;
            let exits: Vec<_> = exits
                .iter()
                .filter_map(|env| match env.event {
                    Event::PaneExited { pane, .. } => Some((pane, env.at_ms)),
                    _ => None,
                })
                .collect();
            Ok(QueryReply::Briefing(termada_proto::briefing(
                &model, &exits, since, now,
            )))
        }
    }
}

/// The card previews a branch even when several chats share it. Reading
/// the card can refresh a link, but only discovery or a user can add one.
fn refresh_tracked_pr(
    hub: &Hub,
    model: &termada_proto::Model,
    pane: PaneId,
    reply: &termada_proto::PullRequestReply,
) {
    let Some(pr) = &reply.pr else {
        return;
    };
    if !model
        .session_in(pane)
        .is_some_and(|s| s.prs.iter().any(|known| known.url == pr.url))
    {
        return;
    }
    let tracked = termada_proto::TrackedPr::from_pull_request(pr, termada_proto::now_ms());
    let core = hub.core.clone();
    tokio::spawn(async move {
        let _ = core
            .submit(
                termada_proto::CommandId::new(),
                termada_proto::Command::SessionDiscoverPr {
                    pane,
                    pr: Box::new(tracked),
                },
            )
            .await
            .await;
    });
}

/// Finds a local worktree touched by `pane`'s session (or `pane.cwd`) whose
/// checked-out branch matches `head`, so Diff/comment actions target the
/// matching checkout when a PR lives outside `pane.cwd`.
fn worktree_for_branch(
    model: &termada_proto::Model,
    pane: PaneId,
    head: &str,
) -> Option<std::path::PathBuf> {
    if head.is_empty() {
        return None;
    }
    let session = model.session_in(pane)?;
    let mut turns: Vec<&termada_proto::Turn> = model
        .turns
        .values()
        .filter(|t| t.session == session.id)
        .collect();
    turns.sort_unstable_by_key(|t| std::cmp::Reverse(t.number));
    let mut seen = std::collections::HashSet::new();
    let mut candidates = Vec::new();
    for turn in turns {
        for place in &turn.places {
            if !place.top.as_os_str().is_empty() && seen.insert(place.top.clone()) {
                candidates.push(place.top.clone());
            }
        }
    }
    if let Some(p) = model.panes.get(&pane)
        && !p.cwd.as_os_str().is_empty()
        && seen.insert(p.cwd.clone())
    {
        candidates.push(p.cwd.clone());
    }
    candidates.into_iter().find(|dir| {
        dir.is_dir() && crate::pull_request::current_branch(dir).as_deref() == Some(head)
    })
}
