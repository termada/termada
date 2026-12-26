//! Termada's MCP server in an agent's settings: the entry that gives the
//! agent the tools to list the other agents, read one, and message one.
//! Each agent lists its servers in its own file and format. Install adds
//! Termada's entry, and remove takes out that entry and whatever install
//! created to hold it; everything else in the file stays as it was.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use jsonc_parser::cst::{CstInputValue, CstObject};
use serde::{Deserialize, Serialize};
use toml_edit::{Array, DocumentMut, Item, Table};

use crate::hermes_config;
use crate::install::{
    self, InstallError, io_err, mcp_servers, missing_dirs, parse, root_object, shape_err,
};

/// The server's name in every agent's settings.
pub const SERVER: &str = "termada";

/// The command's argument that starts the server.
pub(crate) const ARG: &str = "mcp";

/// Where and how an agent lists its MCP servers.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Servers {
    file: File,
    format: Format,
    /// The `_meta` field of a tool call that holds the calling
    /// conversation's ID, for an agent that sends one.
    pub(crate) caller: Option<&'static str>,
}

impl Servers {
    /// The same servers, for an agent whose tool calls name their
    /// conversation in the `_meta` field `caller`.
    pub(crate) const fn called_by(self, caller: &'static str) -> Self {
        Self {
            caller: Some(caller),
            ..self
        }
    }
}

/// The file that lists an agent's servers.
#[derive(Debug, Clone, Copy)]
enum File {
    /// Claude Code's user config; see [`claude_file`].
    Claude,
    /// In the agent's folder: the first of these that is there, else the
    /// first.
    In(&'static [&'static str]),
}

/// How the file lists the servers.
#[derive(Debug, Clone, Copy)]
enum Format {
    /// JSON, the servers in the object at this path, Termada's as `Entry`
    /// gives it.
    Json(&'static [&'static str], Entry),
    /// TOML, a `[mcp_servers.<name>]` table with `command` and `args`.
    Toml,
    /// Hermes Agent's YAML, `mcp_servers.<name>` with `command` and `args`.
    Yaml,
}

/// Termada's entry in a JSON list of servers.
#[derive(Debug, Clone, Copy)]
enum Entry {
    /// `{ "type": "stdio", "command": …, "args": ["mcp"] }`.
    Stdio,
    /// `{ "command": …, "args": ["mcp"] }`.
    Plain,
    /// `{ "type": "local", "command": [command, "mcp"] }`, as OpenCode and
    /// Kilo read it.
    Local,
}

/// The JSON key most agents list their servers under.
const MCP_SERVERS: &[&str] = &["mcpServers"];

/// The TOML table of servers.
const TOML_KEY: &str = "mcp_servers";

/// Claude Code's servers: its user config.
pub(crate) const CLAUDE: Servers = Servers {
    file: File::Claude,
    format: Format::Json(MCP_SERVERS, Entry::Stdio),
    caller: None,
};

/// `[mcp_servers.<name>]` in the agent's `config.toml`.
pub(crate) const CONFIG_TOML: Servers = Servers {
    file: File::In(&["config.toml"]),
    format: Format::Toml,
    caller: None,
};

/// `mcp_servers.<name>` in Hermes Agent's `config.yaml`.
pub(crate) const HERMES: Servers = Servers {
    file: File::In(&["config.yaml"]),
    format: Format::Yaml,
    caller: None,
};

/// OpenCode's `mcp.servers.<name>` in `opencode.json`, or in
/// `opencode.jsonc` when only that one is there.
pub(crate) const OPENCODE: Servers = Servers {
    file: File::In(&["opencode.json", "opencode.jsonc"]),
    format: Format::Json(&["mcp", "servers"], Entry::Local),
    caller: None,
};

/// Kilo's `mcp.<name>` in `kilo.json`, or in `kilo.jsonc` when only that
/// one is there.
pub(crate) const KILO: Servers = Servers {
    file: File::In(&["kilo.json", "kilo.jsonc"]),
    format: Format::Json(&["mcp"], Entry::Local),
    caller: None,
};

/// `mcpServers.<name>` as `{ "command": …, "args": […] }` in `file`, in the
/// agent's folder.
pub(crate) const fn mcp_servers_in(file: &'static [&'static str]) -> Servers {
    Servers {
        file: File::In(file),
        format: Format::Json(MCP_SERVERS, Entry::Plain),
        caller: None,
    }
}

/// The MCP entry install added, so remove takes exactly that.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpEdit {
    /// The file that lists the agent's servers.
    pub file: PathBuf,
    /// The file did not exist before.
    pub created_file: bool,
    /// The file had no list of servers before.
    pub created_list: bool,
    /// The object holding the list was missing too (OpenCode's `mcp`).
    #[serde(default)]
    pub created_parent: bool,
    /// Folders created for the file, outermost first.
    #[serde(default)]
    pub created_dirs: Vec<PathBuf>,
}

/// What install created to hold Termada's entry.
#[derive(Debug, Clone, Copy, Default)]
struct Created {
    list: bool,
    parent: bool,
}

/// The file that lists `agent`'s MCP servers, or `None` when Termada does
/// not add its server to that agent.
pub fn file(
    agent: &str,
    settings: &Path,
    env: &dyn Fn(&str) -> Option<OsString>,
) -> Result<Option<PathBuf>, InstallError> {
    let Some(servers) = mcp_servers(agent)? else {
        return Ok(None);
    };
    Ok(Some(match servers.file {
        File::Claude => claude_file(env)?,
        File::In(names) => {
            let home = install::agent_dir(agent, settings).unwrap_or_default();
            names
                .iter()
                .map(|name| home.join(name))
                .find(|path| path.is_file())
                .unwrap_or_else(|| home.join(names[0]))
        }
    }))
}

/// Claude Code's user config: `.config.json` in its settings folder when
/// that file holds anything (an old Claude Code's), else `.claude.json` in
/// the folder `CLAUDE_CONFIG_DIR` names, else in the home folder.
fn claude_file(env: &dyn Fn(&str) -> Option<OsString>) -> Result<PathBuf, InstallError> {
    let settings = install::settings_file("claude", env)?;
    let dir = settings.parent().unwrap_or_else(|| Path::new("."));
    let old = dir.join(".config.json");
    if fs::metadata(&old).is_ok_and(|m| m.is_file() && m.len() > 0) {
        return Ok(old);
    }
    let set = |name: &str| env(name).filter(|v| !v.is_empty());
    let base = match set("CLAUDE_CONFIG_DIR") {
        Some(_) => dir.to_path_buf(),
        None => set("HOME").map(PathBuf::from).ok_or(InstallError::NoHome)?,
    };
    Ok(base.join(".claude.json"))
}

/// Adds Termada's server, run as `command mcp`, to `agent`'s MCP servers,
/// or brings an entry already there up to date. `None` when Termada does
/// not add its server to that agent.
pub fn install(
    agent: &str,
    settings: &Path,
    env: &dyn Fn(&str) -> Option<OsString>,
    command: &Path,
) -> Result<Option<McpEdit>, InstallError> {
    let (Some(servers), Some(file)) = (mcp_servers(agent)?, file(agent, settings, env)?) else {
        return Ok(None);
    };
    let command = command.display().to_string();
    let created_dirs = missing_dirs(file.parent())?;
    for dir in &created_dirs {
        fs::create_dir(dir).map_err(io_err("create", dir))?;
    }
    for _ in 0..TRIES {
        let before = read(&file)?;
        let (after, created) = match servers.format {
            Format::Json(path, entry) => add_json(before.as_deref(), &file, path, entry, &command)?,
            Format::Toml => add_toml(before.as_deref(), &file, &command)?,
            Format::Yaml => {
                let (text, list) =
                    hermes_config::add_server(before.as_deref().unwrap_or(""), &command)
                        .map_err(|reason| shape_err(&file, reason))?;
                (
                    text,
                    Created {
                        list,
                        parent: false,
                    },
                )
            }
        };
        if before.as_deref() == Some(after.as_str()) || replace(&file, before.as_deref(), &after)? {
            return Ok(Some(McpEdit {
                created_file: before.is_none(),
                created_list: created.list,
                created_parent: created.parent,
                created_dirs,
                file,
            }));
        }
    }
    Err(InstallError::Busy { path: file })
}

/// How many times an edit is made again when a running agent rewrote the
/// file meanwhile; agents such as Claude Code rewrite theirs often.
const TRIES: usize = 3;

/// Writes `after` over `file` unless it no longer holds `before`, the
/// text the edit was made on.
fn replace(file: &Path, before: Option<&str>, after: &str) -> Result<bool, InstallError> {
    termada_support::fs::write_if_unchanged(
        file,
        before.map(str::as_bytes),
        after.as_bytes(),
        0o600,
    )
    .map_err(io_err("write", file))
}

/// Takes Termada's server out of `agent`'s MCP servers, with the list and
/// file install created for it once nothing else is in them. Without the
/// install's record, only the entry goes.
pub fn remove(
    agent: &str,
    settings: &Path,
    env: &dyn Fn(&str) -> Option<OsString>,
    edit: Option<&McpEdit>,
) -> Result<(), InstallError> {
    let Some(servers) = mcp_servers(agent)? else {
        return Ok(());
    };
    let file = match edit {
        Some(edit) => edit.file.clone(),
        None => match file(agent, settings, env)? {
            Some(file) => file,
            None => return Ok(()),
        },
    };
    let created = Created {
        list: edit.is_some_and(|e| e.created_list),
        parent: edit.is_some_and(|e| e.created_parent),
    };
    let mut tries = 0..TRIES;
    while let Some(text) = read(&file)? {
        if tries.next().is_none() {
            return Err(InstallError::Busy { path: file });
        }
        let rest = match servers.format {
            Format::Json(path, _) => remove_json(&text, &file, path, created)?,
            Format::Toml => remove_toml(&text, &file, created.list)?,
            Format::Yaml => hermes_config::remove_server(&text, created.list),
        };
        if edit.is_some_and(|e| e.created_file) && empty(servers.format, &rest) {
            fs::remove_file(&file).map_err(io_err("remove", &file))?;
            break;
        }
        if rest == text || replace(&file, Some(&text), &rest)? {
            break;
        }
    }
    // Innermost first; a folder that holds anything else stays.
    for dir in edit.map_or(&[][..], |e| &e.created_dirs).iter().rev() {
        let _ = fs::remove_dir(dir);
    }
    Ok(())
}

/// Whether `agent`'s MCP servers include Termada's; `None` when Termada
/// does not add its server to that agent.
pub fn installed(
    agent: &str,
    settings: &Path,
    env: &dyn Fn(&str) -> Option<OsString>,
) -> Result<Option<bool>, InstallError> {
    let (Some(servers), Some(file)) = (mcp_servers(agent)?, file(agent, settings, env)?) else {
        return Ok(None);
    };
    let Some(text) = read(&file)? else {
        return Ok(Some(false));
    };
    Ok(Some(match servers.format {
        Format::Json(path, _) => {
            let root = parse(&text, &file)?;
            list(&root_object(&root, &file)?, path).is_some_and(|s| s.get(SERVER).is_some())
        }
        Format::Toml => toml_doc(&text, &file)?
            .get(TOML_KEY)
            .and_then(Item::as_table_like)
            .is_some_and(|s| s.contains_key(SERVER)),
        Format::Yaml => hermes_config::has_server(&text),
    }))
}

/// The file's text, or `None` when there is no file.
fn read(file: &Path) -> Result<Option<String>, InstallError> {
    match fs::read_to_string(file) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_err("read", file)(e)),
    }
}

/// Whether a file holds nothing once Termada's entry is out.
fn empty(format: Format, text: &str) -> bool {
    match format {
        Format::Json(..) => {
            jsonc_parser::parse_to_serde_value::<serde_json::Value>(text, &Default::default())
                .is_ok_and(|v| v.as_object().is_some_and(serde_json::Map::is_empty))
        }
        Format::Toml | Format::Yaml => text.trim().is_empty(),
    }
}

/// Termada's entry for `command`, as the file holds it.
fn entry(kind: Entry, command: &str) -> CstInputValue {
    let text = |v: &str| CstInputValue::String(v.into());
    let field = |key: &str, value| (key.to_owned(), value);
    let args = || field("args", CstInputValue::Array(vec![text(ARG)]));
    CstInputValue::Object(match kind {
        Entry::Stdio => vec![
            field("type", text("stdio")),
            field("command", text(command)),
            args(),
        ],
        Entry::Plain => vec![field("command", text(command)), args()],
        Entry::Local => vec![
            field("type", text("local")),
            field(
                "command",
                CstInputValue::Array(vec![text(command), text(ARG)]),
            ),
        ],
    })
}

/// A value to write, as it reads back.
fn read_back(value: &CstInputValue) -> serde_json::Value {
    use serde_json::Value;
    match value {
        CstInputValue::Null => Value::Null,
        CstInputValue::Bool(b) => Value::Bool(*b),
        CstInputValue::Number(n) => serde_json::from_str(n).unwrap_or(Value::Null),
        CstInputValue::String(s) => Value::String(s.clone()),
        CstInputValue::Array(items) => Value::Array(items.iter().map(read_back).collect()),
        CstInputValue::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(k, v)| (k.clone(), read_back(v)))
                .collect(),
        ),
    }
}

/// The object at `path` under `object`, when every step is there.
fn list(object: &CstObject, path: &[&str]) -> Option<CstObject> {
    path.iter()
        .try_fold(object.clone(), |at, key| at.object_value(key))
}

/// The JSON with Termada's server set in the list at `path`, and what
/// install created to hold it.
fn add_json(
    text: Option<&str>,
    file: &Path,
    path: &[&str],
    kind: Entry,
    command: &str,
) -> Result<(String, Created), InstallError> {
    let root = parse(text.unwrap_or("{}\n"), file)?;
    let mut servers = root_object(&root, file)?;
    let mut missing = Vec::with_capacity(path.len());
    for key in path {
        missing.push(servers.get(key).is_none());
        servers = servers
            .object_value_or_create(key)
            .ok_or_else(|| shape_err(file, format!("\"{}\" must be an object", path.join("."))))?;
    }
    let wanted = entry(kind, command);
    let current = root.to_serde_value().and_then(|v| {
        path.iter()
            .try_fold(&v, |at, key| at.get(key))
            .and_then(|s| s.get(SERVER))
            .cloned()
    });
    match servers.get(SERVER) {
        Some(_) if current == Some(read_back(&wanted)) => {}
        Some(prop) => prop.set_value(wanted),
        None => drop(servers.append(SERVER, wanted)),
    }
    let created = Created {
        list: missing.last() == Some(&true),
        parent: missing.len() > 1 && missing[missing.len() - 2],
    };
    Ok((root.to_string(), created))
}

/// The JSON without Termada's server, and without the list and its parent
/// when install created them and nothing else is in them.
fn remove_json(
    text: &str,
    file: &Path,
    path: &[&str],
    created: Created,
) -> Result<String, InstallError> {
    let root = parse(text, file)?;
    let top = root_object(&root, file)?;
    // The objects from the top down to the list.
    let mut chain = vec![top];
    for key in path {
        match chain.last().and_then(|at| at.object_value(key)) {
            Some(next) => chain.push(next),
            None => return Ok(text.to_owned()),
        }
    }
    if let Some(prop) = chain.last().and_then(|servers| servers.get(SERVER)) {
        prop.remove();
    }
    // Innermost first: the list, then the object holding it.
    for (up, made) in [created.list, created.parent].into_iter().enumerate() {
        let Some(level) = path.len().checked_sub(up).filter(|&l| l > 0) else {
            break;
        };
        if !made || !chain[level].properties().is_empty() {
            break;
        }
        if let Some(prop) = chain[level - 1].get(path[level - 1]) {
            prop.remove();
        }
    }
    Ok(root.to_string())
}

fn toml_doc(text: &str, file: &Path) -> Result<DocumentMut, InstallError> {
    text.parse()
        .map_err(|e: toml_edit::TomlError| InstallError::Parse {
            path: file.to_path_buf(),
            reason: e.to_string(),
        })
}

/// The TOML with Termada's server table set, and whether the servers table
/// was created.
fn add_toml(
    text: Option<&str>,
    file: &Path,
    command: &str,
) -> Result<(String, Created), InstallError> {
    let mut doc = toml_doc(text.unwrap_or(""), file)?;
    let created_list = !doc.contains_key(TOML_KEY);
    if created_list {
        let mut servers = Table::new();
        servers.set_implicit(true);
        doc.insert(TOML_KEY, Item::Table(servers));
    }
    let servers = doc[TOML_KEY]
        .as_table_mut()
        .ok_or_else(|| shape_err(file, format!("\"{TOML_KEY}\" must be a table")))?;
    let wanted = |t: &Table| {
        t.get("command").and_then(Item::as_str) == Some(command)
            && t.get("args")
                .and_then(Item::as_array)
                .is_some_and(|a| a.len() == 1 && a.get(0).and_then(|v| v.as_str()) == Some(ARG))
    };
    if !servers
        .get(SERVER)
        .and_then(Item::as_table)
        .is_some_and(wanted)
    {
        let mut entry = Table::new();
        entry.insert("command", toml_edit::value(command));
        entry.insert("args", toml_edit::value(Array::from_iter([ARG])));
        servers.insert(SERVER, Item::Table(entry));
    }
    let created = Created {
        list: created_list,
        parent: false,
    };
    Ok((doc.to_string(), created))
}

/// The TOML without Termada's server table, and without the servers table
/// when install created it and nothing else is in it.
fn remove_toml(text: &str, file: &Path, created_list: bool) -> Result<String, InstallError> {
    let mut doc = toml_doc(text, file)?;
    let Some(servers) = doc.get_mut(TOML_KEY).and_then(Item::as_table_like_mut) else {
        return Ok(text.to_owned());
    };
    if servers.remove(SERVER).is_none() {
        return Ok(text.to_owned());
    }
    if created_list && servers.is_empty() {
        doc.remove(TOML_KEY);
    }
    Ok(doc.to_string())
}
