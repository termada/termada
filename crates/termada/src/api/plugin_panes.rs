//! The API's `plugin.pane.*` methods: a plugin's program opened in a pane
//! of its own, beside a pane, zoomed over it, floating, or in a new tab,
//! and found again to focus or close.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use termada_api::manifest::runs_here;
use termada_api::schema::{
    PluginPaneCloseParams, PluginPaneFocusParams, PluginPaneInfo, PluginPaneOpenParams,
    ResponseResult, SplitDirection as ApiSplit,
};
use termada_core::Paths;
use termada_proto::plugin::{PluginManifestPane, PluginPanePlacement};
use termada_proto::{Command, PaneId, ReplyBody, SplitDirection, Steer};

use super::Fail;
use super::methods::{command, find_pane, find_workspace, focus, look, target_pane, unexpected};
use crate::client::Client;
use crate::plugins::{context, run};

/// The panes plugins opened while this daemon runs, by pane: the plugin
/// and the entrypoint each runs.
static OPENED: Mutex<Option<HashMap<PaneId, (String, String)>>> = Mutex::new(None);

fn opened() -> std::sync::MutexGuard<'static, Option<HashMap<PaneId, (String, String)>>> {
    OPENED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The command that starts `command` in a pane with `vars`.
fn argv(bin: &Path, vars: Vec<(String, String)>, command: &[String]) -> Vec<String> {
    [bin.display().to_string(), "plugin-pane".to_owned()]
        .into_iter()
        .chain(
            vars.into_iter()
                .filter(|(name, _)| {
                    !run::PANE_IDS
                        .iter()
                        .any(|n| name == &format!("TERMADA_{n}"))
                })
                .map(|(name, value)| format!("--set={name}={value}")),
        )
        .chain(["--".to_owned()])
        .chain(command.iter().cloned())
        .collect()
}

pub(super) fn open(
    paths: &Paths,
    client: &mut Client,
    p: PluginPaneOpenParams,
) -> Result<ResponseResult, Fail> {
    let (model, shown) = look(client)?;
    let model = crate::plugins::refresh(client, model);
    let plugin = model
        .plugins
        .get(&p.plugin_id)
        .filter(|plugin| plugin.enabled)
        .ok_or_else(|| {
            Fail::new(
                "plugin_not_found",
                format!(
                    "no enabled plugin {}; see `termada plugin list`",
                    p.plugin_id
                ),
            )
        })?;
    let entry: &PluginManifestPane = plugin
        .panes
        .iter()
        .find(|pane| pane.id == p.entrypoint)
        .filter(|pane| runs_here(&pane.platforms, &plugin.platforms))
        .ok_or_else(|| {
            Fail::new(
                "plugin_pane_not_found",
                format!(
                    "plugin {} has no pane {} on this system",
                    plugin.plugin_id, p.entrypoint
                ),
            )
        })?;
    let placement = p.placement.unwrap_or(entry.placement);
    let tab = placement == PluginPanePlacement::Tab;
    let target = if tab {
        None
    } else {
        Some(target_pane(
            &model,
            &shown,
            p.target_pane_id.as_deref(),
            p.workspace_id.as_deref(),
        )?)
    };
    let ctx = context::current(&model, &shown, target, "plugin-pane");
    let mut vars = run::variables(paths, plugin, &ctx)?;
    vars.extend(p.env);
    vars.push(("TERMADA_PLUGIN_ENTRYPOINT_ID".to_owned(), entry.id.clone()));
    let cwd = PathBuf::from(p.cwd.unwrap_or_else(|| plugin.plugin_root.clone()));
    let bin = run::termada_bin()
        .ok_or_else(|| Fail::new("plugin_pane_failed", "cannot find the termada binary"))?;
    let argv = argv(&bin, vars, &entry.command);
    // A plugin limited to its own panes opens its pane in its scope.
    let mut own = if plugin.own_panes {
        let caller = termada_proto::scope::Caller::Plugin(plugin.plugin_id.clone());
        Some(
            crate::client::running_daemon_for(paths, "termada-plugin-pane", Some(caller))
                .ok_or_else(|| Fail::new("server_unavailable", "the daemon is not answering"))?,
        )
    } else {
        None
    };
    let client = match own.as_mut() {
        Some(own) => own,
        None => client,
    };
    let pane = match target {
        None => {
            let workspace = match p.workspace_id.as_deref() {
                Some(w) => find_workspace(&model, w)?,
                None => shown
                    .workspace
                    .or_else(|| model.workspace_order.first().copied())
                    .ok_or_else(|| {
                        Fail::new("workspace_not_found", "no workspace to open a tab in")
                    })?,
            };
            let reply = command(
                client,
                "plugin_pane_open_failed",
                Command::TabNew {
                    workspace,
                    cwd: Some(cwd),
                    argv,
                    label: Some(entry.title.clone()),
                },
            )?;
            let ReplyBody::Tab { tab, pane } = reply else {
                return Err(unexpected("plugin.pane.open", &reply));
            };
            if p.focus {
                focus(client, Steer::FocusTab(tab));
            }
            pane
        }
        Some(target) => {
            let temporary = matches!(
                placement,
                PluginPanePlacement::Overlay | PluginPanePlacement::Popup
            );
            let reply = command(
                client,
                "plugin_pane_open_failed",
                Command::PaneSplit {
                    pane: target,
                    direction: match p.direction.unwrap_or(ApiSplit::Right) {
                        ApiSplit::Right => SplitDirection::SideBySide,
                        ApiSplit::Down => SplitDirection::Stacked,
                    },
                    cwd: Some(cwd),
                    argv,
                    temporary,
                },
            )?;
            let ReplyBody::Pane { pane } = reply else {
                return Err(unexpected("plugin.pane.open", &reply));
            };
            command(
                client,
                "plugin_pane_open_failed",
                Command::PaneRename {
                    pane,
                    label: Some(entry.title.clone()),
                },
            )?;
            match placement {
                PluginPanePlacement::Popup => focus(
                    client,
                    Steer::FloatPane {
                        pane,
                        width: p.width.or(entry.width),
                        height: p.height.or(entry.height),
                    },
                ),
                PluginPanePlacement::Overlay | PluginPanePlacement::Zoomed => {
                    focus(client, Steer::ZoomPane(pane));
                }
                PluginPanePlacement::Split | PluginPanePlacement::Tab => {
                    if p.focus {
                        focus(client, Steer::FocusPane(pane));
                    }
                }
            }
            pane
        }
    };
    opened()
        .get_or_insert_with(HashMap::new)
        .insert(pane, (plugin.plugin_id.clone(), entry.id.clone()));
    Ok(ResponseResult::PluginPaneOpened {
        plugin_pane: info(client, pane)?,
    })
}

/// A pane a plugin opened, as the API shows it.
fn info(client: &mut Client, pane: PaneId) -> Result<PluginPaneInfo, Fail> {
    let (plugin_id, entrypoint) = opened()
        .as_ref()
        .and_then(|o| o.get(&pane).cloned())
        .ok_or_else(|| {
            Fail::new(
                "plugin_pane_not_found",
                format!("pane {pane} was not opened by a plugin while this daemon runs"),
            )
        })?;
    let (model, shown) = look(client)?;
    let pane = super::info::pane(&model, &shown, pane)
        .ok_or_else(|| Fail::new("pane_not_found", format!("pane {pane} has closed")))?;
    Ok(PluginPaneInfo {
        plugin_id,
        entrypoint,
        pane,
    })
}

pub(super) fn focus_pane(
    client: &mut Client,
    p: PluginPaneFocusParams,
) -> Result<ResponseResult, Fail> {
    let (model, _) = look(client)?;
    let pane = find_pane(&model, &p.pane_id)?;
    let plugin_pane = info(client, pane)?;
    client
        .steer(Steer::FocusPane(pane))
        .map_err(|e| Fail::new("ui_unavailable", e))?;
    Ok(ResponseResult::PluginPaneFocused { plugin_pane })
}

pub(super) fn close(client: &mut Client, p: PluginPaneCloseParams) -> Result<ResponseResult, Fail> {
    let (model, _) = look(client)?;
    let pane = find_pane(&model, &p.pane_id)?;
    info(client, pane)?;
    command(
        client,
        "plugin_pane_close_failed",
        Command::PaneClose { pane },
    )?;
    if let Some(o) = opened().as_mut() {
        o.remove(&pane);
    }
    Ok(ResponseResult::PluginPaneClosed {
        pane_id: pane.to_string(),
    })
}
