// Adapted from Herdr's `src/app/api/plugins/manifest.rs` (Copyright Herdr
// contributors, Apache-2.0; see NOTICE). Changes: reads termada-plugin.toml
// before herdr-plugin.toml; min_herdr_version is optional and not checked,
// min_termada_version is; errors name the manifest file; Windows path
// handling is left out.

//! Reading a plugin's manifest into the record the registry keeps.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use termada_proto::PopupSize;
use termada_proto::plugin::{
    Plugin, PluginActionContext, PluginManifestAction, PluginManifestBuild,
    PluginManifestEventHook, PluginManifestLinkHandler, PluginManifestPane, PluginManifestStartup,
    PluginManifestView, PluginPanePlacement, PluginPlatform,
};

/// The plugin manifest file name.
pub const TERMADA_MANIFEST: &str = "termada-plugin.toml";

const ID_MAX_CHARS: usize = 120;

/// Why a manifest cannot be used: an API error code and a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestError {
    /// The API's error code.
    pub code: &'static str,
    /// What is wrong, naming the file.
    pub message: String,
}

fn error(code: &'static str, message: impl Into<String>) -> ManifestError {
    ManifestError {
        code,
        message: message.into(),
    }
}

#[derive(Deserialize)]
struct RawManifest {
    id: String,
    name: String,
    version: String,
    #[serde(default)]
    min_herdr_version: Option<String>,
    #[serde(default)]
    min_termada_version: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    platforms: Option<Vec<RawPlatform>>,
    #[serde(default)]
    build: Vec<RawCommand>,
    #[serde(default)]
    startup: Vec<RawCommand>,
    #[serde(default)]
    actions: Vec<RawAction>,
    #[serde(default)]
    events: Vec<RawEventHook>,
    #[serde(default)]
    panes: Vec<RawPane>,
    #[serde(default)]
    link_handlers: Vec<RawLinkHandler>,
    #[serde(default)]
    views: Vec<RawView>,
    #[serde(default)]
    permissions: RawPermissions,
}

/// `[permissions]`: `panes = "own"` limits the plugin to the panes it
/// opens; `"all"`, the default, lets it act on any.
#[derive(Deserialize, Default)]
struct RawPermissions {
    #[serde(default)]
    panes: Option<String>,
}

#[derive(Deserialize)]
struct RawCommand {
    #[serde(default)]
    platforms: Option<Vec<RawPlatform>>,
    command: Vec<String>,
}

#[derive(Deserialize)]
struct RawAction {
    id: String,
    title: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    contexts: Vec<PluginActionContext>,
    #[serde(default)]
    platforms: Option<Vec<RawPlatform>>,
    command: Vec<String>,
}

#[derive(Deserialize)]
struct RawEventHook {
    on: String,
    #[serde(default)]
    platforms: Option<Vec<RawPlatform>>,
    command: Vec<String>,
}

#[derive(Deserialize)]
struct RawPane {
    id: String,
    title: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    platforms: Option<Vec<RawPlatform>>,
    #[serde(default)]
    placement: PluginPanePlacement,
    #[serde(default)]
    width: Option<PopupSize>,
    #[serde(default)]
    height: Option<PopupSize>,
    command: Vec<String>,
}

#[derive(Deserialize)]
struct RawView {
    id: String,
    #[serde(default)]
    platforms: Option<Vec<RawPlatform>>,
    #[serde(default)]
    every: Option<u32>,
    command: Vec<String>,
}

#[derive(Deserialize)]
struct RawLinkHandler {
    id: String,
    title: String,
    pattern: String,
    action: String,
    #[serde(default)]
    platforms: Option<Vec<RawPlatform>>,
}

/// A platform name, checked as it is read.
#[derive(Deserialize)]
#[serde(try_from = "String")]
struct RawPlatform(PluginPlatform);

impl TryFrom<String> for RawPlatform {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "linux" => Ok(Self(PluginPlatform::Linux)),
            "macos" => Ok(Self(PluginPlatform::Macos)),
            "windows" => Ok(Self(PluginPlatform::Windows)),
            other => Err(format!("unknown platform '{other}'")),
        }
    }
}

/// The manifest `path` names: the file itself, or `termada-plugin.toml` in a folder.
pub fn manifest_in(path: &Path) -> PathBuf {
    if !path.is_dir() {
        return path.to_path_buf();
    }
    path.join(TERMADA_MANIFEST)
}

/// Reads the plugin at `path` (a folder or its manifest), checked as Herdr
/// checks it, with `known_events` the event names hooks may use.
pub fn load(path: &Path, enabled: bool, known_events: &[&str]) -> Result<Plugin, ManifestError> {
    let manifest_path = termada_support::fs::canonical(manifest_in(path)).map_err(|e| {
        error(
            "plugin_manifest_not_found",
            format!("no plugin manifest at {}: {e}", path.display()),
        )
    })?;
    let file = manifest_path.display().to_string();
    let root = manifest_path
        .parent()
        .ok_or_else(|| {
            error(
                "invalid_plugin_manifest_path",
                format!("{file} has no folder"),
            )
        })?
        .to_path_buf();
    let text = std::fs::read_to_string(&manifest_path)
        .map_err(|e| error("plugin_manifest_read_failed", format!("{file}: {e}")))?;
    let raw: RawManifest = toml::from_str(&text)
        .map_err(|e| error("plugin_manifest_parse_failed", format!("{file}: {e}")))?;
    read(raw, &file, known_events).map(|plugin| Plugin {
        manifest_path: file.clone(),
        plugin_root: root.display().to_string(),
        enabled,
        ..plugin
    })
}

/// Checks `raw`, read from `file`, into a plugin with no folder yet.
fn read(raw: RawManifest, file: &str, known_events: &[&str]) -> Result<Plugin, ManifestError> {
    let at = |e: ManifestError| ManifestError {
        code: e.code,
        message: format!("{file}: {}", e.message),
    };
    let plugin_id =
        plugin_id(&raw.id).ok_or_else(|| at(error("invalid_plugin_id", "invalid plugin id")))?;
    let name = required(&raw.name, "invalid_plugin_name", "plugin name is required").map_err(at)?;
    let version = required(
        &raw.version,
        "invalid_plugin_version",
        "plugin version is required",
    )
    .map_err(at)?;
    if let Some(min) = raw.min_termada_version.as_deref().map(str::trim) {
        let current = env!("CARGO_PKG_VERSION");
        if termada_proto::newer_version(min, current) {
            return Err(at(error(
                "plugin_requires_newer_termada",
                format!("plugin requires Termada {min} or newer; this is Termada {current}"),
            )));
        }
    }
    let own_panes = match raw.permissions.panes.as_deref().map(str::trim) {
        None | Some("all") => false,
        Some("own") => true,
        Some(other) => {
            return Err(at(error(
                "invalid_plugin_permissions",
                format!("permissions.panes is \"all\" or \"own\", not {other:?}"),
            )));
        }
    };
    let platforms = platforms_of(raw.platforms).map_err(at)?;
    let commands = |list: Vec<RawCommand>| {
        list.into_iter()
            .map(|c| Ok((platforms_of(c.platforms)?, command(c.command)?)))
            .collect::<Result<Vec<_>, ManifestError>>()
            .map_err(at)
    };
    let build = commands(raw.build)?
        .into_iter()
        .map(|(platforms, command)| PluginManifestBuild { platforms, command })
        .collect();
    let startup = commands(raw.startup)?
        .into_iter()
        .map(|(platforms, command)| PluginManifestStartup { platforms, command })
        .collect();
    let mut actions = raw
        .actions
        .into_iter()
        .map(action)
        .collect::<Result<Vec<_>, _>>()
        .map_err(at)?;
    unique(
        actions.iter().map(|a| a.id.as_str()),
        "duplicate_plugin_action_id",
        "action",
    )
    .map_err(at)?;
    actions.sort_by(|a, b| a.id.cmp(&b.id));
    let mut events = raw
        .events
        .into_iter()
        .map(event)
        .collect::<Result<Vec<_>, _>>()
        .map_err(at)?;
    events.sort_by(|a, b| a.on.cmp(&b.on).then_with(|| a.command.cmp(&b.command)));
    let mut panes = raw
        .panes
        .into_iter()
        .map(pane)
        .collect::<Result<Vec<_>, _>>()
        .map_err(at)?;
    unique(
        panes.iter().map(|p| p.id.as_str()),
        "duplicate_plugin_pane_id",
        "pane",
    )
    .map_err(at)?;
    panes.sort_by(|a, b| a.id.cmp(&b.id));
    let link_handlers = raw
        .link_handlers
        .into_iter()
        .map(link_handler)
        .collect::<Result<Vec<_>, _>>()
        .map_err(at)?;
    unique(
        link_handlers.iter().map(|h| h.id.as_str()),
        "duplicate_plugin_link_handler_id",
        "link handler",
    )
    .map_err(at)?;
    if let Some(h) = link_handlers
        .iter()
        .find(|h| !actions.iter().any(|a| a.id == h.action))
    {
        return Err(at(error(
            "invalid_plugin_link_handler_action",
            format!(
                "link handler '{}' names unknown action '{}'",
                h.id, h.action
            ),
        )));
    }
    let mut views = raw
        .views
        .into_iter()
        .map(view)
        .collect::<Result<Vec<_>, _>>()
        .map_err(at)?;
    unique(
        views.iter().map(|v| v.id.as_str()),
        "duplicate_plugin_view_id",
        "view",
    )
    .map_err(at)?;
    views.sort_by(|a, b| a.id.cmp(&b.id));
    let mut warnings: Vec<String> = events
        .iter()
        .filter(|hook| !known_events.contains(&hook.on.as_str()))
        .map(|hook| format!("unknown event '{}'", hook.on))
        .collect();
    if platforms.is_none() {
        warnings.push("manifest does not declare platforms; platform support unknown".to_owned());
    }
    Ok(Plugin {
        plugin_id,
        name,
        version,
        min_herdr_version: raw
            .min_herdr_version
            .map(|v| v.trim().to_owned())
            .unwrap_or_default(),
        description: optional(raw.description),
        manifest_path: String::new(),
        plugin_root: String::new(),
        enabled: false,
        platforms,
        build,
        startup,
        actions,
        events,
        panes,
        link_handlers,
        views,
        source: Default::default(),
        own_panes,
        warnings,
    })
}

fn action(raw: RawAction) -> Result<PluginManifestAction, ManifestError> {
    Ok(PluginManifestAction {
        id: local_id(&raw.id)
            .ok_or_else(|| error("invalid_plugin_action_id", "invalid action id"))?,
        title: required(
            &raw.title,
            "invalid_plugin_action_title",
            "action title is required",
        )?,
        description: optional(raw.description),
        contexts: raw.contexts,
        platforms: platforms_of(raw.platforms)?,
        command: command(raw.command)?,
    })
}

fn event(raw: RawEventHook) -> Result<PluginManifestEventHook, ManifestError> {
    Ok(PluginManifestEventHook {
        on: required(&raw.on, "invalid_plugin_event", "event name is required")?,
        platforms: platforms_of(raw.platforms)?,
        command: command(raw.command)?,
    })
}

fn pane(raw: RawPane) -> Result<PluginManifestPane, ManifestError> {
    if raw.placement != PluginPanePlacement::Popup && (raw.width.is_some() || raw.height.is_some())
    {
        return Err(error(
            "invalid_plugin_pane_size",
            "pane width and height are only supported when placement is popup",
        ));
    }
    Ok(PluginManifestPane {
        id: local_id(&raw.id).ok_or_else(|| error("invalid_plugin_pane_id", "invalid pane id"))?,
        title: required(
            &raw.title,
            "invalid_plugin_pane_title",
            "pane title is required",
        )?,
        description: optional(raw.description),
        platforms: platforms_of(raw.platforms)?,
        placement: raw.placement,
        width: raw.width,
        height: raw.height,
        command: command(raw.command)?,
    })
}

fn view(raw: RawView) -> Result<PluginManifestView, ManifestError> {
    Ok(PluginManifestView {
        id: local_id(&raw.id).ok_or_else(|| error("invalid_plugin_view_id", "invalid view id"))?,
        platforms: platforms_of(raw.platforms)?,
        every: raw.every,
        command: command(raw.command)?,
    })
}

fn link_handler(raw: RawLinkHandler) -> Result<PluginManifestLinkHandler, ManifestError> {
    let pattern = required(
        &raw.pattern,
        "invalid_plugin_link_handler_pattern",
        "link handler pattern is required",
    )?;
    regex::Regex::new(&pattern)
        .map_err(|e| error("invalid_plugin_link_handler_pattern", e.to_string()))?;
    Ok(PluginManifestLinkHandler {
        id: local_id(&raw.id)
            .ok_or_else(|| error("invalid_plugin_link_handler_id", "invalid link handler id"))?,
        title: required(
            &raw.title,
            "invalid_plugin_link_handler_title",
            "link handler title is required",
        )?,
        pattern,
        action: local_id(&raw.action).ok_or_else(|| {
            error(
                "invalid_plugin_link_handler_action",
                "invalid link handler action",
            )
        })?,
        platforms: platforms_of(raw.platforms)?,
    })
}

fn unique<'a>(
    ids: impl Iterator<Item = &'a str>,
    code: &'static str,
    what: &str,
) -> Result<(), ManifestError> {
    let mut seen = HashSet::new();
    for id in ids {
        if !seen.insert(id) {
            return Err(error(code, format!("duplicate {what} id '{id}'")));
        }
    }
    Ok(())
}

fn platforms_of(
    raw: Option<Vec<RawPlatform>>,
) -> Result<Option<Vec<PluginPlatform>>, ManifestError> {
    match raw {
        None => Ok(None),
        Some(list) if list.is_empty() => Err(error(
            "invalid_plugin_platform",
            "platforms must not be an empty array; leave the field out to leave platforms undeclared",
        )),
        Some(list) => Ok(Some(list.into_iter().map(|p| p.0).collect())),
    }
}

fn command(command: Vec<String>) -> Result<Vec<String>, ManifestError> {
    if command.is_empty() || command.iter().any(String::is_empty) {
        return Err(error(
            "invalid_plugin_command",
            "command must be a list of non-empty strings",
        ));
    }
    Ok(command)
}

fn required(value: &str, code: &'static str, message: &str) -> Result<String, ManifestError> {
    let value = value.trim();
    if value.is_empty() {
        Err(error(code, message))
    } else {
        Ok(value.to_owned())
    }
}

fn optional(value: Option<String>) -> Option<String> {
    value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

/// The platform this build runs on.
pub fn current_platform() -> PluginPlatform {
    if cfg!(target_os = "linux") {
        PluginPlatform::Linux
    } else if cfg!(target_os = "macos") {
        PluginPlatform::Macos
    } else {
        PluginPlatform::Windows
    }
}

/// Whether an item with `own` platforms, in a plugin with `plugin`
/// platforms, runs here: its own list, else the plugin's, else anywhere.
pub fn runs_here(own: &Option<Vec<PluginPlatform>>, plugin: &Option<Vec<PluginPlatform>>) -> bool {
    own.as_ref()
        .or(plugin.as_ref())
        .is_none_or(|list| list.contains(&current_platform()))
}

/// A plugin id: letters, digits, `:`, `.`, `_` and `-`, at most 120.
pub fn plugin_id(value: &str) -> Option<String> {
    identifier(value, |b| matches!(b, b':' | b'.' | b'_' | b'-'))
}

/// An action, pane or link handler id: as a plugin id, without `.`.
pub fn local_id(value: &str) -> Option<String> {
    identifier(value, |b| matches!(b, b':' | b'_' | b'-'))
}

fn identifier(value: &str, also: fn(u8) -> bool) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()
        && value.chars().count() <= ID_MAX_CHARS
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || also(b)))
    .then(|| value.to_owned())
}
