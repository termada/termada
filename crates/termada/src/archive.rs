//! `termada archive …`: archiving sessions to this machine, bringing them
//! back, and opening archived session bundles.

use std::io::{BufRead, Write};
use std::path::PathBuf;

use anyhow::{Context, anyhow};
use clap::Subcommand;
use termada_archive::{bundle, keys, secrets};
use termada_core::Paths;
use termada_proto::{
    ArchivedSession, Command, FreeRefusal, Query, QueryReply, ReplyBody, SessionId, Upload,
};

use crate::client::{Client, by_prefix, pane_id, print_json};
use termada_proto::now_ms;

/// `termada archive …`.
#[derive(Debug, Subcommand)]
pub enum ArchiveCmd {
    /// Show the archive's recovery key and confirm it is written down;
    /// nothing is archived until it is.
    Key {
        /// A file holding a saved recovery key, to put back as this
        /// machine's archive key when its secret store lost it.
        #[arg(long, value_name = "FILE")]
        import: Option<PathBuf>,
    },
    /// Archive the session in a pane: its transcript and records go into
    /// a bundle in this machine's archive folder, and the pane closes.
    Add {
        /// The pane.
        pane: String,
    },
    /// List archived sessions, newest first.
    List {
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Remove archived sessions' transcripts from this machine where their
    /// rule says `free_transcripts`: shows what would go, then asks.
    /// Only files a store holds a checked copy of go; unarchive puts them
    /// back.
    Free,
    /// Bring an archived session back in a new workspace and resume it.
    Unarchive {
        /// The session ID, or the start of it.
        session: String,
    },
    /// Delete an archived session's record. Its bundle files and store
    /// copies stay; `termada archive export` still opens them.
    Delete {
        /// The session ID, or the start of it.
        session: String,
    },
    /// Unpack a session bundle into plain files: the agent's transcript,
    /// Termada's records, checkpoints, and a readable transcript.
    Export {
        /// The bundle file.
        bundle: PathBuf,
        /// An empty or new folder to write the files into.
        folder: PathBuf,
        /// A file holding the recovery key of the machine that made the
        /// bundle; without it, this machine's archive key is used.
        #[arg(long)]
        recovery_key: Option<PathBuf>,
    },
}

/// The archived session whose ID starts with `prefix`.
fn archived_by_prefix(client: &mut Client, prefix: &str) -> anyhow::Result<SessionId> {
    let list = archived(client)?;
    let found = by_prefix(
        list.iter().map(|a| (a.session.id.to_string(), a)),
        prefix,
        "archived session",
        "termada archive list",
    )?;
    Ok(found.session.id)
}

/// Runs an archive command.
pub fn run(cmd: ArchiveCmd) -> anyhow::Result<()> {
    match cmd {
        ArchiveCmd::Key { import: None } => key(),
        ArchiveCmd::Key { import: Some(file) } => import_key(&file),
        ArchiveCmd::Add { pane } => {
            let pane = pane_id(&pane)?;
            let mut client = Client::connect(&Paths::resolve()?)?;
            let session = client
                .model()?
                .session_in(pane)
                .map(|s| s.id)
                .ok_or_else(|| anyhow!("no pane {pane}; list panes with `termada pane list`"))?;
            client.command(Command::SessionArchive { session })?;
            println!("archived session {session}");
            Ok(())
        }
        ArchiveCmd::List { json } => {
            let list = archived(&mut Client::connect(&Paths::resolve()?)?)?;
            if json {
                return print_json(&list);
            }
            if list.is_empty() {
                println!("nothing archived");
            }
            let now = now_ms();
            for a in &list {
                let stores: Vec<String> = a
                    .uploads
                    .iter()
                    .map(|(name, u)| format!("{name} {}", upload_state(u, a.entry.size)))
                    .chain(a.bundle_removed_ms.map(|_| "local copy removed".to_owned()))
                    .collect();
                println!(
                    "{}  {}  {}  {} turn{}  {}  {}{}",
                    a.session.id,
                    a.title.as_deref().unwrap_or("Session"),
                    a.session.agent.as_deref().unwrap_or("shell"),
                    a.turns,
                    if a.turns == 1 { "" } else { "s" },
                    termada_tui::navigator::age(now, a.entry.created_ms),
                    a.project.display(),
                    if stores.is_empty() {
                        String::new()
                    } else {
                        format!("  {}", stores.join(", "))
                    }
                );
            }
            Ok(())
        }
        ArchiveCmd::Free => free(),
        ArchiveCmd::Delete { session } => {
            let mut client = Client::connect(&Paths::resolve()?)?;
            let session = archived_by_prefix(&mut client, &session)?;
            client.command(Command::SessionDelete { session })?;
            println!("deleted the record of {session}; its bundle files stay");
            Ok(())
        }
        ArchiveCmd::Unarchive { session } => {
            let mut client = Client::connect(&Paths::resolve()?)?;
            let session = archived_by_prefix(&mut client, &session)?;
            let reply = client.command(Command::SessionUnarchive { session })?;
            if let ReplyBody::Unarchived {
                workspace,
                pane,
                notes,
                ..
            } = reply
            {
                println!("unarchived into workspace {workspace}, pane {pane}");
                for note in notes {
                    println!("note: {note}");
                }
            }
            Ok(())
        }
        ArchiveCmd::Export {
            bundle: path,
            folder,
            recovery_key,
        } => {
            let identity = match recovery_key {
                Some(file) => read_recovery_key(&file)?,
                None => stored_identity()?,
            };
            let manifest = bundle::unpack(&path, &identity, &folder)?;
            println!(
                "exported {} files to {}",
                manifest.files.len(),
                folder.display()
            );
            Ok(())
        }
    }
}

/// Shows the recovery key and records that it was saved once the user
/// says so.
fn key() -> anyhow::Result<()> {
    let mut client = Client::connect(&Paths::resolve()?)?;
    let ReplyBody::RecoveryKey(text) = client.command(Command::ArchiveKeyCreate)? else {
        return Err(anyhow!("the daemon did not send a recovery key"));
    };
    println!("{text}");
    println!();
    println!(
        "This recovery key opens every session archived on this machine. Write it down and keep it somewhere safe: without it, the archive cannot be read on another machine."
    );
    print!("Saved it somewhere safe? [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer)?;
    if matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") {
        client.command(Command::ArchiveKeySaved)?;
        println!("Archiving is ready.");
    } else {
        println!("Nothing saved; run `termada archive key` again once it is written down.");
    }
    Ok(())
}

/// Puts the recovery key in `file` back in this machine's secret store,
/// then records that it is saved.
fn import_key(file: &std::path::Path) -> anyhow::Result<()> {
    let identity = read_recovery_key(file)?;
    let home = secrets::secret_home()
        .ok_or_else(|| anyhow!("cannot find the config folder: set HOME or TERMADA_HOME"))?;
    keys::restore(secrets::open(home).as_ref(), &identity)?;
    Client::connect(&Paths::resolve()?)?.command(Command::ArchiveKeySaved)?;
    println!("The archive key is back; archiving is ready.");
    Ok(())
}

/// The identity in a file holding a recovery key.
fn read_recovery_key(file: &std::path::Path) -> anyhow::Result<age::x25519::Identity> {
    let text = std::fs::read_to_string(file)
        .with_context(|| format!("cannot read the recovery key {}", file.display()))?;
    Ok(keys::parse_recovery_key(&text)?)
}

/// Shows what freeing would remove, asks, and frees what the user
/// confirmed.
fn free() -> anyhow::Result<()> {
    let mut client = Client::connect(&Paths::resolve()?)?;
    let QueryReply::FreePlan(plan) = client.query(Query::ArchiveFreePlan)? else {
        return Err(anyhow!("the daemon did not send a plan"));
    };
    print_refused(&plan.refused);
    if plan.sessions.is_empty() {
        println!("nothing to free");
        return Ok(());
    }
    for s in &plan.sessions {
        println!(
            "{}  {}  {} file{}  {}",
            short(s.session),
            s.title.as_deref().unwrap_or("Session"),
            s.files.len(),
            if s.files.len() == 1 { "" } else { "s" },
            size(s.bytes)
        );
        for f in &s.files {
            println!("    {}", f.display());
        }
    }
    let files: usize = plan.sessions.iter().map(|s| s.files.len()).sum();
    let bytes: u64 = plan.sessions.iter().map(|s| s.bytes).sum();
    print!(
        "Remove these {files} files ({}) from this machine? A store holds a checked copy of each, and unarchive puts them back. [y/N] ",
        size(bytes)
    );
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer)?;
    println!();
    if !matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") {
        println!("nothing was removed");
        return Ok(());
    }
    let sessions = plan.sessions.iter().map(|s| s.session).collect();
    let ReplyBody::Freed {
        sessions,
        files,
        bytes,
        refused,
    } = client.command(Command::ArchiveFree { sessions })?
    else {
        return Err(anyhow!("the daemon did not say what it freed"));
    };
    println!(
        "freed {files} file{} ({}) from {sessions} session{}",
        if files == 1 { "" } else { "s" },
        size(bytes),
        if sessions == 1 { "" } else { "s" }
    );
    print_refused(&refused);
    Ok(())
}

fn print_refused(refused: &[FreeRefusal]) {
    for r in refused {
        println!(
            "stays: {}  {}: {}",
            short(r.session),
            r.title.as_deref().unwrap_or("Session"),
            r.reason
        );
    }
}

/// The first eight characters of a session ID.
fn short(session: SessionId) -> String {
    session.to_string().chars().take(8).collect()
}

/// A size in bytes, in the largest unit that keeps it at least 1.
fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    #[allow(clippy::cast_precision_loss)]
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// Where a bundle's copy in one store stands, in a few words.
fn upload_state(u: &Upload, size: u64) -> String {
    match (u.verified_ms, &u.error) {
        (Some(_), _) => "✓".to_owned(),
        (None, Some(reason)) => format!("failed: {reason}"),
        (None, None) if !u.parts.is_empty() => format!(
            "{}/{} parts",
            u.parts.len(),
            size.div_ceil(termada_archive::store::PART_SIZE)
        ),
        (None, None) => "waiting".to_owned(),
    }
}

/// Archived sessions, newest first.
fn archived(client: &mut Client) -> anyhow::Result<Vec<ArchivedSession>> {
    match client.query(Query::Archived)? {
        QueryReply::Archived(list) => Ok(list),
        other => Err(anyhow!("unexpected answer: {other:?}")),
    }
}

/// This machine's archive key, from its secret store.
fn stored_identity() -> anyhow::Result<age::x25519::Identity> {
    let home = secrets::secret_home()
        .ok_or_else(|| anyhow!("cannot find the config folder: set HOME or TERMADA_HOME"))?;
    let store = secrets::open(home);
    keys::stored(store.as_ref())?.ok_or_else(|| {
        anyhow!(
            "no archive key is kept in {}: pass --recovery-key with a file holding the recovery key of the machine that made the bundle",
            store.describe()
        )
    })
}
