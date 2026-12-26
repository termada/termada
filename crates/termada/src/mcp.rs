//! `termada mcp`: an MCP server on stdin and stdout that lets the agent
//! running it see the other agents in Termada, read where one is, and send
//! it messages. Agents start it from their MCP settings, which
//! `termada connect` writes.
//!
//! It reaches the daemon of an explicit `TERMADA_HOME`, else the one that
//! owns the pane it runs in, found from the `termada keeper` above it, so
//! an agent that passes its MCP servers few environment variables still
//! reaches the right daemon. It never starts a daemon.

mod clock;
mod groups;
pub(crate) mod handoff;
mod leading;
mod manage;
mod reading;
mod schema;
mod sessions;
mod workers;

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::anyhow;
use serde::Deserialize;
use serde_json::{Value, json};
use termada_core::Paths;
use termada_proto::{
    AgentMessage, Command, FarSender, Hello, Job, JobDone, MessageStatus, Model, PaneId,
    PaneStatus, PendingKind, ReplyBody, SplitDirection, TurnOutcome, now_ms,
};

use crate::agent;
use crate::client::{Client, ago};
use crate::script;
pub(crate) use clock::start as start_clock;
use leading::{Caller, Heard};
pub(crate) use reading::one_line;
use reading::{list, read};
use schema::tools;
pub(crate) use sessions::{
    FindArgs, ReadSessionArgs, find as find_sessions, read_session, sessions_json, turns_json,
};
use workers::{
    CommandPaneSpec, FIRST_OUTPUT, command_argv, elsewhere, folder_for, new_worktree,
    open_command_pane, open_pane, output_line, paired,
};

/// The MCP versions this server speaks, oldest first; it answers a client
/// in the client's own version when it is one of these, else the newest.
const VERSIONS: [&str; 4] = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

/// What the server tells the agent about itself when it connects.
const INSTRUCTIONS: &str = "\
Termada runs coding agents side by side in keeper-backed terminals across this machine and paired machines.

Workers:
- When the user asks for another agent to take over this chat, use handoff_session right away with that agent and a short brief of what is next, then finish your turn; the new agent reads the chat itself.
- start_agent opens a worker with a task; set worktree: true for file-editing tasks so agents never race on one checkout, pass result_schema when you want checked JSON via submit_result, or pass detached: true to start a standalone thread for the user without parent turn notifications.
- wait_for_agent blocks until one worker (or any worker when agent is omitted) finishes a turn, raises a request, or an incoming message arrives for you (preventing A↔B deadlocks).
- read_agent inspects a worker's status and diff (diff: true); send_message supports mode: auto (default: mid-turn steer when working), steer, queue (non-blocking), or interrupt (Esc + redirect); read_messages reads your unread inbox mid-turn; answer_request unblocks prompts; detach_agent unparents a running worker without stopping it; stop_agent interrupts/closes it and removes clean worktrees.

Groups:
- A group holds the chats on one job, across projects and machines; agents you start join yours. manage_group with action list shows who is in it, what state each is in and what it last said; it also renames, settles, snoozes, pins or breaks up the whole group. organize_session moves one chat to another group, and start_agent with group starts one there.

Commands, PRs & Sessions:
- run_command starts long-running servers/watchers in a background tab by default (auto-closes on exit; prefer your own shell tool for quick one-offs, and close_pane to stop servers).
- report_pr binds a GitHub PR URL to a session (verified via gh before tracking); watch_pr notifies you on CI, review, or comment updates.
- list_agents, list_sessions, search_sessions, read_session, list_workspaces, manage_workspace, rename, organize_session, move_session, and schedule/unschedule work across every paired machine via `machine`.

CLI & Safety:
- For turn diffs/undo, live NDJSON events, native dialogs, or any other RPC, use the `termada` CLI (`termada api list|describe|call`, `termada events --json`, `termada turn diff`, `termada prompt`).
- Use these tools or `--machine` instead of manual ssh; never pair machines autonomously or restart the user's daemon.";

/// How long `wait_for_agent` waits by default, and at most.
const WAIT_SECONDS: u64 = 600;
const WAIT_SECONDS_MAX: u64 = 3_600;

/// How long `run_command` waits for its text by default, and at most.
const RUN_SECONDS: u64 = 60;
const RUN_SECONDS_MAX: u64 = 1_800;

/// How many lines `run_command` shows when it does not wait for text.
const RUN_LINES: u32 = 15;

/// How many of an agent's turns `read_agent` shows.
const TURNS_SHOWN: usize = 5;

/// How many screen lines `read_agent` shows by default, and at most.
const SCREEN_LINES: u32 = 40;
const SCREEN_LINES_MAX: u32 = 200;

/// How many files of a turn `read_agent` names.
const FILES_SHOWN: usize = 5;

/// One JSON-RPC message from the client. `id` is any JSON value the
/// client chose; a message without one is a notification.
#[derive(Debug, Deserialize)]
struct Request {
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

/// `initialize`'s parameters that matter here.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Initialize {
    protocol_version: String,
}

/// `tools/call`'s parameters; a tool that needs no arguments may be
/// called without them.
#[derive(Debug, Deserialize)]
struct Call {
    name: String,
    #[serde(default)]
    arguments: serde_json::Map<String, Value>,
    #[serde(default, rename = "_meta")]
    meta: Option<serde_json::Map<String, Value>>,
}

impl Call {
    /// The pane of the conversation that makes the call, when its agent
    /// says which one that is.
    fn pane(&self, model: &Model) -> Option<PaneId> {
        let meta = self.meta.as_ref()?;
        termada_agents::install::callers().find_map(|(agent, field)| {
            agent::pane_running(model, agent, meta.get(field)?.as_str()?)
        })
    }
}

/// `list_agents`'s arguments.
#[derive(Debug, Deserialize)]
struct ListArgs {
    #[serde(default)]
    query: Option<String>,
}

/// `read_agent`'s arguments.
#[derive(Debug, Deserialize)]
struct ReadArgs {
    agent: String,
    #[serde(default)]
    screen_lines: Option<u32>,
    #[serde(default)]
    diff: bool,
}

/// `start_agent`'s arguments.
#[derive(Debug, Deserialize)]
struct StartArgs {
    agent: String,
    #[serde(default)]
    folder: Option<PathBuf>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    scope: Option<termada_api::schema::AgentScope>,
    #[serde(default)]
    worktree: bool,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    result_schema: Option<Value>,
    #[serde(default)]
    detached: bool,
    #[serde(default)]
    group: Option<String>,
}

fn default_true() -> bool {
    true
}

/// `run_command`'s arguments.
#[derive(Debug, Deserialize)]
struct RunArgs {
    command: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    folder: Option<PathBuf>,
    #[serde(default)]
    wait_for: Option<String>,
    #[serde(default)]
    timeout_seconds: Option<u64>,
    #[serde(default = "default_true")]
    background: bool,
    #[serde(default)]
    keep_open: bool,
}

/// `close_pane`'s arguments.
#[derive(Debug, Deserialize)]
struct ClosePaneArgs {
    pane: String,
}

/// `wait_for_agent`'s arguments.
#[derive(Debug, Deserialize)]
struct WaitArgs {
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    until: Vec<String>,
    #[serde(default)]
    timeout_seconds: Option<u64>,
}

/// `send_message`'s arguments.
#[derive(Debug, Deserialize)]
struct SendArgs {
    agent: String,
    message: String,
    #[serde(default)]
    mode: termada_proto::MessageMode,
    #[serde(default)]
    result_schema: Option<Value>,
}

/// `watch_pr`'s arguments.
#[derive(Debug, Deserialize)]
struct WatchArgs {
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    stop: bool,
}

/// `report_pr`'s arguments.
#[derive(Debug, Deserialize)]
struct ReportPrArgs {
    url: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    agent: Option<String>,
}

/// `unschedule`'s arguments.
#[derive(Debug, Deserialize)]
struct UnscheduleArgs {
    name: String,
}

/// `submit_result`'s arguments.
#[derive(Debug, Deserialize)]
struct SubmitArgs {
    result: Value,
}

/// Set on a server started again from a new build: the panes it opened
/// workers in, as JSON, so it goes on opening them there.
const RESUMED: &str = "TERMADA_MCP_RESUMED";

/// Serves MCP on stdin and stdout until stdin closes. Between requests, a
/// server whose binary a new install replaced starts again from it in the
/// same process, so the agent's connection stays, and tells the agent its
/// tools changed.
pub fn run() -> anyhow::Result<()> {
    let me = agent::own_daemon()?;
    let mut binary = termada_tui::binary::Binary::current();
    let resumed = std::env::var(RESUMED).ok();
    let mut kept = Kept {
        workers: resumed
            .as_deref()
            .and_then(|w| serde_json::from_str::<Vec<(Option<String>, PaneId)>>(w).ok())
            .map(|w| w.into_iter().collect())
            .unwrap_or_default(),
        ..Kept::default()
    };
    let mut out = std::io::stdout().lock();
    if resumed.is_some() {
        let changed = json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" });
        writeln!(out, "{changed}")?;
        out.flush()?;
    }
    // Read through a buffer of its own, so it shows whether a request is
    // already waiting, which a new start would lose.
    let stdin = own_stdin()?;
    let mut input = std::io::BufReader::new(stdin);
    let mut line = String::new();
    loop {
        if input.buffer().is_empty()
            && let Some(new) = binary.as_ref().filter(|b| b.replaced())
        {
            let why = start_again(new.path(), &kept.workers);
            eprintln!("termada mcp: staying on this build: {why}");
            binary = None;
        }
        line.clear();
        if input.read_line(&mut line)? == 0 {
            break;
        }
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Request>(&line) {
            Ok(request) => answer(request, &me, &mut kept),
            Err(e) => Some(failure(&Value::Null, -32700, &format!("not JSON-RPC: {e}"))),
        };
        if let Some(reply) = reply {
            writeln!(out, "{reply}")?;
            out.flush()?;
        }
    }
    Ok(())
}

/// This process's standard input as a file of its own.
fn own_stdin() -> std::io::Result<std::fs::File> {
    #[cfg(unix)]
    let owned = std::os::fd::AsFd::as_fd(&std::io::stdin()).try_clone_to_owned()?;
    #[cfg(windows)]
    let owned =
        std::os::windows::io::AsHandle::as_handle(&std::io::stdin()).try_clone_to_owned()?;
    Ok(std::fs::File::from(owned))
}

/// Replaces this process with the server from `path`, once that binary
/// answers; returns only why it did not.
fn start_again(path: &std::path::Path, workers: &Workers) -> String {
    let answers = std::process::Command::new(path)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !answers {
        return format!("{} does not run", path.display());
    }
    let kept: Vec<(&Option<String>, &PaneId)> = workers.iter().collect();
    let kept = serde_json::to_string(&kept).unwrap_or_else(|_| "[]".into());
    termada_support::process::replace(
        std::process::Command::new(path)
            .arg("mcp")
            .env(RESUMED, kept),
    )
    .to_string()
}

/// The reply to `request`; `None` for a notification.
fn answer(request: Request, me: &(PathBuf, Option<PaneId>), kept: &mut Kept) -> Option<Value> {
    let id = request.id?;
    let result = match request.method.as_str() {
        "initialize" => {
            let asked = serde_json::from_value::<Initialize>(request.params)
                .map(|i| i.protocol_version)
                .unwrap_or_default();
            let version = VERSIONS
                .iter()
                .find(|v| **v == asked)
                .unwrap_or(&VERSIONS[VERSIONS.len() - 1]);
            json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": true } },
                "serverInfo": { "name": "termada", "version": env!("CARGO_PKG_VERSION") },
                "instructions": INSTRUCTIONS,
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tools() }),
        "tools/call" => {
            let outcome = serde_json::from_value::<Call>(request.params)
                .map_err(|e| anyhow!("{e}"))
                .and_then(|call| call_tool(&call, me, kept));
            let (text, error) = match outcome {
                Ok(text) => (text, false),
                Err(e) => (format!("{e:#}"), true),
            };
            json!({ "content": [{ "type": "text", "text": text }], "isError": error })
        }
        other => return Some(failure(&id, -32601, &format!("no method {other}"))),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

/// A JSON-RPC error reply.
fn failure(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// The last pane each machine's workers opened in, by machine (`None`
/// for this one): the next worker goes below it, so workers stack in one
/// column beside the caller instead of halving it again and again.
type Workers = HashMap<Option<String>, PaneId>;

/// What the server keeps between calls.
#[derive(Default)]
struct Kept {
    workers: Workers,
    heard: Heard,
    /// What each machine said it can start, by machine (`None` for this
    /// one), asked once.
    can_start: HashMap<Option<String>, String>,
}

impl Kept {
    /// The line naming the agents `client`'s machine has installed, which
    /// start_agent can start there.
    fn can_start(&mut self, machine: Option<&str>, client: &mut Client) -> String {
        self.can_start
            .entry(machine.map(str::to_owned))
            .or_insert_with(|| match client.run(Job::Tools { latest: false }) {
                Ok(JobDone::Tools(tools)) => {
                    let names: Vec<&str> = tools
                        .iter()
                        .filter(|t| t.installed)
                        .map(|t| t.agent.as_str())
                        .collect();
                    match names.as_slice() {
                        [] => "No agents are installed for start_agent to start.".to_owned(),
                        _ => format!("Agents start_agent can start: {}.", names.join(", ")),
                    }
                }
                Ok(_) => "Could not tell which agents are installed.".to_owned(),
                Err(e) => format!("Could not tell which agents are installed: {e:#}"),
            })
            .clone()
    }
}

/// Runs a tool and returns its text.
fn call_tool(
    call: &Call,
    (sock, mine): &(PathBuf, Option<PaneId>),
    kept: &mut Kept,
) -> anyhow::Result<String> {
    let args = || {
        let mut args = call.arguments.clone();
        args.remove("machine");
        Value::Object(args)
    };
    let machine = match call.arguments.get("machine") {
        None | Some(Value::Null) => None,
        Some(Value::String(m)) if !m.trim().is_empty() => Some(m.trim().to_owned()),
        Some(_) => return Err(anyhow!("machine is a machine's name")),
    };
    let paths = Paths::resolve()?;
    let mut client = connect(sock)?;
    let mut model = client.model()?;
    // An agent's shared server runs this process outside its panes.
    let mine = call.pane(&model).or(*mine);
    // Who the caller is to an agent on another machine.
    let me = mine.and_then(|pane| {
        Some(FarSender {
            name: agent::name_of(&model, pane),
            agent: agent::row(&model, pane)?.agent,
            machine: termada_config::host_name(),
            pane: Some(pane),
        })
    });
    // The caller's pane is on this machine only.
    let here = mine;
    let mut mine = mine;
    if let Some(m) = &machine {
        client = Client::to_machine(&paths, m)?;
        model = client.model()?;
        mine = None;
    }
    // An agent named with no machine may run on a paired one.
    let mut machine = machine;
    if machine.is_none()
        && matches!(
            call.name.as_str(),
            "read_agent"
                | "send_message"
                | "wait_for_agent"
                | "detach_agent"
                | "stop_agent"
                | "answer_request"
                | "rename"
                | "organize_session"
                | "move_session"
        )
        && let Some(target) = call.arguments.get("agent").and_then(Value::as_str)
        && agent::matching_pane(&model, target)?.is_none()
    {
        let far = elsewhere(&paths, target)?;
        machine = Some(far.machine);
        client = far.client;
        model = far.model;
    }
    let caller = match &machine {
        None => Caller {
            pane: mine,
            far: None,
        },
        Some(_) => Caller {
            pane: None,
            far: me.as_ref(),
        },
    };
    match call.name.as_str() {
        "list_agents" => {
            let args: ListArgs = serde_json::from_value(args())?;
            let query = args.query.as_deref();
            let mut text = format!(
                "{}\n{}",
                list(&model, query, caller),
                kept.can_start(machine.as_deref(), &mut client)
            );
            match &machine {
                Some(m) => text = format!("On {m}:\n{text}"),
                None => {
                    let (reached, unreached) = paired(&paths);
                    for mut far in reached {
                        let listed = list(
                            &far.model,
                            query,
                            Caller {
                                pane: None,
                                far: me.as_ref(),
                            },
                        );
                        let can = kept.can_start(Some(&far.machine), &mut far.client);
                        text.push_str(&format!("\n\nOn {}:\n{listed}\n{can}", far.machine));
                    }
                    if !unreached.is_empty() {
                        text.push_str(&format!("\n\nNot answering: {}.", unreached.join("; ")));
                    }
                    let schedules = crate::schedule::listed(&model);
                    if !schedules.is_empty() {
                        text.push_str(&format!("\n\nSchedules:\n  {}", schedules.join("\n  ")));
                    }
                }
            }
            Ok(text)
        }
        "read_agent" => {
            let args: ReadArgs = serde_json::from_value(args())?;
            let pane = agent::resolve(&model, &args.agent)?;
            let lines = args
                .screen_lines
                .unwrap_or(SCREEN_LINES)
                .min(SCREEN_LINES_MAX);
            let screen = match lines {
                0 => None,
                n => Some(script::pane_text(&mut client, pane, Some(n))?),
            };
            let mut text = read(&model, pane, caller, screen.as_deref());
            if args.diff {
                text.push_str("\n\n");
                text.push_str(
                    &match leading::turn_diff(&paths, &model, pane, machine.as_deref()) {
                        Ok(diff) => diff,
                        Err(e) => format!("Its changes cannot be read: {e:#}"),
                    },
                );
            }
            Ok(text)
        }
        "send_message" => {
            let args: SendArgs = serde_json::from_value(args())?;
            let pane = agent::resolve(&model, &args.agent)?;
            let schema = args.result_schema.map(|s| s.to_string());
            match (&machine, me) {
                (None, _) => agent::message(
                    &mut client,
                    pane,
                    mine,
                    None,
                    args.message,
                    args.mode,
                    schema,
                ),
                (Some(m), Some(me)) => agent::message(
                    &mut client,
                    pane,
                    None,
                    Some(me),
                    args.message,
                    args.mode,
                    schema,
                )
                .map(|said| {
                    format!("{said} It is on {m}; its reply comes back to you as a message.")
                }),
                // Without a pane of its own the caller has no name to reply to.
                (Some(m), None) => {
                    if args.mode != termada_proto::MessageMode::Auto {
                        return Err(anyhow!(
                            "delivery mode {} requires calling from a Termada pane when messaging \
                             an agent on another machine",
                            args.mode.word()
                        ));
                    }
                    agent::prompt(&mut client, &model, pane, args.message, None)?;
                    Ok(format!(
                        "Typed into {} on {m}. It cannot message you back; use wait_for_agent \
                         to see what it says.",
                        agent::name_of(&model, pane)
                    ))
                }
            }
        }
        "read_messages" => {
            let pane =
                here.ok_or_else(|| anyhow!("only an agent in a Termada pane has an inbox"))?;
            let mut local = connect(sock)?;
            let unread = agent::read_inbox(&mut local, pane)?;
            Ok(agent::format_inbox(&unread))
        }
        "start_agent" => {
            let args: StartArgs = serde_json::from_value(args())?;
            let schema = args.result_schema.map(|s| s.to_string());
            if args.detached && schema.is_some() {
                return Err(anyhow!(
                    "detached cannot be combined with result_schema: a detached agent has no lead \
                     to return a result to"
                ));
            }
            if schema.is_some() && me.is_none() {
                return Err(anyhow!(
                    "result_schema works only from an agent in a Termada pane, which the result \
                     comes back to"
                ));
            }
            let group = match &args.group {
                Some(name) => {
                    agent::leads::can_group(&client)?;
                    Some(groups::find_or_new(&paths, sock, here, &model, name)?)
                }
                None => None,
            };
            let (pane, tree) = if args.worktree || args.branch.is_some() {
                let folder = folder_for(&model, mine, args.folder, &machine)?;
                let tree = new_worktree(&mut client, &model, &folder, &machine, args.branch)?;
                let (_, _, pane) = crate::worktree::open_workspace(
                    &mut client,
                    &tree.path,
                    tree.branch.as_deref(),
                    Some(tree.label.clone()),
                )?;
                (pane, Some(tree))
            } else {
                let pane = open_pane(
                    &mut client,
                    &model,
                    mine,
                    args.folder,
                    &machine,
                    &mut kept.workers,
                    args.detached,
                )?;
                (pane, None)
            };
            // Before the lead is set: a worker in a group stays in it.
            if group.is_some() {
                let session = client
                    .model()?
                    .session_in(pane)
                    .map(|s| s.id)
                    .ok_or_else(|| anyhow!("pane {pane} closed"))?;
                client.command(Command::SessionGroup { session, group })?;
            }
            if args.scope == Some(termada_api::schema::AgentScope::Own) {
                agent::limit(&mut client, pane)?;
            }
            let lead = if args.detached {
                None
            } else {
                match (&machine, mine, &me) {
                    (None, Some(mine), _) => Some(termada_proto::Lead::Pane(mine)),
                    (Some(_), _, Some(me)) => Some(termada_proto::Lead::Far(me.clone())),
                    _ => None,
                }
            };
            // Before the start, so a start that stops at a screen the agent
            // shows first still leaves a worker its lead can answer or close.
            let led = lead.map(|lead| {
                let far = matches!(lead, termada_proto::Lead::Far(_));
                agent::leads::set(&mut client, pane, lead)?;
                // It works as a worker all the same when this fails.
                if let Some(here) = here.filter(|_| far)
                    && let Err(e) = connect(sock).and_then(|mut home| {
                        agent::leads::join_far_group(&mut home, here, &mut client, pane)
                    })
                {
                    tracing::warn!("cannot put the worker in {pane} in its lead's group: {e:#}");
                }
                Ok::<(), anyhow::Error>(())
            });
            let row = agent::start(
                &mut client,
                pane,
                None,
                args.agent,
                args.args,
                agent::START_MS,
            )
            .map_err(|e| match &led {
                Some(Ok(())) => anyhow!(
                    "{e:#}. It is your worker, without its task: read_agent shows it, \
                     stop_agent with close ends it"
                ),
                _ => e,
            })?;
            let who = match &row.name {
                Some(name) => format!("{name} ({})", row.agent),
                None => row.agent.clone(),
            };
            if let Some(s) = client.model()?.session_in(pane) {
                kept.heard.insert(pane, s.last_change_ms);
            }
            let mut text = format!(
                "Started {who} in pane {}{}, in {}.",
                row.pane,
                machine
                    .as_deref()
                    .map(|m| format!(" on {m}"))
                    .unwrap_or_default(),
                row.cwd.display()
            );
            if let Some(tree) = tree {
                text.push_str(&format!(" It is a new worktree, project {}", tree.label));
                if let Some(branch) = &tree.branch {
                    text.push_str(&format!(", on branch {branch}"));
                }
                if tree.copied > 0 {
                    text.push_str(&format!(
                        "; {}",
                        termada_review::git::copied_note(tree.copied)
                    ));
                }
                text.push('.');
            }
            if let Some(task) = args.prompt.filter(|t| !t.trim().is_empty()) {
                let model = client.model()?;
                // It started either way: say so, and whether the task arrived.
                let given = if args.detached {
                    agent::prompt(&mut client, &model, pane, task, None)
                        .map(|_| "It has its prompt.".to_owned())
                } else {
                    match (&machine, mine, me) {
                        (None, Some(_), _) => agent::message(
                            &mut client,
                            pane,
                            mine,
                            None,
                            task,
                            termada_proto::MessageMode::Auto,
                            schema,
                        )
                        .map(|said| format!("{said} Its reply comes back to you as a message.")),
                        (Some(_), _, Some(me)) => agent::message(
                            &mut client,
                            pane,
                            None,
                            Some(me),
                            task,
                            termada_proto::MessageMode::Auto,
                            schema,
                        )
                        .map(|said| format!("{said} Its reply comes back to you as a message.")),
                        _ => agent::prompt(&mut client, &model, pane, task, None)
                            .map(|_| "It has its task.".to_owned()),
                    }
                };
                text.push(' ');
                text.push_str(&match given {
                    Ok(said) => said,
                    Err(e) => format!("Its task did not arrive: {e:#}. Send it with send_message."),
                });
            }
            text.push_str(&match led {
                Some(Ok(())) => format!(
                    " You are its lead: Termada tells you when its turn ends or it asks \
                     something, and wait_for_agent with agent {} waits until it is done.",
                    row.pane
                ),
                Some(Err(e)) => format!(
                    " {e:#}; wait_for_agent with agent {} waits until it is done.",
                    row.pane
                ),
                None if args.detached => {
                    " It is detached: Termada will not notify you when its turns end or it asks \
                     something."
                        .to_owned()
                }
                None => format!(
                    " wait_for_agent with agent {} waits until it is done.",
                    row.pane
                ),
            });
            Ok(text)
        }
        "run_command" => {
            let args: RunArgs = serde_json::from_value(args())?;
            if args.command.trim().is_empty() {
                return Err(anyhow!("the command is empty"));
            }
            let name = args.name.filter(|n| !n.trim().is_empty());
            let argv = if args.keep_open {
                Vec::new()
            } else {
                command_argv(&args.command)
            };
            let pane = open_command_pane(
                &mut client,
                &model,
                CommandPaneSpec {
                    mine,
                    folder: args.folder,
                    machine: &machine,
                    argv,
                    temporary: !args.keep_open,
                    background: args.background,
                    label: name.clone(),
                },
            )?;
            if let Some(name) = name {
                let _ = script::rename(&mut client, pane, Some(name));
            }
            if args.keep_open {
                client.command(Command::PaneSendText {
                    pane,
                    text: script::entered(&args.command),
                    expect_session: None,
                    now: true,
                })?;
            }
            let seconds = args
                .timeout_seconds
                .unwrap_or(RUN_SECONDS)
                .min(RUN_SECONDS_MAX);
            match args.wait_for.filter(|t| !t.is_empty()) {
                Some(wanted) => {
                    let line = output_line(&mut client, pane, &args.command, &wanted, seconds)?;
                    let place = if args.background {
                        "background pane"
                    } else {
                        "pane"
                    };
                    Ok(format!(
                        "Running in {place} {pane}. Its output says: {line} \
                         (Call close_pane with pane {pane} when done.)"
                    ))
                }
                None => {
                    let started = std::time::Instant::now();
                    let mut last_text = String::new();
                    let mut exited = false;
                    while started.elapsed() < FIRST_OUTPUT {
                        if let Ok(text) = script::pane_text(&mut client, pane, Some(RUN_LINES))
                            && !text.trim().is_empty()
                        {
                            last_text = text;
                        }
                        let gone_or_exited = client.model().ok().is_some_and(|m| {
                            m.panes
                                .get(&pane)
                                .is_none_or(|p| matches!(p.status, PaneStatus::Exited { .. }))
                        });
                        if gone_or_exited {
                            exited = true;
                            if !args.keep_open {
                                let _ = client.command(Command::PaneClose { pane });
                            }
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                    if exited {
                        return Ok(format!(
                            "Command finished (pane {pane} closed).\nOutput:\n{}",
                            last_text.trim_end()
                        ));
                    }
                    if let Ok(text) = script::pane_text(&mut client, pane, Some(RUN_LINES))
                        && !text.trim().is_empty()
                    {
                        last_text = text;
                    }
                    let place = if args.background {
                        "background pane"
                    } else {
                        "pane"
                    };
                    Ok(format!(
                        "Running in {place} {pane} (call close_pane when finished). Output so far:\n{}",
                        last_text.trim_end()
                    ))
                }
            }
        }
        "close_pane" => {
            let args: ClosePaneArgs = serde_json::from_value(args())?;
            let pane = agent::find_pane(&model, &args.pane)?;
            if mine == Some(pane) {
                return Err(anyhow!("cannot close your own pane"));
            }
            if model.session_in(pane).is_some_and(|s| s.agent.is_some()) {
                return Err(anyhow!(
                    "pane {pane} runs an agent; use stop_agent with close: true instead"
                ));
            }
            client.command(Command::PaneClose { pane })?;
            Ok(format!("Closed pane {pane}."))
        }
        "wait_for_agent" => {
            let args: WaitArgs = serde_json::from_value(args())?;
            let until = args
                .until
                .iter()
                .map(|word| {
                    <agent::Status as clap::ValueEnum>::from_str(word, true)
                        .map_err(|_| anyhow!("no state {word}"))
                })
                .collect::<anyhow::Result<Vec<_>>>()?;
            let seconds = args
                .timeout_seconds
                .unwrap_or(WAIT_SECONDS)
                .min(WAIT_SECONDS_MAX);
            let Some(target) = args.agent else {
                return leading::wait_any(
                    &paths,
                    sock,
                    here,
                    me.as_ref(),
                    &until,
                    seconds,
                    &mut kept.heard,
                );
            };
            let pane = agent::resolve(&model, &target)?;
            let ms = seconds * 1_000;
            let mut remote_inbox_conn = match (&machine, here) {
                (Some(_), Some(_)) => Some(connect(sock)?),
                _ => None,
            };
            let inbox = match (here, remote_inbox_conn.as_mut()) {
                (Some(my_pane), Some(c)) => Some(agent::Inbox::Separate(c, my_pane)),
                (Some(my_pane), None) => Some(agent::Inbox::Local(my_pane)),
                (None, _) => None,
            };
            match agent::wait_for_or_inbox(&mut client, pane, &until, Some(ms), inbox)? {
                agent::WaitResult::Messages(unread) => Ok(agent::format_inbox(&unread)),
                agent::WaitResult::Agent => {
                    let model = client.model()?;
                    if let Some(s) = model.session_in(pane) {
                        kept.heard.insert(pane, s.last_change_ms);
                    }
                    Ok(read(&model, pane, caller, None))
                }
            }
        }
        "handoff_session" | "read_handoff" | "accept_handoff" => {
            let pane = mine.filter(|_| machine.is_none()).ok_or_else(|| {
                anyhow!("only an agent in a Termada pane hands off or takes over a chat")
            })?;
            match call.name.as_str() {
                "handoff_session" => {
                    handoff::offer(&mut client, pane, serde_json::from_value(args())?)
                }
                "read_handoff" => handoff::read(&model, pane, &serde_json::from_value(args())?),
                _ => handoff::accept(&mut client, pane),
            }
        }
        "submit_result" => {
            let args: SubmitArgs = serde_json::from_value(args())?;
            let pane =
                mine.ok_or_else(|| anyhow!("only an agent in a Termada pane gives a result"))?;
            agent::leads::submit(&paths, &mut client, pane, args.result.to_string())
        }
        "schedule" => {
            let asked: crate::schedule::Asked = serde_json::from_value(args())?;
            crate::schedule::set(&mut connect(sock)?, here, machine, asked).map(|said| {
                format!("{said} Termada tells you if a run fails; unschedule drops it.")
            })
        }
        "unschedule" => {
            let args: UnscheduleArgs = serde_json::from_value(args())?;
            crate::schedule::remove(&mut connect(sock)?, args.name)
        }
        "list_sessions" | "search_sessions" => sessions::find(
            &paths,
            (machine.as_deref(), &mut client, &model),
            serde_json::from_value(args())?,
            call.name == "search_sessions",
        ),
        "read_session" => sessions::read_session(
            &paths,
            (machine.as_deref(), &mut client, &model),
            serde_json::from_value(args())?,
        ),
        "list_workspaces" => {
            let text = manage::list_workspaces(&model, mine);
            Ok(match &machine {
                Some(m) => format!("On {m}:\n{text}"),
                None => text,
            })
        }
        "manage_workspace" => manage::manage_workspace(
            &mut client,
            &model,
            mine,
            &machine,
            serde_json::from_value(args())?,
        ),
        "rename" => manage::rename(&mut client, &model, serde_json::from_value(args())?),
        "manage_group" => {
            anyhow::ensure!(
                machine.is_none(),
                "manage_group reaches every machine; omit machine"
            );
            groups::manage(
                &paths,
                client,
                model,
                mine,
                &serde_json::from_value(args())?,
            )
        }
        "organize_session" => {
            let args: manage::OrganizeArgs = serde_json::from_value(args())?;
            let group = match args.group_to_join()? {
                Some(name) => Some(groups::find_or_new(&paths, sock, here, &model, name)?),
                None => None,
            };
            manage::organize(&mut client, &model, mine, args, group)
        }
        "move_session" => {
            manage::move_session(&mut client, &model, serde_json::from_value(args())?)
        }
        "watch_pr" => {
            let args: WatchArgs = serde_json::from_value(args())?;
            leading::watch_pr(&mut client, &model, caller, args.agent, args.stop)
        }
        "report_pr" => {
            let args: ReportPrArgs = serde_json::from_value(args())?;
            let pane = match args.agent {
                Some(target) => agent::find_pane(&model, &target)?,
                None => mine.ok_or_else(|| anyhow!("specify agent when outside a Termada pane"))?,
            };
            let mut pr =
                termada_proto::TrackedPr::from_url(&args.url, termada_proto::now_ms()).ok_or_else(
                    || {
                        anyhow!(
                            "not a GitHub pull request URL: {} (expected https://github.com/owner/repo/pull/123)",
                            args.url
                        )
                    },
                )?;
            if let Some(title) = args.title.filter(|t| !t.trim().is_empty()) {
                pr.title = Some(title);
            }
            let url = pr.url.clone();
            let number = pr.number;
            client.command(Command::SessionReportPr { pane, pr })?;
            Ok(format!(
                "Tracked PR #{number} ({url}) on pane {pane}; Termada will keep its live state and checks updated."
            ))
        }
        "detach_agent" => {
            leading::detach(&mut client, &model, caller, serde_json::from_value(args())?)
        }
        "stop_agent" => leading::stop(&mut client, &model, caller, serde_json::from_value(args())?),
        "answer_request" => {
            leading::answer(&mut client, &model, caller, serde_json::from_value(args())?)
        }
        other => Err(anyhow!("there is no tool {other}")),
    }
}

/// A connection to the daemon at `sock`; never one that starts it.
fn connect(sock: &std::path::Path) -> anyhow::Result<Client> {
    let (conn, reader) = termada_tui::Conn::open(sock, &Hello::cli("termada mcp"))
        .map_err(|e| anyhow!("Termada is not running here: {e}"))?;
    Ok(Client::from_parts(conn, reader))
}
