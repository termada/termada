//! `[ui] tab_bar_right`'s machine values: the host name, the time, and
//! command output come from the machine whose tab shows, asked once a
//! second while any entry needs one, so a window reaching another machine
//! shows that machine's.

use std::time::{Duration, Instant};

use termada_config::TabBarEntry;
use termada_proto::{Job, StatusItem};

use super::{App, JobFor};

/// The first protocol minor whose daemons answer for the tab row.
const STATUS_MINOR: u16 = 8;
/// How often the machine is asked.
const ASK_EVERY: Duration = Duration::from_secs(1);

impl App {
    /// Asks the shown tab's machine for the tab row's values, when due.
    pub(super) fn ask_status(&mut self) {
        let items: Vec<StatusItem> = self
            .view
            .config
            .config
            .ui
            .tab_bar_right
            .iter()
            .filter_map(|e| match e {
                TabBarEntry::Machine(item) => Some(item.clone()),
                _ => None,
            })
            .collect();
        let due = self.status_asked.is_none_or(|at| at.elapsed() >= ASK_EVERY);
        let Some(pane) = self.view.focused().filter(|_| due && !items.is_empty()) else {
            return;
        };
        let Some(at) = crate::machines::of_pane(&self.machines, pane) else {
            return;
        };
        let answers = self.machines[at]
            .conn
            .as_ref()
            .is_some_and(|conn| conn.server.minor >= STATUS_MINOR);
        if !answers {
            self.view.tab_status = None;
            return;
        }
        self.status_asked = Some(Instant::now());
        let mut env = vec![("TERMADA_PANE_ID".to_owned(), pane.to_string())];
        env.extend(
            self.view
                .workspace
                .map(|w| ("TERMADA_WORKSPACE_ID".to_owned(), w.to_string())),
        );
        let job = Job::Status {
            items: items.clone(),
            env,
            cwd: Some(crate::control::focused_cwd(&self.view)),
        };
        self.run_job_on(at, job, JobFor::Status(items));
    }
}
