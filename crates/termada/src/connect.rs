//! `termada connect` and `termada disconnect`: put Termada's hooks and tools
//! in each agent's own settings, beside the user's, and take exactly that out
//! again.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context;
use clap::Args;
use clap::builder::PossibleValuesParser;
use std::time::Duration;

use termada_agents::codex_trust::{self, Trust};
use termada_agents::install::{self, Connection, InstallRecord, IntegrationStatus};
use termada_agents::mcp_config::{self, McpEdit};
use termada_api::schema::{IntegrationInfo, IntegrationState, IntegrationTarget};
use termada_core::Paths;
use termada_proto::Ability;

/// `termada connect`: which agents, and whether to change anything.
#[derive(Debug, Args)]
pub struct ConnectArgs {
    /// The agents to connect; with none, every agent found on this machine.
    #[arg(value_name = "AGENT", value_parser = agent_parser())]
    agents: Vec<String>,
    /// The agent's settings file, if not the usual one (one agent only).
    #[arg(long, value_name = "FILE")]
    settings: Option<PathBuf>,
    /// Show what would change, and change nothing.
    #[arg(long)]
    dry_run: bool,
}

/// `termada disconnect`: which agents.
#[derive(Debug, Args)]
pub struct DisconnectArgs {
    /// The agents to disconnect.
    #[arg(value_name = "AGENT", value_parser = agent_parser())]
    agents: Vec<String>,
    /// Every connected agent on this machine.
    #[arg(long, conflicts_with = "agents")]
    all: bool,
    /// The agent's settings file, if not the usual one (one agent only).
    #[arg(long, value_name = "FILE")]
    settings: Option<PathBuf>,
}

/// Accepts the agents Termada can connect.
fn agent_parser() -> PossibleValuesParser {
    PossibleValuesParser::new(install::agents())
}

/// The agent's name in messages.
fn name(agent: &str) -> &'static str {
    install::display_name(agent).unwrap_or("the agent")
}

/// One agent on this machine and its connection.
pub struct Found {
    /// The agent.
    pub agent: &'static str,
    /// Its hooks file, unless it cannot be found.
    pub file: Option<PathBuf>,
    /// The connection's state, or why it cannot be checked.
    pub status: Result<IntegrationStatus, String>,
    /// More on a connected agent, such as hooks it has not trusted yet.
    pub note: Option<String>,
}

impl Found {
    /// One line on its connection, for `termada doctor`.
    pub fn line(&self) -> String {
        let line = match &self.status {
            Ok(status) => describe(self.agent, status),
            Err(e) => format!("cannot check: {e}"),
        };
        match &self.note {
            Some(note) => format!("{line}; {note}"),
            None => line,
        }
    }
}

/// The agents on this machine: connected ones, and those whose own folder
/// exists. Agents that are not here are left out.
pub fn found() -> Vec<Found> {
    let bin = std::env::current_exe().map_err(|e| format!("cannot find the termada binary: {e}"));
    install::agents()
        .filter_map(|agent| {
            let file = match default_settings(agent) {
                Ok(file) => file,
                Err(e) => {
                    return Some(Found {
                        agent,
                        file: None,
                        status: Err(format!("{e:#}")),
                        note: None,
                    });
                }
            };
            let status = bin
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|bin| install::status(agent, &file, bin).map_err(|e| e.to_string()));
            install::is_here(agent, &file).then(|| Found {
                agent,
                note: status.as_ref().ok().and_then(|s| note(agent, &file, s)),
                file: Some(file),
                status,
            })
        })
        .collect()
}

/// Every agent `integration.list` names, as Termada connects it:
/// whether it is on this machine, and whether its hooks are current.
pub fn integrations() -> Vec<IntegrationInfo> {
    let bin = std::env::current_exe().ok();
    IntegrationTarget::ALL
        .iter()
        .filter_map(|&target| {
            let agent = agent_named(target)?;
            let file = default_settings(agent).ok();
            let status = file
                .as_ref()
                .zip(bin.as_ref())
                .and_then(|(file, bin)| install::status(agent, file, bin).ok());
            Some(IntegrationInfo {
                target,
                label: install::display_name(agent)?.to_owned(),
                command: format!("termada connect {agent}"),
                available: file.as_ref().is_some_and(|f| install::is_here(agent, f)),
                state: match status {
                    Some(IntegrationStatus::Installed) => IntegrationState::Current,
                    Some(IntegrationStatus::Outdated) => IntegrationState::Outdated,
                    Some(IntegrationStatus::NotInstalled) | None => IntegrationState::NotInstalled,
                },
            })
        })
        .collect()
}

/// The agent an integration `target` is: the same name, but for
/// `antigravity_cli`, which Termada knows by its command, `agy`.
fn agent_named(target: IntegrationTarget) -> Option<&'static str> {
    let name = match target {
        IntegrationTarget::AntigravityCli => "agy".to_owned(),
        other => serde_json::to_value(other).ok()?.as_str()?.to_owned(),
    };
    install::agents().find(|agent| *agent == name)
}

/// The file the agent reads its hooks from, by its environment.
fn default_settings(agent: &str) -> anyhow::Result<PathBuf> {
    Ok(install::settings_file(agent, &env)?)
}

/// This process's environment, which the agents share.
fn env(name: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(name)
}

/// What connecting or disconnecting did to one agent.
enum Outcome {
    /// It was not connected and now is.
    Connected,
    /// It was connected by an older Termada and is now current.
    Updated,
    /// It was already connected and current.
    Already,
    /// It was connected and no longer is.
    Disconnected,
    /// It was not connected.
    NotConnected,
    /// Nothing changed, for this reason.
    Failed(String),
}

impl Outcome {
    fn word(&self, dry_run: bool) -> &'static str {
        match (self, dry_run) {
            (Self::Connected, false) => "connected",
            (Self::Connected, true) => "would connect",
            (Self::Updated, false) => "updated",
            (Self::Updated, true) => "would update",
            (Self::Already, _) => "already connected",
            (Self::Disconnected, _) => "disconnected",
            (Self::NotConnected, _) => "not connected",
            (Self::Failed(_), _) => "failed",
        }
    }
}

/// One line of the table `connect` and `disconnect` print.
struct Row {
    agent: &'static str,
    outcome: Outcome,
    file: Option<PathBuf>,
    /// A line under the row, such as a step left for the user.
    note: Option<String>,
}

/// The agents a command names, each with its settings file; with none,
/// those `pick` keeps of the agents found here.
fn targets(
    agents: Vec<String>,
    settings: Option<PathBuf>,
    pick: impl Fn(&Found) -> bool,
) -> anyhow::Result<Vec<(&'static str, Result<PathBuf, String>)>> {
    if settings.is_some() && agents.len() != 1 {
        anyhow::bail!("--settings is for one agent; name exactly one");
    }
    if agents.is_empty() {
        return Ok(found()
            .into_iter()
            .filter(|f| pick(f))
            .map(|f| {
                (
                    f.agent,
                    f.file.ok_or_else(|| f.status.err().unwrap_or_default()),
                )
            })
            .collect());
    }
    agents
        .into_iter()
        .map(|agent| {
            let agent = install::agents()
                .find(|a| *a == agent)
                .with_context(|| format!("no agent named {agent}"))?;
            let file = match &settings {
                Some(path) => Ok(path.clone()),
                None => default_settings(agent).map_err(|e| format!("{e:#}")),
            };
            Ok((agent, file))
        })
        .collect()
}

/// Runs `termada connect`.
pub fn connect(args: ConnectArgs) -> anyhow::Result<()> {
    let paths = Paths::resolve()?;
    let server = std::env::current_exe().context("cannot find the termada binary")?;
    let targets = targets(args.agents, args.settings, |_| true)?;
    if targets.is_empty() {
        println!(
            "No agents found on this machine. Install one and run it once, then run `termada connect`."
        );
        return Ok(());
    }
    let rows: Vec<Row> = targets
        .into_iter()
        .map(|(agent, file)| {
            let file = match file {
                Ok(file) => file,
                Err(reason) => return failed(agent, None, reason),
            };
            let before = match install::connection(agent, &file, &env, &server) {
                Ok(Connection::Missing) => Outcome::Connected,
                Ok(Connection::Outdated) => Outcome::Updated,
                Ok(Connection::Current) => Outcome::Already,
                Err(e) => return failed(agent, Some(file), e.to_string()),
            };
            if !args.dry_run
                && let Err(e) = connect_one(&paths, agent, &file, &server)
            {
                return failed(agent, Some(file), format!("{e:#}"));
            }
            let note = if args.dry_run {
                None
            } else {
                connect_note(agent, &file)
            };
            Row {
                agent,
                outcome: before,
                file: Some(file),
                note,
            }
        })
        .collect();
    print_rows(&rows, args.dry_run);
    let count = |want: fn(&Outcome) -> bool| rows.iter().filter(|r| want(&r.outcome)).count();
    let (new, updated, already, failures) = (
        count(|o| matches!(o, Outcome::Connected)),
        count(|o| matches!(o, Outcome::Updated)),
        count(|o| matches!(o, Outcome::Already)),
        count(|o| matches!(o, Outcome::Failed(_))),
    );
    let parts: Vec<String> = [
        (
            new,
            if args.dry_run {
                "to connect"
            } else {
                "connected"
            },
        ),
        (updated, if args.dry_run { "to update" } else { "updated" }),
        (already, "already connected"),
        (failures, "failed"),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, what)| format!("{n} {what}"))
    .collect();
    println!();
    println!("{}.", parts.join(", "));
    if args.dry_run {
        println!("Nothing changed; run `termada connect` to do it.");
    } else if new + updated > 0 {
        println!("New sessions pick this up; restart running agents to connect them too.");
    }
    if failures > 0 {
        anyhow::bail!("{failures} of {} agents could not be connected", rows.len());
    }
    Ok(())
}

/// A row for an agent that could not be connected or disconnected.
fn failed(agent: &'static str, file: Option<PathBuf>, reason: String) -> Row {
    Row {
        agent,
        outcome: Outcome::Failed(reason),
        file,
        note: None,
    }
}

/// Adds Termada's hooks and tools to `agent`'s settings in `file`, and
/// records what was added so `disconnect` takes exactly that. The hooks
/// are recorded before the tools are added, so a failure there still
/// leaves them recorded.
fn connect_one(paths: &Paths, agent: &str, file: &Path, server: &Path) -> anyhow::Result<()> {
    let added = install::install(agent, file, &env, server)?;
    let mut records = load(paths, agent)?;
    let record = match records.iter().position(|r| r.settings == file) {
        Some(i) => merge(records.remove(i), added),
        None => added,
    };
    records.push(record);
    save(paths, agent, &records)?;
    let tools = mcp_config::install(agent, file, &env, server)?;
    if let Some(record) = records.last_mut() {
        record.mcp = record.mcp.take().or(tools);
    }
    save(paths, agent, &records)
}

/// What is left for the user once `agent` is connected.
fn connect_note(agent: &str, file: &Path) -> Option<String> {
    if mcp_config::file(agent, file, &env).is_ok_and(|f| f.is_none()) {
        return Some(format!(
            "no agent tools: {} keeps MCP servers in each of its agents",
            name(agent)
        ));
    }
    match hook_trust(agent, file)? {
        Trust::Trusted => None,
        _ => Some(format!(
            "open {} and approve Termada's hooks in /hooks; it runs none until you do",
            name(agent)
        )),
    }
}

/// Runs `termada disconnect`.
pub fn disconnect(args: DisconnectArgs) -> anyhow::Result<()> {
    if args.agents.is_empty() && !args.all {
        anyhow::bail!(
            "name the agents to disconnect (`termada disconnect codex`), or --all for every connected one"
        );
    }
    let paths = Paths::resolve()?;
    let targets = targets(args.agents, args.settings, |f| {
        !matches!(f.status, Ok(IntegrationStatus::NotInstalled))
    })?;
    if targets.is_empty() {
        println!("No agents are connected on this machine.");
        return Ok(());
    }
    let rows: Vec<Row> = targets
        .into_iter()
        .map(|(agent, file)| {
            let file = match file {
                Ok(file) => file,
                Err(reason) => return failed(agent, None, reason),
            };
            let connected = !matches!(install::installed(agent, &file), Ok(false))
                || matches!(mcp_config::installed(agent, &file, &env), Ok(Some(true)));
            match disconnect_one(&paths, agent, &file) {
                Ok(()) => Row {
                    agent,
                    outcome: if connected {
                        Outcome::Disconnected
                    } else {
                        Outcome::NotConnected
                    },
                    file: Some(file),
                    note: None,
                },
                Err(e) => failed(agent, Some(file), format!("{e:#}")),
            }
        })
        .collect();
    print_rows(&rows, false);
    let failures = rows
        .iter()
        .filter(|r| matches!(r.outcome, Outcome::Failed(_)))
        .count();
    if failures > 0 {
        anyhow::bail!(
            "{failures} of {} agents could not be disconnected",
            rows.len()
        );
    }
    Ok(())
}

/// Takes out of `agent`'s settings in `file` what `connect` added, or,
/// without its record, every hook of Termada's found there.
fn disconnect_one(paths: &Paths, agent: &str, file: &Path) -> anyhow::Result<()> {
    let mut records = load(paths, agent)?;
    let mut record = match records.iter().position(|r| r.settings == file) {
        Some(i) => records.remove(i),
        None => install::untracked(agent, file)?,
    };
    // The agent's connections share one tools entry; it goes with the last.
    match records.first_mut() {
        Some(other) => other.mcp = shared(other.mcp.take(), record.mcp.take()),
        None => mcp_config::remove(agent, file, &env, record.mcp.as_ref())?,
    }
    install::remove(&record)?;
    save(paths, agent, &records)
}

/// Prints one row per agent: its name, what happened, and its file or why
/// it failed, with any note on the next line.
fn print_rows(rows: &[Row], dry_run: bool) {
    let width = rows.iter().map(|r| name(r.agent).len()).max().unwrap_or(0) + 2;
    let words = rows
        .iter()
        .map(|r| r.outcome.word(dry_run).len())
        .max()
        .unwrap_or(0)
        + 2;
    for row in rows {
        let detail = match (&row.outcome, &row.file) {
            (Outcome::Failed(reason), _) => reason.clone(),
            (_, Some(file)) => tilde(file),
            (_, None) => String::new(),
        };
        let line = format!(
            "{:<width$}{:<words$}{detail}",
            name(row.agent),
            row.outcome.word(dry_run)
        );
        println!("{}", line.trim_end());
        if let Some(note) = &row.note {
            println!("{:width$}{note}", "");
        }
    }
}

/// `path` with the home folder shown as `~`.
fn tilde(path: &Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match home.as_deref().and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// How long Codex gets to say whether it trusts the hooks.
const TRUST_LIMIT: Duration = Duration::from_secs(5);

/// More on a connected agent: whether it has Termada's tools, and for
/// Codex whether it trusts the hooks.
fn note(agent: &str, settings: &Path, status: &IntegrationStatus) -> Option<String> {
    if matches!(status, IntegrationStatus::NotInstalled) {
        return None;
    }
    let notes: Vec<String> = [tools_note(agent, settings), trust_note(agent, settings)]
        .into_iter()
        .flatten()
        .collect();
    (!notes.is_empty()).then(|| notes.join("; "))
}

/// Says when the agent lacks Termada's tools, which an older Termada did
/// not add.
fn tools_note(agent: &str, settings: &Path) -> Option<String> {
    match mcp_config::installed(agent, settings, &env) {
        Ok(Some(false)) => Some(format!("no agent tools yet; run `termada connect {agent}`")),
        Ok(_) => None,
        Err(e) => Some(format!("cannot check its agent tools: {e}")),
    }
}

/// Whether the agent trusts the hooks, for one that runs none until the
/// user approves them.
fn trust_note(agent: &str, settings: &Path) -> Option<String> {
    Some(match hook_trust(agent, settings)? {
        Trust::Trusted => "trusted".to_owned(),
        Trust::Untrusted { count } => {
            format!(
                "{count} hooks not trusted yet; open {} and approve them in /hooks",
                termada_agents::detect::name(agent)
            )
        }
        Trust::Unknown(reason) => format!("cannot check trust: {reason}"),
    })
}

/// The agent's trust in Termada's hooks; `None` for one that needs none.
fn hook_trust(agent: &str, settings: &Path) -> Option<Trust> {
    if !termada_agents::can(agent, Ability::ApproveHooks) {
        return None;
    }
    let command = termada_agents::detect::executable(termada_agents::agent(agent)?);
    Some(
        match (on_path(command), install::hook_base(agent, settings)) {
            (None, _) => Trust::Unknown(format!("{command} is not on PATH")),
            (_, Err(e)) => Trust::Unknown(e.to_string()),
            (Some(program), Ok(base)) => {
                let home = settings.parent().unwrap_or(Path::new("."));
                codex_trust::check(&program, home, &base, TRUST_LIMIT)
            }
        },
    )
}

/// The first `name` on PATH.
fn on_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

/// One line on an agent's connection.
fn describe(agent: &str, status: &IntegrationStatus) -> String {
    match status {
        IntegrationStatus::NotInstalled => {
            format!("not connected; run `termada connect {agent}`")
        }
        IntegrationStatus::Installed => "connected".to_owned(),
        IntegrationStatus::Outdated => {
            format!("out of date; run `termada connect {agent}`")
        }
    }
}

/// A later install adds to what the first one created.
fn merge(old: InstallRecord, added: InstallRecord) -> InstallRecord {
    let mut hooks = old.hooks;
    hooks.extend(added.hooks);
    let mut created_dirs = old.created_dirs;
    created_dirs.extend(added.created_dirs);
    let mut created_files = old.created_files;
    created_files.extend(added.created_files);
    InstallRecord {
        created_settings: old.created_settings || added.created_settings,
        created_hooks: old.created_hooks || added.created_hooks,
        created_dirs,
        hooks,
        features: old.features.or(added.features),
        created_files,
        hooks_line: old.hooks_line.or(added.hooks_line),
        mcp: old.mcp.or(added.mcp),
        ..added
    }
}

/// The record of a tools entry two installs share: what either of them
/// created, so the last remove takes it all.
fn shared(kept: Option<McpEdit>, gone: Option<McpEdit>) -> Option<McpEdit> {
    match (kept, gone) {
        (Some(kept), Some(gone)) if kept.file == gone.file => Some(McpEdit {
            created_file: kept.created_file || gone.created_file,
            created_list: kept.created_list || gone.created_list,
            created_parent: kept.created_parent || gone.created_parent,
            created_dirs: if kept.created_dirs.is_empty() {
                gone.created_dirs
            } else {
                kept.created_dirs
            },
            file: kept.file,
        }),
        (kept, gone) => kept.or(gone),
    }
}

fn record_path(paths: &Paths, agent: &str) -> PathBuf {
    paths
        .data
        .join("integrations")
        .join(format!("{agent}.json"))
}

/// What each install added, one record per settings file.
fn load(paths: &Paths, agent: &str) -> anyhow::Result<Vec<InstallRecord>> {
    let file = record_path(paths, agent);
    match fs::read_to_string(&file) {
        Ok(text) => serde_json::from_str(&text)
            .with_context(|| format!("cannot read the install records {}", file.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", file.display())),
    }
}

/// Writes the records, or deletes the file when none are left.
fn save(paths: &Paths, agent: &str, records: &[InstallRecord]) -> anyhow::Result<()> {
    let file = record_path(paths, agent);
    if records.is_empty() {
        return match fs::remove_file(&file) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).with_context(|| format!("cannot remove {}", file.display())),
        };
    }
    let dir = file.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let text = serde_json::to_string_pretty(records)?;
    termada_support::fs::write(&file, text.as_bytes(), 0o600)
        .with_context(|| format!("cannot write {}", file.display()))
}
