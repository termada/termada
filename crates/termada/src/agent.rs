//! `termada agent …`: the panes that run agents, found by name, pane, or
//! session, and what each agent is doing. A pane's name is its agent's
//! name.
//!
//! The command set and its statuses follow Herdr's `src/cli/agent.rs`
//! (Copyright Herdr contributors, Apache-2.0; see NOTICE).

pub(crate) mod leads;
mod output;
mod search;
mod spawn;
mod workers;

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{Duration, Instant};

use anyhow::anyhow;
use clap::{Subcommand, ValueEnum};
use serde::Serialize;
use termada_core::Paths;
use termada_proto::{
    AgentState, Command, CommandError, Explain, HistoryLine, Job, JobDone, MessageStatus, Model,
    PaneId, PaneStatus, Query, QueryReply, ReplyBody, Session, SessionId, StateSource, Steer, Tool,
    now_ms,
};

use crate::client::{Client, by_prefix, matching_id, print_json};
use crate::script;
pub(crate) use output::show;
use output::{
    explain_file, list_threads, notice, print_explain, print_history, print_row, version_line,
};
pub(crate) use search::find;
use search::print_found;
pub(crate) use workers::{
    Inbox, POLL, SETTLED, SHOWN_MS, START_MS, WaitResult, delivery, format_inbox, limit, message,
    poll_inbox, prompt, read_inbox, start, wait_for, wait_for_or_inbox, words,
};

/// Delivery mode for `termada agent message` when the target is working.
#[derive(Debug, Clone, Copy, Default, ValueEnum)]
pub enum MessageDeliveryMode {
    /// Deliver now if idle, or mid-turn via inbox/hook context while working.
    #[default]
    Auto,
    /// Inject immediately mid-turn into a working agent.
    Steer,
    /// Queue for the next idle turn boundary without blocking.
    Queue,
    /// Interrupt the active turn (`Esc`) and deliver immediately.
    Interrupt,
}

impl From<MessageDeliveryMode> for termada_proto::MessageMode {
    fn from(value: MessageDeliveryMode) -> Self {
        match value {
            MessageDeliveryMode::Auto => Self::Auto,
            MessageDeliveryMode::Steer => Self::Steer,
            MessageDeliveryMode::Queue => Self::Queue,
            MessageDeliveryMode::Interrupt => Self::Interrupt,
        }
    }
}

/// `termada agent …`.
#[derive(Debug, Subcommand)]
pub enum AgentCmd {
    /// List the panes that run agents, with what each is doing.
    List {
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Find the agents that hold every word, the most recently active first.
    ///
    /// Each word is looked for, in any case, in the agent's name, kind,
    /// title, folder, workspace, branch, last message, and last 20 prompts.
    /// Never lists the agent that runs it.
    Find {
        /// The words.
        #[arg(required = true)]
        words: Vec<String>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// List agents' sessions, one conversation each, newest first, on this
    /// machine and each paired one; with words, only those holding every
    /// word or "quoted phrase" in their prompts, what their agent wrote,
    /// titles, folders or branches.
    Sessions {
        /// The words.
        words: Vec<String>,
        /// Only this agent's sessions: claude or codex.
        #[arg(long)]
        agent: Option<String>,
        /// Only sessions whose folder holds this.
        #[arg(long)]
        folder: Option<String>,
        /// Only sessions last active before this time (Unix milliseconds).
        #[arg(long)]
        before: Option<i64>,
        /// How many per machine.
        #[arg(long)]
        limit: Option<u32>,
        /// Print JSON, for this machine (or --machine) only.
        #[arg(long)]
        json: bool,
    },
    /// Print a session's turns: by its ID or first characters, or a running
    /// agent's name; the newest ten unless --turn and --count say otherwise.
    Session {
        /// The session's ID, or a running agent's name or pane.
        session: String,
        /// The first turn to show, from 1.
        #[arg(long)]
        turn: Option<u32>,
        /// How many turns.
        #[arg(long)]
        count: Option<u32>,
        /// How much of each prompt and reply to show.
        #[arg(long)]
        max_chars: Option<usize>,
        /// Print JSON, for this machine (or --machine) only.
        #[arg(long)]
        json: bool,
    },
    /// Show one agent: by its name (the pane's name), its pane, or its session.
    Get {
        /// The agent's name, pane, or session.
        target: String,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show and focus an agent's pane in the attached terminal client.
    Focus {
        /// The agent's name, pane, or session.
        target: String,
    },
    /// Print an agent's text: its screen, or its last N lines with --lines.
    Read {
        /// The agent's name, pane, or session.
        target: String,
        /// How many lines, counting back from the bottom, history included.
        #[arg(long)]
        lines: Option<u32>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Press keys in an agent's pane: `Enter`, `C-c`, `Up`, `a`.
    SendKeys {
        /// The agent's name, pane, or session.
        target: String,
        /// The keys, in order.
        #[arg(required = true)]
        keys: Vec<String>,
    },
    /// Wait until an agent is in one of the given states (by default idle,
    /// done, or blocked), and print it. Fails at once when the agent ends.
    Wait {
        /// The agent's name, pane, or session.
        target: String,
        /// A state to wait for; repeat for several.
        #[arg(long, value_enum)]
        until: Vec<Status>,
        /// Give up after this many milliseconds; by default wait as long as it takes.
        #[arg(long, value_name = "MS")]
        timeout: Option<u64>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Type a prompt into an agent and press Enter. Refused while the agent
    /// is asking you something. With `--wait`, waits for it to start
    /// working, then for it to settle, and prints it.
    Prompt {
        /// The agent's name, pane, or session.
        target: String,
        /// The prompt.
        text: String,
        /// Wait for the agent to work on it and settle.
        #[arg(long)]
        wait: bool,
        /// With `--wait`, a state to settle in; repeat for several. By default
        /// idle, done, or blocked.
        #[arg(long, value_enum, requires = "wait")]
        until: Vec<Status>,
        /// With `--wait`, give up after this many milliseconds.
        #[arg(long, value_name = "MS", requires = "wait")]
        timeout: Option<u64>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Send an agent a message: delivers immediately when idle, steers
    /// mid-turn when working (`auto` / `steer`), queues for the next turn
    /// (`queue`), or interrupts and redirects (`interrupt`).
    Message {
        /// The agent's name, pane, or session.
        target: String,
        /// The message.
        text: String,
        /// How to deliver when the target is working (`auto` by default).
        #[arg(long, value_enum, default_value_t = MessageDeliveryMode::Auto)]
        mode: MessageDeliveryMode,
        /// Ask for a result that matches this JSON Schema, which the agent
        /// gives with `termada agent submit` or its submit_result tool.
        #[arg(long, value_name = "JSON")]
        result_schema: Option<String>,
    },
    /// Read and acknowledge unread messages waiting for this agent's pane.
    Messages {
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Give the result, as JSON, that a message asked this agent for. It is
    /// checked against the message's schema, then sent to the agent that
    /// asked.
    Submit {
        /// The result.
        json: String,
    },
    /// Hand this pane's chat to another agent, in a tab of its own.
    Handoff(crate::mcp::handoff::Offer),
    /// Read a page of the chat another agent handed to this pane's, as JSON.
    ReadHandoff(crate::mcp::handoff::Read),
    /// Take over the chat handed to this pane's agent, once it read all of
    /// it, and settle the original.
    AcceptHandoff,
    /// Start an agent in a pane at its shell prompt, named NAME, and wait
    /// until it is ready for a prompt. The pane takes the name. Refused when
    /// a program is in front of the shell.
    Start {
        /// The agent's name: a letter, then up to 39 letters, digits, `-`,
        /// `_` or single spaces.
        name: String,
        /// The agent, by label (`claude`, `codex`); `termada agent rules`
        /// lists them.
        #[arg(long)]
        kind: String,
        /// The pane, by ID or the start of one.
        #[arg(long)]
        pane: String,
        /// Arguments after the agent's command: `-- resume <id>`.
        #[arg(last = true)]
        args: Vec<String>,
        /// Give up after this many milliseconds, more than 3000 and at most
        /// 300000.
        #[arg(long, value_name = "MS", default_value_t = START_MS)]
        timeout: u64,
        /// `own`: the agent may act only on the panes it opens, and its
        /// own; it can still read every pane.
        #[arg(long, value_name = "SCOPE", value_parser = ["own"])]
        scope: Option<String>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Start a worker in a new background tab and give it a prompt. With
    /// `--role`, the prompt follows `roles/<role>.md` from the config
    /// folder. With `--parent`, that agent is told when the worker finishes
    /// or needs an answer.
    Spawn {
        /// The worker's name.
        name: String,
        /// The agent, by label; `termada agent rules` lists them.
        #[arg(long)]
        kind: String,
        /// The workspace; defaults to the caller's.
        #[arg(long)]
        workspace: Option<String>,
        /// Its folder; defaults to the workspace's.
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// A role file in the config folder's `roles`.
        #[arg(long)]
        role: Option<String>,
        /// The agent to tell, by name or pane.
        #[arg(long)]
        parent: Option<String>,
        /// Give up on starting after this many milliseconds.
        #[arg(long, value_name = "MS", default_value_t = START_MS)]
        timeout: u64,
        /// Print JSON.
        #[arg(long)]
        json: bool,
        /// The prompt.
        #[arg(required = true, num_args = 1..)]
        prompt: Vec<String>,
    },
    /// Show where each agent's detection rules come from: built in, the
    /// signed catalog, or a file in `manifests`.
    Rules {
        /// Get new rules from the catalog now.
        #[arg(long)]
        check: bool,
    },
    /// Show each agent on this machine, and each Termada can install: its
    /// version, what installed it, and the newest version on offer.
    Versions {
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Install an agent on this machine for you, without root: with the
    /// vendor's script, mise, or npm (under ~/.local when npm's global
    /// folder is not yours).
    Install {
        /// The agent, such as `codex`.
        agent: String,
    },
    /// Update agents on this machine, each the way it was installed; with
    /// none named, every one a newer version is on offer for. Their chats
    /// start again on the new version, in the same conversation, once each
    /// is idle.
    Update {
        /// The agents, such as `claude codex`.
        agents: Vec<String>,
    },
    /// Show what happened to an agent's pane and conversation, oldest
    /// first: each start and exit, each conversation its agent moved onto,
    /// and its finished turns. The trail to read when an agent comes back
    /// on another conversation, or on none.
    History {
        /// The agent's name, pane, or session.
        target: String,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Give an agent a conversation of its own, when another
    /// pane's agent resumed the same one.
    ///
    /// Each of the two writes its own thread into that one conversation,
    /// and resuming it opens only the thread written last. This copies the
    /// agent's own thread (the one ending with its last reply) into a new
    /// conversation and starts the agent again on it; refused while the
    /// agent is busy. The shared conversation is only read.
    Split {
        /// The agent's name, pane, or session.
        target: String,
        /// Copy this thread instead: the start of an ID from `--list`.
        #[arg(long)]
        thread: Option<String>,
        /// List the conversation's threads, newest first, and change
        /// nothing.
        #[arg(long, conflicts_with = "thread")]
        list: bool,
    },
    /// Show how an agent's detection rules read its screen now: the state,
    /// the rule that decided it, and with `-v` every rule. With `--file`
    /// and `--agent`, read a saved screen instead, without the daemon.
    Explain {
        /// The agent's name, pane, or session.
        #[arg(required_unless_present = "file", conflicts_with = "file")]
        target: Option<String>,
        /// A file holding screen text to read.
        #[arg(long, requires = "agent")]
        file: Option<PathBuf>,
        /// With `--file`, the agent whose rules read it, by label.
        #[arg(long, requires = "file")]
        agent: Option<String>,
        /// List every rule, matched or not.
        #[arg(short, long)]
        verbose: bool,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Open a terminal client on this machine, in this terminal, showing
    /// the agent's pane zoomed.
    Attach {
        /// The agent's name, pane, or session.
        target: String,
        /// Accepted for Herdr scripts: a Termada client always sizes the
        /// pane it shows.
        #[arg(long)]
        takeover: bool,
    },
    /// Name an agent, which names its pane: a letter, then up to 39 letters,
    /// digits, -, _ or single spaces, that no other pane has.
    Rename {
        /// The agent's name, pane, or session.
        target: String,
        /// Its new name.
        #[arg(required_unless_present = "clear")]
        name: Option<String>,
        /// Clear its name instead.
        #[arg(long, conflicts_with = "name")]
        clear: bool,
    },
    /// Detach a worker from its lead so it keeps running as a standalone
    /// thread and stops notifying the lead when turns finish or it asks
    /// something.
    Detach {
        /// The worker's name, pane, or session.
        target: String,
    },
}

/// What an agent is doing, in Herdr's words plus `failed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Status {
    /// At its prompt, and its last turn was seen.
    Idle,
    /// Working on a turn.
    Working,
    /// Asking the user something.
    Blocked,
    /// Finished a turn nobody has looked at.
    Done,
    /// Its turn failed.
    Failed,
    /// No signal yet.
    Unknown,
}

impl Status {
    pub(crate) fn word(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Blocked => "blocked",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
        }
    }
}

/// `session`'s status.
pub(crate) fn status(session: &Session) -> Status {
    if session.pending.is_some() {
        return Status::Blocked;
    }
    match session.activity {
        AgentState::Blocked => Status::Blocked,
        AgentState::Idle if session.finished_unseen => Status::Done,
        AgentState::Idle => Status::Idle,
        AgentState::Working => Status::Working,
        AgentState::Failed => Status::Failed,
        AgentState::Unknown => Status::Unknown,
    }
}

/// One agent, as `agent list --json` and `agent get --json` print it.
#[derive(Debug, Serialize)]
pub(crate) struct AgentRow {
    pub(crate) name: Option<String>,
    pub(crate) agent: String,
    pub(crate) status: Status,
    /// The name of the group it is in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) group: Option<String>,
    pub(crate) pane: String,
    session: String,
    workspace: String,
    tab: String,
    pub(crate) cwd: PathBuf,
    pub(crate) title: Option<String>,
    agent_session: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    prs: Vec<termada_proto::TrackedPr>,
}

/// `pane`'s agent, if it runs one.
pub(crate) fn row(model: &Model, pane: PaneId) -> Option<AgentRow> {
    let p = model.panes.get(&pane)?;
    let session = model.sessions.get(&p.session)?;
    Some(AgentRow {
        name: p.label.clone(),
        agent: session.agent.clone()?,
        status: status(session),
        group: session.group.as_ref().map(|g| g.name.clone()),
        pane: pane.to_string(),
        session: session.id.to_string(),
        workspace: model.workspace_of(pane)?.to_string(),
        tab: p.tab.to_string(),
        cwd: p.cwd.clone(),
        title: session.title.clone(),
        agent_session: session.agent_session_id.clone(),
        prs: session
            .prs
            .iter()
            .filter(|pr| pr.state.is_some())
            .cloned()
            .collect(),
    })
}

/// Every agent, in workspace and tab order.
pub(crate) fn rows(model: &Model) -> Vec<AgentRow> {
    script::pane_order(model)
        .into_iter()
        .filter_map(|pane| row(model, pane))
        .collect()
}

/// The pane this process runs in and its daemon's socket, from the
/// `termada keeper` above it; `None` outside Termada's panes.
fn keeper_pane() -> Option<(PaneId, PathBuf)> {
    let (pane, keeper) = termada_agents::keeper_of(&termada_agents::ancestors(std::process::id()))?;
    Some((
        PaneId::from_str(&pane).ok()?,
        Paths::daemon_sock_of_keeper(&keeper)?,
    ))
}

/// The daemon socket this process reaches, and its own pane there: the
/// daemon of an explicit `TERMADA_HOME`, else the one whose pane it runs
/// in, else this machine's. The pane counts only on its own daemon.
pub(crate) fn own_daemon() -> anyhow::Result<(PathBuf, Option<PaneId>)> {
    let keeper = keeper_pane();
    let named = std::env::var_os("TERMADA_HOME").is_some_and(|h| !h.is_empty());
    let sock = match &keeper {
        Some((_, sock)) if !named => sock.clone(),
        _ => Paths::resolve()?.daemon_sock(),
    };
    let pane = keeper.filter(|(_, s)| *s == sock).map(|(pane, _)| pane);
    Ok((sock, pane))
}

/// This process's pane on the daemon `paths` names, when it runs in one;
/// never on `--machine`'s, another machine.
pub(crate) fn own_pane(paths: &Paths) -> Option<PaneId> {
    if crate::client::machine().is_some() {
        return None;
    }
    keeper_pane()
        .filter(|(_, sock)| *sock == paths.daemon_sock())
        .map(|(pane, _)| pane)
}

/// The running pane where `agent` is on `conversation`; `None` when no pane
/// is, or several are.
pub(crate) fn pane_running(model: &Model, agent: &str, conversation: &str) -> Option<PaneId> {
    let mut on = model.panes.values().filter(|p| {
        matches!(p.status, PaneStatus::Running { .. })
            && model.sessions.get(&p.session).is_some_and(|s| {
                s.agent.as_deref() == Some(agent)
                    && s.agent_session_id.as_deref() == Some(conversation)
            })
    });
    on.next().filter(|_| on.next().is_none()).map(|p| p.id)
}

/// The name a pane's agent goes by: its name, else its pane's ID.
pub(crate) fn name_of(model: &Model, pane: PaneId) -> String {
    model
        .panes
        .get(&pane)
        .and_then(|p| p.label.clone())
        .unwrap_or_else(|| pane.to_string())
}

/// The pane `target` names, as [`find_pane`] finds it. Fails when the pane
/// runs no agent.
pub(crate) fn resolve(model: &Model, target: &str) -> anyhow::Result<PaneId> {
    let pane = find_pane(model, target)?;
    if model.session_in(pane).is_none_or(|s| s.agent.is_none()) {
        return Err(anyhow!("pane {pane} runs no agent"));
    }
    Ok(pane)
}

fn missing(target: &str) -> anyhow::Error {
    anyhow!("no agent, pane or session with ID {target}; list them with `termada agent list`")
}

/// The pane `target` names: a pane's name, a pane ID or the start of one,
/// or a session ID. Fails when a name is on two panes.
pub(crate) fn find_pane(model: &Model, target: &str) -> anyhow::Result<PaneId> {
    matching_pane(model, target)?.ok_or_else(|| missing(target))
}

/// As [`find_pane`], but `None` when nothing here is called `target`, so it
/// may be on another machine.
pub(crate) fn matching_pane(model: &Model, target: &str) -> anyhow::Result<Option<PaneId>> {
    let named: Vec<PaneId> = script::pane_order(model)
        .into_iter()
        .filter(|p| {
            model
                .panes
                .get(p)
                .is_some_and(|p| p.label.as_deref() == Some(target))
        })
        .collect();
    match named.as_slice() {
        [one] => Ok(Some(*one)),
        [] => by_id(model, target),
        many => {
            let ids: Vec<String> = many.iter().map(ToString::to_string).collect();
            Err(anyhow!(
                "{target} names panes {}; use a pane ID",
                ids.join(" and ")
            ))
        }
    }
}

/// The pane a pane ID (or its start) or a session ID names.
fn by_id(model: &Model, target: &str) -> anyhow::Result<Option<PaneId>> {
    if target.is_empty() {
        return Err(anyhow!(
            "the target is empty; name an agent, pane, or session"
        ));
    }
    if let Ok(session) = SessionId::from_str(target)
        && let Some(s) = model.sessions.get(&session)
    {
        return Ok(Some(s.pane));
    }
    Ok(matching_id(model.panes.keys().map(|p| (p.to_string(), p)), target)?.copied())
}

/// Runs an `agent` command.
pub fn run(cmd: AgentCmd) -> anyhow::Result<()> {
    if let AgentCmd::Explain {
        file: Some(file),
        agent: Some(agent),
        verbose,
        json,
        ..
    } = &cmd
    {
        return explain_file(file, agent, *verbose, *json);
    }
    let paths = Paths::resolve()?;
    let mut client = Client::connect(&paths)?;
    let model = client.model()?;
    match cmd {
        AgentCmd::List { json } => {
            let rows = rows(&model);
            if json {
                return print_json(&rows);
            }
            rows.iter().for_each(print_row);
            Ok(())
        }
        AgentCmd::Find { words, json } => {
            let found = find(&model, &words, own_pane(&paths));
            if json {
                return print_json(&found);
            }
            if found.is_empty() {
                eprintln!(
                    "no other agent matches {}; `termada agent list` lists them all",
                    words.join(" ")
                );
            }
            print_found(&found);
            Ok(())
        }
        AgentCmd::Sessions {
            words,
            agent,
            folder,
            before,
            limit,
            json,
        } => {
            let args = crate::mcp::FindArgs {
                query: Some(words.join(" ")),
                agent,
                folder,
                before,
                limit,
            };
            if json {
                return print_json(&crate::mcp::sessions_json(&mut client, args)?);
            }
            let search = !words.is_empty();
            let text = crate::mcp::find_sessions(
                &paths,
                (crate::client::machine(), &mut client, &model),
                args,
                search,
            )?;
            println!("{text}");
            Ok(())
        }
        AgentCmd::Session {
            session,
            turn,
            count,
            max_chars,
            json,
        } => {
            let args = crate::mcp::ReadSessionArgs {
                session,
                turn,
                count,
                max_chars,
            };
            if json {
                return print_json(&crate::mcp::turns_json(&mut client, &model, args)?);
            }
            let text = crate::mcp::read_session(
                &paths,
                (crate::client::machine(), &mut client, &model),
                args,
            )?;
            println!("{text}");
            Ok(())
        }
        AgentCmd::Get { target, json } => {
            let pane = resolve(&model, &target)?;
            let row = row(&model, pane).ok_or_else(|| anyhow!("pane {pane} runs no agent"))?;
            show(&row, json)
        }
        AgentCmd::Focus { target } => client.steer(Steer::FocusPane(resolve(&model, &target)?)),
        AgentCmd::Read {
            target,
            lines,
            json,
        } => script::read(&mut client, resolve(&model, &target)?, lines, json),
        AgentCmd::SendKeys { target, keys } => {
            let pane = resolve(&model, &target)?;
            let session = model.session_in(pane).map(|s| s.id);
            script::send_keys(&mut client, pane, &keys, session)
        }
        AgentCmd::Wait {
            target,
            until,
            timeout,
            json,
        } => {
            let pane = resolve(&model, &target)?;
            show(
                &wait_for(&mut client, pane, &until, timeout, timeout)?,
                json,
            )
        }
        AgentCmd::Prompt {
            target,
            text,
            wait,
            until,
            timeout,
            json,
        } => {
            let pane = resolve(&model, &target)?;
            let wait = wait.then_some((until.as_slice(), timeout));
            match prompt(&mut client, &model, pane, text, wait)? {
                Some(row) => show(&row, json),
                None => Ok(()),
            }
        }
        AgentCmd::Message {
            target,
            text,
            mode,
            result_schema,
        } => {
            let to = resolve(&model, &target)?;
            let from = own_pane(&paths);
            let schema = result_schema
                .map(|s| {
                    serde_json::from_str::<serde_json::Value>(&s)
                        .map(|v| v.to_string())
                        .map_err(|e| anyhow!("--result-schema is not JSON: {e}"))
                })
                .transpose()?;
            println!(
                "{}",
                message(&mut client, to, from, None, text, mode.into(), schema)?
            );
            Ok(())
        }
        AgentCmd::Messages { json } => {
            let pane = own_pane(&paths)
                .ok_or_else(|| anyhow!("run this inside an agent pane to read its inbox"))?;
            let msgs = read_inbox(&mut client, pane)?;
            if json {
                print_json(&msgs)?;
            } else {
                println!("{}", format_inbox(&msgs));
            }
            Ok(())
        }
        AgentCmd::Submit { json } => {
            let pane = own_pane(&paths).ok_or_else(|| {
                anyhow!("run this in the pane of the agent that gives the result")
            })?;
            println!("{}", leads::submit(&paths, &mut client, pane, json)?);
            Ok(())
        }
        AgentCmd::Handoff(_) | AgentCmd::ReadHandoff(_) | AgentCmd::AcceptHandoff => {
            use crate::mcp::handoff;
            let asked = match &cmd {
                AgentCmd::Handoff(asked) => asked.pane,
                _ => None,
            };
            let pane = asked
                .or_else(|| own_pane(&paths))
                .ok_or_else(|| anyhow!("run this in the agent's own pane"))?;
            println!(
                "{}",
                match cmd {
                    AgentCmd::Handoff(asked) => handoff::offer(&mut client, pane, asked)?,
                    AgentCmd::ReadHandoff(asked) => handoff::read(&model, pane, &asked)?,
                    _ => handoff::accept(&mut client, pane)?,
                }
            );
            Ok(())
        }
        AgentCmd::Start {
            name,
            kind,
            pane,
            args,
            timeout,
            scope,
            json,
        } => {
            let pane = by_id(&model, &pane)?.ok_or_else(|| missing(&pane))?;
            if scope.is_some() {
                limit(&mut client, pane)?;
            }
            show(
                &start(&mut client, pane, Some(name), kind, args, timeout)?,
                json,
            )
        }
        AgentCmd::Spawn {
            name,
            kind,
            workspace,
            cwd,
            role,
            parent,
            timeout,
            json,
            prompt,
        } => {
            let asked = spawn::Spawn {
                name,
                kind,
                workspace,
                cwd,
                role,
                parent,
                timeout,
                prompt,
            };
            show(&spawn::spawn(&mut client, &paths, &model, asked)?, json)
        }
        AgentCmd::Rules { check } => {
            let report = crate::rules::rules_from(&mut client, check)?;
            print!("{}", crate::rules::rules_text(&report, now_ms()));
            Ok(())
        }
        AgentCmd::Versions { json } => {
            let JobDone::Tools(tools) = client.run(Job::Tools { latest: true })? else {
                anyhow::bail!("the daemon did not list the agents");
            };
            if json {
                return print_json(&tools);
            }
            let width = tools
                .iter()
                .map(|t| t.name.chars().count())
                .max()
                .unwrap_or(0);
            tools
                .iter()
                .for_each(|t| println!("{}", version_line(t, width)));
            Ok(())
        }
        AgentCmd::Install { agent } => notice(client.run(Job::ToolInstall { agent })?),
        AgentCmd::Update { agents } => notice(client.run(Job::ToolUpdate { agents })?),
        AgentCmd::Explain {
            target,
            verbose,
            json,
            ..
        } => {
            let target = target.ok_or_else(|| anyhow!("name the agent, or give --file"))?;
            let pane = resolve(&model, &target)?;
            let QueryReply::Explain(explain) = client.query(Query::AgentExplain { pane })? else {
                return Err(anyhow!(
                    "the daemon answered an explain query with something else"
                ));
            };
            if json {
                return print_json(&explain);
            }
            print_explain(&explain, verbose);
            Ok(())
        }
        AgentCmd::History { target, json } => {
            let pane = resolve(&model, &target)?;
            let QueryReply::AgentHistory(lines) = client.query(Query::AgentHistory { pane })?
            else {
                return Err(anyhow!(
                    "the daemon answered a history query with something else"
                ));
            };
            if json {
                return print_json(&lines);
            }
            print_history(&lines);
            Ok(())
        }
        AgentCmd::Split {
            target,
            thread,
            list,
        } => {
            let pane = resolve(&model, &target)?;
            if list {
                return list_threads(&model, pane);
            }
            client.command(Command::AgentSplit { pane, thread })?;
            println!(
                "pane {pane} runs its own conversation now; `termada agent history {pane}` shows it"
            );
            Ok(())
        }
        AgentCmd::Attach { target, .. } => {
            if let Some(machine) = crate::client::machine() {
                anyhow::bail!("`termada --remote {machine}` opens a window on {machine}");
            }
            let pane = resolve(&model, &target)?;
            drop(client);
            crate::views::run(crate::views::Start::Agent(pane))
        }
        AgentCmd::Rename { target, name, .. } => {
            let pane = resolve(&model, &target)?;
            if let Some(reason) = name
                .as_deref()
                .and_then(|n| model.agent_name_refusal(pane, n))
            {
                return Err(anyhow!(reason));
            }
            script::rename(&mut client, pane, name)
        }
        AgentCmd::Detach { target } => {
            let pane = resolve(&model, &target)?;
            let name = name_of(&model, pane);
            if model.panes.get(&pane).is_none_or(|p| p.lead.is_none()) {
                println!("{name} has no lead.");
                return Ok(());
            }
            leads::clear(&mut client, pane)?;
            println!("Detached {name} from its lead.");
            Ok(())
        }
    }
}
