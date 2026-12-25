//! The daemon connection every command-line command uses, and the
//! helpers they share to print and to find what they name.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::anyhow;
use serde::Serialize;
use termada_core::Paths;
use termada_proto::{
    ClientMsg, Command, CommandId, Hello, Job, JobDone, Model, PROMPT_MINOR, PaneId, Query,
    QueryReply, ReplyBody, ServerMsg, Steer, UiPrompt, UiPromptAnswer, WorkspaceId, read_frame,
};
use termada_tui::Conn;

pub(crate) use termada_tui::navigator::ago;

/// How long a command waits for the daemon to start.
pub(crate) const START_LIMIT: Duration = Duration::from_secs(5);

/// Queries waiting for an answer at once: fewer than a connection queues
/// before it counts as stalled.
const ASKED_AT_ONCE: usize = 256;

/// The machine `--machine` named: every command's daemon is that one's.
static MACHINE: OnceLock<String> = OnceLock::new();

/// Sends this process's commands to the daemon on `machine`.
pub(crate) fn set_machine(machine: String) {
    let _ = MACHINE.set(machine);
}

/// The machine `--machine` named, if any.
pub(crate) fn machine() -> Option<&'static str> {
    MACHINE.get().map(String::as_str)
}

/// A connection to the daemon for one command.
pub(crate) struct Client {
    conn: Conn,
    reader: termada_tui::Reader,
}

impl Client {
    /// Connects as a command-line client, starting the daemon if needed;
    /// to `--machine`'s daemon when one is named.
    pub(crate) fn connect(paths: &Paths) -> anyhow::Result<Self> {
        if let Some(machine) = machine() {
            return Self::to_machine(paths, machine);
        }
        let endpoint = crate::endpoint(paths)?;
        let (conn, reader) = termada_tui::connect(&endpoint, START_LIMIT, &Hello::cli("termada"))?;
        Ok(Self { conn, reader })
    }

    /// Connects to the daemon on `machine`, reached as `--remote` reaches
    /// it: paired over Termada Link, else over ssh. It never starts that
    /// daemon, and never falls back to this machine's.
    pub(crate) fn to_machine(paths: &Paths, machine: &str) -> anyhow::Result<Self> {
        let hello = Hello::cli("termada");
        let (opened, paired) = match crate::target_for(paths, Some(machine.to_owned())) {
            termada_tui::Target::Link(m) => (Conn::open_link_or_ssh(&m, &hello), true),
            termada_tui::Target::Remote(remote) => (Conn::open_remote(&remote, &hello), false),
            termada_tui::Target::Local => return Err(anyhow!("no machine named")),
        };
        let (conn, reader) = opened.map_err(|e| {
            let reason = e.reason();
            if paired {
                return anyhow!("cannot reach Termada on {machine}: {reason}");
            }
            // A name that is not paired was tried as an ssh host; say so,
            // and how pairing is done, rather than leave only ssh's words.
            let names: Vec<String> = crate::machine::load(paths)
                .unwrap_or_default()
                .into_iter()
                .map(|m| m.name)
                .collect();
            let known = if names.is_empty() {
                "none is".to_owned()
            } else {
                format!(
                    "{} {}",
                    names.join(", "),
                    if names.len() == 1 { "is" } else { "are" }
                )
            };
            anyhow!(
                "{machine} is not paired with this machine ({known}), and ssh could not reach it \
                 ({reason}); the user pairs it by running `termada machine invite` on {machine} \
                 and `termada machine pair CODE` here"
            )
        })?;
        Ok(Self { conn, reader })
    }

    /// The protocol minor the daemon speaks.
    pub(crate) fn server_minor(&self) -> u16 {
        self.conn.server.minor
    }

    /// The build the daemon runs, when it names one.
    pub(crate) fn server_build(&self) -> Option<String> {
        self.conn.server.machine.as_ref()?.build.clone()
    }

    /// A client on a connection opened some other way.
    pub(crate) fn from_parts(conn: Conn, reader: termada_tui::Reader) -> Self {
        Self { conn, reader }
    }

    pub(crate) fn next(&mut self) -> anyhow::Result<ServerMsg> {
        match read_frame(&mut self.reader) {
            Ok(ServerMsg::Refused { reason }) => Err(anyhow!("{reason}")),
            Ok(msg) => Ok(msg),
            Err(e) => Err(anyhow!("the daemon connection failed: {e}")),
        }
    }

    pub(crate) fn send(&mut self, msg: &ClientMsg) -> anyhow::Result<()> {
        Ok(self.conn.send(msg)?)
    }

    /// Asks the daemon to do machine work and waits for the answer.
    pub(crate) fn run(&mut self, job: Job) -> anyhow::Result<JobDone> {
        let id = CommandId::new();
        self.conn.send(&ClientMsg::Run { id, job })?;
        loop {
            if let ServerMsg::Ran { id: got, result } = self.next()?
                && got == id
            {
                return result.map_err(|e| anyhow!("{e}"));
            }
        }
    }

    /// The full path of `dir` on the `--machine` machine, where `~` is its
    /// home folder.
    pub(crate) fn far_folder(&mut self, machine: &str, dir: &Path) -> anyhow::Result<PathBuf> {
        let listed = self.run(Job::Folders {
            dir: dir.to_path_buf(),
        })?;
        if !matches!(listed, JobDone::Folders { missing: false, .. }) {
            return Err(anyhow!("no folder {} on {machine}", dir.display()));
        }
        // It exists, so this only resolves `~`.
        match self.run(Job::MakeFolder {
            path: dir.to_path_buf(),
        })? {
            JobDone::Open { path, .. } => Ok(path),
            other => Err(anyhow!("the daemon answered with {other:?}")),
        }
    }

    /// A new pane's folder as its daemon takes it: with `--machine`, found
    /// on that machine.
    pub(crate) fn pane_folder(&mut self, dir: Option<PathBuf>) -> anyhow::Result<Option<PathBuf>> {
        match (machine(), dir) {
            (Some(machine), Some(dir)) => self.far_folder(machine, &dir).map(Some),
            (_, dir) => Ok(dir),
        }
    }

    pub(crate) fn command(&mut self, command: Command) -> anyhow::Result<ReplyBody> {
        let id = CommandId::new();
        self.conn.send(&ClientMsg::Command { id, command })?;
        loop {
            if let ServerMsg::Reply { id: got, result } = self.next()?
                && got == id
            {
                return Ok(result?);
            }
        }
    }

    pub(crate) fn query(&mut self, query: Query) -> anyhow::Result<QueryReply> {
        let id = CommandId::new();
        self.conn.send(&ClientMsg::Query { id, query })?;
        loop {
            if let ServerMsg::QueryResult { id: got, result } = self.next()?
                && got == id
            {
                return Ok(result?);
            }
        }
    }

    /// Asks every one of `queries`, [`ASKED_AT_ONCE`] at a time, and returns
    /// the answers in the same order, so a far daemon costs few round trips.
    pub(crate) fn query_all(&mut self, queries: Vec<Query>) -> anyhow::Result<Vec<QueryReply>> {
        let mut replies = Vec::with_capacity(queries.len());
        let mut queries = queries.into_iter().peekable();
        while queries.peek().is_some() {
            let mut ids = Vec::new();
            for query in queries.by_ref().take(ASKED_AT_ONCE) {
                let id = CommandId::new();
                self.conn.send(&ClientMsg::Query { id, query })?;
                ids.push(id);
            }
            let mut answers = HashMap::with_capacity(ids.len());
            while answers.len() < ids.len() {
                if let ServerMsg::QueryResult { id, result } = self.next()? {
                    answers.insert(id, result?);
                }
            }
            replies.extend(ids.iter().filter_map(|id| answers.remove(id)));
        }
        Ok(replies)
    }

    /// Asks the attached terminal client to show something, or to detach.
    /// Fails when what it names does not exist or no client is attached.
    pub(crate) fn steer(&mut self, steer: Steer) -> anyhow::Result<()> {
        let model = self.model()?;
        let missing = match steer {
            Steer::FocusPane(p)
            | Steer::ZoomPane(p)
            | Steer::UnzoomPane(p)
            | Steer::FloatPane { pane: p, .. } => {
                (!model.panes.contains_key(&p)).then(|| format!("pane {p}"))
            }
            Steer::FocusTab(t) => (!model.tabs.contains_key(&t)).then(|| format!("tab {t}")),
            Steer::FocusWorkspace(w) => {
                (!model.workspaces.contains_key(&w)).then(|| format!("workspace {w}"))
            }
            Steer::Detach
            | Steer::Notify { .. }
            | Steer::ReloadConfig
            | Steer::PluginView { .. }
            | Steer::Shot { .. }
            | Steer::Prompt { .. } => None,
        };
        if let Some(what) = missing {
            return Err(anyhow!(
                "no {what}; `termada workspace list --json` shows them"
            ));
        }
        if self.send_steer(steer)? == 0 {
            return Err(anyhow!(
                "no terminal client is attached; run `termada` to attach one"
            ));
        }
        Ok(())
    }

    /// Sends `steer` and returns how many terminal clients it reached.
    pub(crate) fn send_steer(&mut self, steer: Steer) -> anyhow::Result<u32> {
        // One request per connection, so any id matches.
        let id = 1;
        self.conn.send(&ClientMsg::Steer { id, steer })?;
        loop {
            if let ServerMsg::Steered { id: got, clients } = self.next()?
                && got == id
            {
                return Ok(clients);
            }
        }
    }

    /// Shows `prompt` in the attached terminal window and waits for the user's answer.
    pub(crate) fn prompt(&mut self, prompt: UiPrompt) -> anyhow::Result<UiPromptAnswer> {
        if self.server_minor() < PROMPT_MINOR {
            return Err(anyhow!(
                "that machine's Termada is too old for `termada prompt`; run `termada upgrade`"
            ));
        }
        let id = 1;
        self.conn.send(&ClientMsg::Prompt { id, prompt })?;
        loop {
            if let ServerMsg::PromptResult { id: got, answer } = self.next()?
                && got == id
            {
                return answer.map_err(|e| anyhow!("{e}"));
            }
        }
    }

    pub(crate) fn model(&mut self) -> anyhow::Result<Model> {
        match self.query(Query::Model)? {
            QueryReply::Model { model, .. } => Ok(model),
            other => Err(anyhow!(
                "the daemon answered a model query with something else: {other:?}"
            )),
        }
    }
}

pub(crate) fn print_json(value: &impl Serialize) -> anyhow::Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

/// The one item whose ID, given with each, is `text` or starts with it.
/// `what` names the kind and `list` the command that lists them.
pub(crate) fn by_prefix<'m, T>(
    items: impl IntoIterator<Item = (String, &'m T)>,
    text: &str,
    what: &str,
    list: &str,
) -> anyhow::Result<&'m T> {
    matching_id(items, text)?
        .ok_or_else(|| anyhow!("no {what} with ID {text}; list them with `{list}`"))
}

/// The one item whose ID is `text` or starts with it; `None` when no ID
/// does, and an error when several do.
pub(crate) fn matching_id<'m, T>(
    items: impl IntoIterator<Item = (String, &'m T)>,
    text: &str,
) -> anyhow::Result<Option<&'m T>> {
    let hits: Vec<(String, &T)> = items
        .into_iter()
        .filter(|(id, _)| id.starts_with(text))
        .collect();
    match hits.as_slice() {
        [(_, one)] => Ok(Some(*one)),
        [] => Ok(None),
        many => Err(anyhow!(
            "{text} could be any of {}; give more of the ID",
            many.iter()
                .map(|(id, _)| id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

pub(crate) fn pane_id(text: &str) -> anyhow::Result<PaneId> {
    PaneId::from_str(text).map_err(|e| anyhow!("{e}; list panes with `termada pane list`"))
}

pub(crate) fn workspace_id(text: &str) -> anyhow::Result<WorkspaceId> {
    WorkspaceId::from_str(text)
        .map_err(|e| anyhow!("{e}; list workspaces with `termada workspace list`"))
}

/// A connection to the daemon when it runs, without starting it.
pub(crate) fn running_daemon(paths: &Paths, name: &str) -> Option<Client> {
    running_daemon_for(paths, name, None)
}

/// [`running_daemon`] from the daemon's own process, speaking for
/// `caller`, so that caller's scope applies.
pub(crate) fn running_daemon_for(
    paths: &Paths,
    name: &str,
    caller: Option<termada_proto::scope::Caller>,
) -> Option<Client> {
    let hello = match caller {
        Some(caller) => Hello::cli(name).acting_for(caller),
        None => Hello::cli(name),
    };
    termada_tui::Conn::open(&paths.daemon_sock(), &hello)
        .ok()
        .map(|(conn, reader)| Client { conn, reader })
}
