//! `termada briefing`: what happened since the user last looked, or since a
//! time given, on this machine and every machine paired from here.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::bail;
use termada_core::Paths;
use termada_proto::{Briefing, Hello, Query, QueryReply, merge_briefings};
use termada_tui::briefing::{LineKind, lines};
use termada_tui::{Conn, LinkMachine};

use crate::client::{Client, print_json};
use termada_proto::now_ms;

/// How long a paired machine has to answer.
const FAR_WAIT: Duration = Duration::from_secs(5);

/// Prints the briefing since `since_ms`, or since the last one closed in a
/// client, of this machine and every machine paired from here.
pub fn run(since_ms: Option<i64>, json: bool) -> anyhow::Result<()> {
    let paths = Paths::resolve()?;
    let b = gather(&paths, &mut Client::connect(&paths)?, since_ms)?;
    if json {
        return print_json(&b);
    }
    for line in lines(&b, &jiff::tz::TimeZone::system()) {
        match line.kind {
            LineKind::Item(_) => println!("  {}  {}", line.text, line.right),
            LineKind::Project | LineKind::Note => println!("  {}", line.text),
            LineKind::Title | LineKind::Heading(_) | LineKind::Blank => println!("{}", line.text),
        }
    }
    Ok(())
}

/// The briefing since `since_ms`, of this machine through `client` and of
/// every machine paired from here; machines that do not answer in time
/// are named as unreached.
pub(crate) fn gather(
    paths: &Paths,
    client: &mut Client,
    since_ms: Option<i64>,
) -> anyhow::Result<Briefing> {
    let (tx, answers) = mpsc::channel();
    let machines = crate::machine::targets(paths)?;
    for machine in machines.iter().cloned() {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send((machine.name.clone(), far(&machine, since_ms)));
        });
    }
    drop(tx);
    let QueryReply::Briefing(here) = client.query(Query::Briefing { since_ms })? else {
        bail!("the daemon answered with something other than a briefing");
    };
    let mut parts = vec![(termada_config::host_name(), here)];
    let mut unreached: Vec<String> = machines.iter().map(|m| m.name.clone()).collect();
    let deadline = Instant::now() + FAR_WAIT;
    while let Ok((name, answer)) =
        answers.recv_timeout(deadline.saturating_duration_since(Instant::now()))
    {
        if let Ok(part) = answer {
            unreached.retain(|n| *n != name);
            parts.push((name, part));
        }
    }
    Ok(merge_briefings(parts, unreached))
}

/// The briefing of the paired machine `machine`.
fn far(machine: &LinkMachine, since_ms: Option<i64>) -> Result<Briefing, String> {
    let (conn, reader) = Conn::open_link_or_ssh(machine, &Hello::cli("termada briefing"))
        .map_err(|e| e.to_string())?;
    match Client::from_parts(conn, reader).query(Query::Briefing { since_ms }) {
        Ok(QueryReply::Briefing(b)) => Ok(b),
        Ok(_) => Err("it answered with something other than a briefing".into()),
        Err(e) => Err(e.to_string()),
    }
}

/// A time back from now, `30m`, `2h`, or `1d`, as Unix milliseconds.
pub fn since(text: &str) -> Result<i64, String> {
    let refuse = || format!("{text:?}: give a time like 30m, 2h, or 1d");
    let (number, unit_ms) = [("m", 60_000), ("h", 3_600_000), ("d", 86_400_000)]
        .into_iter()
        .find_map(|(unit, ms)| Some((text.strip_suffix(unit)?, ms)))
        .ok_or_else(refuse)?;
    let n: i64 = number.parse().ok().filter(|n| *n >= 0).ok_or_else(refuse)?;
    Ok(now_ms() - n.saturating_mul(unit_ms))
}
