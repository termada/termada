//! `termada storage …`: the stores archived sessions go to. The prompts
//! live here; the work is `termada_archive::setup`, which the client's
//! Archive storage screen shares.

use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;

use anyhow::{anyhow, bail};
use clap::{Subcommand, ValueEnum};
use serde::Serialize;
use termada_archive::setup;
use termada_archive::store::Credentials;
use termada_config::{StoreConfig, StoreKind};

use crate::client::print_json;

/// `termada storage …`.
#[derive(Debug, Subcommand)]
pub enum StorageCmd {
    /// Add a store: its probe must pass before anything is saved.
    Add {
        /// What rules and commands call it: lowercase letters, digits, and dashes.
        name: String,
        /// Which service it is.
        #[arg(long, value_enum)]
        kind: Kind,
        /// The bucket (every kind but machine).
        #[arg(long, required_unless_present = "machine")]
        bucket: Option<String>,
        /// The paired machine to keep archives on, as `termada machine list`
        /// names it (kind machine).
        #[arg(long)]
        machine: Option<String>,
        /// The bucket's region (S3 and B2).
        #[arg(long)]
        region: Option<String>,
        /// The service address (other S3-compatible services).
        #[arg(long)]
        endpoint: Option<String>,
        /// The Cloudflare account ID (R2).
        #[arg(long)]
        account: Option<String>,
        /// Put before every object name; `termada/` unless set.
        #[arg(long)]
        prefix: Option<String>,
        /// Take the key from this AWS profile instead of asking for it.
        #[arg(long)]
        profile: Option<String>,
    },
    /// List the stores.
    List {
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Test a store again: write, read back, list, and delete a small object.
    Probe {
        /// The store.
        name: String,
    },
    /// Remove a store and its key; no rule may send to it.
    Remove {
        /// The store.
        name: String,
    },
}

/// The services a store can be.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Kind {
    /// Amazon S3.
    S3,
    /// Backblaze B2.
    B2,
    /// Cloudflare R2.
    R2,
    /// Any other S3-compatible service.
    Other,
    /// A paired machine, over Termada Link.
    Machine,
}

impl From<Kind> for StoreKind {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::S3 => Self::S3,
            Kind::B2 => Self::B2,
            Kind::R2 => Self::R2,
            Kind::Other => Self::Other,
            Kind::Machine => Self::Machine,
        }
    }
}

/// Runs a storage command.
pub fn run(cmd: StorageCmd) -> anyhow::Result<()> {
    match cmd {
        StorageCmd::Add {
            name,
            kind,
            bucket,
            machine,
            region,
            endpoint,
            account,
            prefix,
            profile,
        } => add(match (kind, machine) {
            (Kind::Machine, Some(machine)) => StoreConfig::machine(name, machine),
            (Kind::Machine, None) => bail!("a machine store needs --machine"),
            (_, Some(_)) => bail!("--machine is for --kind machine"),
            (kind, None) => StoreConfig {
                name,
                kind: kind.into(),
                bucket: bucket.unwrap_or_default(),
                machine: None,
                region,
                endpoint,
                account,
                prefix: prefix.unwrap_or_else(|| "termada/".into()),
                profile,
            },
        }),
        StorageCmd::List { json } => list(json),
        StorageCmd::Probe { name } => {
            // Stores live only in Termada's own file.
            let file = termada_config::config_path().ok_or_else(|| {
                anyhow!("cannot find the config folder: set HOME or TERMADA_HOME")
            })?;
            setup::probe(&file, &name)?;
            println!("{name}: the probe passed (write, read, list, delete)");
            Ok(())
        }
        StorageCmd::Remove { name } => {
            setup::remove(&own_config()?, &name)?;
            println!("removed store {name}");
            Ok(())
        }
    }
}

fn add(store: StoreConfig) -> anyhow::Result<()> {
    let config = own_config()?;
    setup::check_new(&config, &store)?;
    let key = match (&store.profile, store.kind) {
        (Some(_), _) | (None, StoreKind::Machine) => None,
        (None, _) => Some(ask_key()?),
    };
    setup::add(&config, &store, key)?;
    println!(
        "added store {}: the probe passed (write, read, list, delete)",
        store.name
    );
    Ok(())
}

/// One line per store.
#[derive(Debug, Serialize)]
struct Listed {
    name: String,
    kind: &'static str,
    bucket: String,
    machine: Option<String>,
    region: Option<String>,
    endpoint: Option<String>,
    prefix: String,
    key: String,
}

fn list(json: bool) -> anyhow::Result<()> {
    let stores: Vec<Listed> = termada_config::current()?
        .config
        .archive
        .stores
        .into_iter()
        .map(|s| Listed {
            key: match (&s.profile, s.kind) {
                (_, StoreKind::Machine) => "paired over Termada Link".to_owned(),
                (Some(p), _) => format!("AWS profile {p}"),
                (None, _) => "secret store".to_owned(),
            },
            name: s.name,
            kind: s.kind.name(),
            bucket: s.bucket,
            machine: s.machine,
            region: s.region,
            endpoint: s.endpoint,
            prefix: s.prefix,
        })
        .collect();
    if json {
        return print_json(&stores);
    }
    if stores.is_empty() {
        println!("no stores; archives stay on this machine. Add one with `termada storage add`");
    }
    for s in &stores {
        let place = s.machine.as_ref().unwrap_or(&s.bucket);
        println!("{}  {}  {place}  {}", s.name, s.kind, s.key);
    }
    Ok(())
}

/// Asks for an access key: the ID shown as typed, the secret hidden when
/// typed at a terminal.
fn ask_key() -> anyhow::Result<Credentials> {
    let access_key_id = ask("Access key ID: ", false)?;
    let secret_access_key = ask("Secret access key: ", true)?;
    if access_key_id.is_empty() || secret_access_key.is_empty() {
        bail!("an access key ID and its secret are both needed");
    }
    Ok(Credentials {
        access_key_id,
        secret_access_key,
        session_token: None,
    })
}

pub(crate) fn ask(prompt: &str, hidden: bool) -> anyhow::Result<String> {
    print!("{prompt}");
    std::io::stdout().flush()?;
    if hidden && std::io::stdin().is_terminal() {
        crossterm::terminal::enable_raw_mode()?;
        let typed = read_hidden();
        crossterm::terminal::disable_raw_mode()?;
        println!();
        return typed;
    }
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(line.trim().to_owned())
}

/// Reads a line in raw mode without showing it; Ctrl-C cancels.
fn read_hidden() -> anyhow::Result<String> {
    use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, read};
    let mut typed = String::new();
    loop {
        match read()? {
            Event::Key(k) if k.kind == KeyEventKind::Release => {}
            Event::Key(k) => match k.code {
                KeyCode::Enter => return Ok(typed.trim().to_owned()),
                KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                    bail!("cancelled; nothing was saved")
                }
                KeyCode::Backspace => {
                    typed.pop();
                }
                KeyCode::Char(c) => typed.push(c),
                _ => {}
            },
            Event::Paste(text) => typed.push_str(&text),
            _ => {}
        }
    }
}

/// Termada's config file path.
fn own_config() -> anyhow::Result<PathBuf> {
    let source = termada_config::source()
        .ok_or_else(|| anyhow!("cannot find the config folder: set HOME or TERMADA_HOME"))?;
    Ok(source.termada().to_path_buf())
}
