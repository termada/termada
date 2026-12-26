//! Installs and removes an agent's integration beside the user's own
//! settings: the shared hook script and the agent's hook entries, or the
//! plugin files it loads, and Termada's MCP server where it lists servers.
//! Each agent's entry in `TARGETS` says where its files are and in which
//! shape. An install record lets remove take exactly what install added.
//!
//! Adapted from Herdr's `src/integration/claude_settings.rs` (Copyright Herdr
//! contributors, Apache-2.0; see NOTICE). Changes: one hook entry per event
//! that runs a script calling `termada pane hook`, an install record so remove
//! takes exactly what install added, and edits through jsonc-parser's CST
//! only, so comments and formatting outside those entries stay as they were.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use jsonc_parser::ParseOptions;
use jsonc_parser::cst::{CstArray, CstInputValue, CstNode, CstObject, CstRootNode};
use serde::{Deserialize, Serialize};

use crate::agent_hooks::HookAction;
use crate::codex_config::{self, FeatureChange};
use crate::hooks::PERMISSION_WAIT_SECS;
use crate::mcp_config::{self, McpEdit, Servers};
use crate::plans::{PlanShape, PlanTool};
use crate::{hermes_config, kimi_config, opencode_config};

mod entries;
mod plugins;
mod record;
mod targets;

pub(crate) use entries::*;
use plugins::*;
pub use record::*;
use targets::*;

/// The hook script for every agent; `@AGENT@` stands for the agent's ID.
const SCRIPT_TEMPLATE: &str = include_str!("../integrations/termada-agent-state.sh");

/// The script's file name.
const SCRIPT_NAME: &str = "termada-agent-state.sh";

/// Claude Code's documented `SessionStart` sources.
const SESSION_START: Matcher = Matcher::Text("^(startup|resume|clear|compact|fork)$");

/// Seconds an agent waits for a hook that only reports.
const TIMEOUT_SECS: u32 = 10;
/// The longest Codex lets its `Interrupt` and `SessionEnd` hooks run; it
/// warns at every start about a longer one.
const CODEX_ENDING_SECS: u32 = 3;

/// A plugin file's text as installed for `target`: its agent's plan tools
/// written into the slot for them, so the plugin passes on their calls.
fn plugin_text(target: &Target, text: &str) -> String {
    let names: Vec<&str> = target.plan_tools.iter().map(|t| t.name).collect();
    text.replace(PLAN_TOOLS_SLOT, &serde_json::Value::from(names).to_string())
}

/// `agent`'s plan tools; none for an agent Termada has no integration for,
/// or whose plan it cannot read.
pub(crate) fn plan_tools(agent: &str) -> &'static [PlanTool] {
    target(agent).map_or(&[], |t| t.plan_tools)
}

/// `agent`'s tools that write files, as its hooks name them; none for an
/// agent Termada has no integration for.
pub(crate) fn edit_tools(agent: &str) -> &'static [&'static str] {
    target(agent).map_or(&[], |t| t.edit_tools)
}

/// The regular expression a hook entry's `matcher` holds, if any.
fn matcher(target: &Target, hook: &Hook) -> Option<String> {
    match hook.matcher? {
        Matcher::Text(text) => Some(text.to_owned()),
        Matcher::Edits => Some(format!("^({})$", target.edit_tools.join("|"))),
        Matcher::Finished => {
            let plans = target.plan_tools.iter().map(|t| t.name);
            let tools: Vec<&str> = target.edit_tools.iter().copied().chain(plans).collect();
            Some(format!("^({})$", tools.join("|")))
        }
    }
}

fn target(agent: &str) -> Result<&'static Target, InstallError> {
    TARGETS
        .iter()
        .find(|t| t.agent == agent)
        .ok_or_else(|| InstallError::UnknownAgent {
            agent: agent.to_owned(),
            known: agents().collect::<Vec<_>>().join(", "),
        })
}

/// Where `agent` lists its MCP servers, when Termada adds its own.
pub(crate) fn mcp_servers(agent: &str) -> Result<Option<Servers>, InstallError> {
    Ok(target(agent)?.mcp)
}

/// Each agent whose tool calls name their conversation, and the `_meta`
/// field that holds its ID.
pub fn callers() -> impl Iterator<Item = (&'static str, &'static str)> {
    TARGETS
        .iter()
        .filter_map(|t| Some((t.agent, t.mcp?.caller?)))
}

/// Every agent with an integration, in a stable order.
pub fn agents() -> impl Iterator<Item = &'static str> {
    TARGETS.iter().map(|t| t.agent)
}

/// The agents whose hooks run the shared hook script, which hands each
/// event to `termada pane hook <agent>`; plugins report on their own.
pub fn hook_agents() -> impl Iterator<Item = &'static str> {
    TARGETS
        .iter()
        .filter(|t| !matches!(t.shape, Shape::Plugin { .. } | Shape::OpenCode))
        .map(|t| t.agent)
}

/// The agent's name in messages, such as "Claude Code".
pub fn display_name(agent: &str) -> Option<&'static str> {
    target(agent).ok().map(|t| t.name)
}

/// The agent's own folder, given its hooks file; its existence says the
/// agent is on the machine.
pub fn agent_dir(agent: &str, settings: &Path) -> Option<PathBuf> {
    Some(agent_home(target(agent).ok()?, settings)?.to_path_buf())
}

/// Whether `agent` is on this machine: its own folder is there, or its
/// `settings` has Termada's hooks or cannot be read.
pub fn is_here(agent: &str, settings: &Path) -> bool {
    !matches!(installed(agent, settings), Ok(false))
        || agent_dir(agent, settings).is_some_and(|d| d.is_dir())
}

/// How an agent stands with Termada: what `termada connect` would do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connection {
    /// Termada's hooks are not in its settings; connecting adds them.
    Missing,
    /// Older hooks, or Termada's tools are missing; connecting updates them.
    Outdated,
    /// Connected and current.
    Current,
}

/// How `agent`, whose hooks are in `settings`, stands with Termada, whose
/// binary is `bin`.
pub fn connection(
    agent: &str,
    settings: &Path,
    env: &dyn Fn(&str) -> Option<OsString>,
    bin: &Path,
) -> Result<Connection, InstallError> {
    Ok(match status(agent, settings, bin)? {
        IntegrationStatus::NotInstalled => Connection::Missing,
        IntegrationStatus::Outdated => Connection::Outdated,
        IntegrationStatus::Installed => match mcp_config::installed(agent, settings, env)? {
            Some(false) => Connection::Outdated,
            Some(true) | None => Connection::Current,
        },
    })
}

/// The agents on this machine, by `env`, that `termada connect` run as
/// `bin` would connect or bring up to date, in [`agents`] order. An agent
/// whose files cannot be read is left out.
pub fn unconnected(
    env: &dyn Fn(&str) -> Option<OsString>,
    bin: &Path,
) -> Vec<(&'static str, Connection)> {
    agents()
        .filter_map(|agent| {
            let settings = settings_file(agent, env).ok()?;
            if !is_here(agent, &settings) {
                return None;
            }
            match connection(agent, &settings, env, bin).ok()? {
                Connection::Current => None,
                stands => Some((agent, stands)),
            }
        })
        .collect()
}

/// The file `agent` reads its hooks from, given its environment.
pub fn settings_file(
    agent: &str,
    env: &dyn Fn(&str) -> Option<OsString>,
) -> Result<PathBuf, InstallError> {
    let target = target(agent)?;
    let var = |name: &str| env(name).filter(|v| !v.is_empty());
    let home = || var("HOME").map(PathBuf::from).ok_or(InstallError::NoHome);
    let under = |base: PathBuf, parts: &[&str]| parts.iter().fold(base, |p, s| p.join(s));
    let dir = match &target.home {
        Home::Env(name, parts) => match var(name) {
            Some(dir) => expand_home(PathBuf::from(dir), &home)?,
            None => under(home()?, parts),
        },
        Home::XdgConfig { env, name } => match (env.and_then(var), var("XDG_CONFIG_HOME")) {
            (Some(dir), _) => expand_home(PathBuf::from(dir), &home)?,
            (None, Some(dir)) => expand_home(PathBuf::from(dir), &home)?.join(name),
            (None, None) => home()?.join(".config").join(name),
        },
        Home::Fixed(parts) => under(home()?, parts),
        Home::Omp => match var("PI_CODING_AGENT_DIR") {
            Some(dir) => expand_home(PathBuf::from(dir), &home)?,
            None => {
                let base = var("PI_CONFIG_DIR").unwrap_or_else(|| OsString::from(".omp"));
                home()?.join(base).join("agent")
            }
        },
    };
    let file = dir.join(target.file);
    if agent == "omp" {
        let pi = settings_file("pi", env)?;
        if pi.parent() == file.parent() {
            return Err(InstallError::SharedFolder {
                dir: dir.join("extensions"),
            });
        }
    }
    Ok(file)
}

/// `~` and `~/…` under the home folder; other paths as they are.
fn expand_home(
    path: PathBuf,
    home: &dyn Fn() -> Result<PathBuf, InstallError>,
) -> Result<PathBuf, InstallError> {
    match path.strip_prefix("~") {
        Ok(rest) => Ok(home()?.join(rest)),
        Err(_) => Ok(path),
    }
}

/// The hook script installed for `agent`, running the termada at `bin`
/// outside a Termada pane.
pub fn script(agent: &str, bin: &Path) -> String {
    SCRIPT_TEMPLATE
        .replace("@AGENT@", agent)
        .replace("@BIN@", &sh_quoted(bin))
}

/// `path` in single quotes for `sh`.
fn sh_quoted(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', r"'\''"))
}

pub(crate) fn io_err(action: &'static str, path: &Path) -> impl FnOnce(io::Error) -> InstallError {
    let path = path.to_path_buf();
    move |source| InstallError::Io {
        action,
        path,
        source,
    }
}

pub(crate) fn shape_err(path: &Path, reason: impl Into<String>) -> InstallError {
    InstallError::Shape {
        path: path.to_path_buf(),
        reason: reason.into(),
    }
}

/// Where `target`'s hook script goes for a settings file; a plugin's main
/// file is the hooks file itself.
fn script_path(target: &Target, settings: &Path) -> PathBuf {
    if let Shape::Plugin { .. } | Shape::OpenCode = target.shape {
        return settings.to_path_buf();
    }
    let dir = settings.parent().unwrap_or_else(|| Path::new("."));
    match target.script_dir {
        Some(sub) => dir.join(sub).join(SCRIPT_NAME),
        None => dir.join(SCRIPT_NAME),
    }
}

/// The agent's `config.toml`, beside its hooks file.
fn config_path(settings: &Path) -> PathBuf {
    settings
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("config.toml")
}

/// The command a hook entry runs, through a shell: the script, and the
/// action word when the hook has one.
fn hook_command(script: &Path, action: Option<HookAction>) -> String {
    let base = format!("sh {}", sh_quoted(script));
    match action {
        Some(action) => format!("{base} {}", action.word()),
        None => base,
    }
}

/// The command each of `agent`'s hook entries in `settings` runs, before
/// its action word.
pub fn hook_base(agent: &str, settings: &Path) -> Result<String, InstallError> {
    Ok(hook_command(&script_path(target(agent)?, settings), None))
}

/// Whether `command` runs the integration's script, with any action.
fn is_ours(command: &str, script: &Path) -> bool {
    runs_base(command, &hook_command(script, None))
}

/// Whether `command` is `base`, the command from [`hook_base`], with or
/// without an action word after it.
pub(crate) fn runs_base(command: &str, base: &str) -> bool {
    command == base
        || command
            .strip_prefix(base)
            .is_some_and(|rest| rest.starts_with(' '))
}

/// Installs `agent`'s integration into `settings`: writes the hook script
/// beside it and adds one hook entry per event after the user's own. Entries
/// already present only get their timeout brought up to date, so installing
/// twice adds nothing.
///
/// `env` reads the agent's environment, where an install depends on it;
/// the script runs the termada at `bin` outside a Termada pane.
pub fn install(
    agent: &str,
    settings: &Path,
    env: &dyn Fn(&str) -> Option<OsString>,
    bin: &Path,
) -> Result<InstallRecord, InstallError> {
    let target = target(agent)?;
    let script = script_path(target, settings);
    if target.requires_home
        && let Some(dir) = agent_home(target, settings)
        && !dir.is_dir()
    {
        return Err(InstallError::AgentMissing {
            agent: agent.to_owned(),
            dir: dir.to_path_buf(),
        });
    }
    let mut created_dirs = missing_dirs(settings.parent())?;
    for dir in missing_dirs(script.parent())? {
        if !created_dirs.contains(&dir) {
            created_dirs.push(dir);
        }
    }
    if matches!(target.shape, Shape::TomlBlock) {
        return install_toml(target, settings, script, created_dirs, bin);
    }
    if let Shape::Plugin { files, enable_in } = target.shape {
        return install_plugin(target, settings, (files, enable_in), created_dirs);
    }
    if matches!(target.shape, Shape::OpenCode) {
        return install_opencode(target, settings, env, created_dirs);
    }

    let (text, created_settings) = match fs::read_to_string(settings) {
        Ok(text) => (text, false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (target.seed.to_owned(), true),
        Err(e) => return Err(io_err("read", settings)(e)),
    };
    let root = parse(&text, settings)?;
    let edit = edit_hooks(target, &root_object(&root, settings)?, settings, &script)?;

    let config = config_path(settings);
    let features = if target.needs_feature {
        codex_hooks_on(&config)?
    } else {
        None
    };

    for dir in &created_dirs {
        fs::create_dir(dir).map_err(io_err("create", dir))?;
    }
    write_if_changed(&script, &self::script(agent, bin))?;
    if edit.changed || created_settings {
        write_atomic(settings, &root.to_string())?;
    }
    let features = match features {
        Some((text, change)) => {
            write_atomic(&config, &text)?;
            Some(FeaturesEdit { config, change })
        }
        None => None,
    };
    Ok(InstallRecord {
        agent: agent.to_owned(),
        settings: settings.to_path_buf(),
        script,
        created_settings,
        created_hooks: edit.created_hooks,
        created_dirs,
        hooks_line: (!edit.created_hooks
            && !edit.before.contains('\n')
            && edit.added.iter().any(|h| h.created_event))
        .then_some(edit.before),
        hooks: edit.added,
        features,
        created_files: Vec::new(),
        mcp: None,
    })
}

/// Termada's hook entries in a JSON settings file, as one edit brought
/// them up to date.
struct HookEdit {
    /// The hooks object had to be made.
    created_hooks: bool,
    /// The hooks object's text before the edit.
    before: String,
    /// The entries added.
    added: Vec<AddedHook>,
    /// Anything changed: entries added, retimed, or stale ones dropped.
    changed: bool,
}

/// Brings Termada's hook entries in `object` up to date, in memory: adds
/// missing ones after the user's own, retimes present ones, and drops
/// stale ones. Install writes the result; status only asks whether
/// anything changed.
fn edit_hooks(
    target: &Target,
    object: &CstObject,
    settings: &Path,
    script: &Path,
) -> Result<HookEdit, InstallError> {
    let (hooks, created_hooks) = match container(object, &target.shape, settings)? {
        Some(found) => (found, false),
        None => (
            object.object_value_or_set(container_key(&target.shape).unwrap_or("hooks")),
            true,
        ),
    };
    let before = hooks.to_string();
    let dropped = drop_stale(target, &hooks, script);
    let mut added = Vec::new();
    let mut retimed = false;
    for hook in target.hooks {
        let event = hook.event;
        let command = hook_command(script, hook.action);
        let (entries, created_event) = match hooks.get(event) {
            Some(prop) => (
                prop.array_value().ok_or_else(|| {
                    shape_err(settings, format!("hook entries for {event} must be a list"))
                })?,
                false,
            ),
            None => (hooks.array_value_or_set(event), true),
        };
        let ours: Vec<CstNode> = entries
            .elements()
            .into_iter()
            .filter(|e| runs(e, &target.shape, &|c| c == command))
            .collect();
        if !ours.is_empty() {
            for e in &ours {
                retimed |= set_timeout(e, &target.shape, &command, hook.timeout);
            }
            continue;
        }
        entries.append(entry(
            &target.shape,
            matcher(target, hook).as_deref(),
            hook.timeout,
            &command,
        ));
        added.push(AddedHook {
            event: event.to_owned(),
            created_event,
            command,
        });
    }
    Ok(HookEdit {
        created_hooks,
        before,
        changed: !added.is_empty() || retimed || dropped,
        added,
    })
}

/// Removes the integration's entries that an older Termada wrote with an
/// action word this table no longer gives their event, so each event runs
/// the script once per row; true when it removed any.
fn drop_stale(target: &Target, hooks: &CstObject, script: &Path) -> bool {
    let mut dropped = false;
    for event in events(target) {
        let Some(entries) = hooks.get(event).and_then(|p| p.array_value()) else {
            continue;
        };
        let wanted: Vec<String> = target
            .hooks
            .iter()
            .filter(|h| h.event == event)
            .map(|h| hook_command(script, h.action))
            .collect();
        let stale = |c: &str| is_ours(c, script) && !wanted.iter().any(|w| w == c);
        let found: Vec<CstNode> = entries
            .elements()
            .into_iter()
            .filter(|e| runs(e, &target.shape, &stale))
            .collect();
        dropped |= !found.is_empty();
        for e in found {
            remove_command(e, &target.shape, &stale);
        }
    }
    dropped
}

/// Removes what `record` added: its hook entries, the `hooks` object and
/// event lists it created once they are empty, the script, and the files and
/// folders it created. Everything else in the settings stays byte for byte.
pub fn remove(record: &InstallRecord) -> Result<(), InstallError> {
    let target = target(&record.agent)?;
    let settings = &record.settings;
    if let Shape::Plugin { files, enable_in } = target.shape {
        return remove_plugin(target, record, (files, enable_in));
    }
    if matches!(target.shape, Shape::OpenCode) {
        return remove_opencode(target, record);
    }
    match fs::read_to_string(settings) {
        // The file is Termada's.
        Ok(_) if matches!(target.shape, Shape::OwnFile) => {
            fs::remove_file(settings).map_err(io_err("remove", settings))?;
        }
        Ok(text) if matches!(target.shape, Shape::TomlBlock) => {
            let rest =
                kimi_config::without_hooks(&text).map_err(|reason| shape_err(settings, reason))?;
            if record.created_settings && rest.trim().is_empty() {
                fs::remove_file(settings).map_err(io_err("remove", settings))?;
            } else if rest != text {
                write_atomic(settings, &rest)?;
            }
        }
        Ok(text) => {
            let root = parse(&text, settings)?;
            let object = root_object(&root, settings)?;
            match (&target.shape, container_key(&target.shape)) {
                // The block is Termada's whole.
                (Shape::Named(_), Some(key)) => {
                    if let Some(prop) = object.get(key) {
                        prop.remove();
                    }
                }
                _ => {
                    if let Some(hooks) = container(&object, &target.shape, settings)? {
                        remove_hooks(target, &hooks, record);
                        if record.created_hooks
                            && hooks.properties().is_empty()
                            && let Some(prop) =
                                container_key(&target.shape).and_then(|k| object.get(k))
                        {
                            prop.remove();
                        }
                    }
                }
            }
            if record.created_settings && same_json(&root, target.seed) {
                fs::remove_file(settings).map_err(io_err("remove", settings))?;
            } else {
                let mut updated = root.to_string();
                if let Some(line) = &record.hooks_line
                    && let Some(hooks) = container(&object, &target.shape, settings)?
                    && same_value(&hooks.to_string(), line)
                {
                    updated = updated.replacen(&hooks.to_string(), line, 1);
                }
                if updated != text {
                    write_atomic(settings, &updated)?;
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_err("read", settings)(e)),
    }
    if let Some(edit) = &record.features {
        undo_features(edit)?;
    }
    match fs::remove_file(&record.script) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_err("remove", &record.script)(e)),
    }
    // Innermost first; a folder the user has since put files in stays.
    for dir in record.created_dirs.iter().rev() {
        let _ = fs::remove_dir(dir);
    }
    Ok(())
}

/// Undoes install's change to `config.toml`; a file it created and nobody
/// changed since is deleted.
fn undo_features(edit: &FeaturesEdit) -> Result<(), InstallError> {
    let text = match fs::read_to_string(&edit.config) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(io_err("read", &edit.config)(e)),
    };
    match codex_config::disable(&text, &edit.change) {
        None => fs::remove_file(&edit.config).map_err(io_err("remove", &edit.config)),
        Some(restored) if restored != text => write_atomic(&edit.config, &restored),
        Some(_) => Ok(()),
    }
}

/// Removes every entry running the integration's script, recorded or not, so
/// a lost record never leaves hooks pointing at a deleted script. Event lists
/// are removed only when the record says install created them.
fn remove_hooks(target: &Target, hooks: &CstObject, record: &InstallRecord) {
    let ours = |c: &str| is_ours(c, &record.script);
    for event in events(target) {
        let Some(prop) = hooks.get(event) else {
            continue;
        };
        let Some(entries) = prop.array_value() else {
            continue;
        };
        let mine: Vec<CstNode> = entries
            .elements()
            .into_iter()
            .filter(|e| runs(e, &target.shape, &ours))
            .collect();
        if !mine.is_empty() {
            for e in mine {
                remove_command(e, &target.shape, &ours);
            }
            rejoin(&entries);
        }
        let created = record
            .hooks
            .iter()
            .any(|h| h.event == event && h.created_event);
        if created && entries.elements().is_empty() {
            prop.remove();
        }
    }
}

/// Appending to a list written on one line breaks the line before its
/// `]`. Once Termada's entries are gone, a list with no other line break
/// is put back on one line.
pub(crate) fn rejoin(list: &CstArray) {
    let children = list.children();
    let breaks: Vec<usize> = children
        .iter()
        .enumerate()
        .filter(|(_, c)| c.is_newline())
        .map(|(i, _)| i)
        .collect();
    let [at] = breaks[..] else {
        return;
    };
    let tail = &children[at..];
    let closes = tail
        .iter()
        .all(|c| c.is_newline() || c.is_whitespace() || c.token_char() == Some(']'));
    if closes {
        tail.iter()
            .filter(|c| c.is_newline() || c.is_whitespace())
            .for_each(|c| c.clone().remove());
    }
}

/// The events a target adds hooks to, each once.
fn events(target: &Target) -> Vec<&'static str> {
    let mut events: Vec<&'static str> = Vec::new();
    for hook in target.hooks {
        if !events.contains(&hook.event) {
            events.push(hook.event);
        }
    }
    events
}

/// Removes the commands `ours` accepts from an entry, and the entry once
/// nothing else is in it.
fn remove_command(entry: CstNode, shape: &Shape, ours: &dyn Fn(&str) -> bool) {
    if !matches!(shape, Shape::Nested { .. } | Shape::OwnFile) {
        entry.remove();
        return;
    }
    let commands = entry
        .as_object()
        .and_then(|o| o.get("hooks"))
        .and_then(|p| p.array_value());
    let Some(commands) = commands else {
        return;
    };
    let ours: Vec<CstNode> = commands
        .elements()
        .into_iter()
        .filter(|c| handler_runs(c, ours))
        .collect();
    if ours.len() == commands.elements().len() {
        entry.remove();
    } else {
        ours.into_iter().for_each(CstNode::remove);
    }
}

/// A record for an install whose record was lost: it creates nothing, so
/// remove takes the integration's entries and script and nothing else.
pub fn untracked(agent: &str, settings: &Path) -> Result<InstallRecord, InstallError> {
    let target = target(agent)?;
    Ok(InstallRecord {
        agent: agent.to_owned(),
        settings: settings.to_path_buf(),
        script: script_path(target, settings),
        created_settings: false,
        created_hooks: false,
        created_dirs: Vec::new(),
        hooks: Vec::new(),
        features: None,
        created_files: Vec::new(),
        hooks_line: None,
        mcp: None,
    })
}

/// Whether `settings` has `agent`'s integration, and whether installing it
/// again, with the script running the termada at `bin`, would change any
/// of its files.
pub fn status(agent: &str, settings: &Path, bin: &Path) -> Result<IntegrationStatus, InstallError> {
    let target = target(agent)?;
    let Some(text) = read_if_there(settings)? else {
        return Ok(IntegrationStatus::NotInstalled);
    };
    if !installed_in(target, settings, &text)? {
        return Ok(IntegrationStatus::NotInstalled);
    }
    Ok(if current_in(target, settings, &text, bin)? {
        IntegrationStatus::Installed
    } else {
        IntegrationStatus::Outdated
    })
}

/// Whether `settings` has any of `agent`'s integration.
pub fn installed(agent: &str, settings: &Path) -> Result<bool, InstallError> {
    let target = target(agent)?;
    match read_if_there(settings)? {
        Some(text) => installed_in(target, settings, &text),
        None => Ok(false),
    }
}

/// `path`'s text, or `None` when there is no such file.
fn read_if_there(path: &Path) -> Result<Option<String>, InstallError> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_err("read", path)(e)),
    }
}

/// Whether `text`, read from `settings`, has any of `target`'s entries; a
/// plugin's main file is its own entry.
fn installed_in(target: &Target, settings: &Path, text: &str) -> Result<bool, InstallError> {
    match target.shape {
        Shape::Plugin { .. } | Shape::OpenCode => Ok(true),
        Shape::TomlBlock => Ok(kimi_config::has_hooks(text)),
        _ => {
            let script = script_path(target, settings);
            let ours = |c: &str| is_ours(c, &script);
            let root = parse(text, settings)?;
            Ok(
                container(&root_object(&root, settings)?, &target.shape, settings)?.is_some_and(
                    |hooks| {
                        hooks.properties().iter().any(|p| {
                            p.array_value().is_some_and(|a| {
                                a.elements().iter().any(|e| runs(e, &target.shape, &ours))
                            })
                        })
                    },
                ),
            )
        }
    }
}

/// Whether installing `target` again would leave its files as they are:
/// the settings entries, the script, the plugin files, and Codex's
/// hooks feature.
fn current_in(
    target: &Target,
    settings: &Path,
    text: &str,
    bin: &Path,
) -> Result<bool, InstallError> {
    let script = script_path(target, settings);
    let holds = |path: &Path, wanted: &str| -> Result<bool, InstallError> {
        Ok(read_if_there(path)?.as_deref() == Some(wanted))
    };
    let owned = |folder: &Path, files: &[(&str, &str)]| -> Result<bool, InstallError> {
        for (name, file) in files {
            if !holds(&folder.join(name), &plugin_text(target, file))? {
                return Ok(false);
            }
        }
        Ok(true)
    };
    match target.shape {
        Shape::Plugin { files, .. } => {
            owned(settings.parent().unwrap_or_else(|| Path::new(".")), files)
        }
        Shape::OpenCode => owned(
            agent_home(target, settings).unwrap_or_else(|| Path::new(".")),
            &OPENCODE_FILES,
        ),
        Shape::TomlBlock => Ok(kimi_config::with_hooks(text, &toml_hooks(target, &script))
            .map_err(|reason| shape_err(settings, reason))?
            == text
            && holds(&script, &self::script(target.agent, bin))?),
        _ => {
            let root = parse(text, settings)?;
            let edit = edit_hooks(target, &root_object(&root, settings)?, settings, &script)?;
            let features = if target.needs_feature {
                let config = config_path(settings);
                codex_hooks_on(&config)?.is_none()
            } else {
                true
            };
            Ok(!edit.changed && features && holds(&script, &self::script(target.agent, bin))?)
        }
    }
}

/// The agent's own folder, from its hooks file: as many folders up as the
/// target's file name has parts.
fn agent_home<'a>(target: &Target, settings: &'a Path) -> Option<&'a Path> {
    let depth = Path::new(target.file).components().count();
    settings.ancestors().nth(depth)
}

/// A plugin's files, and the YAML file that must enable it.
type PluginFiles = (
    &'static [(&'static str, &'static str)],
    Option<&'static str>,
);

/// The agent's YAML file that enables its plugins, if it has one.
fn enable_file(target: &Target, settings: &Path, enable_in: Option<&str>) -> Option<PathBuf> {
    Some(agent_home(target, settings)?.join(enable_in?))
}

/// Installs a TOML-block integration: the script, and the block after the
/// user's own settings.
/// Codex's `config` with hooks turned on, and what changed; `None` when
/// they are on already.
fn codex_hooks_on(config: &Path) -> Result<Option<(String, FeatureChange)>, InstallError> {
    codex_config::enable(read_if_there(config)?.as_deref())
        .map_err(|reason| shape_err(config, format!("cannot turn on Codex hooks: {reason}")))
}

/// The `[[hooks]]` tables install writes for `target`.
fn toml_hooks(target: &Target, script: &Path) -> Vec<kimi_config::TomlHook> {
    target
        .hooks
        .iter()
        .map(|h| kimi_config::TomlHook {
            event: h.event,
            matcher: matcher(target, h),
            command: hook_command(script, h.action),
            timeout: h.timeout,
        })
        .collect()
}

fn install_toml(
    target: &Target,
    settings: &Path,
    script: PathBuf,
    created_dirs: Vec<PathBuf>,
    bin: &Path,
) -> Result<InstallRecord, InstallError> {
    let (text, created_settings) = match fs::read_to_string(settings) {
        Ok(text) => (text, false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (String::new(), true),
        Err(e) => return Err(io_err("read", settings)(e)),
    };
    let updated = kimi_config::with_hooks(&text, &toml_hooks(target, &script))
        .map_err(|reason| shape_err(settings, reason))?;
    for dir in &created_dirs {
        fs::create_dir(dir).map_err(io_err("create", dir))?;
    }
    write_if_changed(&script, &self::script(target.agent, bin))?;
    if updated != text {
        write_atomic(settings, &updated)?;
    }
    Ok(InstallRecord {
        agent: target.agent.to_owned(),
        settings: settings.to_path_buf(),
        script,
        created_settings,
        created_hooks: !kimi_config::has_hooks(&text),
        created_dirs,
        hooks: Vec::new(),
        features: None,
        created_files: Vec::new(),
        hooks_line: None,
        mcp: None,
    })
}

pub(crate) fn parse(text: &str, path: &Path) -> Result<CstRootNode, InstallError> {
    // Some agents create their settings files empty.
    let text = if text.trim().is_empty() { "{}\n" } else { text };
    CstRootNode::parse(text, &ParseOptions::default()).map_err(|e| InstallError::Parse {
        path: path.to_path_buf(),
        reason: e.to_string(),
    })
}

pub(crate) fn root_object(root: &CstRootNode, path: &Path) -> Result<CstObject, InstallError> {
    root.object_value()
        .ok_or_else(|| shape_err(path, "the settings must be a JSON object"))
}

/// The key of the object holding the event lists; none when they are at
/// the top of the file.
fn container_key(shape: &Shape) -> Option<&'static str> {
    match shape {
        Shape::Flat => None,
        Shape::Named(name) => Some(name),
        Shape::Nested { .. }
        | Shape::Direct
        | Shape::Simple
        | Shape::OwnFile
        | Shape::TomlBlock
        | Shape::Plugin { .. }
        | Shape::OpenCode => Some("hooks"),
    }
}

/// The object holding the event lists, if there is one.
fn container(
    object: &CstObject,
    shape: &Shape,
    path: &Path,
) -> Result<Option<CstObject>, InstallError> {
    let Some(key) = container_key(shape) else {
        return Ok(Some(object.clone()));
    };
    match object.get(key) {
        Some(prop) => prop
            .object_value()
            .map(Some)
            .ok_or_else(|| shape_err(path, format!("\"{key}\" must be an object"))),
        None => Ok(None),
    }
}

/// Whether two JSON texts hold the same value.
fn same_value(a: &str, b: &str) -> bool {
    let value =
        |t: &str| jsonc_parser::parse_to_serde_value::<serde_json::Value>(t, &Default::default());
    matches!((value(a), value(b)), (Ok(a), Ok(b)) if a == b)
}

/// Whether the file says the same as `seed`, whatever its formatting.
fn same_json(root: &CstRootNode, seed: &str) -> bool {
    let seed =
        jsonc_parser::parse_to_serde_value::<serde_json::Value>(seed, &Default::default()).ok();
    let root = root.to_serde_value();
    root.is_some() && root == seed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugins_carry_no_herdr_names() {
        for target in &TARGETS {
            let files = match target.shape {
                Shape::Plugin { files, .. } => files,
                Shape::OpenCode => &OPENCODE_FILES,
                _ => continue,
            };
            for (name, text) in files {
                assert!(!text.contains("HERDR_"), "{name}");
                assert!(!text.contains("herdr:"), "{name}");
            }
        }
        assert!(
            TARGETS
                .iter()
                .any(|t| matches!(t.shape, Shape::Plugin { .. }))
        );
    }
}
