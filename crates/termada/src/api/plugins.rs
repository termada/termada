//! The API's `plugin.*` registry methods: link, unlink, list, enable,
//! disable, and listing actions and command logs.

use std::path::PathBuf;

use termada_api::manifest;
use termada_api::schema::{
    InstalledPluginInfo, PluginActionInfo, PluginActionInvokeParams, PluginInvocationContext,
    PluginLinkParams, ResponseResult, plugin_hook_event_names,
};
use termada_core::Paths;
use termada_proto::{Command, Model};

use super::Fail;
use super::methods::{client_model, look};
use crate::client::Client;
use crate::plugins::{self, run};

/// The plugin with id `id`.
fn find<'m>(model: &'m Model, id: &str) -> Result<&'m InstalledPluginInfo, Fail> {
    model.plugins.get(id).ok_or_else(|| {
        Fail::new(
            "plugin_not_found",
            format!("no plugin {id} is installed or linked; see `termada plugin list`"),
        )
    })
}

/// The plugin with id `id`, when it is on.
pub(super) fn enabled<'m>(model: &'m Model, id: &str) -> Result<&'m InstalledPluginInfo, Fail> {
    let plugin = find(model, id)?;
    if !plugin.enabled {
        return Err(Fail::new("plugin_disabled", format!("plugin {id} is off")));
    }
    Ok(plugin)
}

/// Runs the first enabled plugin link handler whose pattern matches `url`,
/// clicked in `pane`; false when none matches.
pub(super) fn link_handler(
    paths: &Paths,
    client: &mut Client,
    pane: termada_proto::PaneId,
    url: &str,
    caller: Option<u32>,
) -> Result<bool, Fail> {
    let Some(run) = termada_tui::plugin_actions::link(&client_model(client)?, pane, url) else {
        return Ok(false);
    };
    let context = PluginInvocationContext {
        focused_pane_id: Some(pane.to_string()),
        clicked_url: run.clicked_url,
        link_handler_id: run.link_handler,
        invocation_source: Some(run.source),
        ..PluginInvocationContext::default()
    };
    invoke(
        paths,
        client,
        PluginActionInvokeParams {
            action_id: run.action,
            plugin_id: Some(run.plugin),
            context: Some(context),
        },
        caller,
    )
    .map_err(|e| Fail::new("plugin_link_failed", e.message))?;
    Ok(true)
}

/// The plugins `only` names (every plugin when `None`), by id.
fn chosen<'m>(model: &'m Model, only: Option<&str>) -> Result<Vec<&'m InstalledPluginInfo>, Fail> {
    match only {
        Some(id) => Ok(vec![find(model, id)?]),
        None => Ok(model.plugins.values().collect()),
    }
}

pub(super) fn link(
    paths: &Paths,
    client: &mut Client,
    p: PluginLinkParams,
) -> Result<ResponseResult, Fail> {
    let path = PathBuf::from(&p.path);
    if !path.is_absolute() {
        return Err(Fail::new(
            "invalid_params",
            format!("{} is not an absolute path", path.display()),
        ));
    }
    let mut plugin = manifest::load(&path, p.enabled, &plugin_hook_event_names())
        .map_err(|e| Fail::new(e.code, e.message))?;
    if let Some(source) = p.source {
        plugin.source = source;
    }
    plugins::make_dirs(paths, &plugin.plugin_id).map_err(|e| Fail::new("plugin_link_failed", e))?;
    client
        .command(Command::PluginRegister {
            plugin: Box::new(plugin.clone()),
        })
        .map_err(|e| Fail::new("plugin_link_failed", e))?;
    Ok(ResponseResult::PluginLinked { plugin })
}

pub(super) fn unlink(client: &mut Client, id: &str) -> Result<ResponseResult, Fail> {
    find(&client_model(client)?, id)?;
    client
        .command(Command::PluginRemove { id: id.to_owned() })
        .map_err(|e| Fail::new("plugin_unlink_failed", e))?;
    Ok(ResponseResult::PluginUnlinked {
        plugin_id: id.to_owned(),
        removed: true,
    })
}

/// The model with every plugin's manifest read again.
fn fresh_model(client: &mut Client) -> Result<termada_proto::Model, Fail> {
    let model = client_model(client)?;
    Ok(plugins::refresh(client, model))
}

pub(super) fn list(client: &mut Client, only: Option<&str>) -> Result<ResponseResult, Fail> {
    let model = fresh_model(client)?;
    Ok(ResponseResult::PluginList {
        plugins: chosen(&model, only)?.into_iter().cloned().collect(),
    })
}

pub(super) fn set_enabled(
    client: &mut Client,
    id: &str,
    enabled: bool,
) -> Result<ResponseResult, Fail> {
    find(&client_model(client)?, id)?;
    client
        .command(Command::PluginEnable {
            id: id.to_owned(),
            enabled,
        })
        .map_err(|e| Fail::new("plugin_enable_failed", e))?;
    let plugin = find(&client_model(client)?, id)?.clone();
    Ok(if enabled {
        ResponseResult::PluginEnabled { plugin }
    } else {
        ResponseResult::PluginDisabled { plugin }
    })
}

/// The actions of enabled plugins that run on this system.
pub(crate) fn actions(model: &Model, only: Option<&str>) -> Result<Vec<PluginActionInfo>, Fail> {
    Ok(chosen(model, only)?
        .into_iter()
        .filter(|p| p.enabled)
        .flat_map(|p| {
            p.actions
                .iter()
                .filter(|a| manifest::runs_here(&a.platforms, &p.platforms))
                .map(|a| PluginActionInfo {
                    plugin_id: p.plugin_id.clone(),
                    action_id: a.id.clone(),
                    title: a.title.clone(),
                    description: a.description.clone(),
                    contexts: a.contexts.clone(),
                    command: a.command.clone(),
                    platforms: a.platforms.clone(),
                })
        })
        .collect())
}

pub(super) fn action_list(client: &mut Client, only: Option<&str>) -> Result<ResponseResult, Fail> {
    Ok(ResponseResult::PluginActionList {
        actions: actions(&fresh_model(client)?, only)?,
    })
}

pub(super) fn log_list(
    paths: &Paths,
    client: &mut Client,
    only: Option<&str>,
    limit: Option<usize>,
) -> Result<ResponseResult, Fail> {
    let model = client_model(client)?;
    let mut logs: Vec<_> = chosen(&model, only)?
        .into_iter()
        .flat_map(|p| plugins::log::read(paths, &p.plugin_id))
        .collect();
    logs.sort_by_key(|l| std::cmp::Reverse(l.started_unix_ms));
    logs.truncate(limit.unwrap_or(plugins::log::KEPT));
    Ok(ResponseResult::PluginLogList { logs })
}

/// `plugin.action.invoke`: runs an enabled plugin's action, found by id in
/// the named plugin or, when none is named, the only plugin that has it.
pub(super) fn invoke(
    paths: &Paths,
    client: &mut Client,
    p: PluginActionInvokeParams,
    caller: Option<u32>,
) -> Result<ResponseResult, Fail> {
    let (model, shown) = look(client)?;
    let model = plugins::refresh(client, model);
    let mut offered = actions(&model, p.plugin_id.as_deref())?
        .into_iter()
        .filter(|a| a.action_id == p.action_id);
    let action = match (offered.next(), offered.next()) {
        (Some(action), None) => action,
        (None, _) => {
            return Err(Fail::new(
                "plugin_action_not_found",
                format!(
                    "no enabled plugin{} has an action {} on this system; see `termada plugin action list`",
                    p.plugin_id
                        .as_deref()
                        .map(|id| format!(" {id}"))
                        .unwrap_or_default(),
                    p.action_id
                ),
            ));
        }
        (Some(first), Some(second)) => {
            return Err(Fail::new(
                "plugin_action_ambiguous",
                format!(
                    "plugins {} and {} both have an action {}; name one with --plugin",
                    first.plugin_id, second.plugin_id, p.action_id
                ),
            ));
        }
    };
    let plugin = find(&model, &action.plugin_id)?;
    // The action runs here, outside any scope: a scoped caller may run
    // only its own plugin's.
    let scopes = caller
        .and_then(|pid| termada_core::scope::identify(paths, pid, None))
        .map(|who| termada_core::scope::scopes(&model, &who))
        .unwrap_or_default();
    if let Some(root) = scopes.last()
        && *root != termada_proto::scope::ScopeRoot::Plugin(plugin.plugin_id.clone())
    {
        return Err(Fail::new(
            "out_of_scope",
            format!(
                "running plugin {}'s actions {}: it may act only on {}",
                plugin.plugin_id,
                termada_proto::scope::OUT_OF_SCOPE,
                root.reach()
            ),
        ));
    }
    let correlation = format!("plugin.action:{}:{}", action.plugin_id, action.action_id);
    let context = plugins::context::merged(&model, &shown, p.context, &correlation);
    let log = run::start(
        paths,
        plugin,
        run::Cause::Action(action.action_id.clone()),
        action.command.clone(),
        &context,
    )?;
    Ok(ResponseResult::PluginActionInvoked {
        action,
        context,
        log,
    })
}
