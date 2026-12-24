//! Offering to connect the agents on this machine: which ones `termada
//! connect` would connect or bring up to date, connecting them with it,
//! and remembering the ones the user said not now to, so each is offered
//! once.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::Path;

use termada_agents::install::{self, Connection};
use termada_proto::{JobDone, Unconnected};

/// The file in the data folder naming the agents the user said not now
/// to, one per line.
const NOT_NOW: &str = "connect-not-now";

/// The agents to offer, by this daemon's environment and its binary
/// `bin`, less those the user said not now to.
pub fn offers(data: &Path, bin: &Path) -> Result<Vec<Unconnected>, String> {
    let declined = declined(data)?;
    Ok(install::unconnected(&|name| std::env::var_os(name), bin)
        .into_iter()
        .filter(|(agent, _)| !declined.contains(*agent))
        .map(|(agent, stands)| Unconnected {
            agent: agent.to_owned(),
            name: termada_agents::detect::name(agent),
            outdated: stands == Connection::Outdated,
        })
        .collect())
}

/// Stops offering `agents`, and gives the agents still offered.
pub fn not_now(data: &Path, bin: &Path, agents: &[String]) -> Result<JobDone, String> {
    known(agents)?;
    let mut list = declined(data)?;
    list.extend(agents.iter().cloned());
    let text: String = list.iter().map(|agent| format!("{agent}\n")).collect();
    let file = data.join(NOT_NOW);
    crate::pane_actor::write_private(&file, &text)
        .map_err(|e| format!("cannot save {}: {e}", file.display()))?;
    offers(data, bin).map(JobDone::Unconnected)
}

/// Connects `agents` with `bin connect`, and says so.
pub fn connect(bin: &Path, agents: &[String]) -> Result<JobDone, String> {
    let names = known(agents)?;
    run(bin, agents)?;
    Ok(JobDone::Notice(format!(
        "Connected {}. Restart running agents to connect them too.",
        names.join(", ")
    )))
}

/// Runs `bin connect` for `agents`; when it fails, why, in its own words.
pub fn run(bin: &Path, agents: &[String]) -> Result<(), String> {
    crate::run_cli(bin, "connect", agents, Vec::new())
        .map(drop)
        .map_err(|why| {
            format!(
                "cannot connect {}: {why}; `termada connect` says more",
                agents.join(", ")
            )
        })
}

/// The names of `agents`, when Termada connects every one of them.
fn known(agents: &[String]) -> Result<Vec<&'static str>, String> {
    agents
        .iter()
        .map(|agent| {
            install::display_name(agent).ok_or_else(|| format!("Termada cannot connect {agent}"))
        })
        .collect()
}

/// The agents the user said not now to.
fn declined(data: &Path) -> Result<BTreeSet<String>, String> {
    let file = data.join(NOT_NOW);
    match fs::read_to_string(&file) {
        Ok(text) => Ok(text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(e) => Err(format!("cannot read {}: {e}", file.display())),
    }
}
