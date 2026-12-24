//! `termada turn …`: each agent turn and what it changed, from the
//! checkpoints taken at its start and end.

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail};
use clap::Subcommand;
use termada_core::Paths;
use termada_proto::{
    Model, PaneId, PaneStatus, Query, QueryReply, TURN_FILES_MINOR, Turn, TurnId, TurnOutcome,
    TurnPlace,
};

use crate::client::{Client, by_prefix, pane_id, print_json};
use termada_proto::now_ms;

/// `termada turn …`.
#[derive(Debug, Subcommand)]
pub enum TurnCmd {
    /// Turns, newest first.
    List {
        /// Only this pane's turns.
        #[arg(long)]
        pane: Option<String>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// What a turn changed, as a diff of the files its agent edited; every
    /// changed file when its agent does not report its edits.
    Diff {
        /// The turn's ID, or the start of it.
        id: String,
        /// Every file that changed during the turn, not only the agent's.
        #[arg(long)]
        also: bool,
    },
    /// Wait for a pane's current or next turn to finish, and print it.
    Wait {
        /// The agent's name, pane ID, or session ID.
        pane: String,
        /// Give up after this many milliseconds; by default wait as long as it takes.
        #[arg(long, value_name = "MS")]
        timeout: Option<u64>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
}

/// Runs a `turn` command.
pub fn run(cmd: TurnCmd) -> anyhow::Result<()> {
    let paths = Paths::resolve()?;
    let mut client = Client::connect(&paths)?;
    let model = client.model()?;
    match cmd {
        TurnCmd::List { pane, json } => {
            let pane = pane.as_deref().map(pane_id).transpose()?;
            let turns = listed(&model, pane);
            if json {
                return print_json(&with_files(&mut client, &turns)?);
            }
            if turns.is_empty() {
                println!("no turns yet");
            }
            let now = now_ms();
            for t in turns {
                print_turn_line(&model, t, now);
            }
            Ok(())
        }
        TurnCmd::Diff { id, also } => {
            if let Some(machine) = crate::client::machine() {
                bail!("a turn's checkpoints stay on its machine: `termada --remote {machine}`");
            }
            let turn = find(&model, &id)?;
            let patch = diff(&paths, turn, also)?;
            std::io::stdout().write_all(&patch)?;
            if patch.is_empty() {
                eprintln!(
                    "{}",
                    if every_change(turn, also) {
                        "nothing changed during this turn"
                    } else {
                        "the agent edited no files in this turn; --also shows every change"
                    }
                );
            }
            Ok(())
        }
        TurnCmd::Wait {
            pane,
            timeout,
            json,
        } => {
            let pane = crate::agent::find_pane(&model, &pane)?;
            let (model, turn) = wait_turn(&mut client, &model, pane, timeout)?;
            if json {
                return print_json(&with_files(&mut client, &[&turn])?.first());
            }
            print_turn_line(&model, &turn, now_ms());
            if let Some(summary) = &turn.summary
                && !summary.trim().is_empty()
            {
                println!("{summary}");
            }
            Ok(())
        }
    }
}

/// `turns` whole, with the files each changed and all their text, which the
/// daemon sends only for the turns asked for.
pub(crate) fn with_files(client: &mut Client, turns: &[&Turn]) -> anyhow::Result<Vec<Turn>> {
    if client.server_minor() < TURN_FILES_MINOR {
        return Ok(turns.iter().map(|&turn| turn.clone()).collect());
    }
    let queries = turns.iter().map(|turn| Query::Turn(turn.id)).collect();
    client
        .query_all(queries)?
        .into_iter()
        .map(|reply| match reply {
            QueryReply::Turn(turn) => Ok(*turn),
            other => bail!("the daemon answered a turn query with something else: {other:?}"),
        })
        .collect()
}

fn print_turn_line(model: &Model, t: &Turn, now: i64) {
    println!(
        "{}  {}  #{}  {}  {}  {}",
        t.id,
        title(model, t),
        t.number,
        outcome(t),
        counts(t),
        termada_tui::navigator::age(now, t.ended_ms.unwrap_or(t.started_ms))
    );
}

/// Waits for `pane`'s currently running turn to finish, or if no turn is
/// currently running, waits for the next turn on `pane` to finish.
fn wait_turn(
    client: &mut Client,
    initial: &Model,
    pane: PaneId,
    timeout_ms: Option<u64>,
) -> anyhow::Result<(Model, Turn)> {
    let initial_turns = listed(initial, Some(pane));
    let active: Option<TurnId> = initial_turns
        .iter()
        .find(|t| t.outcome.is_none())
        .map(|t| t.id);
    let already_finished: BTreeSet<TurnId> = initial_turns
        .iter()
        .filter(|t| t.outcome.is_some())
        .map(|t| t.id)
        .collect();
    let start = Instant::now();
    loop {
        let model = client.model()?;
        let turns = listed(&model, Some(pane));
        let found = match active {
            Some(id) => turns
                .into_iter()
                .find(|t| t.id == id && t.outcome.is_some())
                .cloned(),
            None => turns
                .into_iter()
                .find(|t| t.outcome.is_some() && !already_finished.contains(&t.id))
                .cloned(),
        };
        if let Some(turn) = found {
            return Ok((model, turn));
        }
        let gone = model
            .panes
            .get(&pane)
            .is_none_or(|p| matches!(p.status, PaneStatus::Exited { .. }));
        if gone {
            bail!("pane {pane} exited before a turn finished");
        }
        if let Some(limit) = timeout_ms
            && start.elapsed() >= Duration::from_millis(limit)
        {
            bail!("timed out after {limit}ms waiting for a turn on {pane}");
        }
        std::thread::sleep(crate::agent::POLL);
    }
}

/// Turns, newest first; only `pane`'s when it is named.
pub(crate) fn listed(model: &Model, pane: Option<PaneId>) -> Vec<&Turn> {
    let mut turns: Vec<&Turn> = model
        .turns
        .values()
        .filter(|t| {
            pane.is_none_or(|p| model.sessions.get(&t.session).is_some_and(|s| s.pane == p))
        })
        .collect();
    turns.sort_by_key(|t| Reverse((t.started_ms, t.number)));
    turns
}

/// The turn whose ID is `text` or starts with it.
pub(crate) fn find<'m>(model: &'m Model, text: &str) -> anyhow::Result<&'m Turn> {
    by_prefix(
        model.turns.values().map(|t| (t.id.to_string(), t)),
        text,
        "turn",
        "termada turn list",
    )
}

/// Whether the diff shows every change, not only the agent's: asked for,
/// or the turn knows no author, as an activity turn does not.
fn every_change(turn: &Turn, also: bool) -> bool {
    also || !turn.reported()
}

/// What `turn` changed, as a patch: the files its agent edited, or every
/// changed file (see [`every_change`]). Empty when nothing changed.
pub(crate) fn diff(paths: &Paths, turn: &Turn, also: bool) -> anyhow::Result<Vec<u8>> {
    if let Some(problem) = turn.review_problem() {
        bail!("turn {}: {problem}", turn.id);
    }
    let places: Vec<&TurnPlace> = turn.places.iter().filter(|p| p.start.is_some()).collect();
    if places.is_empty() {
        bail!(
            "turn {} has no checkpoint: its folder is not in a git repository, \
             or the capture failed (see the daemon log)",
            turn.id
        );
    }
    let also = every_change(turn, also);
    let mut patch = Vec::new();
    for place in &places {
        let Some(start) = &place.start else { continue };
        let files: Vec<PathBuf> = if also {
            // An empty list asks for every change between the checkpoints,
            // or so far in a running turn.
            match &place.files {
                _ if place.counts.is_some_and(|c| c.changed == 0) => continue,
                Some(files) if files.is_empty() => continue,
                Some(files) => files.iter().map(|f| f.path.clone()).collect(),
                None => Vec::new(),
            }
        } else {
            let mine: Vec<PathBuf> = turn
                .authored
                .iter()
                .filter(|a| turn.place_of(a).is_some_and(|p| p.top == place.top))
                .filter_map(|a| a.strip_prefix(&place.top).ok())
                .map(PathBuf::from)
                .collect();
            if mine.is_empty() {
                continue;
            }
            mine
        };
        let end = place.end.as_ref().map(|e| e.commit.as_str());
        let out = termada_review::git::checkpoint::diff(
            &place.top,
            &paths.objects(),
            &start.commit,
            end,
            &files,
        )
        .map_err(|e| anyhow!("{e}"))?;
        // Several worktrees: each patch says where it applies.
        if places.len() > 1 && !out.is_empty() {
            writeln!(patch, "# worktree {}", place.top.display())?;
        }
        patch.extend_from_slice(&out);
    }
    Ok(patch)
}

/// The turn's session title, else its pane's name or agent; `closed` once
/// the pane is gone.
fn title(model: &Model, turn: &Turn) -> String {
    let Some(session) = model.sessions.get(&turn.session) else {
        return "closed".into();
    };
    session
        .title
        .clone()
        .or_else(|| model.panes.get(&session.pane).and_then(|p| p.label.clone()))
        .or_else(|| session.agent.clone())
        .unwrap_or_else(|| "pane".into())
}

fn outcome(turn: &Turn) -> &'static str {
    match turn.outcome {
        None => "working",
        Some(TurnOutcome::Finished) => "finished",
        Some(TurnOutcome::Interrupted) => "interrupted",
        Some(TurnOutcome::Failed) => "failed",
    }
}

/// `N files +A −R` over every worktree, or what stands in for it before
/// the turn is counted.
fn counts(turn: &Turn) -> String {
    match turn.changed() {
        Some(n) => {
            let lines = || turn.places.iter().filter_map(TurnPlace::lines);
            let added: u32 = lines().map(|(added, _)| added).sum();
            let removed: u32 = lines().map(|(_, removed)| removed).sum();
            let noun = if n == 1 { "file" } else { "files" };
            format!("{n} {noun} +{added} −{removed}")
        }
        None if turn.places.iter().all(|p| p.start.is_none()) => "no checkpoint".into(),
        None => turn.review_problem().unwrap_or("not counted yet").into(),
    }
}
