//! What each API method does, in terms of the daemon's commands, queries
//! and the window's steering.

use std::path::PathBuf;
use std::str::FromStr;

use regex::Regex;
use termada_api::schema::{
    AgentStatus, ConfigReloadStatus, Method, NotificationShowReason, OutputMatch,
    PaneLinkActivateParams, PaneLinkRegion, PaneReadResult, PaneRightClickTarget, PaneSplitParams,
    ReadFormat, ReadSource, ResponseResult, SplitDirection as ApiSplit,
};
use termada_core::Paths;
use termada_proto::{
    Command, Model, PaneId, Query, QueryReply, ReplyBody, Shown, SplitDirection, Steer, TabId,
    WorkspaceId,
};

use super::{Fail, info, layouts, plugin_panes, plugins, worktrees};
use crate::agent::{self, Status};
use crate::client::{Client, by_prefix};
use crate::script;

mod agents;
mod panes;
mod records;
mod review;
mod tabs;
mod workspaces;

type Answer = Result<ResponseResult, Fail>;

/// How many lines a read of recent output gives when it names no count.
const RECENT_LINES: u32 = 1_000;

/// Answers `method`, asked by local process `caller` when it is known.
pub(super) fn answer(
    paths: &Paths,
    client: &mut Client,
    method: Method,
    caller: Option<u32>,
) -> Answer {
    let name = method.name();
    match method {
        Method::Ping(_) => done(ResponseResult::Pong {
            version: termada_proto::VERSION.to_owned(),
            protocol: termada_api::schema::PROTOCOL_VERSION,
            capabilities: None,
        }),
        Method::IntegrationList(_) => done(ResponseResult::IntegrationList {
            integrations: crate::connect::integrations(),
        }),
        Method::SessionSnapshot(_) => records::session_snapshot(client),

        Method::WorkspaceCreate(p) => {
            no_env(&p.env)?;
            let cwd = p
                .cwd
                .map(PathBuf::from)
                .or_else(std::env::home_dir)
                .ok_or_else(|| Fail::new("invalid_params", "give a cwd"))?;
            let reply = command(
                client,
                "workspace_create_failed",
                Command::WorkspaceNew {
                    label: p.label,
                    cwd,
                    argv: Vec::new(),
                },
            )?;
            let ReplyBody::Workspace {
                workspace,
                tab,
                pane,
            } = reply
            else {
                return Err(unexpected(name, &reply));
            };
            if p.focus {
                focus(client, Steer::FocusWorkspace(workspace));
            }
            let (model, shown) = look(client)?;
            done(ResponseResult::WorkspaceCreated {
                workspace: gone(info::workspace(&model, &shown, workspace), "workspace")?,
                tab: gone(info::tab(&model, &shown, tab), "tab")?,
                root_pane: gone(info::pane(&model, &shown, pane), "pane")?,
            })
        }
        Method::WorkspaceList(_) => workspaces::list(client),
        Method::WorkspaceGet(p) => workspace_info(client, &p.workspace_id),
        Method::WorkspaceFocus(p) => {
            let id = find_workspace(&client_model(client)?, &p.workspace_id)?;
            steer(client, Steer::FocusWorkspace(id))?;
            workspace_info(client, &id.to_string())
        }
        Method::WorkspaceRename(p) => workspaces::rename(client, p),
        Method::WorkspaceMove(p) => workspaces::move_workspace(client, p),
        Method::WorkspaceReportMetadata(p) => workspaces::report_metadata(client, p),
        Method::WorkspaceMoveBlock(p) => workspaces::move_block(client, p),
        Method::WorkspaceClose(p) => workspaces::close(client, p),

        Method::TabCreate(p) => {
            no_env(&p.env)?;
            let (model, shown) = look(client)?;
            let workspace = match p.workspace_id {
                Some(w) => find_workspace(&model, &w)?,
                None => shown
                    .workspace
                    .or_else(|| model.workspace_order.first().copied())
                    .ok_or_else(|| Fail::new("workspace_not_found", "there is no workspace"))?,
            };
            let reply = command(
                client,
                "tab_create_failed",
                Command::TabNew {
                    workspace,
                    cwd: p.cwd.map(PathBuf::from),
                    argv: Vec::new(),
                    label: p.label,
                },
            )?;
            let ReplyBody::Tab { tab, pane } = reply else {
                return Err(unexpected(name, &reply));
            };
            if p.focus {
                focus(client, Steer::FocusTab(tab));
            }
            let (model, shown) = look(client)?;
            done(ResponseResult::TabCreated {
                tab: gone(info::tab(&model, &shown, tab), "tab")?,
                root_pane: gone(info::pane(&model, &shown, pane), "pane")?,
            })
        }
        Method::TabList(p) => tabs::list(client, p),
        Method::TabGet(p) => tab_info(client, &p.tab_id),
        Method::TabFocus(p) => {
            let id = find_tab(&client_model(client)?, &p.tab_id)?;
            steer(client, Steer::FocusTab(id))?;
            tab_info(client, &id.to_string())
        }
        Method::TabRename(p) => tabs::rename(client, p),
        Method::TabMove(p) => tabs::move_tab(client, p),
        Method::TabClose(p) => {
            let id = find_tab(&client_model(client)?, &p.tab_id)?;
            command(client, "tab_close_failed", Command::TabClose { id })?;
            ok()
        }

        Method::PaneList(p) => {
            let (model, shown) = look(client)?;
            let only = p
                .workspace_id
                .map(|w| find_workspace(&model, &w))
                .transpose()?;
            done(ResponseResult::PaneList {
                panes: script::pane_order(&model)
                    .into_iter()
                    .filter(|p| only.is_none_or(|o| model.workspace_of(*p) == Some(o)))
                    .filter_map(|p| info::pane(&model, &shown, p))
                    .collect(),
            })
        }
        Method::PaneGet(p) => pane_info(client, &p.pane_id),
        Method::PaneCurrent(p) => panes::current(client, p),
        Method::PaneFocus(p) => {
            let id = find_pane(&client_model(client)?, &p.pane_id)?;
            steer(client, Steer::FocusPane(id))?;
            pane_info(client, &id.to_string())
        }
        Method::PaneLinkResolve(p) => panes::link_resolve(client, p),
        Method::PaneLinkActivate(p) => panes::link_activate(paths, client, caller, p),
        Method::PaneRename(p) => panes::rename(client, p),
        Method::PaneClear(p) => {
            let pane = find_pane(&client_model(client)?, &p.pane_id)?;
            command(client, "pane_clear_failed", Command::PaneClear { pane })?;
            ok()
        }
        Method::PaneUnlead(p) => {
            let pane = find_pane(&client_model(client)?, &p.pane_id)?;
            command(client, "pane_unlead_failed", Command::PaneUnlead { pane })?;
            ok()
        }
        Method::PaneLayout(p) => layouts::layout(client, p.pane_id.as_deref()),
        Method::PaneNeighbor(p) => layouts::neighbor(client, p.pane_id.as_deref(), p.direction),
        Method::PaneEdges(p) => layouts::edges(client, p.pane_id.as_deref()),
        Method::PaneFocusDirection(p) => {
            layouts::focus_direction(client, p.pane_id.as_deref(), p.direction)
        }
        Method::PaneResize(p) => {
            layouts::resize(client, p.pane_id.as_deref(), p.direction, p.amount)
        }
        Method::PaneSwap(p) => layouts::swap(client, p),
        Method::PaneMove(p) => layouts::move_pane(client, p),
        Method::PaneZoom(p) => layouts::zoom(client, p.pane_id.as_deref(), p.mode),
        Method::LayoutExport(p) => layouts::export(client, &p),
        Method::LayoutApply(p) => layouts::apply(client, p),
        Method::LayoutSetSplitRatio(p) => layouts::set_split_ratio(client, &p),
        Method::PaneProcessInfo(p) => panes::process_info(client, p),
        Method::PaneClose(p) => {
            let pane = find_pane(&client_model(client)?, &p.pane_id)?;
            command(client, "pane_close_failed", Command::PaneClose { pane })?;
            ok()
        }
        Method::PopupClose(_) => {
            let (_, shown) = look(client)?;
            let pane = shown
                .floating
                .ok_or_else(|| Fail::new("popup_not_open", "no popup is open"))?;
            command(client, "pane_close_failed", Command::PaneClose { pane })?;
            ok()
        }
        Method::PaneScroll(p) => panes::scroll(client, p),
        Method::PaneSplit(p) => split(client, p),
        Method::PaneInputSet(p) => {
            let pane = find_pane(&client_model(client)?, &p.pane_id)?;
            right_click(client, pane, p.right_click)?;
            ok()
        }
        Method::PaneRead(p) => panes::read_pane(client, p),
        Method::PaneSendText(p) => {
            let pane = find_pane(&client_model(client)?, &p.pane_id)?;
            send_text(client, pane, p.text)?;
            ok()
        }
        Method::PaneSendKeys(p) => {
            let pane = find_pane(&client_model(client)?, &p.pane_id)?;
            send_keys(client, pane, &p.keys)?;
            ok()
        }
        Method::PaneSendInput(p) => panes::send_input(client, p),
        Method::PaneWaitForOutput(p) => panes::wait_for_output(client, p),

        Method::AgentList(_) => {
            let (model, shown) = look(client)?;
            done(ResponseResult::AgentList {
                agents: script::pane_order(&model)
                    .into_iter()
                    .filter_map(|p| info::agent(&model, &shown, p))
                    .collect(),
            })
        }
        Method::AgentGet(p) => {
            let pane = find_agent(&client_model(client)?, &p.target)?;
            agent_info(client, pane)
        }
        Method::AgentRead(p) => agents::read_agent(client, p),
        Method::AgentExplain(p) => agents::explain(client, p),
        Method::AgentSendKeys(p) => {
            let pane = find_agent(&client_model(client)?, &p.target)?;
            send_keys(client, pane, &p.keys)?;
            ok()
        }
        Method::AgentViewSet(view) => agents::view_set(client, view),
        Method::AgentViewClear(p) => agents::view_clear(client, p),
        Method::AgentRename(p) => agents::rename(client, p),
        Method::AgentFocus(p) => {
            let pane = find_agent(&client_model(client)?, &p.target)?;
            steer(client, Steer::FocusPane(pane))?;
            agent_info(client, pane)
        }
        Method::AgentStart(p) => agents::start(client, p),
        Method::AgentPrompt(p) => agents::prompt(client, p),
        Method::AgentWait(p) => agents::wait(client, p),

        Method::WorktreeList(p) => worktrees::list_method(client, p),
        Method::WorktreeCreate(p) => worktrees::create(client, p),
        Method::WorktreeOpen(p) => worktrees::open_method(client, p),
        Method::WorktreeRemove(p) => worktrees::remove(client, p),

        Method::PluginLink(p) => plugins::link(paths, client, p),
        Method::PluginUnlink(p) => plugins::unlink(client, &p.plugin_id),
        Method::PluginList(p) => plugins::list(client, p.plugin_id.as_deref()),
        Method::PluginEnable(p) => plugins::set_enabled(client, &p.plugin_id, true),
        Method::PluginDisable(p) => plugins::set_enabled(client, &p.plugin_id, false),
        Method::PluginActionList(p) => plugins::action_list(client, p.plugin_id.as_deref()),
        Method::PluginActionInvoke(p) => plugins::invoke(paths, client, p, caller),
        Method::PluginPaneOpen(p) => plugin_panes::open(paths, client, p),
        Method::PluginPaneFocus(p) => plugin_panes::focus_pane(client, p),
        Method::PluginPaneClose(p) => plugin_panes::close(client, p),
        Method::PluginLogList(p) => {
            plugins::log_list(paths, client, p.plugin_id.as_deref(), p.limit)
        }

        Method::ServerReloadConfig(_) => {
            focus(client, Steer::ReloadConfig);
            let (status, diagnostics) = match termada_config::current() {
                Err(e) => (ConfigReloadStatus::Failed, vec![e.to_string()]),
                Ok(loaded) if loaded.warnings.is_empty() => {
                    (ConfigReloadStatus::Applied, Vec::new())
                }
                Ok(loaded) => (ConfigReloadStatus::Partial, loaded.warnings),
            };
            done(ResponseResult::ConfigReload {
                status,
                diagnostics,
            })
        }

        Method::NotificationShow(p) => {
            let shown = client.steer(Steer::Notify {
                title: p.title,
                body: p.body.unwrap_or_default(),
            });
            done(ResponseResult::NotificationShow {
                shown: shown.is_ok(),
                reason: if shown.is_ok() {
                    NotificationShowReason::Shown
                } else {
                    NotificationShowReason::NoForegroundClient
                },
            })
        }

        Method::TurnList(p) => {
            let model = client_model(client)?;
            let pane = p.pane_id.map(|p| find_pane(&model, &p)).transpose()?;
            let turns = crate::turn::with_files(client, &crate::turn::listed(&model, pane))
                .map_err(|e| Fail::new("turn_not_found", e))?;
            done(ResponseResult::TurnList {
                turns: records(turns)?,
            })
        }
        Method::TurnGet(p) => records::turn_get(client, p),
        Method::TurnDiff(p) => records::turn_diff(paths, client, p),
        Method::TurnRestorePlan(p) => review::restore_plan(client, p),
        Method::TurnRestore(p) => review::restore(client, p),
        Method::TurnRestoreUndo(p) => review::restore_undo(client, p),
        Method::ReviewDiff(p) => review::diff(client, p),
        Method::ReviewFile(p) => review::file(client, p),
        Method::ReviewPullRequest(p) => review::pull_request(client, p),
        Method::CommentList(p) => review::comment_list(client, p),
        Method::CommentAdd(p) => review::comment_add(client, p),
        Method::CommentEdit(p) => review::comment_edit(client, p),
        Method::CommentDelete(p) => review::comment_delete(client, p),
        Method::CommentSend(p) => review::comment_send(client, p),
        Method::RequestList(p) => records::request_list(client, p),
        Method::RequestGet(p) => records::request_get(client, p),
        Method::RequestAnswer(p) => records::request_answer(client, p),
        Method::MachineList(_) => records::machine_list(paths),
        Method::BriefingGet(p) => records::briefing_get(paths, client, p),
        Method::PaneReportPr(p) => {
            let pane = find_pane(&client_model(client)?, &p.pane_id)?;
            let mut pr = termada_proto::TrackedPr::from_url(&p.url, termada_proto::now_ms())
                .ok_or_else(|| {
                    Fail::new(
                        "invalid_params",
                        format!(
                            "not a GitHub pull request URL: {} (expected https://github.com/owner/repo/pull/123)",
                            p.url
                        ),
                    )
                })?;
            if let Some(title) = p.title.filter(|t| !t.trim().is_empty()) {
                pr.title = Some(title);
            }
            command(
                client,
                "pane_report_pr_failed",
                Command::SessionReportPr { pane, pr },
            )?;
            ok()
        }
        Method::PaneRemovePr(p) => {
            if client.server_minor() < termada_proto::PR_PREVIEW_MINOR {
                return Err(Fail::new(
                    "unsupported_protocol",
                    "that machine's Termada is too old for pane.remove_pr; update it",
                ));
            }
            let pane = find_pane(&client_model(client)?, &p.pane_id)?;
            let url = p.url.trim();
            if url.is_empty() {
                return Err(Fail::new(
                    "invalid_params",
                    "url must be a non-empty pull request URL",
                ));
            }
            command(
                client,
                "pane_remove_pr_failed",
                Command::SessionRemovePr {
                    pane,
                    url: url.to_owned(),
                },
            )?;
            ok()
        }
        // Routed to the report socket or an event stream before a request
        // gets here.
        Method::PaneReportAgent(_)
        | Method::PaneReportAgentSession(_)
        | Method::PaneReportMetadata(_)
        | Method::PaneClearAgentAuthority(_)
        | Method::PaneReleaseAgent(_)
        | Method::EventsSubscribe(_) => Err(Fail::new(
            "internal_error",
            format!("{name} is not answered here"),
        )),
        Method::AgentMessage(p) => agents::message(client, p),
    }
}

fn done(result: ResponseResult) -> Answer {
    Ok(result)
}

fn ok() -> Answer {
    done(ResponseResult::Ok {})
}

/// The model and what the window shows.
pub(crate) fn look(client: &mut Client) -> Result<(Model, Shown), Fail> {
    let model = client_model(client)?;
    let shown = match query(client, Query::Shown)? {
        QueryReply::Shown(shown) => shown,
        _ => Shown::default(),
    };
    Ok((model, shown))
}

pub(crate) fn client_model(client: &mut Client) -> Result<Model, Fail> {
    client
        .model()
        .map_err(|e| Fail::new("server_unavailable", e))
}

fn query(client: &mut Client, query: Query) -> Result<QueryReply, Fail> {
    client
        .query(query)
        .map_err(|e| Fail::new("query_failed", e))
}

pub(super) fn command(
    client: &mut Client,
    code: &'static str,
    command: Command,
) -> Result<ReplyBody, Fail> {
    client.command(command).map_err(|e| Fail::new(code, e))
}

/// Steers the window; fails when none is attached.
fn steer(client: &mut Client, steer: Steer) -> Result<(), Fail> {
    client
        .steer(steer)
        .map_err(|e| Fail::new("ui_unavailable", e))
}

/// Steers the window when one is attached: a focus asked for alongside a
/// change does not fail the change.
pub(super) fn focus(client: &mut Client, steer: Steer) {
    if let Err(e) = client.steer(steer) {
        tracing::debug!(error = %e, "API focus not shown");
    }
}

pub(super) fn unexpected(method: &str, reply: &ReplyBody) -> Fail {
    Fail::new(
        "internal_error",
        format!("{method}: the daemon answered with {reply:?}"),
    )
}

/// The record just made, or why it is gone.
pub(super) fn gone<T>(record: Option<T>, what: &str) -> Result<T, Fail> {
    record.ok_or_else(|| Fail::new("internal_error", format!("the new {what} closed at once")))
}

/// Termada runs every pane with its own environment; the API has no way
/// yet to add to it.
fn no_env(env: &std::collections::HashMap<String, String>) -> Result<(), Fail> {
    if env.is_empty() {
        Ok(())
    } else {
        Err(Fail::new(
            "invalid_params",
            "env is not supported yet: Termada sets each pane's environment itself",
        ))
    }
}

fn index(insert_index: usize) -> Result<u32, Fail> {
    u32::try_from(insert_index).map_err(|e| Fail::new("invalid_params", e))
}

fn status(status: AgentStatus) -> Status {
    match status {
        AgentStatus::Idle => Status::Idle,
        AgentStatus::Working => Status::Working,
        AgentStatus::Blocked => Status::Blocked,
        AgentStatus::Done => Status::Done,
        AgentStatus::Unknown => Status::Unknown,
    }
}

pub(super) fn find_workspace(model: &Model, text: &str) -> Result<WorkspaceId, Fail> {
    if let Ok(id) = WorkspaceId::from_str(text)
        && model.workspaces.contains_key(&id)
    {
        return Ok(id);
    }
    let named: Vec<WorkspaceId> = model
        .workspaces
        .values()
        .filter(|w| w.label == text)
        .map(|w| w.id)
        .collect();
    if let [one] = named.as_slice() {
        return Ok(*one);
    }
    by_prefix(
        model.workspaces.keys().map(|w| (w.to_string(), w)),
        text,
        "workspace",
        "termada workspace list",
    )
    .copied()
    .map_err(|e| Fail::new("workspace_not_found", e))
}

pub(super) fn find_tab(model: &Model, text: &str) -> Result<TabId, Fail> {
    by_prefix(
        model.tabs.keys().map(|t| (t.to_string(), t)),
        text,
        "tab",
        "termada tab list",
    )
    .copied()
    .map_err(|e| Fail::new("tab_not_found", e))
}

pub(super) fn find_pane(model: &Model, text: &str) -> Result<PaneId, Fail> {
    agent::find_pane(model, text).map_err(|e| Fail::new("pane_not_found", e))
}

fn find_agent(model: &Model, text: &str) -> Result<PaneId, Fail> {
    agent::resolve(model, text).map_err(|e| Fail::new("agent_not_found", e))
}

fn workspace_info(client: &mut Client, text: &str) -> Answer {
    let (model, shown) = look(client)?;
    let id = find_workspace(&model, text)?;
    done(ResponseResult::WorkspaceInfo {
        workspace: gone(info::workspace(&model, &shown, id), "workspace")?,
    })
}

fn tab_info(client: &mut Client, text: &str) -> Answer {
    let (model, shown) = look(client)?;
    let id = find_tab(&model, text)?;
    done(ResponseResult::TabInfo {
        tab: gone(info::tab(&model, &shown, id), "tab")?,
    })
}

fn pane_info(client: &mut Client, text: &str) -> Answer {
    let (model, shown) = look(client)?;
    let id = find_pane(&model, text)?;
    done(ResponseResult::PaneInfo {
        pane: gone(info::pane(&model, &shown, id), "pane")?,
    })
}

fn agent_info(client: &mut Client, pane: PaneId) -> Answer {
    let (model, shown) = look(client)?;
    done(ResponseResult::AgentInfo {
        agent: info::agent(&model, &shown, pane)
            .ok_or_else(|| Fail::new("agent_not_found", format!("pane {pane} runs no agent")))?,
    })
}

fn split(client: &mut Client, p: PaneSplitParams) -> Answer {
    no_env(&p.env)?;
    let (model, shown) = look(client)?;
    let target = target_pane(
        &model,
        &shown,
        p.target_pane_id.as_deref(),
        p.workspace_id.as_deref(),
    )?;
    let reply = command(
        client,
        "pane_split_failed",
        Command::PaneSplit {
            pane: target,
            direction: match p.direction {
                ApiSplit::Right => SplitDirection::SideBySide,
                ApiSplit::Down => SplitDirection::Stacked,
            },
            cwd: p.cwd.map(PathBuf::from),
            argv: Vec::new(),
            temporary: false,
        },
    )?;
    let ReplyBody::Pane { pane } = reply else {
        return Err(unexpected("pane.split", &reply));
    };
    // The share is the split pane's, the first side's.
    if let Some(ratio) = p.ratio.filter(|r| r.is_finite()) {
        command(
            client,
            "pane_split_failed",
            Command::PaneDivider {
                a: target,
                b: pane,
                ratio_permille: layouts::permille(ratio),
            },
        )?;
    }
    right_click(client, pane, p.right_click)?;
    if p.focus {
        focus(client, Steer::FocusPane(pane));
    }
    pane_info(client, &pane.to_string())
}

/// Sends `pane`'s right clicks where `target` says.
fn right_click(
    client: &mut Client,
    pane: PaneId,
    target: PaneRightClickTarget,
) -> Result<(), Fail> {
    command(
        client,
        "pane_input_failed",
        Command::PaneRightClick {
            pane,
            to_program: target == PaneRightClickTarget::Pane,
        },
    )
    .map(drop)
}

/// The pane a new pane opens beside: the one named, else the one a window
/// shows in the workspace named, else its first, else the one a window
/// shows.
pub(super) fn target_pane(
    model: &Model,
    shown: &Shown,
    pane: Option<&str>,
    workspace: Option<&str>,
) -> Result<PaneId, Fail> {
    match (pane, workspace) {
        (Some(pane), _) => find_pane(model, pane),
        (None, Some(w)) => {
            let w = find_workspace(model, w)?;
            shown
                .pane
                .filter(|p| model.workspace_of(*p) == Some(w))
                .or_else(|| {
                    script::pane_order(model)
                        .into_iter()
                        .find(|p| model.workspace_of(*p) == Some(w))
                })
                .ok_or_else(|| Fail::new("pane_not_found", format!("workspace {w} has no pane")))
        }
        (None, None) => shown.pane.ok_or_else(|| {
            Fail::new(
                "pane_not_found",
                "give target_pane_id: no window shows a pane",
            )
        }),
    }
}

/// How many lines of history a read takes: none for the screen.
fn lines_for(source: ReadSource, lines: Option<u32>) -> Option<u32> {
    match source {
        ReadSource::Visible => None,
        ReadSource::Recent | ReadSource::RecentUnwrapped | ReadSource::Detection => {
            Some(lines.unwrap_or(RECENT_LINES))
        }
    }
}

fn read(
    client: &mut Client,
    model: &Model,
    pane: PaneId,
    source: ReadSource,
    lines: Option<u32>,
    format: ReadFormat,
) -> Result<PaneReadResult, Fail> {
    let wanted = lines_for(source, lines);
    let text = match format {
        ReadFormat::Text => script::pane_text(client, pane, wanted),
        ReadFormat::Ansi => script::pane_ansi(client, pane, wanted),
    }
    .map_err(|e| Fail::new("pane_read_failed", e))?;
    let p = model
        .panes
        .get(&pane)
        .ok_or_else(|| Fail::new("pane_not_found", format!("no pane {pane}")))?;
    Ok(PaneReadResult {
        pane_id: pane.to_string(),
        workspace_id: model
            .workspace_of(pane)
            .map(|w| w.to_string())
            .unwrap_or_default(),
        tab_id: p.tab.to_string(),
        source,
        format,
        truncated: wanted
            .is_some_and(|n| text.lines().count() >= usize::try_from(n).unwrap_or(usize::MAX)),
        text,
        revision: 0,
    })
}

/// The workspace order with `block` together, in its order, before
/// `before` or at the end; the others keep theirs.
fn moved_block(
    model: &Model,
    block: &[String],
    before: Option<&str>,
) -> Result<Vec<WorkspaceId>, Fail> {
    let failed = |m: String| Fail::new("workspace_move_block_failed", m);
    if block.is_empty() {
        return Err(failed("workspace_ids must not be empty".to_owned()));
    }
    let mut moved: Vec<WorkspaceId> = Vec::with_capacity(block.len());
    for name in block {
        let id = find_workspace(model, name)?;
        if moved.contains(&id) {
            return Err(failed(format!("workspace {name} appears more than once")));
        }
        moved.push(id);
    }
    let before = before.map(|name| find_workspace(model, name)).transpose()?;
    if before.is_some_and(|b| moved.contains(&b)) {
        return Err(failed(
            "before_workspace_id must not be part of workspace_ids".to_owned(),
        ));
    }
    let mut order: Vec<WorkspaceId> = model
        .workspace_order
        .iter()
        .filter(|w| !moved.contains(w))
        .copied()
        .collect();
    let at = before
        .and_then(|b| order.iter().position(|w| *w == b))
        .unwrap_or(order.len());
    order.splice(at..at, moved);
    Ok(order)
}

/// The pane `p` names and the link under its cell, refused when the view
/// scrolled since the caller read it.
fn pane_link(
    client: &mut Client,
    p: &PaneLinkActivateParams,
) -> Result<(PaneId, Option<termada_proto::PaneLink>), Fail> {
    let pane = find_pane(&client_model(client)?, &p.pane_id)?;
    let reply = client
        .query(Query::PaneLink {
            pane,
            x: p.col,
            y: p.viewport_row,
        })
        .map_err(|e| Fail::new("pane_not_found", e))?;
    let QueryReply::Link(link) = reply else {
        return Err(Fail::new(
            "internal_error",
            "the daemon answered a link query with something else",
        ));
    };
    if let (Some(expected), Some(l)) = (p.offset_from_bottom, &link)
        && u64::from(l.scroll_offset) != expected
    {
        return Err(Fail::new(
            "stale_content",
            "pane viewport changed before the link was read",
        ));
    }
    Ok((pane, link))
}

fn send_text(client: &mut Client, pane: PaneId, text: String) -> Result<(), Fail> {
    command(
        client,
        "pane_send_failed",
        Command::PaneSendText {
            pane,
            text,
            expect_session: None,
            now: true,
        },
    )
    .map(drop)
}

fn send_keys(client: &mut Client, pane: PaneId, keys: &[String]) -> Result<(), Fail> {
    script::send_keys(client, pane, keys, None).map_err(|e| Fail::new("pane_send_failed", e))
}

/// A Termada record as its command's `--json` prints it.
fn record(value: impl serde::Serialize) -> Result<serde_json::Value, Fail> {
    serde_json::to_value(value).map_err(|e| Fail::new("encode_failed", e))
}

fn records<T: serde::Serialize>(
    values: impl IntoIterator<Item = T>,
) -> Result<Vec<serde_json::Value>, Fail> {
    values.into_iter().map(record).collect()
}
