//! The program ending, and telling the daemon once.

use super::*;

impl Actor {
    pub(super) fn on_exit(&mut self, code: Option<i32>, reason: ExitReason) {
        if self.exited_at.is_some() {
            return;
        }
        self.exit = code.or(Some(-1));
        self.exited_at = Some(Instant::now());
        self.detector = None;
        self.dirty = true;
        self.save();
        if !self.closing {
            let _ = self.facts.send(Fact::Events(vec![Event::PaneExited {
                pane: self.pane,
                code,
                reason,
            }]));
        }
    }

    /// Lets the keeper go once the program's last output is read.
    pub(super) fn maybe_ack_exit(&mut self) {
        let Some(at) = self.exited_at else {
            return;
        };
        if self.link.is_some() && (self.master.is_none() || at.elapsed() >= EXIT_DRAIN) {
            self.ack_now();
        }
    }

    pub(super) fn ack_now(&mut self) {
        if let Some(link) = self.link.take() {
            let _ = link.ack_exit();
        }
    }

    /// `Ok` when the pane's shell is alone in front, else what is.
    pub(super) fn shell_in_front(&self) -> Result<(), String> {
        let child = self
            .detector
            .as_ref()
            .map(Detector::child_pid)
            .ok_or_else(|| "its program is not running".to_owned())?;
        let job = crate::detection::front_group(self.master_fd, child)
            .and_then(|pgid| termada_agents::foreground_job(child, pgid));
        match job {
            Some(job) if termada_agents::shell_in_front(child, &job) => Ok(()),
            Some(job) => Err(job
                .leader()
                .or(job.processes.first())
                .map_or_else(|| "a program".to_owned(), |p| p.name.clone())),
            None => Err("no shell".to_owned()),
        }
    }
}
