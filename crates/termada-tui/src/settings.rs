//! The Settings page: what it lists, and [`save`], the one way Termada
//! changes its config file, which `termada config` uses too. The page
//! keeps no settings of its own: it shows the config the window loaded and
//! writes changes to the file, which every window then loads again.
//! Pure, but for [`save`].

use termada_config::catalog::{self, Kind, Section, Setting};
use termada_config::{Change, ConfigError, Loaded};
use toml::Value;

use crate::keymap;
use crate::view::{ClientView, SettingsPage};

/// The prefix's setting.
pub const PREFIX: &str = "keys.prefix";
/// The heading over the prefix among the keys.
const PREFIX_GROUP: &str = "Prefix";

/// What the left column lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Area {
    /// The settings of one section.
    Settings(Section),
    /// Every action's keys.
    Keys,
    /// The config file itself.
    File,
}

impl Area {
    /// Its name.
    pub fn title(self) -> &'static str {
        match self {
            Self::Settings(section) => section.title(),
            Self::Keys => "Keys",
            Self::File => "File",
        }
    }
}

/// Every area, in order.
pub fn areas() -> Vec<Area> {
    Section::ALL
        .into_iter()
        .map(Area::Settings)
        .chain([Area::Keys, Area::File])
        .collect()
}

/// What a row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    /// The setting with this key.
    Setting(&'static str),
    /// The keys of the action with this config name.
    Key(&'static str),
    /// The prefix, which is set by pressing it.
    Prefix,
    /// Something done to the file.
    File(FileAct),
    /// A group's name over its rows, which cannot be chosen.
    Heading,
}

/// What the File area's rows do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileAct {
    /// Open it in an editor.
    Edit,
    /// Load it again now.
    Reload,
    /// The archive's stores.
    Storage,
}

/// One row: what it is called, its value, and whether the file changes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// What it is.
    pub item: Item,
    /// Its name.
    pub label: String,
    /// Its value, as shown.
    pub value: String,
    /// The file sets it to something other than Termada's default.
    pub changed: bool,
    /// An action's keys, each as the chips pressed in turn; empty for
    /// other rows.
    pub keys: Vec<Vec<String>>,
}

/// The rows shown: the search's matches in every area while something is
/// typed, else the highlighted area's.
pub fn rows(view: &ClientView, page: &SettingsPage) -> Vec<Row> {
    match page.search.as_deref().map(str::trim) {
        Some(query) if !query.is_empty() => search(view, query),
        _ => areas()
            .get(page.area)
            .map(|area| area_rows(view, *area))
            .unwrap_or_default(),
    }
}

/// The row the cursor is on: `cursor`, or the first row after it that can
/// be chosen, or the last before it.
pub fn landed(rows: &[Row], cursor: usize) -> usize {
    let can = |i: &usize| rows.get(*i).is_some_and(|r| r.item != Item::Heading);
    (cursor..rows.len())
        .find(can)
        .or_else(|| (0..cursor.min(rows.len())).rev().find(can))
        .unwrap_or(0)
}

/// The row `by` rows of those that can be chosen from `cursor`, stopping
/// at either end.
pub fn moved(rows: &[Row], cursor: usize, by: isize) -> usize {
    let can: Vec<usize> = (0..rows.len())
        .filter(|i| rows[*i].item != Item::Heading)
        .collect();
    let at = can.iter().position(|i| *i >= cursor).unwrap_or(0);
    let to = at
        .saturating_add_signed(by)
        .min(can.len().saturating_sub(1));
    can.get(to).copied().unwrap_or(0)
}

/// `rows` with a heading over each run of the same group.
fn grouped(rows: impl Iterator<Item = (&'static str, Row)>) -> Vec<Row> {
    let mut out = Vec::new();
    let mut last = None;
    for (group, row) in rows {
        if last != Some(group) {
            last = Some(group);
            out.push(Row {
                item: Item::Heading,
                label: group.to_owned(),
                value: String::new(),
                changed: false,
                keys: Vec::new(),
            });
        }
        out.push(row);
    }
    out
}

fn area_rows(view: &ClientView, area: Area) -> Vec<Row> {
    match area {
        Area::Settings(section) => catalog::SETTINGS
            .iter()
            .filter(|s| s.section == section)
            .map(|s| setting_row(view, s))
            .collect(),
        Area::Keys => grouped(
            catalog::find(PREFIX)
                .map(|s| (PREFIX_GROUP, setting_row(view, s)))
                .into_iter()
                .chain(
                    keymap::names()
                        .into_iter()
                        .map(|named| (named.group, key_row(view, &named))),
                ),
        ),
        Area::File => {
            let act = |act, label: &str| Row {
                item: Item::File(act),
                label: label.to_owned(),
                value: String::new(),
                changed: false,
                keys: Vec::new(),
            };
            vec![
                act(FileAct::Edit, "Edit the file"),
                act(FileAct::Reload, "Load it again"),
                act(FileAct::Storage, "Archive storage"),
            ]
        }
    }
}

fn setting_row(view: &ClientView, s: &'static Setting) -> Row {
    let value = s.value(&view.config.config);
    let row = Row {
        item: Item::Setting(s.key),
        label: s.title.to_owned(),
        changed: value != s.default_value(),
        value: s.show(&value),
        keys: Vec::new(),
    };
    if s.key == PREFIX {
        Row {
            item: Item::Prefix,
            keys: vec![vec![view.keymap.prefix_cap()]],
            ..row
        }
    } else {
        row
    }
}

fn key_row(view: &ClientView, named: &keymap::Named) -> Row {
    let keys = view.keymap.keys_named(named.name).unwrap_or_default();
    Row {
        item: Item::Key(named.name),
        label: named.title.clone(),
        value: String::new(),
        changed: view.config.config.keys.bindings.contains_key(named.name),
        keys: keys.iter().map(|k| view.keymap.caps(k)).collect(),
    }
}

/// Rows in every area whose name, key, or help holds `query`, under
/// their groups: the prefix, then actions', as the Keys page opens on them.
fn search(view: &ClientView, query: &str) -> Vec<Row> {
    let query = query.to_lowercase();
    let holds = |text: &str| text.to_lowercase().contains(&query);
    let keys = keymap::names().into_iter().filter_map(|n| {
        let row = key_row(view, &n);
        let pressed = row.keys.iter().any(|k| holds(&k.join(" ")));
        (holds(&n.title) || holds(n.name) || pressed).then_some((n.group, row))
    });
    let (prefix, settings): (Vec<&Setting>, Vec<&Setting>) = catalog::SETTINGS
        .iter()
        .filter(|s| holds(s.title) || holds(s.key) || holds(s.help))
        .partition(|s| s.key == PREFIX);
    let prefix = prefix
        .into_iter()
        .map(|s| (PREFIX_GROUP, setting_row(view, s)));
    let settings = settings
        .into_iter()
        .map(|s| (s.section.title(), setting_row(view, s)));
    grouped(prefix.chain(keys).chain(settings))
}

/// What to say about the highlighted row: its help, when a change shows,
/// its key in the file, and its default.
pub fn about(view: &ClientView, item: Item) -> Vec<String> {
    match item {
        Item::Setting(key) => {
            let Some(s) = catalog::find(key) else {
                return Vec::new();
            };
            let default = s.show(&s.default_value());
            let mut lines = vec![s.help.to_owned()];
            let note = s
                .applies
                .note()
                .map(|n| format!(" · {n}"))
                .unwrap_or_default();
            lines.push(format!("{key} · default {default}{note}"));
            lines
        }
        Item::Key(name) => {
            let defaults = keymap::names()
                .into_iter()
                .find(|n| n.name == name)
                .map(|n| {
                    n.defaults
                        .iter()
                        .map(|k| view.keymap.caps(k).join(" "))
                        .collect::<Vec<_>>()
                        .join(" · ")
                })
                .filter(|d| !d.is_empty())
                .unwrap_or_else(|| "none".to_owned());
            vec![format!("keys.{name} · default {defaults}")]
        }
        Item::Prefix => about(view, Item::Setting(PREFIX)),
        Item::Heading => Vec::new(),
        Item::File(FileAct::Edit) => {
            vec![
                "Opens the file in your editor, or on another machine's pane that machine's file, which its daemon reads. Windows load it again when you save."
                    .into(),
            ]
        }
        Item::File(FileAct::Reload) => vec!["Loads the file again now (prefix R).".into()],
        Item::File(FileAct::Storage) => vec!["Where archived sessions are kept.".into()],
    }
}

/// The File area's lines: where the file is, whether it loaded, and what
/// it sets that Termada does not use.
pub fn file_lines(view: &ClientView) -> Vec<(String, bool)> {
    let source = view.config_source.as_ref();
    let path = source.map_or_else(
        || "none: set HOME or TERMADA_HOME".to_owned(),
        |s| format!("This device's file: {}", s.file().display()),
    );
    let mut lines = vec![(path, false)];
    if let Some(e) = &view.config_error {
        lines.push((format!("not loaded: {e}"), true));
    }
    lines.extend(
        view.config
            .warnings
            .iter()
            .chain(view.keymap.warnings())
            .cloned()
            .chain(crate::theme::warnings(&view.config.config.theme))
            .map(|w| (w, true)),
    );
    lines
}

/// The choices of the setting with `key`, when it is one of a few.
pub fn choices(key: &str) -> Vec<String> {
    match catalog::find(key).map(|s| s.kind) {
        Some(Kind::Choice(names)) => names(),
        _ => Vec::new(),
    }
}

/// How setting `key`'s choice `name` shows.
pub fn choice_label(key: &str, name: &str) -> String {
    catalog::find(key).map_or_else(
        || name.to_owned(),
        |s| s.show(&Value::String(name.to_owned())),
    )
}

/// The change that gives action `name` exactly `keys`: none in the file
/// when they are its defaults.
pub fn key_change(name: &str, keys: &[String]) -> Change {
    let defaults = keymap::names()
        .into_iter()
        .find(|n| n.name == name)
        .map(|n| n.defaults)
        .unwrap_or_default();
    if keys.iter().map(String::as_str).eq(defaults.iter().copied()) {
        Change::Reset
    } else {
        Change::Set(Value::Array(
            keys.iter().map(|k| Value::String(k.clone())).collect(),
        ))
    }
}

/// Makes `changes` to the config file in use. Key bindings are
/// checked as the window would read them, so a file that would not load
/// is never saved. Gives the settings now in force.
pub fn save(changes: &[(String, Change)]) -> Result<Loaded, ConfigError> {
    let source = termada_config::source().ok_or(ConfigError::NoFolder)?;
    let path = source.termada().to_path_buf();
    let keys = changes.iter().any(|(key, _)| key.starts_with("keys."));
    let names: Vec<&str> = changes
        .iter()
        .filter_map(|(key, _)| key.strip_prefix("keys."))
        .collect();
    let changes: Vec<(&str, Change)> = changes
        .iter()
        .map(|(key, change)| (key.as_str(), change.clone()))
        .collect();
    termada_config::change(&path, &changes, |loaded| {
        if !keys {
            Ok(())
        } else {
            keymap::check(&loaded.config.keys, &path, &names)
        }
    })
}

/// Why a change was refused, without the advice to fix the file, which
/// was left as it was.
pub fn refusal(e: &ConfigError) -> String {
    match e {
        ConfigError::Value { key, message, .. } => format!("{key}: {message}"),
        other => other.to_string(),
    }
}
