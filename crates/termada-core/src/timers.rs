//! The daemon's timers: each sends the core a fact on its schedule until
//! the core is gone. They run whatever recovery found.

use std::time::Duration;

use crate::pane_actor::{Fact, Facts};

/// How often old events and checkpoints are pruned.
const PRUNE_EVERY: Duration = Duration::from_secs(24 * 3600);
/// How often silent working agents are looked for.
const QUIET_EVERY: Duration = Duration::from_secs(30);

/// Starts every timer.
pub fn start(facts: &Facts) {
    prune_daily(facts.clone());
    sweep_hourly(facts.clone());
    quiet_every(facts.clone());
}

/// Prunes old events and checkpoints now and then once a day, until the
/// core is gone.
fn prune_daily(facts: Facts) {
    tokio::spawn(async move {
        let mut every = tokio::time::interval(PRUNE_EVERY);
        loop {
            every.tick().await;
            if facts.send(Fact::Prune).is_err() {
                return;
            }
        }
    });
}

/// Runs the archive sweep every hour, until the core is gone; the first
/// tick is skipped, since startup sweeps already.
fn sweep_hourly(facts: Facts) {
    tokio::spawn(async move {
        let mut every = tokio::time::interval(crate::sweep::SWEEP_EVERY);
        every.tick().await;
        loop {
            every.tick().await;
            if facts.send(Fact::Sweep { auto: true }).is_err() {
                return;
            }
        }
    });
}

/// Looks for working agents gone silent every [`QUIET_EVERY`], until the
/// core is gone.
fn quiet_every(facts: Facts) {
    tokio::spawn(async move {
        let mut every = tokio::time::interval(QUIET_EVERY);
        loop {
            every.tick().await;
            if facts.send(Fact::QuietSweep).is_err() {
                return;
            }
        }
    });
}
