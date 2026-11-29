//! The agents each machine has, and keeping them current. Each machine is
//! asked which agents Termada can install or update there, with the newest
//! versions on offer, on reaching it and every six hours; New chat asks
//! again without the newest versions when it opens. The bell offers the
//! updates once per version; Update all runs them there, and Not now
//! stops offering those versions on that machine.

use std::time::{Duration, Instant};

use termada_proto::{Job, JobDone, Unconnected};

use super::{App, JobFor, now_ms};
use crate::control::Effect;
use crate::view::{ConnectOffer, OfferKind};

/// The first protocol minor whose daemons install and update agents.
const TOOLS_MINOR: u16 = 4;
/// How often each machine is asked what is on offer.
const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);

impl App {
    /// Machine `at`'s index when it is connected and can answer.
    fn tools_reach(&self, at: usize) -> bool {
        self.machines[at]
            .conn
            .as_ref()
            .is_some_and(|conn| conn.server.minor >= TOOLS_MINOR)
    }

    /// Asks each machine that can answer what is on offer, when it is due.
    pub(super) fn check_tools(&mut self) {
        for at in 0..self.machines.len() {
            let due = self.machines[at]
                .tools_checked
                .is_none_or(|checked| checked.elapsed() >= CHECK_EVERY);
            if due && self.tools_reach(at) {
                self.machines[at].tools_checked = Some(Instant::now());
                self.run_job_on(
                    at,
                    Job::Tools { latest: true },
                    JobFor::Tools { latest: true },
                );
            }
        }
    }

    /// Asks machine `name` which agents it has, for New chat.
    pub(super) fn ask_tools(&mut self, name: &str) {
        if let Some(at) = self.machines.iter().position(|m| m.name() == name)
            && self.tools_reach(at)
        {
            self.run_job_on(
                at,
                Job::Tools { latest: false },
                JobFor::Tools { latest: false },
            );
        }
    }

    /// Keeps what machine `at` said of its agents; an answer without the
    /// newest versions keeps those it gave before.
    pub(super) fn tools_found(&mut self, at: usize, latest: bool, result: Result<JobDone, String>) {
        let Ok(JobDone::Tools(mut tools)) = result else {
            return;
        };
        let machine = self.machines[at].name().to_owned();
        if !latest && let Some(before) = self.view.tools.get(&machine) {
            for tool in &mut tools {
                tool.latest = before
                    .iter()
                    .find(|b| b.agent == tool.agent)
                    .and_then(|b| b.latest.clone());
            }
        }
        self.view.tools.insert(machine, tools);
        self.offer_updates(at);
    }

    /// Offers on the bell the updates machine `at` has that the user has
    /// not said not now to.
    fn offer_updates(&mut self, at: usize) {
        let machine = self.machines[at].name().to_owned();
        let declined = &self.machines[at].declined;
        let agents: Vec<Unconnected> = self
            .view
            .tools
            .get(&machine)
            .into_iter()
            .flatten()
            .filter(|t| t.behind())
            .filter(|t| {
                let latest = t.latest.clone().unwrap_or_default();
                !declined.contains(&(t.agent.clone(), latest))
            })
            .map(|t| Unconnected {
                agent: t.agent.clone(),
                name: t.name.clone(),
                outdated: true,
            })
            .collect();
        let is_it = |o: &ConnectOffer| o.machine == machine && o.what == OfferKind::Update;
        let before = self.view.offers.iter().find(|o| is_it(o));
        if before.is_some_and(|o| o.connecting) {
            return;
        }
        let since_ms = before.map_or_else(now_ms, |o| o.since_ms);
        self.view.offers.retain(|o| !is_it(o));
        if !agents.is_empty() {
            self.view.offers.push(ConnectOffer {
                what: OfferKind::Update,
                machine,
                agents,
                since_ms,
                connecting: false,
            });
        }
    }

    /// Updates every agent the bell offers to update on `machine`.
    pub(super) fn update_agents(&mut self, machine: &str) {
        let Some(at) = self.machines.iter().position(|m| m.name() == machine) else {
            return;
        };
        let Some(offer) = self
            .view
            .offers
            .iter_mut()
            .find(|o| o.machine == machine && o.what == OfferKind::Update)
        else {
            return;
        };
        if offer.connecting {
            return;
        }
        offer.connecting = true;
        let agents = offer.agents.iter().map(|a| a.agent.clone()).collect();
        self.view.tell(format!("Updating agents on {machine}…"));
        self.run_job_on(at, Job::ToolUpdate { agents }, JobFor::ToolUpdate);
    }

    /// Says how updating went on machine `at`, then asks it again.
    pub(super) fn agents_updated(&mut self, at: usize, result: Result<JobDone, String>) {
        match result {
            Ok(JobDone::Notice(text)) => self.view.tell(text),
            Ok(_) => {}
            Err(why) => self.view.message = Some(why),
        }
        let machine = self.machines[at].name().to_owned();
        self.view
            .offers
            .retain(|o| o.machine != machine || o.what != OfferKind::Update);
        self.machines[at].tools_checked = None;
        self.check_tools();
    }

    /// Stops offering the versions the bell offers on `machine`.
    pub(super) fn not_now_updates(&mut self, machine: &str) {
        let Some(at) = self.machines.iter().position(|m| m.name() == machine) else {
            return;
        };
        let Some(i) = self
            .view
            .offers
            .iter()
            .position(|o| o.machine == machine && o.what == OfferKind::Update)
        else {
            return;
        };
        let offer = self.view.offers.remove(i);
        let tools = self.view.tools.get(machine);
        for agent in offer.agents {
            let latest = tools
                .and_then(|tools| tools.iter().find(|t| t.agent == agent.agent))
                .and_then(|t| t.latest.clone())
                .unwrap_or_default();
            self.machines[at].declined.insert((agent.agent, latest));
        }
    }

    /// Installs `agent` on `machine` for New chat, then does `then`.
    pub(super) fn install_agent(&mut self, machine: &str, agent: String, then: Vec<Effect>) {
        match self.machines.iter().position(|m| m.name() == machine) {
            Some(at) if self.tools_reach(at) => {
                let job = Job::ToolInstall {
                    agent: agent.clone(),
                };
                self.run_job_on(at, job, JobFor::ToolInstall { agent, then });
            }
            Some(_) => {
                self.view.message = Some(format!(
                    "the Termada on {machine} is too old to install agents"
                ));
            }
            None => self.view.message = Some(format!("{machine} is not shown here")),
        }
    }

    /// An install of `agent` for New chat finished on machine `at`: the
    /// chat starts, or New chat keeps why it failed.
    pub(super) fn tool_installed(
        &mut self,
        at: usize,
        agent: &str,
        then: Vec<Effect>,
        result: Result<JobDone, String>,
    ) {
        let machine = self.machines[at].name().to_owned();
        let key = (machine.clone(), agent.to_owned());
        match result {
            Ok(done) => {
                self.view.install_failed.remove(&key);
                if let JobDone::Notice(text) = done {
                    self.view.tell(text);
                }
                self.run_effects(then);
            }
            Err(why) => {
                self.view.install_failed.insert(key, why.clone());
                self.view.message = Some(why);
            }
        }
        self.ask_tools(&machine);
    }

    /// Updates `agent` on `machine` the way it was installed.
    pub(super) fn update_agent(&mut self, machine: &str, agent: String) {
        match self.machines.iter().position(|m| m.name() == machine) {
            Some(at) if self.tools_reach(at) => {
                let job = Job::ToolUpdate {
                    agents: vec![agent],
                };
                self.run_job_on(at, job, JobFor::ToolUpdate);
            }
            Some(_) => {
                self.view.message = Some(format!(
                    "the Termada on {machine} is too old to update agents"
                ));
            }
            None => self.view.message = Some(format!("{machine} is not shown here")),
        }
    }
}
