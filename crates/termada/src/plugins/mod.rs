//! Plugins: their folders, their command logs, and the `termada plugin`
//! commands that work on this machine's files rather than through the API.

mod check;
pub(crate) mod cli;
pub(crate) mod context;
mod drop_ins;
pub(crate) mod hooks;
mod install;
pub(crate) mod installs;
pub(crate) mod log;
pub(crate) mod run;
pub(crate) mod views;

use std::path::PathBuf;

use anyhow::{Context, anyhow, bail};
use termada_api::manifest;
use termada_api::schema::{Method, Request, plugin_hook_event_names};
use termada_core::Paths;
use termada_proto::{Command, Model};

use crate::client::Client;

/// The folder Termada keeps everything of plugin `id` in, apart from its
/// config: its installs and its state.
pub(crate) fn data_dir(paths: &Paths, id: &str) -> PathBuf {
    paths.data.join("plugins").join(id)
}

/// Where plugin `id` keeps state between runs: never deleted by Termada.
pub(crate) fn state_dir(paths: &Paths, id: &str) -> PathBuf {
    data_dir(paths, id).join("state")
}

/// Where plugin `id`'s person-edited config lives, beside Termada's
/// config: never deleted by Termada.
pub(crate) fn config_dir(id: &str) -> anyhow::Result<PathBuf> {
    termada_config::plugins_config_dir()
        .map(|dir| dir.join(id))
        .ok_or_else(|| anyhow!("cannot find a home folder: set HOME or TERMADA_HOME"))
}

/// Makes plugin `id`'s config and state folders, owner-only.
pub(crate) fn make_dirs(paths: &Paths, id: &str) -> anyhow::Result<()> {
    for dir in [config_dir(id)?, state_dir(paths, id)] {
        termada_support::fs::create_private_dir(&dir, true)
            .map_err(|e| anyhow!("cannot make {}: {e}", dir.display()))?;
    }
    Ok(())
}

/// Sends `method` to this machine's API, whose daemon is running, and
/// returns its result, or fails with its error's message.
fn api(paths: &Paths, method: Method) -> anyhow::Result<serde_json::Value> {
    let reply = termada_api::client::request_value(
        &paths.api_sock(),
        &Request {
            id: "cli:plugin".into(),
            method,
        },
    )
    .with_context(|| format!("cannot reach the API at {}", paths.api_sock().display()))?;
    if let Some(message) = reply.pointer("/error/message").and_then(|m| m.as_str()) {
        bail!("{message}");
    }
    Ok(reply.get("result").cloned().unwrap_or_default())
}

/// Reads each plugin's manifest again from its folder, so an edit, or a
/// Termada manifest added beside Herdr's, takes effect, and registers what
/// changed. Returns the model as it is after. A manifest that no longer
/// reads keeps the plugin as it was, with a warning in the daemon's log.
pub(crate) fn refresh(client: &mut Client, model: Model) -> Model {
    let known = plugin_hook_event_names();
    let mut changed = false;
    for plugin in model.plugins.values() {
        let fresh = match manifest::load(
            std::path::Path::new(&plugin.plugin_root),
            plugin.enabled,
            &known,
        ) {
            Ok(fresh) => fresh,
            Err(e) => {
                tracing::warn!(plugin = %plugin.plugin_id, error = %e.message, "plugin manifest not read again");
                continue;
            }
        };
        let fresh = termada_proto::plugin::Plugin {
            source: plugin.source.clone(),
            ..fresh
        };
        if fresh == *plugin || fresh.plugin_id != plugin.plugin_id {
            continue;
        }
        match client.command(Command::PluginRegister {
            plugin: Box::new(fresh),
        }) {
            Ok(_) => changed = true,
            Err(e) => {
                tracing::warn!(plugin = %plugin.plugin_id, error = %e, "plugin not registered again");
            }
        }
    }
    if !changed {
        return model;
    }
    client.model().unwrap_or(model)
}
