//! The Settings page's keys and clicks. Every change goes out as
//! [`Effect::SaveSettings`], which writes the config file; the page then
//! shows what the window loaded from it.

use termada_proto::{KeyCode, KeyInput, KeyKind, Mods};
use toml::Value;

use super::{Effect, storage};
use crate::keymap;
use crate::settings::{self, FileAct, Item, Row};
use crate::view::{ClientView, Overlay, SettingsMode, SettingsPage};
use termada_config::Change;
use termada_config::catalog::{self, Kind};

/// Opens the page on its first area.
pub(super) fn open(view: &mut ClientView) {
    view.overlay = Some(Overlay::Settings(Box::default()));
}

/// Opens the page on Keys, ready to type what to find.
pub(super) fn open_keys(view: &mut ClientView) {
    let area = settings::areas()
        .iter()
        .position(|a| *a == settings::Area::Keys)
        .unwrap_or(0);
    view.overlay = Some(Overlay::Settings(Box::new(SettingsPage {
        area,
        on_rows: true,
        search: Some(String::new()),
        typing: true,
        keys_first: true,
        ..SettingsPage::default()
    })));
}

fn stay(view: &mut ClientView, page: SettingsPage) {
    view.overlay = Some(Overlay::Settings(Box::new(page)));
}

/// A key on the page.
pub(super) fn key(view: &mut ClientView, mut page: SettingsPage, key: &KeyInput) -> Vec<Effect> {
    if key.kind == KeyKind::Release {
        stay(view, page);
        return Vec::new();
    }
    let rows = settings::rows(view, &page);
    page.cursor = settings::landed(&rows, page.cursor);
    let row = rows.get(page.cursor).cloned();
    let mut open = true;
    let effects = match std::mem::take(&mut page.mode) {
        SettingsMode::Browse => browse(view, &mut page, &rows, key, &mut open),
        SettingsMode::Pick { cursor } => pick(&mut page, row.as_ref(), cursor, key),
        SettingsMode::Type { text } => typing(view, &mut page, row.as_ref(), text, key),
        SettingsMode::Record { .. } if row.as_ref().is_some_and(|r| r.item == Item::Prefix) => {
            record_prefix(view, &mut page, key)
        }
        SettingsMode::Record { add, after_prefix } => {
            record(view, &mut page, row.as_ref(), (add, after_prefix), key)
        }
        SettingsMode::Take {
            keys,
            key: taken,
            from,
        } => take(view, &mut page, row.as_ref(), (keys, taken, from), key),
    };
    // Archive storage and the editor take the page's place.
    if open && matches!(view.overlay, Some(Overlay::Settings(_))) {
        stay(view, page);
    } else if !open {
        view.overlay = None;
    }
    effects
}

/// Moving and choosing; `open` turns false when the page closes.
fn browse(
    view: &mut ClientView,
    page: &mut SettingsPage,
    rows: &[Row],
    key: &KeyInput,
    open: &mut bool,
) -> Vec<Effect> {
    let last_area = settings::areas().len() - 1;
    let step = |page: &mut SettingsPage, by: isize| {
        page.cursor = settings::moved(rows, page.cursor, by);
    };
    if page.search.is_some() && key.code == KeyCode::Esc {
        if page.keys_first {
            *open = false;
        } else {
            page.search = None;
            page.typing = false;
            page.cursor = 0;
            page.on_rows = false;
        }
        return Vec::new();
    }
    if page.typing
        && let Some(query) = page.search.as_mut()
    {
        match key.code {
            KeyCode::Backspace => {
                query.pop();
                page.cursor = 0;
            }
            KeyCode::Up => step(page, -1),
            KeyCode::Down => step(page, 1),
            KeyCode::PageUp => step(page, -10),
            KeyCode::PageDown => step(page, 10),
            // The list takes the keys: a, x, and ⌫ act on the row.
            KeyCode::Tab => page.typing = false,
            KeyCode::Enter => return choose(view, page, rows.get(page.cursor), open),
            KeyCode::Char(c) if key.mods.without(Mods::SHIFT).is_empty() => {
                query.push(c);
                page.cursor = 0;
            }
            _ => {}
        }
        return Vec::new();
    }
    let ctrl = key.mods.contains(Mods::CTRL);
    match key.code {
        KeyCode::Char('/') => {
            page.search.get_or_insert_with(String::new);
            page.typing = true;
            page.cursor = 0;
            page.on_rows = true;
        }
        KeyCode::Char('e') if !ctrl => {
            *open = false;
            return edit_file(view);
        }
        KeyCode::Esc | KeyCode::Left | KeyCode::Char('h') if page.on_rows => {
            page.on_rows = false;
        }
        KeyCode::Esc | KeyCode::Char('q') => *open = false,
        KeyCode::Up | KeyCode::Char('k') if page.on_rows => step(page, -1),
        KeyCode::Down | KeyCode::Char('j') if page.on_rows => step(page, 1),
        KeyCode::Up | KeyCode::Char('k') => {
            page.area = page.area.saturating_sub(1);
            page.cursor = 0;
        }
        KeyCode::Down | KeyCode::Char('j') => {
            page.area = (page.area + 1).min(last_area);
            page.cursor = 0;
        }
        KeyCode::PageUp => step(page, -10),
        KeyCode::PageDown => step(page, 10),
        KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') | KeyCode::Tab if !page.on_rows => {
            page.on_rows = !rows.is_empty();
            page.cursor = settings::landed(rows, 0);
        }
        // Back to typing what to find.
        KeyCode::Tab | KeyCode::BackTab if page.search.is_some() => page.typing = true,
        KeyCode::Enter | KeyCode::Char(' ') => {
            return choose(view, page, rows.get(page.cursor), open);
        }
        KeyCode::Backspace | KeyCode::Delete => {
            return reset(rows.get(page.cursor));
        }
        KeyCode::Char('a') => {
            if let Some(Item::Key(_)) = rows.get(page.cursor).map(|r| r.item) {
                page.mode = SettingsMode::Record {
                    add: true,
                    after_prefix: false,
                };
            }
        }
        KeyCode::Char('x') => {
            if let Some(Item::Key(name)) = rows.get(page.cursor).map(|r| r.item) {
                return save(vec![(
                    format!("keys.{name}"),
                    settings::key_change(name, &[]),
                )]);
            }
        }
        KeyCode::Tab | KeyCode::BackTab => page.on_rows = false,
        _ => {}
    }
    Vec::new()
}

/// What Enter does on `row`.
fn choose(
    view: &mut ClientView,
    page: &mut SettingsPage,
    row: Option<&Row>,
    open: &mut bool,
) -> Vec<Effect> {
    let Some(row) = row else {
        return Vec::new();
    };
    match row.item {
        Item::Setting(key) => {
            let Some(s) = catalog::find(key) else {
                return Vec::new();
            };
            let now = s.value(&view.config.config);
            match s.kind {
                Kind::Toggle => {
                    let on = now.as_bool().unwrap_or(false);
                    return save(vec![(key.to_owned(), Change::Set(Value::Boolean(!on)))]);
                }
                Kind::Choice(names) => {
                    let names = names();
                    let at = now
                        .as_str()
                        .and_then(|n| names.iter().position(|c| *c == n));
                    page.mode = SettingsMode::Pick {
                        cursor: at.unwrap_or(0),
                    };
                }
                Kind::Number | Kind::Text | Kind::List => {
                    page.mode = SettingsMode::Type {
                        text: s.typed(&now),
                    };
                }
            }
        }
        Item::Key(_) | Item::Prefix => {
            page.mode = SettingsMode::Record {
                add: false,
                after_prefix: false,
            };
        }
        Item::File(FileAct::Edit) => {
            *open = false;
            return edit_file(view);
        }
        Item::File(FileAct::Reload) => return vec![Effect::ReloadConfig],
        Item::File(FileAct::Storage) => storage::open(view),
        Item::Heading => {}
    }
    Vec::new()
}

/// Backspace on `row`: Termada's default again.
fn reset(row: Option<&Row>) -> Vec<Effect> {
    match row.map(|r| r.item) {
        Some(Item::Setting(key)) => save(vec![(key.to_owned(), Change::Reset)]),
        Some(Item::Key(name)) => save(vec![(format!("keys.{name}"), Change::Reset)]),
        Some(Item::Prefix) => save(vec![(settings::PREFIX.to_owned(), Change::Reset)]),
        _ => Vec::new(),
    }
}

fn pick(page: &mut SettingsPage, row: Option<&Row>, cursor: usize, key: &KeyInput) -> Vec<Effect> {
    let Some(Item::Setting(setting)) = row.map(|r| r.item) else {
        return Vec::new();
    };
    let names = settings::choices(setting);
    let last = names.len().saturating_sub(1);
    let cursor = match key.code {
        KeyCode::Esc | KeyCode::Left | KeyCode::Char('h') => return Vec::new(),
        KeyCode::Up | KeyCode::Char('k') => cursor.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => (cursor + 1).min(last),
        KeyCode::Home => 0,
        KeyCode::End => last,
        KeyCode::Enter | KeyCode::Char(' ') => {
            // Open until the save is done, so a refusal leaves the choice.
            page.mode = SettingsMode::Pick { cursor };
            return names.get(cursor).map_or_else(Vec::new, |name| {
                save(vec![(
                    setting.to_owned(),
                    Change::Set(Value::String((*name).to_owned())),
                )])
            });
        }
        _ => cursor,
    };
    page.mode = SettingsMode::Pick { cursor };
    Vec::new()
}

fn typing(
    view: &mut ClientView,
    page: &mut SettingsPage,
    row: Option<&Row>,
    mut text: String,
    key: &KeyInput,
) -> Vec<Effect> {
    let Some(Item::Setting(setting)) = row.map(|r| r.item) else {
        return Vec::new();
    };
    match key.code {
        KeyCode::Esc => return Vec::new(),
        KeyCode::Enter => {
            let Some(s) = catalog::find(setting) else {
                return Vec::new();
            };
            let parsed = s.parse(&text);
            // Open until the save is done, so a refusal leaves the text.
            page.mode = SettingsMode::Type { text };
            return match parsed {
                Ok(v) => save(vec![(setting.to_owned(), Change::Set(v))]),
                Err(why) => {
                    view.message = Some(why);
                    Vec::new()
                }
            };
        }
        KeyCode::Backspace => {
            text.pop();
        }
        KeyCode::Char('u') if key.mods.contains(Mods::CTRL) => text.clear(),
        KeyCode::Char(c) if key.mods.without(Mods::SHIFT).is_empty() => {
            text.push(c);
        }
        _ => {}
    }
    page.mode = SettingsMode::Type { text };
    Vec::new()
}

/// The next key, or the prefix and then a key, becomes the highlighted
/// action's; Esc cancels. A key another action has is asked about first.
fn record(
    view: &mut ClientView,
    page: &mut SettingsPage,
    row: Option<&Row>,
    (add, after_prefix): (bool, bool),
    key: &KeyInput,
) -> Vec<Effect> {
    let Some(Item::Key(name)) = row.map(|r| r.item) else {
        return Vec::new();
    };
    if key.code == KeyCode::Esc && key.mods.is_empty() {
        return Vec::new();
    }
    if !after_prefix && view.keymap.is_prefix(key) {
        page.mode = SettingsMode::Record {
            add,
            after_prefix: true,
        };
        return Vec::new();
    }
    if !after_prefix && let Err(why) = keymap::check_direct_key(key) {
        view.message = Some(why);
        page.mode = SettingsMode::Record {
            add,
            after_prefix: false,
        };
        return Vec::new();
    }
    let typed = keymap::key_name(key);
    let typed = if after_prefix {
        format!("prefix+{typed}")
    } else {
        typed
    };
    let own = view.keymap.keys_named(name).unwrap_or_default().to_vec();
    let keys: Vec<String> = if add {
        own.into_iter()
            .filter(|k| *k != typed)
            .chain(std::iter::once(typed.clone()))
            .collect()
    } else {
        vec![typed.clone()]
    };
    let holder = keymap::names().into_iter().find(|n| {
        n.name != name
            && view
                .keymap
                .keys_named(n.name)
                .is_some_and(|keys| keys.contains(&typed))
    });
    if let Some(holder) = holder {
        page.mode = SettingsMode::Take {
            keys,
            key: typed,
            from: holder.name,
        };
        return Vec::new();
    }
    save(vec![(
        format!("keys.{name}"),
        settings::key_change(name, &keys),
    )])
}

/// The next key becomes the prefix; Esc cancels. One that cannot be the
/// prefix says why and waits for another, and one an action has is asked
/// about first.
fn record_prefix(view: &mut ClientView, page: &mut SettingsPage, key: &KeyInput) -> Vec<Effect> {
    if key.code == KeyCode::Esc && key.mods.is_empty() {
        return Vec::new();
    }
    let prefix = match keymap::prefix_for(key) {
        Ok(prefix) => prefix,
        Err(why) => {
            view.message = Some(why);
            page.mode = SettingsMode::Record {
                add: false,
                after_prefix: false,
            };
            return Vec::new();
        }
    };
    if let Some((from, held)) = view.keymap.taken_by_prefix(key) {
        page.mode = SettingsMode::Take {
            keys: vec![prefix],
            key: held,
            from,
        };
        return Vec::new();
    }
    save(vec![(
        settings::PREFIX.to_owned(),
        Change::Set(Value::String(prefix)),
    )])
}

/// `y` gives the keys to the highlighted action or the prefix and takes
/// the key off the action that had it, in one save.
fn take(
    view: &mut ClientView,
    page: &mut SettingsPage,
    row: Option<&Row>,
    (keys, taken, from): (Vec<String>, String, &'static str),
    key: &KeyInput,
) -> Vec<Effect> {
    let Some(item) = row.map(|r| r.item) else {
        return Vec::new();
    };
    match key.code {
        KeyCode::Char('y') | KeyCode::Enter => {
            let own = match item {
                Item::Key(name) => (format!("keys.{name}"), settings::key_change(name, &keys)),
                Item::Prefix => (
                    settings::PREFIX.to_owned(),
                    Change::Set(Value::String(keys.concat())),
                ),
                _ => return Vec::new(),
            };
            let left: Vec<String> = view
                .keymap
                .keys_named(from)
                .unwrap_or_default()
                .iter()
                .filter(|k| **k != taken)
                .cloned()
                .collect();
            save(vec![
                (format!("keys.{from}"), settings::key_change(from, &left)),
                own,
            ])
        }
        KeyCode::Char('n') | KeyCode::Esc => Vec::new(),
        _ => {
            page.mode = SettingsMode::Take {
                keys,
                key: taken,
                from,
            };
            Vec::new()
        }
    }
}

fn save(changes: Vec<(String, Change)>) -> Vec<Effect> {
    vec![Effect::SaveSettings(changes)]
}

fn edit_file(view: &ClientView) -> Vec<Effect> {
    view.config_source
        .as_ref()
        .map(|s| Effect::EditConfig(s.termada().to_path_buf()))
        .into_iter()
        .collect()
}

/// Puts the highlighted area or row at `i` of the column clicked, then
/// acts as Enter would on a row.
pub(super) fn click(view: &mut ClientView, mut page: SettingsPage, hit: Hit) -> Vec<Effect> {
    match hit {
        // Opened, as Enter opens it, since on a narrow window the areas
        // are all that shows.
        Hit::Area(i) => {
            page.area = i;
            page.cursor = 0;
            page.on_rows = true;
            page.search = None;
            page.mode = SettingsMode::Browse;
            stay(view, page);
            Vec::new()
        }
        Hit::Row(i) => {
            let heading = settings::rows(view, &page)
                .get(i)
                .is_none_or(|r| r.item == Item::Heading);
            if heading {
                stay(view, page);
                return Vec::new();
            }
            page.cursor = i;
            page.on_rows = true;
            page.mode = SettingsMode::Browse;
            // A click chooses the row whether or not letters were going to
            // the search.
            let typing = std::mem::take(&mut page.typing);
            let effects = key(view, page, &KeyInput::press(KeyCode::Enter));
            if let Some(Overlay::Settings(p)) = view.overlay.as_mut() {
                p.typing = typing;
            }
            effects
        }
        Hit::Choice(i) => {
            page.mode = SettingsMode::Pick { cursor: i };
            key(view, page, &KeyInput::press(KeyCode::Enter))
        }
    }
}

/// Where a click on the page landed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    /// An area in the left column.
    Area(usize),
    /// A row.
    Row(usize),
    /// A choice while choosing.
    Choice(usize),
}
