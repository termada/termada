//! `termada machine`: pair machines over Termada Link, and the machines
//! this device keeps (`state/link/machines.json`).

use std::fs;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use clap::Subcommand;
use termada_core::Paths;
use termada_link::paired::{self, Machine};
use termada_link::{
    ALPN_PAIR, Back, Identity, LinkError, PORT, Paired, dial, normalize_code, pair_with,
};
use termada_proto::{ClientMsg, Command, Event, Hello, Job, JobDone, Peer, Scope, ServerMsg};

use crate::client::{Client, print_json};
use termada_proto::now_ms;

/// How long a whole pairing may take.
const PAIRING_LIMIT: Duration = Duration::from_secs(30);

/// `termada machine` subcommands.
#[derive(Debug, Subcommand)]
pub enum MachineCmd {
    /// Let another device pair with this machine: prints a one-time code,
    /// good for ten minutes.
    Invite {
        /// The device may only look: no typing, commands, or jobs.
        #[arg(long)]
        view: bool,
    },
    /// Pair with a machine showing a code from `termada machine invite`.
    Pair {
        /// The code, with or without dashes.
        code: String,
        /// The machine's address (`host` or `host:port`); by default every
        /// online machine on the tailnet is asked.
        #[arg(long, value_name = "ADDRESS")]
        host: Option<String>,
        /// This device's name there; by default its host name. A name in
        /// use by another device is refused.
        #[arg(long)]
        name: Option<String>,
    },
    /// Pair with a machine this device reaches over ssh: opens an
    /// invitation there and takes it, with no code to copy.
    Add {
        /// The machine as ssh takes it: a host from `~/.ssh/config`, or
        /// `user@host`.
        host: String,
        /// This device's name there; by default its host name. A name in
        /// use by another device is refused.
        #[arg(long)]
        name: Option<String>,
        /// Copy this build to `~/.local/bin` there first if it has no
        /// Termada and runs the same system and processor.
        #[arg(long)]
        install: bool,
    },
    /// The machines this device paired with.
    List {
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// The devices paired with this machine.
    Inbound {
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Forget a machine this device paired with, and ask it to drop this
    /// device.
    Remove {
        /// The machine's name, as `termada machine list` shows it.
        name: String,
    },
    /// Take back a device's pairing with this machine; its connections end
    /// at once.
    Revoke {
        /// The device's name, as `termada machine inbound` shows it.
        name: String,
    },
}

/// Runs a `termada machine` subcommand.
pub fn run(cmd: MachineCmd) -> anyhow::Result<()> {
    let paths = Paths::resolve()?;
    match cmd {
        MachineCmd::Invite { view } => invite(&paths, view),
        MachineCmd::Pair { code, host, name } => pair(
            &paths,
            &code,
            host.as_deref(),
            name.unwrap_or_else(termada_config::host_name),
        ),
        MachineCmd::Add {
            host,
            name,
            install,
        } => add(
            &paths,
            &host,
            name.unwrap_or_else(termada_config::host_name),
            install,
        ),
        MachineCmd::List { json } => list(&paths, json),
        MachineCmd::Inbound { json } => inbound(&paths, json),
        MachineCmd::Remove { name } => remove(&paths, &name),
        MachineCmd::Revoke { name } => {
            Client::connect(&paths)?.command(Command::PeerRevoke { peer: name.clone() })?;
            println!("took back {name}'s pairing; its connections ended");
            Ok(())
        }
    }
}

fn identity_dir(paths: &Paths) -> PathBuf {
    paired::identity_dir(&paths.data)
}

fn known_hosts(paths: &Paths) -> PathBuf {
    paired::known_hosts(&paths.state)
}

fn ssh_key(paths: &Paths) -> PathBuf {
    paired::ssh_key(&paths.data)
}

/// The machines this device paired with.
pub fn load(paths: &Paths) -> anyhow::Result<Vec<Machine>> {
    Ok(paired::load(&paths.state)?)
}

fn save(paths: &Paths, machines: Vec<Machine>) -> anyhow::Result<()> {
    Ok(paired::save(&paths.state, machines)?)
}

/// Writes `file` whole or not at all, readable by this user only.
fn replace(file: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let dir = file.parent().context("no folder")?;
    fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    termada_support::fs::write_private(file, bytes)
        .with_context(|| format!("cannot write {}", file.display()))
}

/// The paired machine named `name` as a client target.
pub fn target(paths: &Paths, name: &str) -> Option<termada_tui::LinkMachine> {
    let machine = load(paths).ok()?.into_iter().find(|m| m.name == name)?;
    Some(termada_tui::LinkMachine::of(
        &machine,
        &paths.data,
        &paths.state,
    ))
}

/// Every machine paired from here, as client targets.
pub fn targets(paths: &Paths) -> anyhow::Result<Vec<termada_tui::LinkMachine>> {
    Ok(load(paths)?
        .iter()
        .map(|m| termada_tui::LinkMachine::of(m, &paths.data, &paths.state))
        .collect())
}

fn invite(paths: &Paths, view: bool) -> anyhow::Result<()> {
    let mut client = Client::connect(paths)?;
    let JobDone::Invited {
        code,
        port,
        until_ms,
    } = client.run(Job::Invite { view })?
    else {
        bail!("the daemon answered the invitation with something else");
    };
    let access = if view { "view only" } else { "full access" };
    let host = if port == PORT {
        String::new()
    } else {
        format!(" --host {}:{port}", termada_config::host_name())
    };
    println!("pairing code  {code}  ({access}; good for 10 minutes, one device)");
    println!("on the other device run:");
    println!("  termada machine pair {code}{host}");
    println!("waiting… (Ctrl-C stops waiting; the code stays good until it runs out)");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(client.wait_for(|event| match event {
            Event::PeerPaired { peer } => Some(peer.clone()),
            _ => None,
        }));
    });
    let left = u64::try_from(until_ms - now_ms()).unwrap_or(0);
    match rx.recv_timeout(Duration::from_millis(left)) {
        Ok(Ok(peer)) => {
            let access = match peer.scope {
                Scope::Full => "full access",
                Scope::View => "view only",
            };
            println!("paired with {} ({access})", peer.name);
            Ok(())
        }
        Ok(Err(e)) => Err(e),
        Err(_) => bail!("the code ran out; run `termada machine invite` again"),
    }
}

/// Where to look for a machine showing a code: `--host`, else every online
/// tailnet peer.
fn candidates(host: Option<&str>) -> anyhow::Result<Vec<(String, SocketAddr)>> {
    if let Some(host) = host {
        let with_port = if host.parse::<IpAddr>().is_ok() || !host.contains(':') {
            format!("{}:{PORT}", bracket(host))
        } else {
            host.to_owned()
        };
        let found: Vec<(String, SocketAddr)> = with_port
            .to_socket_addrs()
            .with_context(|| format!("cannot find {host}"))?
            .map(|a| (host.to_owned(), a))
            .collect();
        if found.is_empty() {
            bail!("cannot find {host}");
        }
        return Ok(found);
    }
    let peers =
        termada_link::tailnet::peers().map_err(|e| anyhow!("{e}; name the machine with --host"))?;
    let found: Vec<(String, SocketAddr)> = peers
        .into_iter()
        .filter(|p| p.online)
        .flat_map(|p| {
            let name = p.host_name;
            p.ips
                .into_iter()
                .map(move |ip| (name.clone(), SocketAddr::new(ip, PORT)))
        })
        .collect();
    if found.is_empty() {
        bail!("no other machine is online on the tailnet; name it with --host");
    }
    Ok(found)
}

/// An IPv6 address in brackets, so a port can follow it.
fn bracket(host: &str) -> String {
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V6(_)) => format!("[{host}]"),
        _ => host.to_owned(),
    }
}

/// This device's link ssh key (`type base64`), made on first use; `None`
/// when `ssh-keygen` is missing, and the machine is then reached over QUIC
/// only.
fn link_ssh_key(paths: &Paths) -> Option<String> {
    let key = ssh_key(paths);
    let public = key.with_extension("pub");
    if !public.exists() {
        let dir = key.parent()?;
        fs::create_dir_all(dir).ok()?;
        let made = std::process::Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", "termada-link", "-f"])
            .arg(&key)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        if !made.is_ok_and(|s| s.success()) {
            return None;
        }
    }
    let text = fs::read_to_string(public).ok()?;
    let mut parts = text.split_ascii_whitespace();
    Some(format!("{} {}", parts.next()?, parts.next()?))
}

fn pair(paths: &Paths, typed: &str, host: Option<&str>, name: String) -> anyhow::Result<()> {
    let code = normalize_code(typed)
        .ok_or_else(|| anyhow!("{typed} is not a pairing code: it has 20 letters and digits"))?;
    let tried = candidates(host)?;
    let identity = Identity::load_or_create(&identity_dir(paths))?;
    let ssh = link_ssh_key(paths);
    let (back, mut own) = pair_back(paths);
    let known = load(paths)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let found = runtime.block_on(async {
        let mut attempts = tokio::task::JoinSet::new();
        for (label, address) in tried.clone() {
            let (identity, code, name, ssh, back, known) = (
                identity.clone(),
                code.clone(),
                name.clone(),
                ssh.clone(),
                back.clone(),
                known.clone(),
            );
            attempts.spawn(async move {
                let result = tokio::time::timeout(PAIRING_LIMIT, async {
                    let (endpoint, conn) =
                        dial(&identity, None, ALPN_PAIR, &label, &[address]).await?;
                    let fingerprint = identity.fingerprint();
                    let paired =
                        pair_with(&conn, &fingerprint, &code, &name, ssh, back, &known).await;
                    conn.close(0u32.into(), b"done");
                    let _ =
                        tokio::time::timeout(Duration::from_secs(1), endpoint.wait_idle()).await;
                    paired
                })
                .await;
                let result = result
                    .unwrap_or_else(|_| Err(LinkError::Connection("no answer in 30 s".into())));
                (label, address, result)
            });
        }
        let mut failures = Vec::new();
        while let Some(done) = attempts.join_next().await {
            match done {
                Ok((_, address, Ok(paired))) => return Ok((paired, address)),
                Ok((_, _, Err(refusal @ LinkError::Pairing(_)))) if host.is_some() => {
                    return Err((Vec::new(), Some(refusal)));
                }
                Ok((label, _, Err(reason))) => failures.push(format!("{label}: {reason}")),
                Err(e) => failures.push(e.to_string()),
            }
        }
        Err((failures, None))
    });
    let (paired, address) = match found {
        Ok(found) => found,
        Err((_, Some(refusal))) => return Err(refusal.into()),
        Err((failures, None)) if host.is_some() => bail!("{}", failures.join("; ")),
        Err((failures, None)) => {
            failures.iter().for_each(|f| eprintln!("  {f}"));
            bail!(
                "no machine on the tailnet took that code; is `termada machine invite` open there?"
            )
        }
    };
    keep(paths, &paired, address, ssh.is_some())?;
    let access = if paired.answer.view {
        "view only"
    } else {
        "full access"
    };
    println!("paired with {} ({access})", paired.name);
    println!(
        "`termada` now shows its workspaces beside this machine's; `termada --remote {}` shows it alone",
        paired.name
    );
    if let (true, Some(own)) = (paired.answer.back, own.as_mut()) {
        let peer = Peer {
            fingerprint: paired.fingerprint.clone(),
            name: paired.name.clone(),
            scope: Scope::Full,
            ssh_key: None,
            paired_ms: now_ms(),
        };
        match own.command(Command::PeerPair { peer }) {
            Ok(_) => println!(
                "{0} reaches this machine too; `termada machine revoke {0}` takes that back",
                paired.name
            ),
            Err(e) => eprintln!(
                "{} kept this machine, but this machine could not let it in ({e}); pair from there to reach this one",
                paired.name
            ),
        }
    }
    Ok(())
}

/// What this device says to be paired both ways, with its running daemon,
/// which lets the machine in: only while that daemon runs and listens for
/// Termada Link on a set port, since the machine dials it there later.
fn pair_back(paths: &Paths) -> (Option<Back>, Option<Client>) {
    let link = termada_config::current()
        .map(|loaded| loaded.config.link)
        .unwrap_or_default();
    let daemon = crate::client::running_daemon(paths, "termada machine pair");
    let back = match (&daemon, paths.machine_id()) {
        (Some(_), Ok(machine_id)) if link.enabled && link.port != 0 => Some(Back {
            machine_id,
            port: link.port,
        }),
        _ => None,
    };
    (back, daemon)
}

/// Runs `termada machine invite` on the machine, finding `termada` as the
/// gate does, and says so when it is not installed.
const REMOTE_INVITE: &str = "sh -c 'command -v termada >/dev/null 2>&1 && exec termada machine invite; \
     [ -x \"$HOME/.local/bin/termada\" ] && exec \"$HOME/.local/bin/termada\" machine invite; \
     exit 127'";

/// Prints `installed`, or the machine's `uname -sm`.
const REMOTE_SYSTEM: &str = r#"sh -c 'if command -v termada >/dev/null 2>&1 || [ -x "$HOME/.local/bin/termada" ]; then echo installed; else uname -sm; fi'"#;

/// Keeps the build on stdin at `~/.local/bin/termada` once it runs there.
const REMOTE_INSTALL: &str = r#"sh -c 'd="$HOME/.local/bin"; mkdir -p "$d" && t=$(mktemp "$d/.termada.XXXXXX") || exit 1; if cat > "$t" && chmod 755 "$t" && "$t" --version >/dev/null; then mv "$t" "$d/termada"; else rm -f "$t"; exit 1; fi'"#;

/// Pairs with `host` over ssh: an invitation opened there, its code taken
/// here, the machine found where ssh finds it, else on the tailnet.
fn add(paths: &Paths, host: &str, name: String, install: bool) -> anyhow::Result<()> {
    use std::io::{BufRead, BufReader, Read};
    use std::process::Stdio;
    if host.is_empty() || host.starts_with('-') {
        bail!("{host:?} is not a machine ssh can reach");
    }
    if install {
        install_on(host)?;
    }
    let mut invite = ssh_to(host)
        .arg(REMOTE_INVITE)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("cannot run ssh")?;
    let out = invite.stdout.take().context("no output from ssh")?;
    // The invitation prints its code, then the line to run here, which
    // names the port when it is not the usual one.
    let mut lines = BufReader::new(out).lines().map_while(Result::ok);
    let mut code = None;
    let mut port = None;
    for line in lines.by_ref() {
        if let Some(rest) = line.strip_prefix("pairing code") {
            code = rest.split_whitespace().next().and_then(normalize_code);
        } else if line.contains("machine pair") {
            port = line
                .split_once("--host ")
                .and_then(|(_, h)| h.trim().rsplit_once(':'))
                .and_then(|(_, p)| p.parse::<u16>().ok());
            break;
        }
    }
    // Keep reading, so the invitation can say it paired.
    std::thread::spawn(move || lines.for_each(drop));
    let Some(code) = code else {
        let status = invite.wait()?;
        let mut said = String::new();
        if let Some(mut err) = invite.stderr.take() {
            let _ = err.read_to_string(&mut said);
        }
        if status.code() == Some(127) {
            bail!(
                "Termada is not installed on {host}; \
                 `termada machine add {host} --install` copies this build there"
            );
        }
        let why = said.lines().rev().find(|l| !l.trim().is_empty());
        bail!(
            "cannot open an invitation on {host}: {}",
            why.unwrap_or("ssh ended without one")
        );
    };
    let address = ssh_hostname(host).map(|h| match port {
        Some(port) => format!("{}:{port}", bracket(&h)),
        None => h,
    });
    let paired = pair(
        paths,
        &code,
        Some(address.as_deref().unwrap_or(host)),
        name.clone(),
    )
    .or_else(|first| {
        // The machine answered, and the invitation is spent.
        if first.is::<LinkError>() {
            return Err(first);
        }
        eprintln!("  {host}: {first}; asking the tailnet");
        pair(paths, &code, None, name)
    });
    // The invitation ends once it sees the pairing; it is not waited on
    // for long, since it says nothing this side needs.
    for _ in 0..50 {
        if paired.is_err() || !matches!(invite.try_wait(), Ok(None)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = invite.kill();
    let _ = invite.wait();
    paired
}

/// ssh to `host`, never asking for a password.
fn ssh_to(host: &str) -> std::process::Command {
    let mut ssh = std::process::Command::new("ssh");
    ssh.args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10"])
        .args(first_contact(host))
        .args(["--", host]);
    ssh
}

/// Copies this build to `~/.local/bin` on `host`, unless it has Termada.
fn install_on(host: &str) -> anyhow::Result<()> {
    use std::process::Stdio;
    let found = ssh_to(host)
        .arg(REMOTE_SYSTEM)
        .stdin(Stdio::null())
        .output()
        .context("cannot run ssh")?;
    if !found.status.success() {
        bail!(
            "cannot reach {host} over ssh: {}",
            String::from_utf8_lossy(&found.stderr).trim()
        );
    }
    let said = String::from_utf8_lossy(&found.stdout);
    let said = said.trim();
    if said == "installed" {
        return Ok(());
    }
    if system_target(said).as_deref() != Some(termada_proto::target().as_str()) {
        bail!("{host} runs {said}, which this build does not; install Termada there first");
    }
    let build = fs::File::open(std::env::current_exe()?).context("cannot read this build")?;
    let sent = ssh_to(host)
        .arg(REMOTE_INSTALL)
        .stdin(build)
        .output()
        .context("cannot run ssh")?;
    if !sent.status.success() {
        bail!(
            "this build could not be installed on {host}: {}",
            String::from_utf8_lossy(&sent.stderr).trim()
        );
    }
    println!("installed this build on {host}");
    Ok(())
}

/// `uname -sm` as [`termada_proto::target`] names it.
fn system_target(uname: &str) -> Option<String> {
    let (system, processor) = uname.split_once(' ')?;
    let os = match system {
        "Linux" => "linux",
        "Darwin" => "macos",
        _ => return None,
    };
    let arch = match processor {
        "x86_64" | "amd64" => "x86_64",
        "aarch64" | "arm64" => "aarch64",
        _ => return None,
    };
    Some(format!("{os}-{arch}"))
}

/// ssh options for meeting `host` the first time: a machine named by its
/// tailnet (MagicDNS) name has its host key taken when ssh has none yet,
/// since the tailnet has already proved which machine answers there; a
/// changed key still stops ssh.
fn first_contact(host: &str) -> &'static [&'static str] {
    let name = host
        .rsplit('@')
        .next()
        .unwrap_or(host)
        .trim_end_matches('.');
    if name.ends_with(".ts.net") {
        &["-o", "StrictHostKeyChecking=accept-new"]
    } else {
        &[]
    }
}

/// The address ssh connects to for `host`, after `~/.ssh/config`.
fn ssh_hostname(host: &str) -> Option<String> {
    let out = std::process::Command::new("ssh")
        .args(["-G", "--", host])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.strip_prefix("hostname ").map(str::to_owned))
}

/// Keeps a new pairing: the machine, and its ssh host keys.
fn keep(paths: &Paths, paired: &Paired, address: SocketAddr, sent_ssh: bool) -> anyhow::Result<()> {
    let ssh = sent_ssh && !paired.answer.host_keys.is_empty();
    let machine = Machine {
        name: paired.name.clone(),
        machine_id: paired.machine_id.clone(),
        fingerprint: paired.fingerprint.clone(),
        addresses: vec![address],
        user: paired.answer.user.clone(),
        view: paired.answer.view,
        ssh,
        paired_ms: now_ms(),
    };
    paired::keep(&paths.state, machine)?;
    let alias = format!("termada-{} ", paired.name);
    let lines: Vec<String> = paired
        .answer
        .host_keys
        .iter()
        .map(|key| format!("{alias}{key}"))
        .collect();
    set_host_keys(paths, &alias, &lines)
}

/// Replaces the `known_hosts` lines that start with `alias`.
fn set_host_keys(paths: &Paths, alias: &str, lines: &[String]) -> anyhow::Result<()> {
    let file = known_hosts(paths);
    let old = fs::read_to_string(&file).unwrap_or_default();
    let text: String = old
        .lines()
        .filter(|l| !l.starts_with(alias))
        .map(str::to_owned)
        .chain(lines.iter().cloned())
        .flat_map(|l| [l, "\n".to_owned()])
        .collect();
    replace(&file, text.as_bytes())
}

fn list(paths: &Paths, json: bool) -> anyhow::Result<()> {
    let machines = load(paths)?;
    if json {
        return print_json(&machines);
    }
    if machines.is_empty() {
        println!("no paired machines; pair with `termada machine pair <code>`");
    }
    for m in machines {
        let access = if m.view { "view only" } else { "full access" };
        let fallback = if m.ssh {
            "ssh fallback"
        } else {
            "no ssh fallback"
        };
        let address = m
            .addresses
            .first()
            .map(ToString::to_string)
            .unwrap_or_default();
        println!(
            "{:<20} {address:<24} {access}, {fallback}  {}",
            m.name,
            &m.fingerprint[..m.fingerprint.len().min(12)]
        );
    }
    Ok(())
}

fn inbound(paths: &Paths, json: bool) -> anyhow::Result<()> {
    let model = Client::connect(paths)?.model()?;
    let peers: Vec<_> = model.peers.into_values().collect();
    if json {
        return print_json(&peers);
    }
    if peers.is_empty() {
        println!("no devices paired with this machine; let one pair with `termada machine invite`");
    }
    for p in peers {
        let access = match p.scope {
            Scope::Full => "full access",
            Scope::View => "view only",
        };
        println!(
            "{:<20} {access:<12} {}",
            p.name,
            &p.fingerprint[..p.fingerprint.len().min(12)]
        );
    }
    Ok(())
}

fn remove(paths: &Paths, name: &str) -> anyhow::Result<()> {
    let machines = load(paths)?;
    let Some(machine) = machines.iter().find(|m| m.name == name).cloned() else {
        bail!("no paired machine named {name}; see `termada machine list`");
    };
    let identity = Identity::load_or_create(&identity_dir(paths))?;
    let target = termada_tui::LinkMachine::of(&machine, &paths.data, &paths.state);
    let told = termada_tui::Conn::open_link_or_ssh(&target, &Hello::cli("termada machine remove"))
        .map_err(|e| e.to_string())
        .and_then(|(conn, reader)| {
            Client::from_parts(conn, reader)
                .command(Command::PeerRevoke {
                    peer: identity.fingerprint(),
                })
                .map(drop)
                .map_err(|e| e.to_string())
        });
    save(
        paths,
        machines.into_iter().filter(|m| m.name != name).collect(),
    )?;
    set_host_keys(paths, &format!("termada-{name} "), &[])?;
    match told {
        Ok(()) => println!("removed {name}; it dropped this device"),
        Err(reason) => println!(
            "removed {name} here; it could not be told ({reason}): run `termada machine revoke {}` there",
            termada_config::host_name()
        ),
    }
    Ok(())
}

impl Client {
    /// Subscribes and waits for the first event `found` picks.
    pub(crate) fn wait_for<T>(&mut self, found: impl Fn(&Event) -> Option<T>) -> anyhow::Result<T> {
        self.send(&ClientMsg::Subscribe { from_seq: None })?;
        loop {
            if let ServerMsg::Event(envelope) = self.next()?
                && let Some(value) = found(&envelope.event)
            {
                return Ok(value);
            }
        }
    }
}
