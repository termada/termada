//! New chat's machine work: finding machines to add, listing and making
//! folders on the machine picked, opening projects and clones there with
//! the agent, and pairing with a new machine, which joins this window at
//! once.

use std::path::PathBuf;

use termada_proto::{
    ClientMsg, Command, CommandId, Job, JobDone, Query, SESSIONS_MINOR, SessionFilter,
};

use super::{App, JobFor};
use crate::conn::{AppEvent, Target};
use crate::control::{self, After, NewChatJob, QueryFor};
use crate::machines::Machine;
use crate::new_chat;
use crate::view::{FolderList, KnownMachine, MachineState};

/// The first protocol minor whose daemons list and make folders.
const FOLDERS_MINOR: u16 = 2;

/// The conversations asked of each machine for Recent; several are often
/// in one folder.
const RECENT_ASKED: u32 = 100;

impl App {
    /// Does what New chat asked.
    pub(super) fn new_chat(&mut self, job: NewChatJob) {
        match job {
            NewChatJob::FindMachines => {
                // Machines paired since the window opened, from the command
                // line or another window, join it first.
                if let Err(why) = self.join_paired() {
                    self.view.message = Some(why);
                }
                // Away from the screen: `tailscale` can be slow to answer.
                let tx = self.tx.clone();
                let started = std::thread::Builder::new()
                    .name("find-machines".into())
                    .spawn(move || {
                        let ssh_hosts = std::env::var_os("HOME")
                            .map(|home| PathBuf::from(home).join(".ssh/config"))
                            .and_then(|file| std::fs::read_to_string(file).ok())
                            .map(|text| new_chat::ssh_hosts(&text))
                            .unwrap_or_default();
                        // No tailnet, or no Tailscale: only the ssh hosts.
                        let peers = termada_link::tailnet::peers().unwrap_or_default();
                        let _ = tx.send(AppEvent::MachinesFound { ssh_hosts, peers });
                    });
                if let Err(e) = started {
                    self.view.message = Some(format!("cannot look for machines to add: {e}"));
                }
            }
            NewChatJob::Folders { machine, dir } => {
                if let Some(at) = self.lists_folders(&machine) {
                    let job = Job::Folders {
                        dir: PathBuf::from(&dir),
                    };
                    self.run_job_on(at, job, JobFor::Folders { machine, dir });
                }
            }
            NewChatJob::Start {
                machine,
                path,
                argv,
                label,
            } => {
                let Some(at) = self.machine_named(&machine) else {
                    self.view.message = Some(format!("{machine} is not shown here"));
                    return;
                };
                if self.lists_folders(&machine).is_some() {
                    let job = Job::MakeFolder {
                        path: PathBuf::from(path),
                    };
                    self.run_job_on(at, job, JobFor::Start { argv, label });
                    return;
                }
                // An older Termada there opens folders that exist.
                let home = self.machines[at].info.as_ref().and_then(|i| i.home.clone());
                match new_chat::expand(&path, home.as_deref()) {
                    Some(cwd) => self.command_on(
                        at,
                        Command::WorkspaceNew { label, cwd, argv },
                        After::Reveal,
                    ),
                    None => {
                        self.view.message =
                            Some(format!("{machine} has not said where its home folder is"));
                    }
                }
            }
            NewChatJob::Clone {
                machine,
                url,
                dest,
                argv,
            } => match self.machine_named(&machine) {
                Some(at) => {
                    let what = JobFor::Clone {
                        url: url.clone(),
                        argv,
                    };
                    self.run_job_on(at, Job::Clone { url, dest }, what);
                }
                None => self.view.message = Some(format!("{machine} is not shown here")),
            },
            NewChatJob::Recent => self.ask_recent(),
            NewChatJob::Tools { machine } => self.ask_tools(&machine),
            NewChatJob::Install {
                machine,
                agent,
                then,
            } => self.install_agent(&machine, agent, then),
            NewChatJob::Update { machine, agent } => self.update_agent(&machine, agent),
            NewChatJob::NewProject {
                machine,
                path,
                argv,
                label,
            } => {
                let Some(at) = self.machine_named(&machine) else {
                    self.view.message = Some(format!("{machine} is not shown here"));
                    return;
                };
                let minor = self.machines[at].conn.as_ref().map(|c| c.server.minor);
                if minor.is_none_or(|minor| minor < termada_proto::NEW_PROJECT_MINOR) {
                    self.view.message = Some(format!(
                        "update Termada on {machine} to make new projects there"
                    ));
                    return;
                }
                let job = Job::NewProject {
                    path: PathBuf::from(path),
                };
                self.run_job_on(at, job, JobFor::Start { argv, label });
            }
            NewChatJob::AddSsh(host) => self.add_machine(vec!["add".into(), host]),
            NewChatJob::Pair(code) => self.add_machine(vec!["pair".into(), code]),
        }
    }

    /// Asks every machine whose Termada lists conversations which ones its
    /// agents had lately.
    fn ask_recent(&mut self) {
        let asked: Vec<(usize, String)> = self
            .machines
            .iter()
            .enumerate()
            .filter(|(_, m)| {
                m.conn
                    .as_ref()
                    .is_some_and(|c| c.server.minor >= SESSIONS_MINOR)
            })
            .map(|(at, m)| (at, m.name().to_owned()))
            .collect();
        for (at, machine) in asked {
            let id = CommandId::new();
            self.queries.insert(id, QueryFor::Recent { machine });
            let query = Query::Sessions(SessionFilter {
                limit: RECENT_ASKED,
                ..SessionFilter::default()
            });
            self.send_to(at, &ClientMsg::Query { id, query });
        }
    }

    /// Machine `name`'s index, when this window shows it.
    fn machine_named(&self, name: &str) -> Option<usize> {
        self.machines.iter().position(|m| m.name() == name)
    }

    /// Machine `name`'s index, when it is connected and its Termada lists
    /// and makes folders.
    fn lists_folders(&self, name: &str) -> Option<usize> {
        let at = self.machine_named(name)?;
        let minor = self.machines[at].conn.as_ref()?.server.minor;
        (minor >= FOLDERS_MINOR).then_some(at)
    }

    /// A New chat job finished on machine `at`.
    pub(super) fn new_chat_done(
        &mut self,
        at: usize,
        what: JobFor,
        result: Result<JobDone, String>,
    ) {
        match (what, result) {
            (
                JobFor::Folders { machine, dir },
                Ok(JobDone::Folders {
                    names,
                    missing,
                    repos,
                    unreadable,
                    ..
                }),
            ) => control::folders_listed(
                &mut self.view,
                FolderList {
                    machine,
                    dir,
                    names,
                    missing,
                    repos,
                    unreadable,
                },
            ),
            (
                JobFor::Start { argv, label },
                Ok(JobDone::Open {
                    path,
                    label: named,
                    copied,
                }),
            ) => {
                if copied > 0 {
                    self.view.tell(termada_review::git::copied_note(copied));
                }
                self.command_on(
                    at,
                    Command::WorkspaceNew {
                        label: label.or(named),
                        cwd: path,
                        argv,
                    },
                    After::Reveal,
                );
            }
            (JobFor::Clone { argv, .. }, Ok(done)) => {
                self.new_chat_done(at, JobFor::Start { argv, label: None }, Ok(done));
            }
            (JobFor::Clone { url, .. }, Err(why)) => {
                let machine = self.machines[at].name().to_owned();
                let effects = control::clone_failed(&mut self.view, &machine, &url, why);
                self.run_effects(effects);
            }
            (JobFor::Folders { .. }, _) => {}
            (_, Err(why)) => self.view.message = Some(why),
            (_, Ok(_)) => {}
        }
    }

    /// Runs `termada machine <args>` to pair with a machine, away from the
    /// screen; [`Self::machine_added`] takes the outcome.
    fn add_machine(&mut self, args: Vec<String>) {
        let bin = self.endpoint.bin.clone();
        let tx = self.tx.clone();
        let started = std::thread::Builder::new()
            .name("pair".into())
            .spawn(move || {
                let outcome = std::process::Command::new(bin)
                    .arg("machine")
                    .args(&args)
                    .stdin(std::process::Stdio::null())
                    .output()
                    .map_err(|e| format!("cannot run termada: {e}"))
                    .and_then(|out| {
                        if out.status.success() {
                            return Ok(());
                        }
                        let said = String::from_utf8_lossy(&out.stderr);
                        let why = said
                            .lines()
                            .rev()
                            .find(|l| !l.trim().is_empty())
                            .unwrap_or("pairing failed")
                            .trim_start_matches("Error: ")
                            .to_owned();
                        Err(why)
                    });
                let _ = tx.send(AppEvent::MachineAdded(outcome));
            });
        if let Err(e) = started {
            control::machine_added(&mut self.view, Err(format!("cannot start pairing: {e}")));
        }
    }

    /// Pairing finished: each machine paired from here that this window
    /// does not show yet joins it and is reached.
    pub(super) fn machine_added(&mut self, outcome: Result<(), String>) {
        let added = outcome.and_then(|()| self.join_paired());
        control::machine_added(&mut self.view, added);
    }

    /// Each machine paired from here that this window does not show yet
    /// joins it and is reached; says the last one's name.
    fn join_paired(&mut self) -> Result<Option<String>, String> {
        let paired = self.endpoint.paired().map_err(|e| e.to_string())?;
        let mut added = None;
        for machine in paired {
            let shown = self.machines.iter().any(|m| match &m.target {
                Target::Link(l) => l.fingerprint == machine.fingerprint,
                _ => false,
            });
            if !shown {
                added = Some(machine.name.clone());
                self.machines.push(Machine::new(Target::Link(machine)));
                self.reach(self.machines.len() - 1);
            }
        }
        if added.is_some() {
            self.refresh_known_machines();
        }
        Ok(added)
    }

    /// Tells the view which machines it shows, for New chat.
    pub(super) fn refresh_known_machines(&mut self) {
        self.view.can_add_machines = matches!(
            self.machines.first().map(|m| &m.target),
            Some(Target::Local)
        );
        self.view.machines = self
            .machines
            .iter()
            .map(|m| KnownMachine {
                name: m.name().to_owned(),
                state: match (&m.conn, m.target.is_remote()) {
                    (Some(_), false) => MachineState::Online,
                    (None, false) => MachineState::Connecting,
                    _ => super::machine_state(m),
                },
                home: m.info.as_ref().and_then(|i| i.home.clone()),
                projects: m.info.as_ref().and_then(|i| i.projects.clone()),
                folders: m
                    .conn
                    .as_ref()
                    .is_some_and(|c| c.server.minor >= FOLDERS_MINOR),
                addresses: match &m.target {
                    Target::Link(l) => l.addresses.iter().map(|a| a.ip()).collect(),
                    _ => Vec::new(),
                },
            })
            .collect();
    }
}
