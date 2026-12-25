//! `termada doctor`: checks the daemon, its folders and sockets, the
//! connected agents, the secret store, the detection rules, Termada Link
//! and the agents' panes; with `--fix`, repairs what is safe to.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use termada_agents::install::IntegrationStatus;
use termada_core::Paths;
use termada_proto::{Command, Model, now_ms};

use crate::client::{Client, print_json, running_daemon};

/// What `termada doctor` found.
#[derive(Serialize)]
pub(crate) struct Doctor {
    daemon: DaemonCheck,
    paths: PathsCheck,
    sockets: SocketsCheck,
    keepers: usize,
    agents: Vec<AgentCheck>,
    /// Where secrets are kept: the system keychain, or the file used
    /// where there is none.
    secrets: String,
    link: LinkCheck,
    /// Where agents' detection rules come from; absent without a daemon.
    rules: Option<termada_proto::RulesReport>,
    /// What is wrong with the agents' panes; empty without a daemon.
    pub(crate) sessions: Vec<termada_proto::Finding>,
}

/// Termada Link: the listener here, and pairings both ways.
#[derive(Serialize)]
struct LinkCheck {
    /// The UDP port it listens on; none while nothing is paired here.
    listening: Option<u16>,
    /// Devices paired with this machine, when the daemon answered.
    devices: Option<usize>,
    /// Machines this device paired with.
    machines: usize,
}

#[derive(Serialize)]
struct DaemonCheck {
    running: bool,
    /// Why the daemon could not say what it holds, when it runs but failed to.
    problem: Option<String>,
    pid: Option<String>,
    workspaces: Option<usize>,
    panes: Option<usize>,
}

#[derive(Serialize)]
struct PathsCheck {
    data: PathBuf,
    runtime: PathBuf,
    logs: PathBuf,
    state: PathBuf,
}

#[derive(Serialize)]
struct SocketsCheck {
    daemon: SocketCheck,
    pane: SocketCheck,
}

#[derive(Serialize)]
struct SocketCheck {
    path: PathBuf,
    /// Permission bits in octal, such as `600`; absent when missing.
    mode: Option<String>,
}

#[derive(Serialize)]
struct AgentCheck {
    agent: &'static str,
    /// Its connection to Termada, in one line.
    status: String,
    file: Option<PathBuf>,
    /// Out of date, or not checkable: something to fix.
    #[serde(skip)]
    broken: bool,
}

/// A socket's mode when only its owner can use it.
#[cfg(unix)]
const SOCKET_MODE: &str = "600";
/// How `termada doctor` says so.
#[cfg(unix)]
const SOCKET_PRIVATE: &str = "owner only";
/// Windows has no mode: a socket's file is as private as the folder it is in.
#[cfg(windows)]
const SOCKET_MODE: &str = "user folder";
/// How `termada doctor` says so.
#[cfg(windows)]
const SOCKET_PRIVATE: &str = "in your user folder";

#[cfg(unix)]
fn mode_of(meta: &fs::Metadata) -> String {
    use std::os::unix::fs::PermissionsExt;
    format!("{:o}", meta.permissions().mode() & 0o777)
}

#[cfg(windows)]
fn mode_of(_meta: &fs::Metadata) -> String {
    SOCKET_MODE.to_owned()
}

fn socket(path: PathBuf) -> SocketCheck {
    let mode = fs::metadata(&path).ok().map(|m| mode_of(&m));
    SocketCheck { path, mode }
}

fn count_entries(dir: &Path) -> usize {
    fs::read_dir(dir).map(|d| d.flatten().count()).unwrap_or(0)
}

/// Runs `termada doctor`. It never starts the daemon: it reports on it.
/// With `fix`, it runs the safe repairs; with `dry_run`, it lists them.
pub fn doctor(json: bool, fix: bool, dry_run: bool) -> anyhow::Result<()> {
    let paths = Paths::resolve()?;
    let mut client = running_daemon(&paths, "termada doctor");
    let read = client.as_mut().map(Client::model);
    let report = doctor_report(&paths, client.as_mut(), read.as_ref());
    let model = read.and_then(Result::ok);
    let mut repaired = false;
    if json {
        print_json(&report)?;
    } else {
        print_doctor(&report);
        if let Some(model) = &model {
            print_findings(model, &report.sessions);
        }
        if let Some(client) = client.as_mut().filter(|_| fix || dry_run) {
            repair(client, &report.sessions, dry_run)?;
            repaired = !dry_run;
        }
    }
    match report.problems(repaired) {
        0 => Ok(()),
        n => anyhow::bail!("doctor found {n} to fix"),
    }
}

/// What `termada doctor` finds, with what the daemon answered when asked for
/// its model; `read` is `None` when it does not run.
pub(crate) fn doctor_report(
    paths: &Paths,
    client: Option<&mut Client>,
    read: Option<&anyhow::Result<Model>>,
) -> Doctor {
    let model = read.and_then(|read| read.as_ref().ok());
    let rules = client
        .filter(|_| model.is_some())
        .and_then(|c| crate::rules::rules_from(c, false).ok());
    let pid = fs::read_to_string(paths.pid_file())
        .ok()
        .map(|p| p.trim().to_owned())
        .filter(|p| !p.is_empty());
    Doctor {
        daemon: DaemonCheck {
            running: read.is_some(),
            problem: read
                .and_then(|read| read.as_ref().err())
                .map(ToString::to_string),
            pid: read.and(pid),
            workspaces: model.map(|m| m.workspaces.len()),
            panes: model.map(|m| m.panes.len()),
        },
        paths: PathsCheck {
            data: paths.data.clone(),
            runtime: paths.runtime.clone(),
            logs: paths.logs.clone(),
            state: paths.state.clone(),
        },
        sockets: SocketsCheck {
            daemon: socket(paths.daemon_sock()),
            pane: socket(paths.pane_sock()),
        },
        keepers: count_entries(&paths.keepers()),
        agents: crate::connect::found()
            .into_iter()
            .map(|f| AgentCheck {
                agent: f.agent,
                status: f.line(),
                broken: matches!(f.status, Ok(IntegrationStatus::Outdated) | Err(_)),
                file: f.file,
            })
            .collect(),
        secrets: termada_archive::secrets::secret_home().map_or_else(
            || "unknown: set HOME or TERMADA_HOME".to_owned(),
            |home| termada_archive::secrets::open(home).describe(),
        ),
        link: LinkCheck {
            listening: fs::read_to_string(paths.state.join("link/port"))
                .ok()
                .and_then(|p| p.trim().parse().ok())
                .filter(|_| model.is_some()),
            devices: model.map(|m| m.peers.len()),
            machines: crate::machine::load(paths).map_or(0, |m| m.len()),
        },
        rules,
        sessions: model
            .map(|m| {
                termada_proto::findings(
                    m,
                    |p| p.exists() || termada_agents::saved::exists(p),
                    termada_agents::can,
                )
            })
            .unwrap_or_default(),
    }
}

/// Prints `report`, but for the sessions.
impl Doctor {
    /// How many things the report shows to fix: a daemon that cannot say
    /// what it holds, sockets others can open, broken agent connections and
    /// troubled panes, less those `--fix` just `repaired`.
    fn problems(&self, repaired: bool) -> usize {
        let sockets = [&self.sockets.daemon, &self.sockets.pane]
            .into_iter()
            .filter(|s| s.mode.as_deref().is_some_and(|m| m != SOCKET_MODE))
            .count();
        let agents = self.agents.iter().filter(|a| a.broken).count();
        let panes = self
            .sessions
            .iter()
            .filter(|f| !(repaired && f.safe))
            .count();
        usize::from(self.daemon.problem.is_some()) + sockets + agents + panes
    }
}

fn print_doctor(report: &Doctor) {
    let d = &report.daemon;
    if let Some(problem) = &d.problem {
        println!(
            "daemon      running, pid {}, but its projects cannot be read: {problem}",
            d.pid.as_deref().unwrap_or("?")
        );
    } else if d.running {
        println!(
            "daemon      running, pid {}, {} workspaces, {} panes",
            d.pid.as_deref().unwrap_or("?"),
            d.workspaces.unwrap_or(0),
            d.panes.unwrap_or(0)
        );
    } else {
        println!("daemon      not running; `termada` starts it");
    }
    for (name, s) in [
        ("daemon.sock", &report.sockets.daemon),
        ("pane.sock", &report.sockets.pane),
    ] {
        let mode = match s.mode.as_deref() {
            Some(SOCKET_MODE) => SOCKET_PRIVATE.to_owned(),
            Some(m) => format!("mode {m}: should be {SOCKET_MODE}; restart the daemon"),
            None => "missing".to_owned(),
        };
        println!("{name:<12}{mode}  {}", s.path.display());
    }
    println!("keepers     {}", report.keepers);
    println!("data        {}", report.paths.data.display());
    println!("logs        {}", report.paths.logs.display());
    println!("secrets     {}", report.secrets);
    let link = &report.link;
    let listening = match link.listening {
        Some(port) => format!("listening on UDP {port}"),
        None => "not listening (nothing paired here)".to_owned(),
    };
    println!(
        "link        {listening}; {} devices paired here, {} machines paired from here",
        link.devices.unwrap_or(0),
        link.machines
    );
    if let Some(rules) = &report.rules {
        println!(
            "rules       {}",
            crate::rules::rules_summary(rules, now_ms())
        );
    }
    if report.agents.is_empty() {
        println!("agents      none found on this machine");
    }
    for i in &report.agents {
        println!("{:<12}{}", i.agent, i.status);
    }
}

/// Prints what is wrong with the agents' panes, each with its repair.
fn print_findings(model: &Model, found: &[termada_proto::Finding]) {
    if found.is_empty() {
        println!("sessions    every agent's pane is sound");
        return;
    }
    println!("sessions    {} to look at:", found.len());
    for f in found {
        let name = model
            .panes
            .get(&f.pane)
            .and_then(|p| p.label.as_deref())
            .filter(|l| !l.is_empty())
            .map(|l| format!(" ({l})"))
            .unwrap_or_default();
        println!("  {}{name}: {}", f.pane, f.why);
        if let Some(repair) = &f.repair {
            let safe = if f.safe {
                "; `doctor --fix` runs it"
            } else {
                ""
            };
            println!("    repair: {repair}{safe}");
        }
    }
}

/// Runs, or with `dry_run` lists, the safe repairs of `found`, one at a
/// time; a refused repair is reported and the rest still run.
fn repair(
    client: &mut Client,
    found: &[termada_proto::Finding],
    dry_run: bool,
) -> anyhow::Result<()> {
    use termada_proto::Problem;
    let safe: Vec<_> = found.iter().filter(|f| f.safe).collect();
    if safe.is_empty() {
        println!("\nNothing for --fix to repair.");
        return Ok(());
    }
    if dry_run {
        println!("\n--fix would run (each refused while its agent is busy):");
        for f in &safe {
            println!("  {}", f.repair.as_deref().unwrap_or_default());
        }
        return Ok(());
    }
    println!("\nRepairing: each agent starts again on its own conversation.");
    let mut refused = 0_usize;
    for f in safe {
        let command = match f.problem {
            Problem::SharedConversation => Command::AgentSplit {
                pane: f.pane,
                thread: None,
            },
            Problem::NoShell => Command::PaneRestart { pane: f.pane },
            Problem::NotSaving | Problem::ConversationGone => continue,
        };
        match client.command(command) {
            Ok(_) => println!("  {}: done", f.pane),
            Err(e) => {
                println!("  {}: {e}", f.pane);
                refused += 1;
            }
        }
    }
    if refused > 0 {
        anyhow::bail!("{refused} not repaired; run `termada doctor` again once they are idle");
    }
    Ok(())
}
