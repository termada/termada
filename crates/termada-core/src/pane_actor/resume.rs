//! The command a pane's program reported to resume with (OSC 7577): kept
//! while its process runs on this pane's terminal, and forgotten once that
//! process ends on its own.

use std::time::{Duration, Instant};

use termada_agents::ProcessStart;
use termada_agents::process::live_own_user;

use super::{Actor, PaneFiles, Start};
use crate::program_resume::{self, Ask, Kept, Record, Verdict};

/// How often a running record's owner is looked for.
pub(super) const OWNER_EVERY: Duration = Duration::from_secs(1);
/// How long an owner may be gone before its record goes: one that ends as
/// the machine shuts down still counts as running.
const OWNER_GRACE: Duration = Duration::from_secs(2);

/// A pane's token and record, and the record's owner.
pub(super) struct Resume {
    files: PaneFiles,
    kept: Kept,
    /// The pane's first process, whose terminal an owner runs on.
    child_pid: u32,
    /// The owner, and the time its last accepted report gave.
    owner: Option<(ProcessStart, u64)>,
    /// When the owner was first seen gone.
    gone_at: Option<Instant>,
    /// When the owner was last looked for.
    pub(super) checked_at: Instant,
}

impl Resume {
    /// The pane's kept token and record, when it has a token. A program
    /// that outlived a daemon keeps its record while its owner still runs.
    pub(super) fn load(files: &PaneFiles, child_pid: u32, start: Start) -> Option<Self> {
        let mut resume = Self {
            files: files.clone(),
            kept: program_resume::read(&files.resume)?,
            child_pid,
            owner: None,
            gone_at: None,
            checked_at: Instant::now(),
        };
        if start == Start::Recovered && resume.kept.record.is_some() {
            resume.owner = resume
                .kept
                .record
                .as_ref()
                .and_then(|r| termada_agents::process_start(r.pid))
                .filter(|&p| live_own_user(child_pid, p).is_some())
                .map(|p| (p, 0));
            if resume.owner.is_none() {
                resume.forget();
            }
        }
        Some(resume)
    }

    /// True while a record's owner is watched.
    pub(super) fn watching(&self) -> bool {
        self.owner.is_some()
    }

    /// Takes one report, as the protocol says.
    fn take(&mut self, body: &[u8], now_s: u64) {
        let (pid, time, ask) = match program_resume::verify(body, &self.kept.token, now_s) {
            Verdict::Ignored => return,
            Verdict::Rejected { pid } => return self.forget_owner(pid),
            Verdict::Report { pid, time, ask } => (pid, time, ask),
        };
        let owner = termada_agents::process_start(pid)
            .and_then(|p| Some((p, live_own_user(self.child_pid, p)?)));
        let Some((owner, uid)) = owner else {
            return self.forget_owner(Some(pid));
        };
        if self
            .owner
            .is_some_and(|(o, last)| o == owner && time < last)
        {
            return;
        }
        match ask {
            Ask::Resume { argv, cwd } => {
                let record = Record {
                    argv,
                    cwd,
                    pid,
                    uid,
                };
                self.owner = Some((owner, time));
                self.gone_at = None;
                if self.kept.record.as_ref() != Some(&record) {
                    self.kept.record = Some(record);
                    self.save();
                }
            }
            Ask::Clear => self.forget_owner(Some(pid)),
        }
    }

    /// Forgets the record when `pid` owns it.
    fn forget_owner(&mut self, pid: Option<u32>) {
        if pid.is_some() && self.kept.record.as_ref().map(|r| r.pid) == pid {
            self.forget();
        }
    }

    fn forget(&mut self) {
        self.kept.record = None;
        self.owner = None;
        self.gone_at = None;
        self.save();
    }

    fn save(&self) {
        let path = &self.files.resume;
        if let Err(e) = program_resume::write(path, &self.kept) {
            tracing::warn!(path = %path.display(), error = %e, "program resume not kept");
        }
    }

    /// Forgets the record once its owner has been gone a while.
    fn watch(&mut self) {
        let Some((owner, _)) = self.owner else {
            return;
        };
        if self.checked_at.elapsed() < OWNER_EVERY {
            return;
        }
        self.checked_at = Instant::now();
        if termada_agents::process_start(owner.pid) == Some(owner) {
            self.gone_at = None;
        } else if self.gone_at.get_or_insert(self.checked_at).elapsed() >= OWNER_GRACE {
            self.forget();
        }
    }

    /// Deletes the pane's files: the pane was closed on purpose.
    pub(super) fn remove(self, pane: termada_proto::PaneId) {
        super::remove_kept(pane, &self.files.resume, "program resume");
        super::remove_kept(pane, &self.files.run, "program resume command");
    }
}

impl Actor {
    /// Takes the program's OSC 7577 reports.
    pub(super) fn take_resume_reports(&mut self) {
        let reports = self.osc.take_resume_reports();
        let (Some(resume), None) = (self.resume.as_mut(), self.exit) else {
            return;
        };
        let now_s = program_resume::now_s();
        for body in reports {
            resume.take(&body, now_s);
        }
    }

    /// Forgets a record whose owner ended while the pane's program runs on.
    /// Once the pane's program has ended too, the pane is closing or the
    /// machine shutting down, and the record stays.
    pub(super) fn watch_resume_owner(&mut self) {
        if let (Some(resume), None) = (self.resume.as_mut(), self.exit) {
            resume.watch();
        }
    }
}
