//! Which view a client start shows: the one named, a new one on a
//! machine named by flag, the one shown last that no window shows, or a
//! new one on the machine used last.

use std::path::Path;

use termada_proto::PaneId;
use termada_proto::now_ms;
use termada_tui::last::LOCAL;
use termada_tui::picker::{self, Choice};
use termada_tui::views::{self, Claim, Record, ViewError, ViewId};

/// How the client was started.
#[derive(Debug)]
pub enum Start {
    /// `termada`.
    Plain,
    /// `termada --remote <host>`.
    Remote(String),
    /// `termada --local`.
    Local,
    /// `termada attach --view <id>` or `termada --resume <id>`.
    View(String),
    /// `termada agent attach`: a new window on this machine, the agent's
    /// pane zoomed.
    Agent(PaneId),
}

/// Runs the client on the view `start` leads to.
pub fn run(start: Start) -> anyhow::Result<()> {
    let paths = termada_core::Paths::resolve()?;
    let endpoint = crate::endpoint(&paths)?;
    let dir = paths.state.join("views");
    views::prune(&dir, now_ms());
    let last = termada_tui::last::read(&endpoint.last_machine).unwrap_or_else(|| LOCAL.into());
    let plain = matches!(start, Start::Plain);
    let zoom = match start {
        Start::Agent(pane) => Some(pane),
        _ => None,
    };
    let claim = match start {
        Start::Agent(_) => new_view(&dir, LOCAL)?,
        Start::Remote(host) => new_view(&dir, &host)?,
        Start::Local => new_view(&dir, LOCAL)?,
        Start::View(id) => match views::claim(&dir, &ViewId::parse(&id)?) {
            Ok(claim) => claim,
            Err(ViewError::Held(id)) => match pick(&dir, Some(&id), &last)? {
                Some(claim) => claim,
                None => return Ok(()),
            },
            Err(e) => return Err(e.into()),
        },
        // Straight back in, no question asked.
        Start::Plain => match newest_free(&dir)? {
            Some(claim) => claim,
            None => new_view(&dir, &last)?,
        },
    };
    // A view named by ID whose folder was removed starts on the last machine.
    let machine = match claim.record() {
        Some(record) => record.machine,
        None => {
            claim.save(&fresh(&last))?;
            last
        }
    };
    let target = crate::target_for(&paths, (machine != LOCAL).then_some(machine));
    let others = crate::others(&paths, &target)?;
    let note = plain.then(|| others_lost(&dir, claim.id())).flatten();
    match termada_tui::run(endpoint, target, others, Some(claim), note, zoom)? {
        termada_tui::Ended::Closed(Some(id)) => {
            println!("Resume this window with:\ntermada --resume {id}");
        }
        termada_tui::Ended::Closed(None) => {}
        termada_tui::Ended::Upgraded { binary, view } => return start_again(&binary, &view),
    }
    Ok(())
}

/// Replaces this process with `binary` showing `view`: the window starts
/// again on the new install, where it was.
fn start_again(binary: &Path, view: &ViewId) -> anyhow::Result<()> {
    let error = termada_support::process::replace(std::process::Command::new(binary).args([
        "attach",
        "--view",
        &view.to_string(),
    ]));
    Err(anyhow::anyhow!(
        "cannot start {} again: {error}; resume this window with:\ntermada --resume {view}",
        binary.display()
    ))
}

/// Opens one terminal window per view that was showing when this device
/// went down and that no window shows now, with `[client]
/// terminal_command`.
pub fn restore() -> anyhow::Result<()> {
    let paths = termada_core::Paths::resolve()?;
    let command = termada_config::current()?.config.client.terminal_command;
    let (program, first) = command
        .split_first()
        .ok_or_else(|| anyhow::anyhow!("[client] terminal_command is empty"))?;
    let bin = std::env::current_exe()?;
    let due: Vec<_> = views::list(&paths.state.join("views"))
        .into_iter()
        .filter(|l| l.showing && !l.held)
        .collect();
    for listed in &due {
        // The window outlives this command.
        termada_support::process::detach(
            std::process::Command::new(program)
                .args(first)
                .arg(&bin)
                .args(["attach", "--view", listed.id.as_str()])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null()),
        )
        .spawn()
        .map_err(|e| anyhow::anyhow!("cannot run {program} for view {}: {e}", listed.id))?;
    }
    match due.len() {
        0 => println!("no windows to reopen"),
        1 => println!("opened 1 window"),
        n => println!("opened {n} windows"),
    }
    Ok(())
}

/// What a window back on one view says about the other windows lost with
/// it, which `termada restore` reopens; `None` when none are.
fn others_lost(dir: &Path, shown: &ViewId) -> Option<String> {
    let lost = views::list(dir)
        .into_iter()
        .filter(|l| l.showing && !l.held && &l.id != shown)
        .count();
    match lost {
        0 => None,
        1 => Some("1 more window was open: `termada restore` reopens it".into()),
        n => Some(format!(
            "{n} more windows were open: `termada restore` reopens them"
        )),
    }
}

fn fresh(machine: &str) -> Record {
    Record {
        machine: machine.to_owned(),
        shown_ms: now_ms(),
        ..Default::default()
    }
}

/// A new view on `machine`.
fn new_view(dir: &Path, machine: &str) -> anyhow::Result<Claim> {
    let claim = views::claim(dir, &ViewId::new())?;
    claim.save(&fresh(machine))?;
    Ok(claim)
}

/// The view no window shows that was shown last, claimed; `None` when
/// every view is shown.
fn newest_free(dir: &Path) -> anyhow::Result<Option<Claim>> {
    for listed in views::list(dir).into_iter().filter(|l| !l.held) {
        match views::claim(dir, &listed.id) {
            Ok(claim) => return Ok(Some(claim)),
            // Another window took it meanwhile; try the next.
            Err(ViewError::Held(_)) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(None)
}

/// Asks which view to show, with `marked` noted as shown elsewhere; `None`
/// when the person quits.
fn pick(dir: &Path, marked: Option<&ViewId>, last: &str) -> anyhow::Result<Option<Claim>> {
    loop {
        match picker::choose(dir, marked)? {
            Choice::Quit => return Ok(None),
            Choice::New => return new_view(dir, last).map(Some),
            Choice::Take(id) => match views::claim(dir, &id) {
                Ok(claim) => return Ok(Some(claim)),
                // Another window took it meanwhile; ask again.
                Err(ViewError::Held(_)) => {}
                Err(e) => return Err(e.into()),
            },
        }
    }
}
