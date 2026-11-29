//! Changing the config file in place: setting and resetting keys, adding
//! and removing archive stores, keeping every other line, comment, and
//! order as the person wrote them.

use std::path::Path;

use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, TableLike, value};

use crate::{ConfigError, Loaded, StoreConfig, StoreKind, catalog, parse};

/// What to do to one key.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// Give it this value.
    Set(toml::Value),
    /// Take it out of the file, so Termada's default applies.
    Reset,
}

// Settings are switches, numbers, text and lists of text, never floats, so
// a change equals itself.
impl Eq for Change {}

/// Makes `changes` to the config file at `path`, made if missing, in one
/// save. A setting given its default, or reset, is taken out of the file,
/// so the file holds only what the person changed; so is any older name
/// for it. The file must still load, or nothing is saved and the reader's
/// error, or `check`'s, says why. Gives the settings now in force.
pub fn change(
    path: &Path,
    changes: &[(&str, Change)],
    check: impl Fn(&Loaded) -> Result<(), ConfigError>,
) -> Result<Loaded, ConfigError> {
    let text = read(path)?;
    let mut doc = document(&text, path)?;
    for (key, change) in changes {
        let setting = catalog::find(key);
        for older in setting.into_iter().flat_map(|s| s.older) {
            unset(doc.as_table_mut(), &segments(older));
        }
        match change {
            Change::Set(v) if setting.is_none_or(|s| s.default_value() != *v) => {
                set(doc.as_table_mut(), &segments(key), v, path, key)?;
            }
            _ => unset(doc.as_table_mut(), &segments(key)),
        }
    }
    let out = doc.to_string();
    let loaded = parse(&out, path)?;
    check(&loaded)?;
    if out != text {
        save(path, &out).map_err(|source| ConfigError::Write {
            path: path.to_path_buf(),
            source,
        })?;
    }
    Ok(loaded)
}

fn segments(key: &str) -> Vec<&str> {
    key.split('.').collect()
}

fn read(path: &Path) -> Result<String, ConfigError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(source) => Err(ConfigError::Read {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// Sets the key at `at` under `table`, making the tables on the way; a
/// value already there keeps its place and its comment.
fn set(
    table: &mut dyn TableLike,
    at: &[&str],
    v: &toml::Value,
    path: &Path,
    key: &str,
) -> Result<(), ConfigError> {
    let not_table = || ConfigError::Value {
        path: path.to_path_buf(),
        key: key.to_owned(),
        message: "a part of it is not a table in the file, so it cannot be set here".into(),
    };
    match at {
        [] => Err(not_table()),
        [leaf] => {
            let mut new: toml_edit::Value = v.to_string().parse().map_err(|_| not_table())?;
            if let Some(old) = table.get(leaf).and_then(Item::as_value) {
                *new.decor_mut() = old.decor().clone();
            }
            table.insert(leaf, Item::Value(new));
            Ok(())
        }
        [first, rest @ ..] => {
            if table.get(first).is_none() {
                let mut t = Table::new();
                t.set_implicit(true);
                table.insert(first, Item::Table(t));
            }
            let next = table
                .get_mut(first)
                .and_then(Item::as_table_like_mut)
                .ok_or_else(not_table)?;
            set(next, rest, v, path, key)
        }
    }
}

/// Takes the key at `at` out from under `table`, and any table on the way
/// it leaves empty that has no comment of its own.
fn unset(table: &mut dyn TableLike, at: &[&str]) {
    match at {
        [] => {}
        [leaf] => {
            table.remove(leaf);
        }
        [first, rest @ ..] => {
            let Some(next) = table.get_mut(first).and_then(Item::as_table_like_mut) else {
                return;
            };
            unset(next, rest);
            let bare = table.get(first).is_some_and(|item| match item {
                Item::Table(t) => {
                    t.is_empty()
                        && t.decor()
                            .prefix()
                            .and_then(|p| p.as_str())
                            .is_none_or(|p| !p.contains('#'))
                }
                other => other.as_table_like().is_some_and(TableLike::is_empty),
            });
            if bare {
                table.remove(first);
            }
        }
    }
}

/// `text` with `store` added as one more `[[archive.store]]`. The result
/// must still load: a store whose settings it cannot use is refused.
pub fn add_store(text: &str, store: &StoreConfig, path: &Path) -> Result<String, ConfigError> {
    let mut doc = document(text, path)?;
    let archive = doc.entry("archive").or_insert_with(|| {
        let mut t = Table::new();
        t.set_implicit(true);
        Item::Table(t)
    });
    let not_table = |key: &str| ConfigError::Value {
        path: path.to_path_buf(),
        key: key.into(),
        message: "expected a table, so stores cannot be added".into(),
    };
    let archive = archive.as_table_mut().ok_or_else(|| not_table("archive"))?;
    let stores = archive
        .entry("store")
        .or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()))
        .as_array_of_tables_mut()
        .ok_or_else(|| not_table("archive.store"))?;
    let mut t = Table::new();
    t["name"] = value(&store.name);
    t["kind"] = value(store.kind.name());
    if !store.bucket.is_empty() {
        t["bucket"] = value(&store.bucket);
    }
    for (key, v) in [
        ("machine", &store.machine),
        ("region", &store.region),
        ("endpoint", &store.endpoint),
        ("account", &store.account),
        ("profile", &store.profile),
    ] {
        if let Some(v) = v {
            t[key] = value(v);
        }
    }
    if store.kind != StoreKind::Machine && store.prefix != "termada/" {
        t["prefix"] = value(&store.prefix);
    }
    stores.push(t);
    let out = doc.to_string();
    parse(&out, path)?;
    Ok(out)
}

/// `text` without the store called `name`. Refused while a rule sends to
/// it, since the file would no longer load.
pub fn remove_store(text: &str, name: &str, path: &Path) -> Result<String, ConfigError> {
    let archive = parse(text, path)?.config.archive;
    let refuse = |message: String| ConfigError::Value {
        path: path.to_path_buf(),
        key: "archive.store".into(),
        message,
    };
    if archive.store(name).is_none() {
        return Err(refuse(format!("no store is named {name}")));
    }
    let named = |stores: &[String]| stores.iter().any(|s| s == name);
    if named(&archive.default.stores) {
        return Err(refuse(
            "the default rule (send_to in [archive]) sends to it: take it out of the rule first"
                .into(),
        ));
    }
    if let Some((folder, _)) = archive.projects.iter().find(|(_, r)| named(&r.stores)) {
        return Err(refuse(format!(
            "the rule for {} sends to it: take it out of the rule first",
            folder.display()
        )));
    }
    let mut doc = document(text, path)?;
    if let Some(archive) = doc.get_mut("archive").and_then(Item::as_table_mut) {
        if let Some(stores) = archive
            .get_mut("store")
            .and_then(Item::as_array_of_tables_mut)
        {
            let at = stores
                .iter()
                .position(|t| t.get("name").and_then(Item::as_str) == Some(name));
            if let Some(at) = at {
                stores.remove(at);
            }
            if stores.is_empty() {
                archive.remove("store");
            }
        }
        if archive.is_empty() && archive.is_implicit() {
            doc.remove("archive");
        }
    }
    Ok(doc.to_string())
}

/// Sets `[ui] reload_on_change` to `on` in the config file at `path`,
/// creating the file if there is none.
pub fn set_reload_on_change(path: &Path, on: bool) -> Result<(), ConfigError> {
    change(
        path,
        &[("ui.reload_on_change", Change::Set(toml::Value::Boolean(on)))],
        |_| Ok(()),
    )
    .map(|_| ())
}

/// Writes `text` as the config file at `path`, whole or not at all: a new
/// one is readable by this user only, and one kept in a dotfiles folder
/// stays linked.
pub fn save(path: &Path, text: &str) -> std::io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other(format!("{} has no folder", path.display())))?;
    std::fs::create_dir_all(dir)?;
    termada_support::fs::write(path, text.as_bytes(), 0o600)
}

fn document(text: &str, path: &Path) -> Result<DocumentMut, ConfigError> {
    text.parse()
        .map_err(|e: toml_edit::TomlError| ConfigError::Parse {
            path: path.to_path_buf(),
            message: e.to_string().trim_end().replace('\n', " "),
        })
}
