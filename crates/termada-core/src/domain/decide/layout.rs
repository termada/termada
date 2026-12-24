//! Commands on the window's shape: workspaces, tabs and panes.

use crate::domain::*;

/// Decides a command `decide_command` routes here.
pub(in crate::domain) fn decide(
    model: &Model,
    command: &Command,
    now_ms: i64,
) -> Result<Decision, CommandError> {
    match command {
        Command::WorkspaceNew { label, cwd, argv } => {
            new_workspace(model, label.as_ref(), cwd, argv, now_ms)
        }
        Command::WorkspaceImport { label, cwd, tabs } => {
            import_workspace(model, label, cwd, tabs, now_ms)
        }
        Command::WorkspaceTokens { id, tokens, ttl_ms } => {
            let kept = &workspace(model, *id)?.tokens;
            let patch = termada_proto::token_patch(tokens.clone()).map_err(invalid)?;
            let expires_ms = termada_proto::token_expiry(now_ms, *ttl_ms).map_err(invalid)?;
            let tokens = termada_proto::patched_tokens(kept, &patch, expires_ms, now_ms)
                .ok_or_else(|| {
                    invalid(format!(
                        "a workspace keeps at most {} metadata tokens",
                        termada_proto::TOKENS_KEPT
                    ))
                })?;
            let changed = tokens != *kept;
            Ok(done(
                changed
                    .then_some(Event::WorkspaceTokens { id: *id, tokens })
                    .into_iter()
                    .collect(),
            ))
        }
        Command::WorkspaceRename { id, label } => {
            workspace(model, *id)?;
            let label = non_empty(label, "workspace name")?;
            Ok(done(vec![Event::WorkspaceRenamed { id: *id, label }]))
        }
        Command::WorkspaceClose { id } => {
            let ws = workspace(model, *id)?;
            let mut events = Vec::new();
            for tab in &ws.tabs {
                events.extend(close_tab_events(model, *tab));
            }
            events.push(Event::WorkspaceClosed { id: *id });
            Ok(done(events))
        }
        Command::TabNew {
            workspace: ws_id,
            cwd,
            argv,
            label,
        } => {
            let ws = workspace(model, *ws_id)?;
            let cwd = cwd.clone().unwrap_or_else(|| ws.cwd.clone());
            let mut new = new_tab(*ws_id, &cwd, argv, now_ms);
            new.tab.label = optional_label(label);
            let reply = ReplyBody::Tab {
                tab: new.tab.id,
                pane: new.pane.id,
            };
            Ok(decision(reply, new.events()))
        }
        Command::TabRename { id, label } => {
            tab(model, *id)?;
            Ok(done(vec![Event::TabRenamed {
                id: *id,
                label: optional_label(label),
            }]))
        }
        Command::TabClose { id } => {
            let t = tab(model, *id)?;
            let mut events = close_tab_events(model, *id);
            if let Some(ws) = model.workspaces.get(&t.workspace)
                && ws.tabs.len() == 1
            {
                events.push(Event::WorkspaceClosed { id: ws.id });
            }
            Ok(done(events))
        }
        Command::PaneSplit {
            pane: target,
            direction,
            cwd,
            argv,
            temporary,
        } => split_pane(
            model,
            *target,
            *direction,
            cwd.as_deref(),
            argv,
            *temporary,
            now_ms,
        ),
        Command::PaneClose { pane: target } => {
            let p = pane(model, *target)?;
            let t = tab(model, p.tab)?;
            let events = match t.layout.without(*target) {
                Some(layout) => vec![
                    Event::PaneClosed { pane: *target },
                    Event::LayoutChanged { tab: t.id, layout },
                ],
                // `decide` cancels moot requests over all of them.
                None => decide_command(model, &Command::TabClose { id: t.id }, now_ms)?.events,
            };
            Ok(done(events))
        }
        Command::PaneClear { pane: target } => {
            // The pane's thread clears it after commit; nothing is logged.
            pane(model, *target)?;
            Ok(done(Vec::new()))
        }
        Command::PaneSize {
            pane: target,
            pinned,
        } => {
            pane(model, *target)?;
            if pinned.is_some_and(|s| s.cols < 2 || s.rows < 1) {
                return Err(invalid("a pinned size needs at least 2 columns and 1 row"));
            }
            Ok(done(vec![Event::PaneSizePinned {
                pane: *target,
                size: *pinned,
            }]))
        }
        Command::PaneSwap { a, b } => {
            let pa = pane(model, *a)?;
            let pb = pane(model, *b)?;
            if pa.tab != pb.tab {
                return Err(invalid("panes can only be swapped within one tab"));
            }
            let t = tab(model, pa.tab)?;
            Ok(done(vec![Event::LayoutChanged {
                tab: t.id,
                layout: t.layout.swapped(*a, *b),
            }]))
        }
        Command::PaneResize {
            pane: target,
            toward,
            step_permille,
        } => {
            let p = pane(model, *target)?;
            let t = tab(model, p.tab)?;
            let layout = t.layout.resized(*target, *toward, *step_permille);
            Ok(layout_change(t, layout))
        }
        Command::PaneFlip { pane: target } => {
            let p = pane(model, *target)?;
            let t = tab(model, p.tab)?;
            let layout = t.layout.flipped(*target);
            Ok(layout_change(t, layout))
        }
        Command::PaneDivider {
            a,
            b,
            ratio_permille,
        } => {
            let pa = pane(model, *a)?;
            let pb = pane(model, *b)?;
            let t = tab(model, pa.tab)?;
            let layout = (pa.tab == pb.tab && a != b)
                .then(|| t.layout.with_ratio_between(*a, *b, *ratio_permille))
                .flatten()
                .ok_or_else(|| invalid("no divider runs between those panes"))?;
            Ok(layout_change(t, layout))
        }
        Command::TabEven { tab: id } => {
            let t = tab(model, *id)?;
            let layout = t.layout.evened();
            Ok(layout_change(t, layout))
        }
        Command::PaneRename {
            pane: target,
            label,
        } => {
            pane(model, *target)?;
            Ok(done(vec![Event::PaneRenamed {
                pane: *target,
                label: optional_label(label),
            }]))
        }
        Command::PaneLimit { pane: id } => {
            pane(model, *id)?;
            Ok(done(
                scope::limited(model, *id)
                    .map(|scopes| Event::PaneLimited { pane: *id, scopes })
                    .into_iter()
                    .collect(),
            ))
        }
        Command::PaneLead { pane: id, lead } => {
            pane(model, *id)?;
            let mut events = vec![Event::PaneLed {
                pane: *id,
                lead: lead.clone(),
            }];
            if let termada_proto::Lead::Pane(lead) = lead
                && let (Some(lead), Some(worker)) = (model.session_in(*lead), model.session_in(*id))
                && worker.group.is_none()
            {
                events.extend(groups::join(model, lead, worker.id));
            }
            Ok(done(events))
        }
        Command::PaneUnlead { pane: id } => {
            let p = pane(model, *id)?;
            Ok(done(
                p.lead
                    .is_some()
                    .then_some(Event::PaneUnled { pane: *id })
                    .into_iter()
                    .collect(),
            ))
        }
        Command::PaneWatchPr { pane: id, watch } => {
            pane(model, *id)?;
            Ok(done(vec![Event::PanePrWatched {
                pane: *id,
                watch: *watch,
            }]))
        }
        Command::SessionDiscoverPr { pane: id, pr } => {
            let p = pane(model, *id)?;
            if model
                .sessions
                .get(&p.session)
                .is_some_and(|s| s.removed_prs.contains(&pr.url))
            {
                return Ok(done(Vec::new()));
            }
            decide_command(
                model,
                &Command::SessionReportPr {
                    pane: *id,
                    pr: (**pr).clone(),
                },
                now_ms,
            )
        }
        Command::SessionReportPr { pane: id, pr } => {
            let p = pane(model, *id)?;
            let mut pr = pr.clone();
            if pr.updated_ms == 0 {
                pr.updated_ms = now_ms;
            }
            let unchanged = model.sessions.get(&p.session).is_some_and(|s| {
                s.prs.iter().any(|existing| {
                    if existing.url != pr.url {
                        return false;
                    }
                    let mut merged = existing.clone();
                    merged.merge_from(&pr);
                    // A refresh alone does not change the session.
                    merged.updated_ms = existing.updated_ms;
                    &merged == existing
                })
            });
            if unchanged {
                return Ok(done(Vec::new()));
            }
            Ok(done(vec![Event::SessionPrUpdated {
                session: p.session,
                pr,
            }]))
        }
        Command::SessionPrRedirected {
            pane: id,
            from_url,
            pr,
        } => {
            let p = pane(model, *id)?;
            let mut pr = (**pr).clone();
            if pr.updated_ms == 0 {
                pr.updated_ms = now_ms;
            }
            let has_old = model
                .sessions
                .get(&p.session)
                .is_some_and(|s| s.prs.iter().any(|existing| existing.url == *from_url));
            if model.sessions.get(&p.session).is_some_and(|s| {
                s.removed_prs.contains(from_url) || s.removed_prs.contains(&pr.url)
            }) {
                return Ok(done(Vec::new()));
            }
            if !has_old {
                return decide_command(model, &Command::SessionReportPr { pane: *id, pr }, now_ms);
            }
            Ok(done(vec![Event::SessionPrRedirected {
                session: p.session,
                from_url: from_url.clone(),
                pr: Box::new(pr),
            }]))
        }
        Command::SessionRemovePr { pane: id, url } => {
            let p = pane(model, *id)?;
            let canonical = termada_proto::TrackedPr::from_url(url, 0).map(|t| t.url);
            let matched = model.sessions.get(&p.session).and_then(|s| {
                s.prs
                    .iter()
                    .find(|known| {
                        known.url == *url || canonical.as_deref() == Some(known.url.as_str())
                    })
                    .map(|known| known.url.clone())
            });
            let Some(url) = matched else {
                return Ok(done(Vec::new()));
            };
            Ok(done(vec![Event::SessionPrRemoved {
                session: p.session,
                url,
            }]))
        }
        Command::Within { scopes, command } => {
            if matches!(**command, Command::Within { .. }) {
                return Err(invalid("a command is wrapped once"));
            }
            scope::check(model, scopes, command)?;
            decide_command(model, command, now_ms).map(|d| scope::opened_within(d, scopes))
        }
        Command::PaneRightClick {
            pane: id,
            to_program,
        } => {
            let p = pane(model, *id)?;
            Ok(done(
                (p.right_click_to_program != *to_program)
                    .then_some(Event::PaneRightClick {
                        pane: *id,
                        to_program: *to_program,
                    })
                    .into_iter()
                    .collect(),
            ))
        }
        Command::PaneSendText {
            pane: target,
            text,
            expect_session,
            ..
        } => {
            refuse_waiting(model, *target, now_ms)?;
            let units = u32::try_from(text.chars().count()).unwrap_or(u32::MAX);
            input_accepted(model, *target, *expect_session, units)
        }
        Command::PaneSendKeys {
            pane: target,
            keys,
            expect_session,
            unless_asking,
        } => {
            if *unless_asking {
                refuse_waiting(model, *target, now_ms)?;
            }
            let units = u32::try_from(keys.len()).unwrap_or(u32::MAX);
            input_accepted(model, *target, *expect_session, units)
        }
        Command::PaneInterrupt {
            pane: target,
            expect_session,
        } => input_accepted(model, *target, *expect_session, 1),
        Command::PaneMove { pane: target, to } => move_pane(model, *target, *to),
        Command::TabMove {
            tab: id,
            workspace: to,
            index,
        } => move_tab(model, *id, *to, *index),
        Command::TabJoin { tab: id, into } => join_tab(model, *id, *into),
        Command::WorkspaceMove { id, index } => {
            workspace(model, *id)?;
            let order = &model.workspace_order;
            let index = clamp_index(*index, order.len().saturating_sub(1));
            if order.iter().position(|w| w == id) == Some(index as usize) {
                return Ok(done(Vec::new()));
            }
            Ok(done(vec![Event::WorkspaceMoved { id: *id, index }]))
        }
        Command::WorkspaceReorder { order } => {
            let mut given = order.clone();
            given.sort_unstable();
            let mut have = model.workspace_order.clone();
            have.sort_unstable();
            if given != have {
                return Err(invalid("the new order must name every workspace once"));
            }
            if *order == model.workspace_order {
                return Ok(done(Vec::new()));
            }
            Ok(done(vec![Event::WorkspacesReordered {
                order: order.clone(),
            }]))
        }
        _ => Err(misrouted()),
    }
}
