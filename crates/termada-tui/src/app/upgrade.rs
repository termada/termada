//! New builds. Each machine shown is asked every half minute whether a
//! build other than the running one is installed there; the status line
//! offers it ("Update now"), shows it going on ("Updating"), and says when
//! it is done ("Updated"), keeping every pane. A window running a binary
//! that was replaced on disk starts again from the new one when any machine
//! it shows reconnects, as its daemon does after `termada upgrade`, so it
//! shows what the new build draws. Any machine counts, so a window showing
//! only other machines still picks up its own new build. It comes back on
//! the same view, machine, workspace, tab, and sidebar, and its view's
//! record tells it which build it ran before.

use std::cmp::Ordering;
use std::time::{Duration, Instant};

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use termada_proto::{
    BUILD, BUILD_PIECE, INSTALL_MINOR, InstallPart, Job, JobDone, PROTOCOL_MINOR, RELAY_MINOR,
};

use super::{App, JobFor};
use crate::machines::Machine;
use crate::view::{UpdateNotice, UpdateStage};

/// How often each machine is asked about a newer build.
const CHECK_EVERY: Duration = Duration::from_secs(30);
/// How long a machine switching builds may stay away before its banner
/// shows again; a window that just started on a new build gives its
/// machines as long to come back.
const UPDATE_LIMIT: Duration = Duration::from_secs(60);
/// How long "Updated" shows.
const UPDATED_FOR: Duration = Duration::from_secs(8);
/// How long a window due to start again from a new build waits, with
/// nothing pressed, for a menu, prompt, or copy mode left open to close.
const RESTART_IDLE: Duration = Duration::from_secs(60);

/// This window's build while it is sent to machines that run an older one:
/// the file, its SHA-256, and the machines it is going to.
#[derive(Debug)]
pub(super) struct Sending {
    file: Arc<Vec<u8>>,
    sha256: String,
    build: String,
    target: String,
    to: BTreeSet<usize>,
    /// Bytes acknowledged per target machine.
    sent: BTreeMap<usize, u64>,
}

/// A paired machine's build on its way through this window to machines on
/// that machine's system, which this window's own build cannot run on.
#[derive(Debug)]
pub(super) struct Fetching {
    from: usize,
    to: BTreeSet<usize>,
    file: Vec<u8>,
    total: Option<u64>,
    sha256: Option<String>,
}

/// True when this window can send its own build to `m`: another machine
/// on the same system and processor, running an older build, which takes
/// builds this way and has none waiting.
fn sendable(m: &Machine) -> bool {
    let (Some(conn), Some(info)) = (&m.conn, &m.info) else {
        return false;
    };
    let older = matches!(
        (info.built_s, termada_proto::built_s()),
        (Some(theirs), Some(ours)) if theirs < ours
    );
    m.target.is_remote()
        && m.ready.is_none()
        && !switching(m)
        && conn.server.minor >= INSTALL_MINOR
        && info.target.as_deref() == Some(termada_proto::target().as_str())
        && info.build.as_deref() != Some(BUILD)
        && older
}

/// The machine whose newer build `at` can take through this window, when
/// this window's own build is not one it can run.
fn relay_source(machines: &[Machine], at: usize) -> Option<usize> {
    let m = &machines[at];
    let (conn, info) = (m.conn.as_ref()?, m.info.as_ref()?);
    let takes = m.target.is_remote()
        && m.ready.is_none()
        && !switching(m)
        && conn.server.minor >= INSTALL_MINOR
        && !sendable(m);
    if !takes {
        return None;
    }
    let theirs = info.built_s?;
    machines
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != at)
        .filter_map(|(i, source)| {
            let (source_conn, source_info) = (source.conn.as_ref()?, source.info.as_ref()?);
            let built = source_info.built_s?;
            (source_conn.server.minor >= RELAY_MINOR
                && source.ready.is_none()
                && !switching(source)
                && source_info.target == info.target
                && source_info.build != info.build
                && built > theirs)
                .then_some((built, i))
        })
        .max()
        .map(|(_, i)| i)
}

/// A build just switched to, for the status line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Updated {
    /// The machines that switched while this window ran, by name; none
    /// when this window itself started on the new build.
    machines: Vec<String>,
    build: String,
    since: Instant,
}

impl Updated {
    /// This window started again on its new build.
    pub(super) fn here() -> Self {
        Self {
            machines: Vec::new(),
            build: BUILD.to_owned(),
            since: Instant::now(),
        }
    }
}

impl App {
    /// After a reconnect: notes that the window should start again when its
    /// binary was replaced since it started and it has a view to come back
    /// on.
    pub(super) fn check_binary(&mut self) {
        let returns = self.shown.as_ref().is_some_and(|shown| !shown.forget);
        if self.restart.is_none()
            && returns
            && let Some(binary) = &self.binary
            && binary.replaced()
        {
            self.restart = Some(binary.path().to_owned());
        }
    }

    /// True when the window should end now to start again: a restart is
    /// due and nothing half done (a prompt, a menu, copy mode) would be
    /// lost, or nothing has been pressed for [`RESTART_IDLE`], so one left
    /// open on a window nobody is at does not keep it on the old build.
    pub(super) fn restart_now(&self) -> bool {
        let nothing_open =
            self.view.prompt.is_none() && self.view.overlay.is_none() && self.view.copy.is_none();
        self.restart.is_some() && (nothing_open || self.last_input.elapsed() >= RESTART_IDLE)
    }
}

impl App {
    /// Asks each connected machine that can answer whether a newer build
    /// is installed there, at most every [`CHECK_EVERY`].
    pub(super) fn check_updates(&mut self) {
        for index in 0..self.machines.len() {
            let machine = &mut self.machines[index];
            if machine
                .updating
                .is_some_and(|at| at.elapsed() >= UPDATE_LIMIT)
            {
                machine.updating = None;
                let name = machine.name().to_owned();
                self.view.message = Some(format!(
                    "Update on {name} timed out — check daemon.log or run termada upgrade"
                ));
            }
            let answers = machine.conn.is_some();
            let due = machine
                .update_checked
                .is_none_or(|at| at.elapsed() >= CHECK_EVERY);
            if answers && due {
                machine.update_checked = Some(Instant::now());
                self.run_job_on(index, Job::UpdateCheck, JobFor::UpdateCheck);
            }
        }
    }

    /// Notes what machine `at` said about a newer build.
    pub(super) fn update_checked(&mut self, at: usize, result: Result<JobDone, String>) {
        let machine = &mut self.machines[at];
        (machine.ready, machine.released) = match result {
            Ok(JobDone::Installed {
                ready,
                build,
                released,
            }) => (ready.then_some(build), released),
            _ => (None, None),
        };
    }

    /// Asks each machine with a newer build ready to switch to it, this
    /// window's own machine last: its restart ends this window, which starts
    /// again from the new build.
    pub(super) fn update(&mut self) {
        let mut ready: Vec<usize> = (0..self.machines.len())
            .filter(|&i| {
                let m = &self.machines[i];
                m.conn.is_some() && m.ready.is_some() && !switching(m)
            })
            .collect();
        let send: Vec<usize> = (0..self.machines.len())
            .filter(|&i| sendable(&self.machines[i]) && !self.sending_to(i))
            .collect();
        if !send.is_empty() {
            self.send_build(send);
        } else if self.sending.is_none() && self.fetching.is_none() {
            self.fetch_build();
        }
        if ready.is_empty() && self.sending.is_none() && self.fetching.is_none() {
            match self.view.update.as_ref().map(|n| (n.stage, n.text.clone())) {
                Some((UpdateStage::Differs, text)) => self.view.tell(text),
                Some(_) => {}
                None => {
                    self.view.toast =
                        Some((format!("Termada {BUILD} is up to date"), super::now_ms()));
                }
            }
            return;
        }
        ready.sort_by_key(|&i| !self.machines[i].target.is_remote());
        for index in ready {
            self.run_job_on(index, Job::Update, JobFor::Update);
        }
    }

    /// True while this window's build is going to machine `at`.
    fn sending_to(&self, at: usize) -> bool {
        self.sending.as_ref().is_some_and(|s| s.to.contains(&at))
    }

    /// Starts sending this window's build to machines `to`, a piece at a
    /// time; each switches to it once it has all of it.
    fn send_build(&mut self, to: Vec<usize>) {
        if self.sending.is_none() {
            let read = self
                .binary
                .as_ref()
                .filter(|b| !b.replaced())
                .ok_or_else(|| "this window's build was replaced; it starts again first".to_owned())
                .and_then(|b| std::fs::read(b.path()).map_err(|e| e.to_string()));
            match read {
                Ok(file) => {
                    self.sending = Some(Sending {
                        sha256: termada_support::sign::sha256_hex(&file),
                        file: Arc::new(file),
                        build: BUILD.to_owned(),
                        target: termada_proto::target(),
                        to: BTreeSet::new(),
                        sent: BTreeMap::new(),
                    });
                }
                Err(why) => {
                    self.view.message = Some(format!("Cannot send Termada {BUILD}: {why}"));
                    return;
                }
            }
        }
        for at in to {
            if let Some(sending) = self.sending.as_mut() {
                sending.to.insert(at);
            }
            self.send_piece(at, 0);
        }
    }

    /// Starts copying a paired machine's build for the machines it can
    /// update and this window's own build cannot.
    fn fetch_build(&mut self) {
        let count = self.machines.len();
        let Some(from) = (0..count).find_map(|i| relay_source(&self.machines, i)) else {
            return;
        };
        let to = (0..count)
            .filter(|&i| relay_source(&self.machines, i) == Some(from))
            .collect();
        self.fetching = Some(Fetching {
            from,
            to,
            file: Vec::new(),
            total: None,
            sha256: None,
        });
        self.run_job_on(from, Job::ReadBuild { offset: 0 }, JobFor::BuildPiece);
    }

    /// A piece of a paired machine's build arrived: the next is asked for,
    /// or the whole file goes on to the machines waiting for it.
    pub(super) fn build_piece(&mut self, result: Result<JobDone, String>) {
        let Some(mut fetching) = self.fetching.take() else {
            return;
        };
        let from = fetching.from;
        let name = self.machines[from].name().to_owned();
        let total = match result {
            Ok(JobDone::BuildPiece {
                total,
                sha256,
                bytes,
            }) if !bytes.is_empty() => {
                fetching.file.extend(bytes);
                fetching.total = Some(total);
                fetching.sha256 = fetching.sha256.or(sha256);
                total
            }
            Ok(other) => {
                self.view.message = Some(format!("Cannot copy {name}'s build: {other:?}"));
                return;
            }
            Err(why) => {
                self.view.message = Some(format!("Cannot copy {name}'s build: {why}"));
                return;
            }
        };
        let have = fetching.file.len() as u64;
        if have < total {
            self.fetching = Some(fetching);
            self.run_job_on(from, Job::ReadBuild { offset: have }, JobFor::BuildPiece);
            return;
        }
        let sha256 = termada_support::sign::sha256_hex(&fetching.file);
        if have != total || fetching.sha256.as_deref() != Some(sha256.as_str()) {
            self.view.message = Some(format!("{name}'s build changed on the way; try again"));
            return;
        }
        let Some((build, target)) = self.machines[from]
            .info
            .as_ref()
            .and_then(|i| Some((i.build.clone()?, i.target.clone()?)))
        else {
            return;
        };
        let to = fetching.to;
        self.sending = Some(Sending {
            file: Arc::new(fetching.file),
            sha256,
            build,
            target,
            to: to.clone(),
            sent: BTreeMap::new(),
        });
        for at in to {
            self.send_piece(at, 0);
        }
    }

    /// Machine `at` is gone: no build waits on it or goes to it.
    pub(super) fn build_lost(&mut self, at: usize) {
        if self.fetching.as_ref().is_some_and(|f| f.from == at) {
            self.fetching = None;
        }
        if let Some(fetching) = self.fetching.as_mut() {
            fetching.to.remove(&at);
            if fetching.to.is_empty() {
                self.fetching = None;
            }
        }
        if let Some(sending) = self.sending.as_mut() {
            sending.to.remove(&at);
            sending.sent.remove(&at);
            if sending.to.is_empty() {
                self.sending = None;
            }
        }
    }

    /// Sends machine `at` the piece of this window's build from `offset`.
    fn send_piece(&mut self, at: usize, offset: u64) {
        let Some(sending) = self.sending.as_ref() else {
            return;
        };
        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(sending.file.len());
        let end = start.saturating_add(BUILD_PIECE).min(sending.file.len());
        let part = InstallPart {
            target: sending.target.clone(),
            total: sending.file.len() as u64,
            sha256: sending.sha256.clone(),
            offset,
            bytes: sending.file[start..end].to_vec(),
        };
        self.run_job_on(
            at,
            Job::InstallPart(part),
            JobFor::InstallPart { end: end as u64 },
        );
    }

    /// Machine `at` took the piece ending at `end`: the next goes, or once
    /// it installed the whole build, it switches to it.
    pub(super) fn piece_sent(&mut self, at: usize, end: u64, result: Result<JobDone, String>) {
        let next = match result {
            Ok(JobDone::Ran) => {
                if let Some(sending) = self.sending.as_mut() {
                    sending.sent.insert(at, end);
                }
                self.send_piece(at, end);
                return;
            }
            Ok(JobDone::Installed {
                ready: true, build, ..
            }) => {
                self.machines[at].ready = Some(build);
                Ok(())
            }
            Ok(other) => Err(format!("it answered {other:?}")),
            Err(why) => Err(why),
        };
        let sent_build = self
            .sending
            .as_ref()
            .map_or_else(|| BUILD.to_owned(), |s| s.build.clone());
        if let Some(sending) = self.sending.as_mut() {
            sending.to.remove(&at);
            sending.sent.remove(&at);
            if sending.to.is_empty() {
                self.sending = None;
            }
        }
        match next {
            Ok(()) => self.run_job_on(at, Job::Update, JobFor::Update),
            Err(why) => {
                let name = self.machines[at].name().to_owned();
                self.view.message =
                    Some(format!("Cannot send Termada {sent_build} to {name}: {why}"));
            }
        }
    }

    /// Notes that machine `at` began switching builds, or why it did not.
    pub(super) fn update_started(&mut self, at: usize, result: Result<JobDone, String>) {
        match result {
            Ok(_) => self.machines[at].updating = Some(Instant::now()),
            Err(why) => {
                let name = self.machines[at].name().to_owned();
                self.view.message = Some(format!("Cannot update {name}: {why}"));
            }
        }
    }

    /// Machine `at`, which was switching builds, is back on `build`.
    pub(super) fn update_done(&mut self, at: usize, build: String) {
        let name = self.machines[at].name().to_owned();
        let mut machines = match self.updated.take() {
            Some(done) if done.build == build && !done.machines.is_empty() => done.machines,
            _ => Vec::new(),
        };
        if !machines.contains(&name) {
            machines.push(name);
        }
        self.updated = Some(Updated {
            machines,
            build,
            since: Instant::now(),
        });
    }

    /// True while machine `m` is away because of an update: it is switching
    /// builds, or this window just started on a new build and `m` has not
    /// come back yet. Its trouble does not show meanwhile.
    pub(super) fn coming_back(&self, m: &Machine) -> bool {
        let fresh = self
            .updated
            .as_ref()
            .is_some_and(|u| u.machines.is_empty() && u.since.elapsed() < UPDATE_LIMIT);
        switching(m) || (fresh && m.conn.is_none() && m.info.is_none())
    }

    /// The status line's word on builds: machines switching, a switch just
    /// done, a build ready, or machines that run a different protocol than
    /// this window.
    pub(super) fn update_notice(&self) -> Option<UpdateNotice> {
        let several = self.machines.len() > 1;
        let names = |shown: Vec<&Machine>| and_list(shown.iter().map(|m| m.name()).collect());
        let one_build = |machines: &[&Machine]| {
            let mut builds: Vec<Option<&String>> = machines
                .iter()
                .map(|m| m.ready.as_ref().and_then(Option::as_ref))
                .collect();
            builds.dedup();
            match builds.as_slice() {
                [Some(build)] => Some((*build).clone()),
                _ => None,
            }
        };
        if let Some(fetching) = &self.fetching {
            let waiting = fetching.to.iter().map(|&i| &self.machines[i]).collect();
            let progress = fetching
                .total
                .map(|total| format!(" {}", format_progress(fetching.file.len() as u64, total)))
                .unwrap_or_default();
            return Some(UpdateNotice {
                stage: UpdateStage::Updating,
                text: format!(
                    "Copying {}'s build for {}…{progress}",
                    self.machines[fetching.from].name(),
                    names(waiting)
                ),
            });
        }
        if let Some(sending) = &self.sending {
            let going = sending.to.iter().map(|&i| &self.machines[i]).collect();
            let total = sending.file.len() as u64 * sending.to.len().max(1) as u64;
            let done: u64 = sending
                .to
                .iter()
                .map(|i| sending.sent.get(i).copied().unwrap_or(0))
                .sum();
            let progress = format_progress(done, total);
            return Some(UpdateNotice {
                stage: UpdateStage::Updating,
                text: format!(
                    "Sending Termada {} to {}… {progress}",
                    sending.build,
                    names(going)
                ),
            });
        }
        let switching_now: Vec<&Machine> = self.machines.iter().filter(|m| switching(m)).collect();
        if !switching_now.is_empty() {
            let elapsed = switching_now
                .iter()
                .filter_map(|m| m.updating.map(|at| at.elapsed().as_secs()))
                .max()
                .unwrap_or(0);
            let secs = if elapsed > 0 {
                format!(" {elapsed}s")
            } else {
                String::new()
            };
            let text = match (several, one_build(&switching_now)) {
                (true, Some(b)) => {
                    format!("Updating {} to Termada {b}…{secs}", names(switching_now))
                }
                (true, None) => format!("Updating {}…{secs}", names(switching_now)),
                (false, Some(b)) => format!("Updating Termada to {b}…{secs}"),
                (false, None) => format!("Updating Termada…{secs}"),
            };
            return Some(UpdateNotice {
                stage: UpdateStage::Updating,
                text,
            });
        }
        if let Some(done) = self
            .updated
            .as_ref()
            .filter(|u| u.since.elapsed() < UPDATED_FOR)
        {
            let text = if done.machines.is_empty() {
                format!("Updated to Termada {}", done.build)
            } else {
                let who: Vec<&str> = done.machines.iter().map(String::as_str).collect();
                format!("Updated {} to Termada {}", and_list(who), done.build)
            };
            return Some(UpdateNotice {
                stage: UpdateStage::Updated,
                text,
            });
        }
        let offered: Vec<(&Machine, &str)> = (0..self.machines.len())
            .filter_map(|i| {
                let m = &self.machines[i];
                if sendable(m) {
                    return Some((m, BUILD));
                }
                let source = &self.machines[relay_source(&self.machines, i)?];
                Some((m, source.info.as_ref()?.build.as_deref()?))
            })
            .collect();
        if !offered.is_empty() {
            let mut builds: Vec<&str> = offered.iter().map(|(_, b)| *b).collect();
            builds.sort_unstable();
            builds.dedup();
            let what = match builds.as_slice() {
                [one] => format!("Termada {one}"),
                _ => "A newer Termada".into(),
            };
            let who = offered.iter().map(|(m, _)| *m).collect();
            return Some(UpdateNotice {
                stage: UpdateStage::Available,
                text: format!("{what} is available for {}", names(who)),
            });
        }
        let ready: Vec<&Machine> = self
            .machines
            .iter()
            .filter(|m| m.conn.is_some() && m.ready.is_some())
            .collect();
        if !ready.is_empty() {
            let what = one_build(&ready)
                .map(|b| format!("Termada {b}"))
                .unwrap_or_else(|| "A newer Termada".into());
            let on = if several {
                format!(" for {}", names(ready))
            } else {
                String::new()
            };
            return Some(UpdateNotice {
                stage: UpdateStage::Available,
                text: format!("{what} is available{on}"),
            });
        }
        let differ: Vec<String> = self
            .machines
            .iter()
            .filter_map(|m| {
                let minor = m.conn.as_ref()?.server.minor;
                let build = m.info.as_ref().and_then(|i| i.build.as_deref());
                let name = m.name();
                match minor.cmp(&PROTOCOL_MINOR) {
                    Ordering::Greater => {
                        let theirs = build.unwrap_or("a newer build");
                        Some(format!(
                            "{name} runs Termada {theirs}, newer than this window's {BUILD} · Install {theirs} here to update"
                        ))
                    }
                    Ordering::Less => {
                        let theirs = build.map(|b| format!(" ({b})")).unwrap_or_default();
                        Some(format!(
                            "{name} runs an older Termada{theirs} · Install {BUILD} there to update"
                        ))
                    }
                    Ordering::Equal => None,
                }
            })
            .collect();
        if !differ.is_empty() {
            return Some(UpdateNotice {
                stage: UpdateStage::Differs,
                text: differ.join("; "),
            });
        }
        let out: Vec<&Machine> = self
            .machines
            .iter()
            .filter(|m| m.conn.is_some() && m.released.is_some())
            .collect();
        let mut versions: Vec<&str> = out.iter().filter_map(|m| m.released.as_deref()).collect();
        versions.sort_unstable();
        versions.dedup();
        let version = match versions.as_slice() {
            [] => return None,
            [one] => format!("Termada {one}"),
            _ => "A newer Termada".into(),
        };
        let on = if several {
            format!(" for {}", names(out))
        } else {
            String::new()
        };
        Some(UpdateNotice {
            stage: UpdateStage::Differs,
            text: format!("{version} is out{on} · Run termada update to install it"),
        })
    }
}

/// Formats a byte transfer as `16 / 42 MB (38%)`.
fn format_progress(done: u64, total: u64) -> String {
    if total == 0 {
        return String::new();
    }
    const MB: u64 = 1024 * 1024;
    let pct = done.saturating_mul(100).min(total.saturating_mul(100)) / total;
    if total >= MB {
        let done_mb = done / MB;
        let total_mb = total.div_ceil(MB);
        format!("{done_mb} / {total_mb} MB ({pct}%)")
    } else {
        format!("{pct}%")
    }
}

/// True while `machine` switches builds and has not been away too long.
pub(super) fn switching(machine: &Machine) -> bool {
    machine
        .updating
        .is_some_and(|at| at.elapsed() < UPDATE_LIMIT)
}

/// `a`, `a and b`, `a, b and c`.
fn and_list(names: Vec<&str>) -> String {
    match names.split_last() {
        None => String::new(),
        Some((last, [])) => (*last).to_owned(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conn::{Conn, LinkMachine, Target};
    use termada_proto::MachineInfo;

    fn paired(name: &str, minor: u16, build: &str, built_s: i64) -> Machine {
        let mut machine = Machine::new(Target::Link(LinkMachine {
            name: name.to_owned(),
            fingerprint: name.to_owned(),
            addresses: Vec::new(),
            identity: "/home/me/link".into(),
            ssh: None,
        }));
        machine.conn = Some(Conn::speaking(minor));
        machine.info = Some(MachineInfo {
            id: name.to_owned(),
            name: name.to_owned(),
            home: None,
            projects: None,
            shell: None,
            build: Some(build.to_owned()),
            built_s: Some(built_s),
            target: Some("another-system".to_owned()),
        });
        machine
    }

    /// Regression: a window on another system offered no update for an
    /// older machine, although a paired machine had a build it could run.
    #[test]
    fn an_older_machine_takes_a_paired_machines_build_through_the_window() {
        let machines = [
            paired("new", RELAY_MINOR, "bbbbbbb", 200),
            paired("old", INSTALL_MINOR, "aaaaaaa", 100),
        ];
        assert_eq!(relay_source(&machines, 1), Some(0));
        assert_eq!(relay_source(&machines, 0), None);
    }

    #[test]
    fn format_progress_formats_mb_and_percent() {
        assert_eq!(
            format_progress(16 * 1024 * 1024, 42 * 1024 * 1024),
            "16 / 42 MB (38%)"
        );
        assert_eq!(format_progress(512, 1024), "50%");
        assert_eq!(format_progress(0, 0), "");
    }
}
