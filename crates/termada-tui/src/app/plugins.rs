//! The Plugins page's Browse: the focused machine searches GitHub, so
//! what it lists is what installs there.

use termada_proto::{Job, JobDone};

use super::{App, JobFor};
use crate::control;

/// The first protocol minor whose daemons search for plugins.
const BROWSE_MINOR: u16 = 21;

impl App {
    /// Asks the focused machine for the plugins on GitHub.
    pub(super) fn browse_plugins(&mut self) {
        let at = self.focused_machine();
        let machine = &self.machines[at];
        let answers = machine
            .conn
            .as_ref()
            .is_some_and(|conn| conn.server.minor >= BROWSE_MINOR);
        if answers {
            self.run_job_on(at, Job::PluginListings, JobFor::PluginListings);
        } else {
            let why = format!(
                "{} runs an older Termada; update it to browse plugins",
                machine.name()
            );
            control::browsed(&mut self.view, Err(why));
        }
    }

    /// Shows what Browse found.
    pub(super) fn plugins_found(&mut self, result: Result<JobDone, String>) {
        let found = match result {
            Ok(JobDone::PluginListings(found)) => Ok(found),
            Ok(_) => Err("the machine gave an answer Browse cannot show".to_owned()),
            Err(why) => Err(why),
        };
        control::browsed(&mut self.view, found);
    }
}
