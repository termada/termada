//! The core: the only writer. Commands and observed facts go through it one at
//! a time, so events reach subscribers in `seq` order, and effects (starting
//! and closing panes, typing) run only after their events are durable.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::store::{Executed, Store};
use termada_proto::scope::ScopeRoot;
use termada_proto::{
    Answer, Checkpoint, Command, CommandError, CommandId, Event, EventEnvelope, ExitReason,
    KeyCode, KeyInput, Pane, PaneId, PaneStatus, ReplyBody, ReportAck, RequestId, RequestStatus,
    SessionId, Size, TurnId,
};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::checkpoints::Job;
use crate::now_ms;
use crate::pane_actor::{Fact, Facts, PaneCmd, PaneHandle};
use crate::panes::{self, Launch, Panes};
use crate::paths::Paths;
use termada_agents::Environment;
use termada_agents::prompts::PromptSpec;

mod archiving;
mod delivery;
mod facts;
mod hooks;
mod launch;
mod turns;

/// The longest an agent about to write waits for its worktree's capture.
const EDIT_WAIT: Duration = Duration::from_secs(3);

/// How many live events a slow subscriber may fall behind before it refills
/// from the store.
const EVENT_BUFFER: usize = 1024;

/// How long a typed answer may take to be confirmed.
pub(crate) const CONFIRM_WAIT: Duration = Duration::from_secs(5);

/// How often the screen is checked while confirming a typed answer.
const CONFIRM_POLL: Duration = Duration::from_millis(100);

/// The pause between pasting comments and pressing Enter, so an agent that
/// is still taking the paste in never reads Enter as part of it.
const ENTER_DELAY: Duration = Duration::from_millis(150);

/// How long an idle agent has to start taking pasted text.
const PASTE_WAIT: Duration = Duration::from_secs(5);

/// How often it is asked meanwhile.
const PASTE_RETRY: Duration = Duration::from_millis(100);

/// How long a restore may take before its command gives up waiting.
const RESTORE_LIMIT: Duration = Duration::from_secs(60);

/// How long the pane's thread may take to check its screen and type.
const TYPE_LIMIT: Duration = Duration::from_secs(2);

type Reply = oneshot::Sender<Result<ReplyBody, CommandError>>;
/// What recording events gives back: the events as written, or why not.
type Recorded = Result<Vec<EventEnvelope>, crate::store::StoreError>;

struct Execute {
    id: CommandId,
    command: Command,
    reply: Reply,
    /// The scopes of the caller that sent it; none for an unscoped one.
    scopes: Vec<ScopeRoot>,
}

/// A handle for sending work to the core. Cheap to clone.
#[derive(Debug, Clone)]
pub struct CoreHandle {
    tx: mpsc::Sender<Execute>,
    events: broadcast::Sender<EventEnvelope>,
}

impl std::fmt::Debug for Execute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Execute")
    }
}

fn stopped() -> CommandError {
    CommandError::Invalid {
        reason: "the daemon is shutting down; retry in a moment".into(),
    }
}

impl CoreHandle {
    /// Runs a command; the reply comes after its events are written.
    pub async fn execute(
        &self,
        id: CommandId,
        command: Command,
    ) -> Result<ReplyBody, CommandError> {
        self.submit(id, command).await.await
    }

    /// Queues a command and returns its reply, to wait for separately.
    /// Commands run in the order they were queued.
    pub async fn submit(
        &self,
        id: CommandId,
        command: Command,
    ) -> impl Future<Output = Result<ReplyBody, CommandError>> + use<> {
        self.submit_within(id, command, Vec::new()).await
    }

    /// [`Self::submit`] for a caller in `scopes`: the command is refused
    /// when it acts outside them, and the panes it opens join them.
    pub async fn submit_within(
        &self,
        id: CommandId,
        command: Command,
        scopes: Vec<ScopeRoot>,
    ) -> impl Future<Output = Result<ReplyBody, CommandError>> + use<> {
        let (reply, rx) = oneshot::channel();
        let queued = self
            .tx
            .send(Execute {
                id,
                command,
                reply,
                scopes,
            })
            .await;
        async move {
            queued.map_err(|_| stopped())?;
            rx.await.map_err(|_| stopped())?
        }
    }

    /// Live events, in `seq` order, from now on.
    pub fn subscribe(&self) -> broadcast::Receiver<EventEnvelope> {
        self.events.subscribe()
    }
}

/// What effects need.
#[derive(Debug, Clone)]
pub struct Runtime {
    /// Where keepers listen.
    pub paths: Arc<Paths>,
    /// The `termada` binary, which keepers run.
    pub bin: PathBuf,
    /// Running panes.
    pub panes: Panes,
    /// The checkpoint worker.
    pub checkpoints: std::sync::mpsc::Sender<Job>,
    /// Pull request verifications and branch discoveries waiting to run off-core.
    pub(crate) pr_verify: mpsc::UnboundedSender<crate::pull_request::PrVerify>,
    /// Environments handed from ending programs to their replacements.
    pub carried: panes::Carried,
    /// Panes whose program Termada is ending to start another.
    pub ending: panes::Ending,
    /// Where Termada turned saving on for agents not saving.
    pub saving: crate::saving::Saving,
}

/// Starts the core task, returning its handle and the task, which ends only
/// if the core fails. `facts` is the sending side of the channel the core
/// reads observed events from; pane threads hold clones of it.
pub fn spawn(
    store: Store,
    runtime: Runtime,
    facts: (Facts, mpsc::UnboundedReceiver<Fact>),
) -> (CoreHandle, tokio::task::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel(256);
    let (checked_tx, checked) = mpsc::unbounded_channel();
    let (events, _) = broadcast::channel(EVENT_BUFFER);
    let handle = CoreHandle {
        tx,
        events: events.clone(),
    };
    let core = Core {
        store,
        events,
        runtime,
        facts_tx: facts.0,
        checked_tx,
        last_report: HashMap::new(),
        last_boundary: HashMap::new(),
        dialogs: HashMap::new(),
        recent_hooks: VecDeque::new(),
        waiters: HashMap::new(),
        delivering: HashSet::new(),
        interrupted: HashSet::new(),
        git_writes: Arc::new(tokio::sync::Mutex::new(())),
        archiving: HashSet::new(),
        uploading: HashSet::new(),
        upload_slot: Arc::new(tokio::sync::Semaphore::new(1)),
        upload_failures: HashMap::new(),
        heard: HashMap::new(),
        kept_awake: HashMap::new(),
        started_ms: crate::now_ms(),
        launched: HashMap::new(),
    };
    let task = tokio::spawn(core.run(rx, checked, facts.1));
    (handle, task)
}

struct Core {
    store: Store,
    events: broadcast::Sender<EventEnvelope>,
    runtime: Runtime,
    facts_tx: Facts,
    /// Commands whose checks passed off the core loop, to run now.
    checked_tx: mpsc::UnboundedSender<Execute>,
    /// The last report `seq` applied from each source in each pane; an equal
    /// or older one is stale. Kept in memory: after a restart any report is
    /// newer.
    last_report: HashMap<(PaneId, String), u64>,
    /// Sender sequence of the last durable turn boundary in each conversation.
    last_boundary: HashMap<(PaneId, String), u64>,
    /// Visible dialogs, with the request the pane was blocked on, if known.
    dialogs: HashMap<PaneId, crate::domain::Dialog>,
    /// Recent command hooks that an earlier hook still in flight must respect.
    recent_hooks: VecDeque<hooks::CommandHook>,
    /// Integrations waiting on a request's connection for its answer.
    waiters: HashMap<RequestId, oneshot::Sender<Option<Answer>>>,
    /// Sessions whose comments are being pasted now.
    delivering: HashSet<SessionId>,
    /// `Interrupt` messages that have already sent `Esc` to their pane;
    /// cleared once those messages deliver or fail so newer interrupts can
    /// always send `Esc` again.
    interrupted: HashSet<termada_proto::MessageId>,
    /// Held while git writes a repository's index for the user.
    git_writes: Arc<tokio::sync::Mutex<()>>,
    /// Sessions whose bundles are being written now.
    archiving: HashSet<SessionId>,
    /// Bundle uploads running or waiting for the slot, as (session, store).
    uploading: HashSet<(SessionId, String)>,
    /// One bundle uploads at a time, so uploads never crowd out the rest.
    upload_slot: Arc<tokio::sync::Semaphore>,
    /// Failed uploads: failures in a row and when to try again.
    upload_failures: HashMap<(SessionId, String), (u32, std::time::Instant)>,
    /// When each pane last wrote output or reported, to within
    /// [`crate::pane_actor::HEARD_EVERY`]; kept in memory for the quiet
    /// marker.
    heard: HashMap<PaneId, i64>,
    /// When an idle agent was last asked to sleep.
    kept_awake: HashMap<PaneId, i64>,
    /// When this daemon started: no session counts as silent from before.
    started_ms: i64,
    /// An agent silent until its first turn, started on a conversation by
    /// `agent start`: that conversation, given to its session if detection
    /// sees it before the wait for a typed agent ends.
    launched: HashMap<PaneId, (String, std::time::Instant)>,
}

impl Core {
    async fn run(
        mut self,
        mut commands: mpsc::Receiver<Execute>,
        mut checked: mpsc::UnboundedReceiver<Execute>,
        mut facts: mpsc::UnboundedReceiver<Fact>,
    ) {
        loop {
            tokio::select! {
                Some(cmd) = commands.recv() => self.execute(cmd).await,
                Some(cmd) = checked.recv() => self.run_command(cmd).await,
                Some(fact) = facts.recv() => self.fact(fact).await,
                else => return,
            }
        }
    }

    async fn execute(
        &mut self,
        Execute {
            id,
            command,
            reply,
            scopes,
        }: Execute,
    ) {
        // An agent is typed only into a shell at its prompt. The pane may
        // take up to `TYPE_LIMIT` to say, so it is asked off the core loop.
        if let Command::AgentStart { pane, agent, .. } = &command {
            let (pane, agent) = (*pane, agent.clone());
            let (store, panes) = (self.store.clone(), self.runtime.panes.clone());
            let checked = self.checked_tx.clone();
            tokio::spawn(async move {
                let ready = match shell_in_front(&store, &panes, pane).await {
                    Ok(()) if crate::tools::found(&agent).await == Some(false) => {
                        Err(CommandError::Invalid {
                            reason: format!(
                                "{agent} is not installed on this machine: its command is not \
                                 on the PATH of your login shell; termada agent install {agent} \
                                 installs it"
                            ),
                        })
                    }
                    ready => ready,
                };
                match ready {
                    Ok(()) => {
                        let _ = checked.send(Execute {
                            id,
                            command,
                            reply,
                            scopes,
                        });
                    }
                    Err(refusal) => {
                        let _ = reply.send(Err(refusal));
                    }
                }
            });
            return;
        }
        // Unverified PR reports (from CLI, API, or MCP) are checked against
        // GitHub off-core so nonexistent URLs never enter the event log.
        if let Command::SessionReportPr { pane, pr } = &command
            && pr.state.is_none()
        {
            let (pane, url, fallback_title) = (*pane, pr.url.clone(), pr.title.clone());
            let checked = self.checked_tx.clone();
            tokio::spawn(async move {
                let verified = tokio::task::spawn_blocking(move || {
                    crate::pull_request::refresh_by_url(
                        &url,
                        std::ffi::OsStr::new("gh"),
                        crate::pull_request::BG_LIMIT,
                    )
                })
                .await
                .map_err(|e| format!("verification task stopped: {e}"))
                .and_then(|r| r);
                match verified {
                    Ok(mut verified) => {
                        if verified.title.is_none() {
                            verified.title = fallback_title;
                        }
                        let _ = checked.send(Execute {
                            id,
                            command: Command::SessionReportPr { pane, pr: verified },
                            reply,
                            scopes,
                        });
                    }
                    Err(why) => {
                        let _ = reply.send(Err(CommandError::Invalid {
                            reason: format!("could not verify pull request: {why}"),
                        }));
                    }
                }
            });
            return;
        }
        self.run_command(Execute {
            id,
            command,
            reply,
            scopes,
        })
        .await;
    }

    async fn run_command(
        &mut self,
        Execute {
            id,
            command,
            reply,
            scopes,
        }: Execute,
    ) {
        let launching = match &command {
            Command::AgentStart {
                pane, agent, args, ..
            } => termada_agents::resume::launched_session(agent, args).map(|id| (*pane, id)),
            _ => None,
        };
        let for_pane = for_pane(&command);
        let restoring = matches!(
            command,
            Command::TurnRestore { .. } | Command::TurnRestoreUndo { .. }
        )
        .then(|| command.clone());
        let staging = matches!(command, Command::GitStage { .. }).then(|| command.clone());
        let stopping = match command {
            Command::ProcessStop { pane, pid } => Some((pane, pid)),
            _ => None,
        };
        let restarting = match command {
            Command::PaneRestart { pane } => Some(pane),
            _ => None,
        };
        let saving = match command {
            Command::SessionSave { pane } => Some(pane),
            _ => None,
        };
        let sleeping = match command {
            Command::PaneSleep { pane } => Some(pane),
            _ => None,
        };
        let splitting = match command {
            Command::AgentSplit { pane, ref thread } => Some((pane, thread.clone())),
            _ => None,
        };
        let carried = match restarting {
            Some(pane) => match self.before_restart(pane).await {
                Ok(env) => env,
                Err(reason) => {
                    let _ = reply.send(Err(CommandError::Invalid {
                        reason: reason.to_owned(),
                    }));
                    return;
                }
            },
            None => None,
        };
        let archiving = matches!(
            command,
            Command::SessionArchive { .. }
                | Command::SessionUnarchive { .. }
                | Command::ArchiveKeyCreate
                | Command::ArchiveKeySaved
                | Command::ArchiveFree { .. }
        )
        .then(|| command.clone());
        let command = if scopes.is_empty() {
            command
        } else {
            Command::Within {
                scopes,
                command: Box::new(command),
            }
        };
        let result = match self.store.execute(id, command).await {
            Ok(Executed {
                reply: result,
                events,
                duplicate,
            }) => {
                let typing = events.iter().find_map(|env| match &env.event {
                    Event::RequestAnswering { id, .. } => Some(*id),
                    _ => None,
                });
                if result.is_ok() && !duplicate {
                    if let Some((pane, id)) = launching {
                        let until = std::time::Instant::now() + crate::detection::RESUME_WAIT;
                        self.launched.insert(pane, (id, until));
                    }
                    self.after_commit(&events).await;
                    if let Some((pane, cmd)) = for_pane {
                        self.runtime.panes.send_or_hold(pane, cmd);
                    }
                }
                self.publish(events);
                // An answer typed into a pane is answered once it is typed.
                if let (Some(request), Ok(_), false) = (typing, &result, duplicate) {
                    self.type_answer(request, result, reply).await;
                    return;
                }
                // A restore is answered once its files are written.
                if let (Some(command), Ok(_), false) = (restoring, &result, duplicate) {
                    self.restore(&command, reply).await;
                    return;
                }
                // Staging is answered once git has run.
                if let (Some(command), Ok(_), false) = (staging, &result, duplicate) {
                    self.stage(command, reply).await;
                    return;
                }
                // Stopping is answered once the signal is sent.
                if let (Some((pane, pid)), Ok(_), false) = (stopping, &result, duplicate) {
                    self.stop_process(pane, pid, reply).await;
                    return;
                }
                if let (Some(pane), Ok(_), false) = (restarting, &result, duplicate) {
                    self.restart(id, pane, carried).await;
                }
                // A split is answered once the agent starts on its copy.
                if let (Some((pane, thread)), Ok(_), false) = (splitting, &result, duplicate) {
                    self.split(id, pane, thread, reply);
                    return;
                }
                // Saving is answered once the agent saves, or cannot.
                if let (Some(pane), Ok(_), false) = (saving, &result, duplicate) {
                    self.save(id, pane, reply);
                    return;
                }
                // Sleep is answered once the agent ended, or must stay.
                if let (Some(pane), Ok(_), false) = (sleeping, &result, duplicate) {
                    self.sleep(id, pane, reply);
                    return;
                }
                // Archive work is answered once its files are written.
                if let (Some(command), Ok(_), false) = (archiving, &result, duplicate) {
                    self.archive(command, reply).await;
                    return;
                }
                result
            }
            Err(e) => {
                tracing::error!(error = %e, "command not saved");
                Err(CommandError::Invalid {
                    reason: format!(
                        "the daemon could not save this change ({e}); run `termada doctor`"
                    ),
                })
            }
        };
        let _ = reply.send(result);
    }

    /// Records an agent's report, unless it is older than one already
    /// recorded, and acknowledges it. An unplaced report goes to the pane
    /// that runs its conversation, and is not recorded when none clearly
    /// does. Returns whether this report started, claimed or ended a turn.
    async fn on_reported(
        &mut self,
        report: Box<termada_proto::PaneReport>,
        ack: oneshot::Sender<ReportAck>,
    ) -> bool {
        let Some(report) = self.place_report(report).await else {
            let _ = ack.send(ReportAck::UnknownPane);
            return false;
        };
        let key = (report.pane, report.source.clone());
        let previous = self.last_report.get(&key).copied();
        if previous.is_some_and(|last| report.seq <= last) {
            let _ = ack.send(ReportAck::Stale);
            return false;
        }
        self.last_report.insert(key.clone(), report.seq);
        self.heard.insert(report.pane, crate::now_ms());
        let pr_verify = match &report.body {
            termada_proto::ReportBody::PrCandidate(candidate) => {
                Some(crate::pull_request::PrVerify::Created {
                    pane: report.pane,
                    candidate: candidate.clone(),
                    reported_ms: crate::now_ms(),
                })
            }
            termada_proto::ReportBody::Pr { url } => termada_proto::TrackedPr::from_url(url, 0)
                .map(|pr| crate::pull_request::PrVerify::Url {
                    pane: report.pane,
                    url: pr.url,
                }),
            _ => None,
        };
        let screen_prompt = self
            .dialogs
            .get(&report.pane)
            .is_some_and(|d| d.request().is_none());
        let (known_tx, known) = std::sync::mpsc::channel();
        let (edits_tx, edits) = std::sync::mpsc::channel();
        let (steer_tx, steer_rx) = std::sync::mpsc::channel();
        let written = self
            .store
            .record_with(move |model, now| {
                let exists = model.panes.contains_key(&report.pane);
                let _ = known_tx.send(exists);
                if !exists {
                    return Vec::new();
                }
                // Any report is a sign of life: it ends a quiet mark.
                let mut events = crate::domain::heard(model, report.pane);
                events.extend(crate::domain::report(model, &report, screen_prompt, now));
                if let Some((text, delivered)) = crate::domain::steer_on_report(model, &report, now)
                {
                    let _ = steer_tx.send(text);
                    events.push(delivered);
                }
                let _ = edits_tx.send(crate::domain::edits(model, &report));
                events
            })
            .await;
        let steer_text = steer_rx.try_recv().ok();
        let answer = match (&written, known.try_recv()) {
            (Err(_), _) => ReportAck::Failed,
            (Ok(_), Ok(false)) => ReportAck::UnknownPane,
            (Ok(written), _) => {
                let opened = written.iter().find_map(|env| match &env.event {
                    Event::RequestOpened { request } => Some(ReportAck::Opened(request.id)),
                    _ => None,
                });
                if let Some(opened) = opened {
                    opened
                } else {
                    let mut parts: Vec<String> = written
                        .iter()
                        .filter_map(|env| match &env.event {
                            Event::SessionNoticeDelivered { text, .. } => Some(text.clone()),
                            _ => None,
                        })
                        .collect();
                    if let Some(text) = steer_text {
                        parts.push(text);
                    }
                    if parts.is_empty() {
                        ReportAck::Recorded
                    } else {
                        ReportAck::Context(parts.join("\n\n"))
                    }
                }
            }
        };
        // A report that was not applied must not make a resend stale,
        // nor leave an entry for a pane that does not exist.
        if !matches!(
            answer,
            ReportAck::Recorded | ReportAck::Opened(_) | ReportAck::Context(_)
        ) {
            match previous {
                Some(seq) => self.last_report.insert(key, seq),
                None => self.last_report.remove(&key),
            };
        } else if let Some(verify) = pr_verify {
            let _ = self.runtime.pr_verify.send(verify);
        }
        let ready = match (written.is_ok(), edits.try_recv()) {
            (true, Ok(Some(edits))) => self.watch_edits(edits, ack, answer),
            _ => Some((ack, answer)),
        };
        if let Some((ack, answer)) = ready {
            let _ = ack.send(answer);
        }
        let boundary = written.as_ref().is_ok_and(|events| {
            events.iter().any(|e| {
                matches!(
                    e.event,
                    Event::TurnStarted { .. }
                        | Event::TurnReported { .. }
                        | Event::TurnEnded { .. }
                )
            })
        });
        self.finish_fact(written).await;
        boundary
    }

    fn publish(&self, written: Vec<EventEnvelope>) {
        for env in written {
            // No subscribers is fine: they replay from the store when they come.
            let _ = self.events.send(env);
        }
    }

    /// Effects of events that are now durable.
    async fn after_commit(&mut self, written: &[EventEnvelope]) {
        self.resume_imported(written).await;
        self.checkpoint_turns(written).await;
        self.discover_branch_prs(written).await;
        if written.iter().any(|env| may_deliver(&env.event)) {
            self.deliver().await;
        }
        // An agent that ended, however it ended, may no longer need saving.
        if written.iter().any(|env| {
            matches!(
                env.event,
                Event::PaneRestarted { .. }
                    | Event::PaneExited { .. }
                    | Event::PaneClosed { .. }
                    | Event::SessionAgentChanged { .. }
            )
        }) {
            self.put_back_saving().await;
        }
        if !self.launched.is_empty()
            && let Ok(model) = self.store.model().await
        {
            self.launched_sessions(written, &model);
        }
        for env in written {
            match &env.event {
                Event::PaneCreated { pane, .. } if pane.status == PaneStatus::Starting => {
                    self.start_pane(pane.id, None).await;
                }
                Event::PaneRestarted { pane, typed, .. } => {
                    self.runtime.ending.clear(*pane);
                    self.start_pane(*pane, typed.clone()).await;
                }
                Event::PaneExited { pane, .. } => {
                    self.dialogs.remove(pane);
                    self.last_boundary.retain(|(p, _), _| p != pane);
                    self.recent_hooks.retain(|entry| entry.pane != *pane);
                    let _ = self.facts_tx.send(Fact::OpenShell {
                        pane: *pane,
                        why: crate::domain::ShellWhy::Quit,
                    });
                }
                // From the pin command.
                Event::PaneSizePinned { pane, size } => {
                    self.runtime.panes.send_or_hold(*pane, PaneCmd::Pin(*size));
                }
                Event::SessionArchived { archived } => self.drop_attachments(archived.session.id),
                Event::ArchivedDeleted { session } => self.drop_attachments(*session),
                Event::RequestOpened { request } => {
                    if let Some(dialog) = self.dialogs.get_mut(&request.pane) {
                        dialog.opened(request);
                    }
                }
                Event::RequestResolved { id, resolution } => {
                    if let Some(waiter) = self.waiters.remove(id) {
                        let answer = (resolution.status == RequestStatus::Answered)
                            .then(|| resolution.answer.clone())
                            .flatten();
                        let _ = waiter.send(answer);
                    }
                }
                Event::MessagesDelivered { messages, .. }
                | Event::MessagesFailed { messages, .. } => {
                    for id in messages {
                        self.interrupted.remove(id);
                    }
                }
                Event::PaneClosed { pane } => {
                    self.runtime.ending.clear(*pane);
                    self.dialogs.remove(pane);
                    self.last_report.retain(|(p, _), _| p != pane);
                    self.last_boundary.retain(|(p, _), _| p != pane);
                    self.recent_hooks.retain(|entry| entry.pane != *pane);
                    self.heard.remove(pane);
                    match self.runtime.panes.remove(*pane) {
                        Some(handle) => {
                            handle.send(PaneCmd::Close);
                        }
                        // No thread to delete its kept files, as for an
                        // agent still waiting to resume.
                        None => {
                            let paths = &self.runtime.paths;
                            let files = [
                                paths.saved_output(*pane),
                                paths.pane_modes(*pane),
                                paths.program_resume(*pane),
                                paths.resume_run(*pane),
                            ];
                            for file in files {
                                if let Err(e) = std::fs::remove_file(&file)
                                    && e.kind() != std::io::ErrorKind::NotFound
                                {
                                    tracing::warn!(%pane, file = %file.display(), error = %e, "kept file not deleted");
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Queues off-core branch PR discovery when a turn ends or git reports a
    /// non-main branch change.
    async fn discover_branch_prs(&self, written: &[EventEnvelope]) {
        let relevant = written.iter().any(|env| {
            matches!(
                env.event,
                Event::TurnEnded { .. }
                    | Event::TurnCheckpointed {
                        edge: termada_proto::TurnEdge::End,
                        ..
                    }
                    | Event::PaneGit {
                        branch: Some(_),
                        ..
                    }
                    | Event::WorkspaceGit { git: Some(_), .. }
            )
        });
        if !relevant {
            return;
        }
        let Ok(model) = self.store.model().await else {
            return;
        };
        for work in crate::pull_request::branch_discovery_for_events(&model, written) {
            let _ = self.runtime.pr_verify.send(work);
        }
    }

    /// Removes an archived or deleted session's attachments, off the core.
    fn drop_attachments(&self, session: SessionId) {
        let data = self.runtime.paths.data.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(e) = crate::attachments::remove(&data, session) {
                tracing::warn!(%session, error = %e, "attachments not removed");
            }
        });
    }
}

/// Watches a typed answer for up to [`CONFIRM_WAIT`]: `Some(true)` once the
/// prompt leaves the screen, `Some(false)` when it stays, `None` when a
/// report settled the request first.
async fn confirmed(
    store: &Store,
    pane: &PaneHandle,
    request: RequestId,
    prompt: &PromptSpec,
) -> Option<bool> {
    let deadline = tokio::time::Instant::now() + CONFIRM_WAIT;
    loop {
        tokio::time::sleep(CONFIRM_POLL).await;
        let open = store
            .model()
            .await
            .ok()
            .and_then(|m| m.requests.get(&request).map(|r| r.status))
            == Some(RequestStatus::Answering);
        if !open {
            return None;
        }
        let (tx, rx) = oneshot::channel();
        if pane.send(PaneCmd::ReadText {
            scrollback: 0,
            reply: tx,
        }) && let Ok(Ok(text)) = tokio::time::timeout(TYPE_LIMIT, rx).await
            && !termada_agents::prompts::shows(&text, prompt)
        {
            return Some(true);
        }
        if tokio::time::Instant::now() >= deadline {
            return Some(false);
        }
    }
}

/// Whether `event` can make a session's sent comments typeable, or never
/// typeable.
fn may_deliver(event: &Event) -> bool {
    matches!(
        event,
        Event::CommentsSending { .. }
            | Event::MessageQueued { .. }
            | Event::SessionActivity { .. }
            | Event::SessionPending { .. }
            | Event::SessionIdentified { .. }
            | Event::SessionAgentChanged { .. }
            | Event::TurnEnded { .. }
            | Event::PaneExited { .. }
            | Event::PaneClosed { .. }
            | Event::RequestResolved { .. }
    )
}

/// Pastes `text` into a pane and waits for its thread to say it did. An
/// agent that just started can be idle before it takes pasted text; the
/// pane types nothing then, so it is asked again for [`PASTE_WAIT`].
async fn paste(pane: &PaneHandle, text: String) -> Result<(), String> {
    let until = tokio::time::Instant::now() + PASTE_WAIT;
    loop {
        let (reply, pasted) = oneshot::channel();
        let text = text.clone();
        if !pane.send(PaneCmd::Paste { text, reply }) {
            return Err("the pane is not running".to_owned());
        }
        match tokio::time::timeout(TYPE_LIMIT, pasted).await {
            Ok(Ok(Err(_))) if tokio::time::Instant::now() < until => {
                tokio::time::sleep(PASTE_RETRY).await;
            }
            Ok(Ok(result)) => return result,
            _ => return Err("the pane is not running".to_owned()),
        }
    }
}

/// Presses Enter on text typed for `session` in `pane`, unless its agent has
/// since asked the user something, which Enter would answer.
pub(crate) async fn submit(
    store: &Store,
    handle: &PaneHandle,
    pane: PaneId,
    session: SessionId,
) -> Result<(), String> {
    let model = store
        .model()
        .await
        .map_err(|e| crate::unreadable(&e).to_string())?;
    crate::domain::may_submit(&model, pane, session, now_ms())
        .map_err(|e| format!("typed but not sent: {e}"))?;
    if !handle.send(PaneCmd::Keys(vec![KeyInput::press(KeyCode::Enter)])) {
        return Err("the pane is not running".to_owned());
    }
    Ok(())
}

/// What a command asks of a pane's thread, sent once it is accepted.
fn for_pane(command: &Command) -> Option<(PaneId, PaneCmd)> {
    match command {
        Command::AgentStart {
            pane, agent, args, ..
        } => {
            let agent = termada_agents::agent(agent)?;
            let argv: Vec<String> = std::iter::once(termada_agents::executable(agent).to_owned())
                .chain(args.iter().cloned())
                .collect();
            Some((
                *pane,
                PaneCmd::Resume {
                    agent: Some(agent),
                    command: termada_agents::resume::shell_command(&argv),
                },
            ))
        }
        Command::PaneSendText {
            pane, text, now, ..
        } => Some((
            *pane,
            PaneCmd::Text {
                text: text.clone(),
                now: *now,
            },
        )),
        Command::PaneSendKeys { pane, keys, .. } => Some((*pane, PaneCmd::Keys(keys.clone()))),
        Command::PaneInterrupt { pane, .. } => Some((*pane, PaneCmd::Interrupt)),
        Command::PaneClear { pane } => Some((*pane, PaneCmd::Clear)),
        _ => None,
    }
}

/// A blocking task that panicked or was cancelled.
fn worker_failed(e: &tokio::task::JoinError) -> CommandError {
    CommandError::Invalid {
        reason: format!("the archive worker failed ({e}); see the daemon log"),
    }
}

/// Removes the local bundles the rules no longer keep, except those of
/// `busy` sessions; returns the sessions whose bundle is gone.
fn remove_bundles(
    model: &termada_proto::Model,
    archive: &termada_config::ArchiveConfig,
    home: &std::path::Path,
    busy: &HashSet<SessionId>,
) -> Vec<SessionId> {
    crate::sweep::bundles_due(model, archive, home, now_ms())
        .into_iter()
        .filter(|(session, _)| !busy.contains(session))
        .filter_map(|(session, bundle)| match std::fs::remove_file(&bundle) {
            Ok(()) => Some(session),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(session),
            Err(e) => {
                tracing::warn!(%session, error = %e, "cannot remove a local bundle");
                None
            }
        })
        .collect()
}

/// The sessions to archive on their own now, except `busy` ones: idle for
/// their rule's days, or with a merged pull request, read through `gh`.
fn due_sessions(
    model: &termada_proto::Model,
    archive: &termada_config::ArchiveConfig,
    home: &std::path::Path,
    busy: &HashSet<SessionId>,
) -> Vec<SessionId> {
    let mut due = crate::sweep::idle_due(model, archive, home, now_ms());
    for (session, folder) in crate::sweep::merge_candidates(model, archive, home) {
        if due.contains(&session) || busy.contains(&session) {
            continue;
        }
        match crate::pull_request::merged(&folder, std::ffi::OsStr::new("gh"), crate::hub::GH_LIMIT)
        {
            Ok(true) => due.push(session),
            Ok(false) => {}
            Err(e) => tracing::debug!(%session, error = %e, "pull request not read"),
        }
    }
    due.retain(|s| !busy.contains(s));
    due
}

/// `Ok` when `pane`'s shell is alone in front, at its prompt; else why
/// an agent cannot be typed into it.
async fn shell_in_front(store: &Store, panes: &Panes, pane: PaneId) -> Result<(), CommandError> {
    let busy = |why: String| CommandError::PaneBusy { pane, why };
    let gone = || CommandError::Invalid {
        reason: format!("pane {pane} is not running"),
    };
    let status = store
        .model()
        .await
        .ok()
        .and_then(|m| m.panes.get(&pane).map(|p| p.status.clone()));
    match status {
        Some(PaneStatus::Starting) => {
            return Err(busy("its program is starting".into()));
        }
        Some(PaneStatus::Running { .. }) => {}
        // The command's own checks name what is wrong.
        _ => return Ok(()),
    }
    let (reply, answer) = oneshot::channel();
    let sent = panes
        .get(pane)
        .is_some_and(|handle| handle.send(PaneCmd::ShellInFront { reply }));
    if !sent {
        return Err(gone());
    }
    match tokio::time::timeout(TYPE_LIMIT, answer).await {
        Ok(Ok(Ok(()))) => Ok(()),
        Ok(Ok(Err(front))) => Err(busy(format!("{front} is in front"))),
        _ => Err(gone()),
    }
}
