//! Carries out what an action asked for: jobs, editors and storage.

use super::*;

const CHECKS_UNAVAILABLE: &str =
    "that machine's Termada is not connected or too old to show checks; reconnect or update it";

impl App {
    /// The machine of `pane`, when it can show and rerun checks.
    fn checks_machine(&self, pane: PaneId) -> Option<usize> {
        crate::machines::of_pane(&self.machines, pane)
            .filter(|&at| self.supports_minor(at, termada_proto::PR_CHECKS_MINOR))
    }

    fn supports_minor(&self, at: usize, minor: u16) -> bool {
        self.machines
            .get(at)
            .and_then(|m| m.conn.as_ref())
            .is_some_and(|c| c.server.minor >= minor)
    }

    pub(super) fn run_effects(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Command(command, after) => {
                    if let Command::SessionRemovePr { pane, .. } = &command
                        && let Some(at) = crate::machines::of_pane(&self.machines, *pane)
                        && !self.supports_minor(at, termada_proto::PR_PREVIEW_MINOR)
                    {
                        self.view.message = Some(
                            "that machine's Termada is too old to remove tracked pull requests; \
                             update it"
                                .into(),
                        );
                        continue;
                    }
                    if let Command::SessionGroup { session, .. } = &command
                        && let Some(at) = self
                            .view
                            .model
                            .sessions
                            .get(session)
                            .and_then(|s| crate::machines::of_pane(&self.machines, s.pane))
                        && !self.supports_minor(at, termada_proto::GROUP_MINOR)
                    {
                        self.view
                            .tell("Reconnect or update that machine to group its chats.");
                        continue;
                    }
                    self.command(command, after);
                }
                Effect::Forward(input) => self.forward_or_paste(input),
                Effect::Quit => self.quit = true,
                Effect::Forget => {
                    self.quit = true;
                    if let Some(shown) = &mut self.shown {
                        shown.forget = true;
                    }
                }
                Effect::ReloadConfig => self.load_config(true),
                Effect::Update => self.update(),
                Effect::NextLayout => self.next_layout(),
                Effect::ResetLayout => self.choose_layout(termada_config::BUILT_IN_LAYOUT),
                Effect::NextStackView => self.next_stack_view(),
                Effect::SaveLayoutChoice => self.save_layout_choice(),
                Effect::TryMachine(index) => self.try_now(index, true),
                Effect::Connect(machine, OfferKind::Connect) => self.connect_offered(&machine),
                Effect::NotNow(machine, OfferKind::Connect) => self.not_now(&machine),
                Effect::Connect(machine, OfferKind::Update) => self.update_agents(&machine),
                Effect::NotNow(machine, OfferKind::Update) => self.not_now_updates(&machine),
                Effect::Triage(pane) => self.triage(pane),
                Effect::HandOff(pane, agent) => self.hand_off(pane, agent),
                Effect::PluginAction(run) => self.plugin_action(run),
                Effect::ConfigChanged => self.load_config(false),
                Effect::ReloadOnChange(on) => self.set_reload_on_change(on),
                Effect::MouseCapture => self.apply_mouse_capture(),
                Effect::Query(query, what) => {
                    if let termada_proto::Query::PrChecks { pane, .. } = query
                        && self.checks_machine(pane).is_none()
                    {
                        let effects = control::on_query(
                            &mut self.view,
                            what,
                            Err(termada_proto::CommandError::Invalid {
                                reason: CHECKS_UNAVAILABLE.into(),
                            }),
                        );
                        self.run_effects(effects);
                        continue;
                    }
                    if let termada_proto::Query::PullRequestDiff { pane, ref url } = query
                        && let Some(at) = crate::machines::of_pane(&self.machines, pane)
                        && !self.supports_minor(at, termada_proto::PR_PREVIEW_MINOR)
                    {
                        let effects = control::on_query(
                            &mut self.view,
                            QueryFor::PullRequestDiff {
                                pane,
                                url: url.clone(),
                            },
                            Err(termada_proto::CommandError::Invalid {
                                reason: "that machine's Termada is too old for PR diffs; update it"
                                    .into(),
                            }),
                        );
                        self.run_effects(effects);
                        continue;
                    }
                    let id = CommandId::new();
                    if what.newest_only() {
                        self.queries.retain(|_, asked| *asked != what);
                    }
                    self.queries.insert(id, what);
                    self.send(&ClientMsg::Query { id, query });
                }
                Effect::Clipboard(text) => self.copy(&text),
                Effect::Input(pane, input) => self.input(pane, input),
                Effect::Scroll(pane, lines) => self.send(&ClientMsg::Scroll { pane, lines }),
                Effect::Spawn(spec) => self.run_job(
                    Job::Spawn {
                        cwd: spec.cwd,
                        command: spec.command,
                        env: spec.env,
                    },
                    JobFor::Command(spec.label),
                ),
                Effect::EditScrollback { pane, text } => self.run_job(
                    Job::SaveText { pane, text },
                    JobFor::Edit {
                        pane,
                        line: None,
                        after: After::RevealZoomed,
                    },
                ),
                Effect::Open(uri) => self.open_locally(&uri),
                Effect::OpenLink { pane, url } => self.open_link(pane, &url),
                Effect::OpenPort { pane, port } => self.open_port(pane, port),
                Effect::OpenPath { pane, path, line } => self.run_job(
                    Job::ResolveFile { pane, path },
                    JobFor::Edit {
                        pane,
                        line,
                        after: After::Reveal,
                    },
                ),
                Effect::EditConfig(path) => self.edit_config(&path),
                Effect::SaveSettings(changes) => self.save_settings(&changes),
                Effect::Worktree(job) => self.worktree(job),
                Effect::Storage(job) => self.storage(job),
                Effect::BrowsePlugins => self.browse_plugins(),
                Effect::Briefing => self.gather_briefing(),
                Effect::BriefingSeen => self.briefing_seen(),
                Effect::SearchText { query, workspace } => self.search(query, workspace),
                Effect::NewChat(job) => self.new_chat(job),
                Effect::PrMerge {
                    pane,
                    url,
                    method,
                    auto,
                    expected_head_oid,
                } => {
                    if let Some(at) = crate::machines::of_pane(&self.machines, pane) {
                        if !self.supports_minor(at, termada_proto::PR_PREVIEW_MINOR) {
                            let effects = control::pr_merge_done(
                                &mut self.view,
                                pane,
                                url,
                                Err("that machine's Termada is too old for PR merge; update it"
                                    .into()),
                            );
                            self.run_effects(effects);
                            continue;
                        }
                        self.run_job_on(
                            at,
                            Job::PrMerge {
                                pane,
                                url: url.clone(),
                                method,
                                auto,
                                expected_head_oid,
                            },
                            JobFor::PrAction { pane, url },
                        );
                    }
                }
                Effect::PrRerun { pane, target } => {
                    let url = target.url.clone();
                    if let Some(at) = self.checks_machine(pane) {
                        self.run_job_on(
                            at,
                            Job::PrRerun { pane, target },
                            JobFor::PrAction { pane, url },
                        );
                    } else {
                        let effects = control::pr_merge_done(
                            &mut self.view,
                            pane,
                            url,
                            Err(CHECKS_UNAVAILABLE.into()),
                        );
                        self.run_effects(effects);
                    }
                }
                Effect::PrAction { pane, url, action } => {
                    if let Some(at) = crate::machines::of_pane(&self.machines, pane) {
                        if !self.supports_minor(at, termada_proto::PR_PREVIEW_MINOR) {
                            let effects = control::pr_merge_done(
                                &mut self.view,
                                pane,
                                url,
                                Err(
                                    "that machine's Termada is too old for PR actions; update it"
                                        .into(),
                                ),
                            );
                            self.run_effects(effects);
                            continue;
                        }
                        self.run_job_on(
                            at,
                            Job::PrAction {
                                pane,
                                url: url.clone(),
                                action,
                            },
                            JobFor::PrAction { pane, url },
                        );
                    }
                }
                Effect::PromptAnswer {
                    machine,
                    id,
                    answer,
                } => self.send_to(machine, &ClientMsg::PromptAnswer { id, answer }),
            }
        }
    }

    /// Asks the machine for a new worktree, opened with what runs there,
    /// or to remove one.
    pub(super) fn worktree(&mut self, job: WorktreeJob) {
        match job {
            WorktreeJob::New {
                workspace,
                branch,
                argv,
            } => self.run_job(
                Job::WorktreeNew { workspace, branch },
                JobFor::Start { argv, label: None },
            ),
            WorktreeJob::Remove { workspace, force } => {
                self.run_job(Job::WorktreeRemove { workspace, force }, JobFor::Show);
            }
        }
    }

    /// Sends machine work to the daemon and remembers what to do with the
    /// answer.
    pub(super) fn run_job(&mut self, job: Job, what: JobFor) {
        let id = CommandId::new();
        let msg = ClientMsg::Run { id, job };
        if let Some(at) = self.route(&msg) {
            self.jobs.insert(id, (at, what));
            self.send_to(at, &msg);
        }
    }

    /// Sends machine work to machine `at` and remembers what to do with
    /// the answer.
    pub(super) fn run_job_on(&mut self, at: usize, job: Job, what: JobFor) {
        let id = CommandId::new();
        self.jobs.insert(id, (at, what));
        self.send_to(at, &ClientMsg::Run { id, job });
    }

    /// Runs a plugin action on the machine of the pane it names, else the
    /// focused machine; why it could not start shows as the API says it.
    pub(super) fn plugin_action(&mut self, run: termada_proto::plugin::ActionRun) {
        let at = run
            .pane
            .and_then(|p| crate::machines::of_pane(&self.machines, p))
            .unwrap_or_else(|| self.focused_machine());
        self.run_job_on(at, Job::PluginAction(run), JobFor::Show);
    }

    /// Starts triage beside `pane` on its machine, when that machine's
    /// Termada can.
    pub(super) fn triage(&mut self, pane: PaneId) {
        let Some(at) = crate::machines::of_pane(&self.machines, pane) else {
            return;
        };
        self.run_job_on(at, Job::Triage { pane }, JobFor::Show);
    }

    /// Hands the chat in `pane` to `agent`, when its machine's Termada can.
    fn hand_off(&mut self, pane: PaneId, agent: termada_agents::AgentId) {
        let Some(at) = crate::machines::of_pane(&self.machines, pane)
            .filter(|&at| self.supports_minor(at, termada_proto::HANDOFF_JOB_MINOR))
        else {
            self.view.message =
                Some("Reconnect or update that machine to hand its chats off".into());
            return;
        };
        let agent = agent.as_str().to_owned();
        self.run_job_on(
            at,
            Job::Handoff { pane, agent },
            JobFor::HandOff { from: pane },
        );
    }

    /// Acts on work machine `at` finished.
    pub(super) fn job_done(&mut self, at: usize, what: JobFor, result: Result<JobDone, String>) {
        match what {
            what @ (JobFor::Folders { .. } | JobFor::Start { .. } | JobFor::Clone { .. }) => {
                return self.new_chat_done(at, what, result);
            }
            JobFor::Paste { pane } => return self.pasted(pane, result),
            JobFor::UpdateCheck => return self.update_checked(at, result),
            JobFor::Status(items) => {
                self.view.tab_status = match result {
                    Ok(JobDone::Status(values)) => Some((items, values)),
                    _ => None,
                };
                return;
            }
            JobFor::Update => return self.update_started(at, result),
            JobFor::InstallPart { end } => return self.piece_sent(at, end, result),
            JobFor::BuildPiece => return self.build_piece(result),
            JobFor::Offers => return self.offers_found(at, result),
            JobFor::Connect => return self.connected(at, result),
            JobFor::NotNow => return self.declined(at, result),
            JobFor::Tools { latest } => return self.tools_found(at, latest, result),
            JobFor::ToolInstall { agent, then } => {
                return self.tool_installed(at, &agent, then, result);
            }
            JobFor::ToolUpdate => return self.agents_updated(at, result),
            JobFor::PluginListings => return self.plugins_found(result),
            JobFor::PrAction { pane, url } => {
                let res = match result {
                    Ok(JobDone::Notice(msg)) => Ok(msg),
                    Ok(_) => Ok("completed pull request action".to_owned()),
                    Err(e) => Err(e),
                };
                let effects = control::pr_merge_done(&mut self.view, pane, url, res);
                self.run_effects(effects);
                return;
            }
            _ => {}
        }
        match (what, result) {
            (JobFor::Command(label), Err(why)) => {
                self.view.message = Some(format!("custom command \"{label}\" {why}"));
            }
            (_, Err(why)) => self.view.message = Some(why),
            (_, Ok(JobDone::Open { path, label, .. })) => self.command_on(
                at,
                Command::WorkspaceNew {
                    label,
                    cwd: path,
                    argv: vec![],
                },
                After::Reveal,
            ),
            (JobFor::HandOff { from }, Ok(JobDone::Handed(to))) => {
                if self.view.focused() == Some(from) {
                    self.view.reveal(to);
                }
                self.view
                    .tell("It is reading the chat. The old one settles once it takes over");
            }
            (_, Ok(JobDone::Notice(text))) => self.view.tell(text),
            (JobFor::Edit { pane, line, after }, Ok(JobDone::File(file))) => {
                let effect = control::edit_file(pane, self.editor(), file, line, after);
                self.run_effects(vec![effect]);
            }
            (_, Ok(JobDone::Invited { code, .. })) => {
                self.view.tell(format!("pairing code {code}"));
            }
            (
                _,
                Ok(
                    JobDone::File(_)
                    | JobDone::Handed(_)
                    | JobDone::Ran
                    | JobDone::Rules(_)
                    | JobDone::Installed { .. }
                    | JobDone::BuildPiece { .. }
                    | JobDone::Unconnected(_)
                    | JobDone::Folders { .. }
                    | JobDone::Status(_)
                    | JobDone::Tools(_)
                    | JobDone::PluginListings(_),
                ),
            ) => {}
        }
    }

    /// The editor named for panes: this device's `$VISUAL` or `$EDITOR`
    /// for its own machine; none for another machine, where that editor may
    /// not exist, so the pane's own choice is used.
    pub(super) fn editor(&self) -> Option<String> {
        match self.machines[self.focused_machine()].target {
            Target::Local => editor(),
            Target::Remote(_) | Target::Link(_) => None,
        }
    }

    /// Opens a URL with this device's opener, or copies it to the host
    /// terminal's clipboard via OSC 52 when this client runs over SSH or mosh
    /// where a server-side browser cannot reach the user.
    pub(super) fn open_locally(&mut self, uri: &str) {
        if copy_url_instead_of_opening(|name| std::env::var(name).ok(), running_under_mosh()) {
            clipboard(uri, self.view.term_caps.in_tmux);
            self.view.tell(format!("copied link: {uri}"));
            return;
        }
        let started = std::process::Command::new(OPENER)
            .arg(uri)
            .current_dir(std::env::temp_dir())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        match started {
            // Reaped on its own thread; openers return at once.
            Ok(child) => conn::reap(child),
            Err(e) => {
                clipboard(uri, self.view.term_caps.in_tmux);
                self.view.message = Some(format!("copied link (cannot run {OPENER}: {e})"));
            }
        }
    }

    /// Adds, tests, or removes an archive store on its own thread: a probe
    /// waits on the network, and the screen must not.
    pub(super) fn storage(&mut self, job: StorageJob) {
        // Store keys stay on the machine that uploads; they are never sent
        // over the connection.
        let machine = &self.machines[self.focused_machine()];
        if machine.target.is_remote() {
            self.view.message = Some(format!(
                "archive stores are set up on {0}: run `termada storage add` there",
                machine.name()
            ));
            return;
        }
        let config = match self.own_config() {
            Ok(Some(path)) => path,
            Ok(None) => {
                self.view.message =
                    Some("cannot find the config folder: set HOME or TERMADA_HOME".into());
                return;
            }
            Err(e) => {
                self.view.message = Some(e.to_string());
                return;
            }
        };
        let tx = self.tx.clone();
        let started = std::thread::Builder::new()
            .name("storage".into())
            .spawn(move || {
                let text = |r: Result<(), termada_archive::setup::SetupError>| {
                    r.map_err(|e| e.to_string())
                };
                let done = match job {
                    StorageJob::Add { store, key } => StorageDone::Added {
                        outcome: text(termada_archive::setup::add(&config, &store, key)),
                        name: store.name,
                    },
                    StorageJob::Probe(name) => StorageDone::Probed {
                        outcome: text(termada_archive::setup::probe(&config, &name)),
                        name,
                    },
                    StorageJob::Remove(name) => StorageDone::Removed {
                        outcome: text(termada_archive::setup::remove(&config, &name)),
                        name,
                    },
                };
                let _ = tx.send(AppEvent::StorageDone(done));
            });
        if let Err(e) = started {
            self.view.message = Some(format!("cannot start the store check: {e}"));
        }
    }
}

/// True when opening a URL with this host's `open`/`xdg-open` cannot reach the
/// user's browser (SSH or mosh), so copying via OSC 52 is the right action
/// instead. Local sessions keep running the host opener (including custom
/// `xdg-open` wrappers on headless systems).
fn copy_url_instead_of_opening(var: impl Fn(&str) -> Option<String>, mosh_ancestor: bool) -> bool {
    let present = |name: &str| var(name).is_some_and(|v| !v.is_empty());
    if mosh_ancestor || present("SSH_CONNECTION") || present("SSH_TTY") || present("MOSH") {
        return true;
    }
    var("TERM_PROGRAM").is_some_and(|v| v.to_ascii_lowercase().contains("moshi"))
}

/// True when this process runs beneath `mosh-server` on Linux.
#[cfg(target_os = "linux")]
fn running_under_mosh() -> bool {
    let mut pid = std::process::id();
    for _ in 0..8 {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            break;
        };
        let Some(open) = stat.find('(') else { break };
        let Some(close) = stat.rfind(')') else { break };
        if &stat[open + 1..close] == "mosh-server" {
            return true;
        }
        let Some(ppid) = stat[close + 1..]
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u32>().ok())
        else {
            break;
        };
        if ppid <= 1 || ppid == pid {
            break;
        }
        pid = ppid;
    }
    false
}

#[cfg(target_os = "macos")]
fn running_under_mosh() -> bool {
    let mut pid = std::process::id();
    for _ in 0..8 {
        let Ok(out) = std::process::Command::new("ps")
            .args(["-o", "ppid=,comm=", "-p", &pid.to_string()])
            .output()
        else {
            break;
        };
        if !out.status.success() {
            break;
        }
        let line = String::from_utf8_lossy(&out.stdout);
        let mut parts = line.split_whitespace();
        let Some(ppid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
            break;
        };
        let comm = parts.next().unwrap_or("");
        let name = std::path::Path::new(comm)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(comm);
        if name == "mosh-server" {
            return true;
        }
        if ppid <= 1 || ppid == pid {
            break;
        }
        pid = ppid;
    }
    false
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn running_under_mosh() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::copy_url_instead_of_opening;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    #[test]
    fn url_open_copies_over_ssh_and_mosh_and_launches_locally() {
        assert!(copy_url_instead_of_opening(
            env(&[
                ("SSH_CONNECTION", "1.2.3.4 1234 5.6.7.8 22"),
                ("DISPLAY", ":0")
            ]),
            false,
        ));
        assert!(copy_url_instead_of_opening(env(&[("DISPLAY", ":0")]), true));
        assert!(!copy_url_instead_of_opening(env(&[]), false));
        assert!(!copy_url_instead_of_opening(
            env(&[("WAYLAND_DISPLAY", "wayland-1")]),
            false,
        ));
    }
}
