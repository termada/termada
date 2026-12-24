//! `termada update --fleet`: one build on this machine and every paired one.
//!
//! Nothing is installed until every machine has answered and there is a
//! binary for each platform, and nothing switches until every machine has
//! the build installed. This machine switches last, so a machine that fails
//! never leaves it ahead of the others.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, bail, ensure};
use termada_core::Paths;
use termada_proto::{BUILD_PIECE, Hello, INSTALL_MINOR, InstallPart, Job, JobDone};
use termada_support::sign::{release, sha256_hex};
use termada_tui::{Conn, LinkMachine};

use crate::client::Client;

/// How long a machine gets to answer on the new build.
const SWITCH_LIMIT: Duration = Duration::from_secs(60);

/// A machine to update; `link` is `None` for this one.
struct Machine {
    link: Option<LinkMachine>,
    id: String,
}

/// What a machine's daemon said on connecting.
struct Answer {
    client: Client,
    build: Option<String>,
    target: String,
}

impl Machine {
    fn name(&self) -> &str {
        self.link.as_ref().map_or("this machine", |link| &link.name)
    }

    fn connect(&self, paths: &Paths) -> anyhow::Result<Answer> {
        let hello = Hello::cli("termada update --fleet");
        let (conn, reader) = match &self.link {
            Some(link) => Conn::open_link_or_ssh(link, &hello),
            None => Conn::open(&paths.daemon_sock(), &hello),
        }
        .map_err(|e| anyhow::anyhow!("cannot reach {}: {}", self.name(), e.reason()))?;
        ensure!(
            !conn.server.view_only,
            "{} is paired for viewing only",
            self.name()
        );
        ensure!(
            conn.server.minor >= INSTALL_MINOR,
            "{} runs a Termada too old to be updated from here; run `termada update` on it",
            self.name()
        );
        let info = conn
            .server
            .machine
            .clone()
            .with_context(|| format!("{} did not identify itself", self.name()))?;
        ensure!(
            info.id == self.id,
            "another machine answered for {}",
            self.name()
        );
        Ok(Answer {
            build: info.build,
            target: info
                .target
                .with_context(|| format!("{} did not say its platform", self.name()))?,
            client: Client::from_parts(conn, reader),
        })
    }
}

/// Runs `termada update --fleet`, with binaries from the folder `from` in
/// place of the latest release when given.
pub(crate) fn run(from: Option<&Path>) -> anyhow::Result<()> {
    super::own_file()?;
    let paths = Paths::resolve()?;
    let mut machines: Vec<Machine> = crate::machine::load(&paths)?
        .iter()
        .map(|peer| Machine {
            link: Some(LinkMachine::of(peer, &paths.data, &paths.state)),
            id: peer.machine_id.clone(),
        })
        .collect();
    machines.push(Machine {
        link: None,
        id: paths.machine_id()?,
    });

    let mut targets = Vec::new();
    for machine in &machines {
        let answer = machine.connect(&paths)?;
        println!(
            "{}  {}  {}",
            machine.name(),
            answer.target,
            answer.build.as_deref().unwrap_or("unknown build")
        );
        targets.push(answer.target);
    }
    let staging = tempfile::tempdir()?;
    let (build, binaries) = binaries(&targets, from, staging.path())?;

    let mut behind = Vec::new();
    for machine in &machines {
        // Connected again: a download can take minutes.
        let mut answer = machine.connect(&paths)?;
        if answer.build.as_ref() == Some(&build) {
            continue;
        }
        let waiting = waiting(&mut answer.client)
            .with_context(|| format!("cannot check {}", machine.name()))?;
        match waiting {
            Some(waiting) if waiting == build => {}
            Some(waiting) => bail!(
                "{} already has {waiting} installed and not running; run `termada upgrade` on it first",
                machine.name()
            ),
            None => {
                let binary = binaries
                    .get(&answer.target)
                    .with_context(|| format!("{} now runs on another platform", machine.name()))?;
                println!("installing {build} on {}", machine.name());
                send(&mut answer.client, &answer.target, binary).with_context(|| {
                    format!("cannot install on {}; no machine switched", machine.name())
                })?;
            }
        }
        behind.push((machine, answer.client));
    }
    for (machine, client) in &mut behind {
        ensure!(
            waiting(client)?.as_ref() == Some(&build),
            "the binary installed on {} is not {build}; no machine switched",
            machine.name()
        );
    }
    for (machine, mut client) in behind {
        println!("switching {}", machine.name());
        // The daemon may go before its answer arrives, so what counts is
        // the build that answers next.
        let asked = client.run(Job::Update);
        drop(client);
        let switched = switched(&paths, machine, &build);
        if switched.is_err() {
            asked.with_context(|| format!("cannot switch {}", machine.name()))?;
        }
        switched?;
    }
    println!("Termada {build} runs on {}", names(&machines));
    Ok(())
}

fn names(machines: &[Machine]) -> String {
    let names: Vec<&str> = machines.iter().map(Machine::name).collect();
    names.join(", ")
}

/// A binary for each of `targets`, and the build they are. This machine
/// can run only its own, so that one names the build; every other machine
/// says which it received before it switches.
fn binaries(
    targets: &[String],
    from: Option<&Path>,
    staging: &Path,
) -> anyhow::Result<(String, BTreeMap<String, Vec<u8>>)> {
    let release = match from {
        Some(_) => None,
        None => {
            let config = termada_config::update_settings()?;
            let release = termada_core::release::latest(&config).map_err(anyhow::Error::msg)?;
            ensure!(
                release.version >= super::current()?,
                "the latest release, {}, is older than this Termada",
                release.version
            );
            Some(release)
        }
    };
    let mut binaries = BTreeMap::new();
    let mut build = None;
    for target in targets {
        if binaries.contains_key(target) {
            continue;
        }
        let path = match (&release, from) {
            (Some(release), _) => {
                let triple = release::platform(target)
                    .with_context(|| format!("releases are not built for {target}"))?;
                let asset = release.asset(triple).with_context(|| {
                    format!("release {} has no archive for {target}", release.version)
                })?;
                let folder = staging.join(triple);
                std::fs::create_dir(&folder)?;
                super::unpack(&folder, &super::download(asset)?, triple)?
            }
            (None, Some(from)) => from.join(format!("termada-{target}{}", release::suffix(target))),
            (None, None) => bail!("no release to install"),
        };
        let bytes =
            std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
        if *target == termada_proto::target() {
            let says = match &release {
                Some(release) => super::check(&path, release.version)?,
                None => super::version(&path)?,
            };
            build = termada_proto::build_in_version(&says);
        }
        binaries.insert(target.clone(), bytes);
    }
    let build = build.context("the new binary does not name its build")?;
    Ok((build, binaries))
}

/// The build installed on a machine but not yet running, if there is one.
fn waiting(client: &mut Client) -> anyhow::Result<Option<String>> {
    match client.run(Job::UpdateCheck)? {
        JobDone::Installed { ready: false, .. } => Ok(None),
        JobDone::Installed { build, .. } => {
            Ok(Some(build.context("the installed binary names no build")?))
        }
        _ => bail!("the daemon gave an unexpected answer"),
    }
}

fn send(client: &mut Client, target: &str, binary: &[u8]) -> anyhow::Result<()> {
    let sha256 = sha256_hex(binary);
    for (piece, bytes) in binary.chunks(BUILD_PIECE).enumerate() {
        client.run(Job::InstallPart(InstallPart {
            target: target.to_owned(),
            total: binary.len() as u64,
            sha256: sha256.clone(),
            offset: (piece * BUILD_PIECE) as u64,
            bytes: bytes.to_vec(),
        }))?;
    }
    Ok(())
}

/// Waits for `machine` to answer on `build`.
fn switched(paths: &Paths, machine: &Machine, build: &str) -> anyhow::Result<()> {
    let asked = Instant::now();
    loop {
        let why = match machine.connect(paths) {
            Ok(answer) if answer.build.as_deref() == Some(build) => return Ok(()),
            Ok(answer) => format!(
                "it still runs {}",
                answer.build.as_deref().unwrap_or("an unknown build")
            ),
            Err(e) => e.to_string(),
        };
        if asked.elapsed() > SWITCH_LIMIT {
            bail!("{} did not switch to {build}: {why}", machine.name());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}
