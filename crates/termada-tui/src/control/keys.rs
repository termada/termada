//! Routes key presses to the open overlay, menu or prompt.

use super::*;

/// Handles one key press: an open overlay or prompt takes it first, then
/// the keymap.
pub fn key(view: &mut ClientView, area: Rect, key: KeyInput) -> Vec<Effect> {
    view.message = None;
    view.note = None;
    // Typing takes the pane back from a jump to a message.
    view.jump = None;
    if let Some(sel) = view.selection.take() {
        // A plugin action chosen next, from the palette or a menu the key
        // opens, still gets the text.
        view.held_selection = view
            .screens
            .get(&sel.pane)
            .map(|screen| (sel.pane, select::text(screen, &sel)));
        // Ctrl+Insert (which some desktops send for Super+C) copies the
        // selection and keeps it; without copy-on-select ctrl+c copies it
        // too; any other key clears it.
        let ctrl_c = key.code == KeyCode::Char('c') && key.mods == Mods::CTRL;
        let ctrl_insert = key.code == KeyCode::Insert && key.mods == Mods::CTRL;
        if (ctrl_insert || ctrl_c && !view.config.config.ui.copy_on_select)
            && let Some(screen) = view.screens.get(&sel.pane)
        {
            let text = select::text(screen, &sel);
            if ctrl_insert {
                view.selection = Some(sel);
            }
            return vec![Effect::Clipboard(text)];
        }
    }
    if let Some(state) = view.copy.as_mut() {
        return match copy::key(state, &key) {
            CopyOutcome::Stay => Vec::new(),
            CopyOutcome::Exit => {
                view.copy = None;
                Vec::new()
            }
            CopyOutcome::Yank(text) => {
                view.copy = None;
                vec![Effect::Clipboard(text)]
            }
        };
    }
    if let Some(overlay) = view.overlay.clone() {
        let before = draw::phone::shows(view);
        let effects = overlay_key(view, area, overlay, &key);
        navigator::keep_switcher(view, before);
        return effects;
    }
    if let Some(prompt) = view.prompt.take() {
        return prompt_key(view, prompt, &key);
    }
    let doubled = view.keys == PrefixState::Prefix && view.keymap.is_prefix(&key);
    match view.keymap.resolve(&mut view.keys, key) {
        KeyOutcome::Action(action) => dispatch(view, area, action),
        // Keys no binding takes go to a focused review panel, not the pane.
        KeyOutcome::Forward(key) if !doubled && view.panel().is_some_and(|p| p.focused) => {
            panel::key(view, area, &key)
        }
        KeyOutcome::Forward(key) => {
            view.held_selection = None;
            vec![Effect::Forward(InputEvent::Key(key))]
        }
        KeyOutcome::Pending | KeyOutcome::Swallow => Vec::new(),
    }
}

pub(super) fn overlay_key(
    view: &mut ClientView,
    area: Rect,
    overlay: Overlay,
    key: &KeyInput,
) -> Vec<Effect> {
    let (i, count, at): (usize, usize, fn(usize) -> Overlay) = match overlay {
        Overlay::Picker(i) => (i, view.model.workspace_order.len(), Overlay::Picker),
        Overlay::TabPicker(i) => (i, view.tabs().len(), Overlay::TabPicker),
        Overlay::SplitChooser {
            direction,
            agents,
            cursor,
        } => return chooser::key(view, (direction, agents, cursor), key),
        Overlay::Navigator => return navigator::navigator_key(view, area, key),
        Overlay::Menu { target, at, cursor } => {
            return menu_key(view, area, target, at, cursor, key);
        }
        Overlay::Palette { query, cursor } => return palette_key(view, area, query, cursor, key),
        Overlay::Bell { cursor } => return bell::key(view, cursor, key),
        Overlay::Card { .. } => return card::key(view, key),
        Overlay::Settings(page) => return settings::key(view, *page, key),
        Overlay::Briefing {
            briefing,
            cursor,
            asked_ms,
        } => {
            return briefing::key(view, &briefing, cursor, asked_ms, key);
        }
        Overlay::Found(found) => return search::key(view, area, *found, key),
        Overlay::Storage { cursor } => return storage::list_key(view, cursor, key),
        Overlay::StoreForm(form) => return storage::form_key(view, form, key),
        Overlay::ScopeMenu { page, cursor } => return scope::menu_key(view, page, cursor, key),
        Overlay::Comment { target, text } => return panel::comment_key(view, target, text, key),
        Overlay::NewChat(nc) => return new_chat::key(view, *nc, key),
        Overlay::Plugins(page) => return plugins::key(view, *page, key),
        Overlay::RecoveryKey { key: text, then } => {
            return archive::recovery_key_key(view, text, then, key);
        }
        Overlay::PanelKeys => {
            view.overlay = None;
            return Vec::new();
        }
    };
    view.overlay = match key.code {
        KeyCode::Up | KeyCode::Char('k') => Some(at(i.saturating_sub(1))),
        KeyCode::Down | KeyCode::Char('j') => Some(at((i + 1).min(count.saturating_sub(1)))),
        KeyCode::Enter => {
            if matches!(overlay, Overlay::Picker(_)) {
                if let Some(ws) = view.model.workspace_order.get(i).copied() {
                    view.show_workspace(ws);
                }
            } else if let Some(tab) = view.tabs().get(i).map(|t| t.id) {
                view.show_tab(tab);
            }
            None
        }
        _ => None,
    };
    Vec::new()
}

/// What a key does in a list filtered by typing.
pub(super) enum ListKey {
    /// Esc: close the list.
    Close,
    /// Enter: take the row under the cursor.
    Pick,
    /// The list stays open with this filter and cursor.
    Stay { query: String, cursor: usize },
}

/// Typing filters and resets the cursor, backspace takes a letter off,
/// up and down move within `last`, enter picks, esc closes.
pub(super) fn list_key(key: &KeyInput, mut query: String, cursor: usize, last: usize) -> ListKey {
    let cursor = match key.code {
        KeyCode::Esc => return ListKey::Close,
        KeyCode::Enter => return ListKey::Pick,
        KeyCode::Up => cursor.saturating_sub(1),
        KeyCode::Down => (cursor + 1).min(last),
        KeyCode::Backspace => {
            query.pop();
            0
        }
        KeyCode::Char(c) if !key.mods.contains(Mods::CTRL) => {
            query.push(c);
            0
        }
        _ => cursor,
    };
    ListKey::Stay { query, cursor }
}

/// Typing filters the palette, up and down move, enter runs the entry as
/// its key would, esc closes.
pub(super) fn palette_key(
    view: &mut ClientView,
    area: Rect,
    query: String,
    cursor: usize,
    key: &KeyInput,
) -> Vec<Effect> {
    let all = palette::entries(view);
    let found = palette::filter(&all, &query);
    let last = found.len().saturating_sub(1);
    let cursor = cursor.min(last);
    match list_key(key, query, cursor, last) {
        ListKey::Close => {
            view.overlay = None;
            Vec::new()
        }
        ListKey::Pick => {
            let action = found.get(cursor).map(|e| e.action);
            view.overlay = None;
            action.map_or_else(Vec::new, |a| dispatch(view, area, a))
        }
        ListKey::Stay { query, cursor } => {
            view.overlay = Some(Overlay::Palette { query, cursor });
            Vec::new()
        }
    }
}

/// The items at the deepest open level of a menu.
pub(super) fn menu_level(view: &ClientView, target: MenuTarget, cursor: &[usize]) -> Vec<MenuItem> {
    let mut items = menu::items(view, target);
    for i in cursor.iter().take(cursor.len().saturating_sub(1)) {
        items = items
            .get(*i)
            .map(|it| it.submenu.clone())
            .unwrap_or_default();
    }
    items
}

/// Runs a menu item: focus moves to what the menu is for, then the item's
/// action runs as its key would.
pub(super) fn choose(
    view: &mut ClientView,
    area: Rect,
    target: MenuTarget,
    action: Action,
) -> Vec<Effect> {
    view.overlay = None;
    // Folding or trying a machine names it; showing one of its workspaces
    // first would only move the view.
    if !matches!(action, Action::FoldMachine(_) | Action::TryMachine(_)) {
        menu::point_at(view, target);
    }
    dispatch(view, area, action)
}

pub(super) fn menu_key(
    view: &mut ClientView,
    area: Rect,
    target: MenuTarget,
    at: Position,
    mut cursor: Vec<usize>,
    key: &KeyInput,
) -> Vec<Effect> {
    let items = menu_level(view, target, &cursor);
    let Some(i) = cursor.last().copied() else {
        view.overlay = None;
        return Vec::new();
    };
    let item = items.get(i);
    let has_submenu = item.is_some_and(|it| !it.submenu.is_empty());
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => {
            if let Some(last) = cursor.last_mut() {
                *last = menu::step(&items, i, false);
            }
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if let Some(last) = cursor.last_mut() {
                *last = menu::step(&items, i, true);
            }
        }
        KeyCode::Right | KeyCode::Char('l') | KeyCode::Enter if has_submenu => cursor.push(0),
        KeyCode::Enter => {
            return match item.and_then(|it| it.action) {
                Some(action) => choose(view, area, target, action),
                None => Vec::new(),
            };
        }
        KeyCode::Left | KeyCode::Char('h') if cursor.len() > 1 => {
            cursor.pop();
        }
        _ => {
            view.overlay = None;
            return Vec::new();
        }
    }
    view.overlay = Some(Overlay::Menu { target, at, cursor });
    Vec::new()
}

pub(super) fn prompt_key(view: &mut ClientView, prompt: Prompt, key: &KeyInput) -> Vec<Effect> {
    match prompt {
        Prompt::Confirm { on_yes, question } => {
            if matches!(key.code, KeyCode::Char('y' | 'Y')) {
                match on_yes {
                    Confirmed::ArchiveSession(session) => {
                        return undo::hold(view, Undoable::Archive(session));
                    }
                    Confirmed::DeleteArchived(session) => {
                        return undo::hold(view, Undoable::Delete(session));
                    }
                    Confirmed::Git(pane, action) => {
                        return vec![card::run_git(view, pane, action, None)];
                    }
                    Confirmed::PrReady { pane, url } => {
                        if let Some(panel) = view.panel_on(pane)
                            && let Some(pr_tab) = panel.pr.as_mut()
                        {
                            pr_tab.merging = true;
                        }
                        return vec![Effect::PrReady { pane, url }];
                    }
                    Confirmed::PrDisableAutoMerge { pane, url } => {
                        if let Some(panel) = view.panel_on(pane)
                            && let Some(pr_tab) = panel.pr.as_mut()
                        {
                            pr_tab.merging = true;
                        }
                        return vec![Effect::PrDisableAutoMerge { pane, url }];
                    }
                    _ => {}
                }
                return confirmed(on_yes);
            }
            if !matches!(key.code, KeyCode::Esc | KeyCode::Char('n')) {
                // Any other key keeps asking.
                view.prompt = Some(Prompt::Confirm { question, on_yes });
            }
        }
        Prompt::PrMerge {
            pane,
            url,
            number,
            title,
            methods,
            mut cursor,
            mut auto,
            auto_allowed,
            head_oid,
            warning,
        } => {
            let mut confirm = false;
            match key.code {
                KeyCode::Esc | KeyCode::Char('n' | 'N') => return Vec::new(),
                KeyCode::Up | KeyCode::Char('k') => {
                    cursor = cursor.saturating_sub(1);
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if cursor + 1 < methods.len() {
                        cursor += 1;
                    }
                }
                KeyCode::Char('a' | 'A') if auto_allowed => {
                    auto = !auto;
                }
                KeyCode::Char('s' | 'S') => {
                    if let Some(i) = methods
                        .iter()
                        .position(|m| *m == termada_proto::PrMergeMethod::Squash)
                    {
                        cursor = i;
                    }
                }
                KeyCode::Char('m' | 'M') => {
                    if let Some(i) = methods
                        .iter()
                        .position(|m| *m == termada_proto::PrMergeMethod::Merge)
                    {
                        cursor = i;
                    }
                }
                KeyCode::Char('b' | 'B') => {
                    if let Some(i) = methods
                        .iter()
                        .position(|m| *m == termada_proto::PrMergeMethod::Rebase)
                    {
                        cursor = i;
                    }
                }
                KeyCode::Char(c @ '1'..='3') => {
                    let i = usize::from(c as u8 - b'1');
                    if i < methods.len() {
                        cursor = i;
                    }
                }
                KeyCode::Enter => {
                    confirm = true;
                }
                _ => {}
            }
            if confirm && let Some(&method) = methods.get(cursor) {
                view.last_pr_merge_method = Some(method);
                if let Some(panel) = view.panel_on(pane)
                    && let Some(pr_tab) = panel.pr.as_mut()
                {
                    pr_tab.merging = true;
                }
                return vec![Effect::PrMerge {
                    pane,
                    url,
                    method,
                    auto,
                    expected_head_oid: head_oid,
                }];
            }
            view.prompt = Some(Prompt::PrMerge {
                pane,
                url,
                number,
                title,
                methods,
                cursor,
                auto,
                auto_allowed,
                head_oid,
                warning,
            });
            return Vec::new();
        }
        Prompt::Text {
            target,
            mut text,
            at,
        } => match key.code {
            KeyCode::Enter => return entered(view, target, &text),
            KeyCode::Esc => {}
            KeyCode::Backspace => {
                text.pop();
                view.prompt = Some(Prompt::Text { target, text, at });
            }
            // As in a shell: clears the line.
            KeyCode::Char('u') if key.mods.contains(Mods::CTRL) => {
                view.prompt = Some(Prompt::Text {
                    target,
                    text: String::new(),
                    at,
                });
            }
            KeyCode::Char(c) if !key.mods.contains(Mods::CTRL) => {
                text.push(c);
                view.prompt = Some(Prompt::Text { target, text, at });
            }
            _ => view.prompt = Some(Prompt::Text { target, text, at }),
        },
        Prompt::Script {
            id,
            machine,
            title,
            message,
            kind,
            mut text,
            mut cursor,
        } => {
            let reply = |answer: UiPromptAnswer| {
                vec![Effect::PromptAnswer {
                    machine,
                    id,
                    answer,
                }]
            };
            match &kind {
                UiPromptKind::Confirm => match key.code {
                    KeyCode::Char('y' | 'Y') | KeyCode::Enter => {
                        return reply(UiPromptAnswer::Confirmed(true));
                    }
                    KeyCode::Char('n' | 'N') => {
                        return reply(UiPromptAnswer::Confirmed(false));
                    }
                    KeyCode::Esc => return reply(UiPromptAnswer::Cancelled),
                    _ => {
                        view.prompt = Some(Prompt::Script {
                            id,
                            machine,
                            title,
                            message,
                            kind,
                            text,
                            cursor,
                        });
                    }
                },
                UiPromptKind::Text { .. } => match key.code {
                    KeyCode::Enter => return reply(UiPromptAnswer::Text(text)),
                    KeyCode::Esc => return reply(UiPromptAnswer::Cancelled),
                    KeyCode::Backspace => {
                        text.pop();
                        view.prompt = Some(Prompt::Script {
                            id,
                            machine,
                            title,
                            message,
                            kind,
                            text,
                            cursor,
                        });
                    }
                    KeyCode::Char('u') if key.mods.contains(Mods::CTRL) => {
                        text.clear();
                        view.prompt = Some(Prompt::Script {
                            id,
                            machine,
                            title,
                            message,
                            kind,
                            text,
                            cursor,
                        });
                    }
                    KeyCode::Char(c) if !key.mods.contains(Mods::CTRL) => {
                        text.push(c);
                        view.prompt = Some(Prompt::Script {
                            id,
                            machine,
                            title,
                            message,
                            kind,
                            text,
                            cursor,
                        });
                    }
                    _ => {
                        view.prompt = Some(Prompt::Script {
                            id,
                            machine,
                            title,
                            message,
                            kind,
                            text,
                            cursor,
                        });
                    }
                },
                UiPromptKind::Choice { options } => match key.code {
                    KeyCode::Esc => return reply(UiPromptAnswer::Cancelled),
                    KeyCode::Enter => {
                        if let Some(value) = options.get(cursor).cloned() {
                            return reply(UiPromptAnswer::Choice {
                                index: cursor,
                                value,
                            });
                        }
                        return reply(UiPromptAnswer::Cancelled);
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        cursor = cursor.saturating_sub(1);
                        view.prompt = Some(Prompt::Script {
                            id,
                            machine,
                            title,
                            message,
                            kind,
                            text,
                            cursor,
                        });
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if !options.is_empty() {
                            cursor = (cursor + 1).min(options.len() - 1);
                        }
                        view.prompt = Some(Prompt::Script {
                            id,
                            machine,
                            title,
                            message,
                            kind,
                            text,
                            cursor,
                        });
                    }
                    KeyCode::Char(c @ '1'..='9') => {
                        let idx = usize::from((c as u8) - b'1');
                        if let Some(value) = options.get(idx).cloned() {
                            return reply(UiPromptAnswer::Choice { index: idx, value });
                        }
                        view.prompt = Some(Prompt::Script {
                            id,
                            machine,
                            title,
                            message,
                            kind,
                            text,
                            cursor,
                        });
                    }
                    _ => {
                        view.prompt = Some(Prompt::Script {
                            id,
                            machine,
                            title,
                            message,
                            kind,
                            text,
                            cursor,
                        });
                    }
                },
            }
        }
    }
    Vec::new()
}

/// Shows a pane a command just opened, alone when `zoom`, and gives it
/// the keys: an editor, a commit, or `gh` opened from the review panel
/// needs them.
pub fn reveal_new(view: &mut ClientView, pane: PaneId, zoom: bool) {
    view.reveal(pane);
    view.zoomed |= zoom;
    if let Some(panel) = view.panel_mut() {
        panel.focused = false;
    }
}

/// What Enter at a text prompt does.
pub(super) fn entered(view: &mut ClientView, target: TextTarget, text: &str) -> Vec<Effect> {
    match target {
        TextTarget::PairCode => new_chat::code_entered(view, text),
        TextTarget::CloneInto { machine, url, argv } => {
            new_chat::clone_into(view, machine, url, argv, text)
        }
        TextTarget::Search(workspace) => search::entered(view, workspace, text),
        TextTarget::Tab(_) | TextTarget::Pane(_) => one_name(view, &target, text),
        TextTarget::Commit(pane, action) => match text.trim() {
            "" => Vec::new(),
            message => vec![card::run_git(view, pane, action, Some(message))],
        },
        target => rename(view, target, text).into_iter().collect(),
    }
}

/// Renames a tab or a pane, and the other too when the pane is alone in
/// its tab, so a tab holding one agent has one name. An empty name brings
/// back the automatic ones.
pub(super) fn one_name(view: &ClientView, target: &TextTarget, text: &str) -> Vec<Effect> {
    let label = Some(text.trim().to_owned()).filter(|t| !t.is_empty());
    let tab = match target {
        TextTarget::Tab(id) => Some(*id),
        TextTarget::Pane(pane) => view.model.panes.get(pane).map(|p| p.tab),
        _ => None,
    };
    let alone = tab
        .and_then(|t| view.model.tabs.get(&t))
        .map(|t| t.layout.panes())
        .filter(|panes| panes.len() == 1)
        .and_then(|panes| panes.first().copied());
    let tab_named = match target {
        TextTarget::Tab(id) => Some(*id),
        _ => tab.filter(|_| alone.is_some()),
    };
    let pane_named = match target {
        TextTarget::Pane(pane) => Some(*pane),
        _ => alone,
    };
    tab_named
        .map(|id| Command::TabRename {
            id,
            label: label.clone(),
        })
        .into_iter()
        .chain(pane_named.map(|pane| Command::PaneRename {
            pane,
            label: label.clone(),
        }))
        .map(|command| Effect::Command(command, After::Nothing))
        .collect()
}

pub(super) fn rename(view: &ClientView, target: TextTarget, text: &str) -> Option<Effect> {
    let label = Some(text.trim().to_owned()).filter(|t| !t.is_empty());
    let command = match target {
        // An empty name keeps the default.
        TextTarget::NewTab(workspace) => return Some(new_tab(view, workspace, label)),
        TextTarget::NewWorkspace => return Some(new_workspace(view, label)),
        TextTarget::NewChatFolder {
            machine,
            path,
            argv,
        } => {
            return Some(Effect::NewChat(new_chat::NewChatJob::Start {
                machine,
                path,
                argv,
                label,
            }));
        }
        TextTarget::NewProject {
            machine,
            parent,
            argv,
        } => {
            let name = label?;
            return Some(Effect::NewChat(new_chat::NewChatJob::NewProject {
                machine,
                path: format!("{}/{name}", parent.trim_end_matches('/')),
                argv,
                label: Some(name),
            }));
        }
        TextTarget::NewWorktree(workspace) => {
            return Some(Effect::Worktree(WorktreeJob::New {
                workspace,
                branch: label,
                argv: Vec::new(),
            }));
        }
        // An empty name goes back to the folder's, as a new project gets.
        TextTarget::Workspace(id) => Command::WorkspaceRename {
            id,
            label: label.or_else(|| folder_name(view, id))?,
        },
        TextTarget::Commit(..)
        | TextTarget::Tab(_)
        | TextTarget::Pane(_)
        | TextTarget::PairCode
        | TextTarget::CloneInto { .. }
        | TextTarget::Search(_) => {
            return None;
        }
    };
    Some(Effect::Command(command, After::Nothing))
}

pub(super) fn confirmed(what: Confirmed) -> Vec<Effect> {
    let command = match what {
        Confirmed::RemoveWorktree(workspace) => {
            return vec![Effect::Worktree(WorktreeJob::Remove {
                workspace,
                force: false,
            })];
        }
        Confirmed::CloseWorkspace(id) => Command::WorkspaceClose { id },
        Confirmed::CloseTab(id) => Command::TabClose { id },
        Confirmed::ClosePane(pane) => Command::PaneClose { pane },
        Confirmed::RestoreTurn {
            turn,
            files,
            place,
            retry,
        } => {
            let after = if retry {
                After::PutBackPrompt(turn)
            } else {
                After::Nothing
            };
            return vec![Effect::Command(
                Command::TurnRestore { turn, files, place },
                after,
            )];
        }
        Confirmed::UndoRestore(turn) => Command::TurnRestoreUndo { turn },
        Confirmed::StopProcess(pane, pid) => Command::ProcessStop { pane, pid },
        // Run with the view, in `prompt_key`.
        Confirmed::Git(..) | Confirmed::PrReady { .. } | Confirmed::PrDisableAutoMerge { .. } => {
            return Vec::new();
        }
        Confirmed::ArchiveSession(session) => Command::SessionArchive { session },
        Confirmed::DeleteArchived(session) => Command::SessionDelete { session },
        Confirmed::RemoveStore(name) => return vec![Effect::Storage(StorageJob::Remove(name))],
        Confirmed::RemovePlugin { id, pane } => {
            return vec![plugins::plugin_pane(pane, &["uninstall", &id])];
        }
        Confirmed::SaveNotSaving(panes) => return saving::save(panes),
    };
    vec![Effect::Command(command, After::Nothing)]
}
