//! Actions on agents' sessions and the work they did.

use crate::control::*;

/// Runs an action `dispatch` routes here.
pub(in crate::control) fn run(view: &mut ClientView, area: Rect, action: Action) -> Vec<Effect> {
    let focused = view.focused();
    match action {
        Action::Triage => {
            let Some(pane) = view.focused() else {
                view.message = Some("no pane to look into".into());
                return Vec::new();
            };
            view.tell("Starting triage beside it…".to_owned());
            return vec![Effect::Triage(pane)];
        }
        Action::HandOff => return new_chat::open_hand_off(view),
        Action::Forget => {
            let mut effects = undo::flush(view);
            effects.push(Effect::Forget);
            return effects;
        }
        Action::Undo => return undo::undo(view),
        Action::DeleteArchived(session) => {
            if let Some(a) = view.model.archived.get(&session) {
                view.prompt = Some(Prompt::Confirm {
                    question: format!(
                        "delete the record of “{}”? its bundle files stay",
                        crate::navigator::archived_title(a)
                    ),
                    on_yes: Confirmed::DeleteArchived(session),
                });
            }
        }
        Action::UndoTurn => return panel::undo_last_turn(view),
        Action::ForkSession | Action::StartFresh => {
            let Some(session) = view.focused_session().map(|s| s.id) else {
                view.message = Some("no session in this pane".into());
                return Vec::new();
            };
            let command = if action == Action::ForkSession {
                Command::SessionFork { session }
            } else {
                Command::SessionStartFresh { session }
            };
            return vec![Effect::Command(command, After::Reveal)];
        }
        Action::Bell => bell::toggle(view),
        Action::ChatCard => match view.focused() {
            Some(pane) => card::toggle(view, pane),
            None => view.message = Some("no chat in focus".into()),
        },
        Action::OpenNotificationTarget => {
            // The latest notice's pane while it still wants you, else the
            // first session that needs you in the shared attention order.
            let latest = view.last_notice.take().filter(|p| still_wanted(view, *p));
            let nav = attention_order(&view.model, Sort::Attention, Filter::NeedsYou, view.now_ms);
            if let Some(pane) =
                latest.or_else(|| nav.groups.iter().flat_map(|g| &g.panes).next().copied())
            {
                view.reveal(pane);
            }
        }
        Action::PreviousAgent | Action::NextAgent => {
            let agents = crate::navigator::shown_agents(view);
            let step = if action == Action::NextAgent {
                Step::Next
            } else {
                Step::Previous
            };
            let target = match focused.and_then(|f| agents.iter().position(|p| *p == f)) {
                Some(i) => step_index(i, agents.len(), step),
                None if step == Step::Next => Some(0),
                None => agents.len().checked_sub(1),
            };
            if let Some(pane) = target.and_then(|i| agents.get(i).copied()) {
                view.reveal(pane);
            }
        }
        Action::FocusAgent(n) => {
            let agents = crate::navigator::agent_panes(view);
            if let Some(pane) = usize::from(n)
                .checked_sub(1)
                .and_then(|i| agents.get(i).copied())
            {
                view.reveal(pane);
            }
        }
        Action::PinSession => {
            if let Some((session, pinned)) = view.focused_session().map(|s| (s.id, s.pinned)) {
                // Unpinning can be undone; pinning cannot.
                let mut effects = if pinned {
                    undo::hold(view, Undoable::Unpin(session))
                } else {
                    Vec::new()
                };
                effects.extend(command(
                    Command::SessionPin {
                        session,
                        pinned: !pinned,
                    },
                    After::Nothing,
                ));
                return effects;
            }
        }
        Action::SettleSession => {
            if let Some((session, settled)) = view.focused_session().map(|s| (s.id, s.settled)) {
                return command(
                    Command::SessionSettle {
                        session,
                        settled: !settled,
                    },
                    After::Nothing,
                );
            }
        }
        Action::SnoozeSession(snooze) => {
            if let Some((session, before)) =
                view.focused_session().map(|s| (s.id, s.snoozed_until_ms))
            {
                let until_ms = match snooze {
                    Snooze::Hour => Some(view.now_ms.saturating_add(HOUR_MS)),
                    Snooze::UntilNeeded => Some(i64::MAX),
                    Snooze::Off => None,
                };
                // Snoozing can be undone; ending a snooze cannot.
                let mut effects = if until_ms.is_some() {
                    undo::hold(view, Undoable::Snooze { session, before })
                } else {
                    Vec::new()
                };
                effects.extend(command(
                    Command::SessionSnooze { session, until_ms },
                    After::Nothing,
                ));
                return effects;
            }
        }
        Action::OpenNavigator => {
            // On a phone the switcher shows the sidebar over the screen.
            if view.width_class == WidthClass::Docked {
                view.show_sidebar(true);
            }
            view.nav.cursor = nav_draw::highlight(view, &navigator::nav_rows(view)).unwrap_or(0);
            view.nav.list_top = [None; 2];
            view.nav.scroll = 0;
            view.overlay = Some(Overlay::Navigator);
        }
        Action::SearchAgents => {
            dispatch(view, area, Action::OpenNavigator);
            navigator::start_search(view);
        }
        Action::ShowChat(pane) => view.reveal(pane),
        Action::Briefing => return vec![Effect::Briefing],
        Action::DiffPanel => return panel::toggle(view),
        Action::ArchiveSession => return archive::archive(view),
        Action::UnarchiveSession(session) => return archive::unarchive(session),
        // `dispatch` names every action, so none is lost here.
        _ => {}
    }
    Vec::new()
}
