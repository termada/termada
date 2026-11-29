//! Offering to connect agents. Each machine is asked which of its agents
//! `termada connect` would connect or bring up to date: on reaching it,
//! when an agent it has not seen starts there, and every few minutes. The
//! bell offers them once; Connect all connects them there, and Not now
//! stops offering them on that machine.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use termada_proto::{Job, JobDone};

use super::{App, JobFor, now_ms};
use crate::machines::Machine;
use crate::view::{ConnectOffer, OfferKind};

/// How often each machine is asked again with no new agent there.
const CHECK_EVERY: Duration = Duration::from_secs(300);

/// The agents running on `machine`.
fn running(machine: &Machine) -> BTreeSet<String> {
    let model = &machine.model;
    model
        .panes
        .values()
        .filter_map(|pane| model.sessions.get(&pane.session)?.agent.clone())
        .collect()
}

impl App {
    /// Asks each connected machine that can answer which agents to offer,
    /// when it is due; a machine not connected offers none.
    pub(super) fn check_offers(&mut self) {
        for index in 0..self.machines.len() {
            let machine = &mut self.machines[index];
            if machine.conn.is_none() {
                let name = machine.name().to_owned();
                self.view.offers.retain(|o| o.machine != name);
                continue;
            }
            let agents = running(machine);
            let due = machine
                .offer_checked
                .is_none_or(|at| at.elapsed() >= CHECK_EVERY)
                || !agents.is_subset(&machine.offer_agents);
            if due {
                machine.offer_checked = Some(Instant::now());
                machine.offer_agents = agents;
                self.run_job_on(index, Job::Unconnected, JobFor::Offers);
            }
        }
    }

    /// Shows what machine `at` offers, keeping when it was first offered.
    pub(super) fn offers_found(&mut self, at: usize, result: Result<JobDone, String>) {
        let Ok(JobDone::Unconnected(agents)) = result else {
            return;
        };
        let machine = self.machines[at].name().to_owned();
        let since_ms = self
            .view
            .offers
            .iter()
            .find(|o| o.machine == machine && o.what == OfferKind::Connect)
            .map_or_else(now_ms, |o| o.since_ms);
        self.view
            .offers
            .retain(|o| o.machine != machine || o.what != OfferKind::Connect);
        if !agents.is_empty() {
            self.view.offers.push(ConnectOffer {
                what: OfferKind::Connect,
                machine,
                agents,
                since_ms,
                connecting: false,
            });
        }
    }

    /// Connects every agent offered on `machine`.
    pub(super) fn connect_offered(&mut self, machine: &str) {
        let Some(index) = self.machines.iter().position(|m| m.name() == machine) else {
            return;
        };
        let Some(offer) = self
            .view
            .offers
            .iter_mut()
            .find(|o| o.machine == machine && o.what == OfferKind::Connect)
        else {
            return;
        };
        if offer.connecting {
            return;
        }
        offer.connecting = true;
        let agents = offer.agents.iter().map(|a| a.agent.clone()).collect();
        self.run_job_on(index, Job::Connect { agents }, JobFor::Connect);
    }

    /// Says how connecting went on machine `at`, then asks it again.
    pub(super) fn connected(&mut self, at: usize, result: Result<JobDone, String>) {
        match result {
            Ok(JobDone::Notice(text)) => self.view.tell(text),
            Ok(_) => {}
            Err(why) => self.view.message = Some(why),
        }
        let machine = self.machines[at].name().to_owned();
        if let Some(offer) = self
            .view
            .offers
            .iter_mut()
            .find(|o| o.machine == machine && o.what == OfferKind::Connect)
        {
            offer.connecting = false;
        }
        self.machines[at].offer_checked = Some(Instant::now());
        self.run_job_on(at, Job::Unconnected, JobFor::Offers);
    }

    /// Stops offering the agents offered on `machine`.
    pub(super) fn not_now(&mut self, machine: &str) {
        let Some(index) = self.machines.iter().position(|m| m.name() == machine) else {
            return;
        };
        let Some(at) = self
            .view
            .offers
            .iter()
            .position(|o| o.machine == machine && o.what == OfferKind::Connect)
        else {
            return;
        };
        let offer = self.view.offers.remove(at);
        let agents = offer.agents.into_iter().map(|a| a.agent).collect();
        self.run_job_on(index, Job::NotNow { agents }, JobFor::NotNow);
    }

    /// Shows what machine `at` still offers after Not now, or why it could
    /// not stop offering.
    pub(super) fn declined(&mut self, at: usize, result: Result<JobDone, String>) {
        match result {
            Err(why) => self.view.message = Some(why),
            done => self.offers_found(at, done),
        }
    }
}
