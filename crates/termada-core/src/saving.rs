//! Getting an agent that stopped saving its conversation to save it again
//! (`Command::SessionSave`). Saving goes on in the agent's own settings,
//! the agent compacts its conversation once it is idle, which writes it
//! down as a summary, and once its transcript shows that, the agent starts
//! again on it. Termada takes the setting back once no agent needs it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::store::Store;
use jiff::Timestamp;
use termada_agents::Environment;
use termada_agents::saving::{self, SavingRecord};
use termada_proto::{CommandId, KeyCode, KeyInput, Model, PaneId, PaneStatus, Session};
use tokio::time::Instant;

use crate::core::Runtime;
use crate::pane_actor::{Fact, Facts, PaneCmd};

/// How long an agent may stay busy, or keep text in its input box, before
/// Termada stops waiting to save it.
const IDLE_WAIT: Duration = Duration::from_secs(15 * 60);
/// How long a compaction may take to reach the transcript.
const COMPACT_WAIT: Duration = Duration::from_secs(5 * 60);
/// How long the agent may take to notice its changed settings file and
/// start saving; a compaction before then writes nothing.
const SETTLE: Duration = Duration::from_secs(10);
/// How often the job looks again.
const LOOK_EVERY: Duration = Duration::from_secs(1);
/// The pause between typing the command and pressing Enter, so the agent
/// has taken the command in and shows it as the one to run.
const TYPE_PAUSE: Duration = Duration::from_millis(500);

/// Gets `pane`'s agent saving its conversation, then starts it again on
/// it. `Err` says what stopped it; the agent then runs on as it was.
pub async fn save(
    runtime: Runtime,
    store: Store,
    facts: Facts,
    asked: CommandId,
    pane: PaneId,
) -> Result<(), String> {
    let running = runtime
        .saving
        .start(pane)
        .ok_or("its agent is being saved already")?;
    let saved = compact(&runtime, &store, &facts, pane).await;
    drop(running);
    let env = match saved {
        Ok(env) => env,
        Err(e) => {
            put_back(&runtime, &store).await;
            return Err(e);
        }
    };
    let model = model(&store).await?;
    let found = env.clone();
    let program = crate::blocking(move || {
        let saved = |s: &Session| crate::chat::saved(s, crate::restart::var_in(found.as_deref()));
        crate::restart::program(&model, pane, saved).ok_or_else(|| "the pane closed".to_owned())
    })
    .await?;
    let env = env.map(Arc::unwrap_or_clone);
    crate::restart::restart(runtime, store, facts, asked, pane, program, env).await;
    Ok(())
}

/// Turns saving on for `pane`'s agent and has it compact its conversation;
/// returns the environment it starts again from (see [`crate::restart::agent_env`]).
async fn compact(
    runtime: &Runtime,
    store: &Store,
    facts: &Facts,
    pane: PaneId,
) -> Result<Option<Arc<Environment>>, String> {
    let model = model(store).await?;
    let read = runtime
        .panes
        .get(pane)
        .and_then(|handle| handle.agent_pid())
        .and_then(termada_agents::environ);
    let env = crate::restart::agent_env(read, model.session_in(pane)).map(Arc::new);
    let agent = model
        .session_in(pane)
        .and_then(|s| s.agent.clone())
        .ok_or("this pane runs no agent")?;
    let settings =
        termada_agents::install::settings_file(&agent, &crate::restart::var_in(env.as_deref()))
            .map_err(|e| e.to_string())?;
    let saving = runtime.saving.clone();
    crate::blocking(move || saving.turn_on(&settings)).await?;
    tokio::time::sleep(SETTLE).await;
    let session = wait_idle(runtime, store, pane).await?;
    let since = Timestamp::now();
    type_compact(runtime, pane).await?;
    wait_compacted(store, pane, &env, since).await?;
    let (recorded, written) = tokio::sync::oneshot::channel();
    let _ = facts.send(Fact::Saving {
        session: session.id,
        recorded,
    });
    written
        .await
        .map_err(|_| "the daemon could not record that the agent saves now")?;
    Ok(env)
}

/// Takes the setting back unless an agent still needs it.
async fn put_back(runtime: &Runtime, store: &Store) {
    if let Ok(model) = model(store).await {
        runtime.saving.put_back(&model);
    }
}

/// Waits until `pane`'s agent is idle, with nothing typed in its input
/// box; its session then.
async fn wait_idle(runtime: &Runtime, store: &Store, pane: PaneId) -> Result<Session, String> {
    let deadline = Instant::now() + IDLE_WAIT;
    loop {
        let session = model(store)
            .await?
            .session_in(pane)
            .filter(|s| s.not_saving)
            .cloned()
            .ok_or("the agent saves its conversation already, or its pane closed")?;
        if !session.busy() && pane_input_empty(&runtime.panes, pane).await? == Some(true) {
            return Ok(session);
        }
        if Instant::now() >= deadline {
            return Err(
                "the agent stayed busy, kept text in its input box, or its input box was out of \
                 view; save it once it is idle and shown"
                    .into(),
            );
        }
        tokio::time::sleep(LOOK_EVERY).await;
    }
}

/// Whether the agent's input box on `pane`'s screen in Termada is empty;
/// `None` when it is not in view or the pane is gone.
pub(crate) async fn pane_input_empty(
    panes: &crate::panes::Panes,
    pane: PaneId,
) -> Result<Option<bool>, String> {
    let (reply, text) = tokio::sync::oneshot::channel();
    let Some(handle) = panes.get(pane) else {
        return Ok(None);
    };
    handle.send(PaneCmd::ReadText {
        scrollback: 0,
        reply,
    });
    let text = tokio::time::timeout(crate::pane_actor::ANSWER_WAIT, text)
        .await
        .map_err(|_| format!("pane {pane} did not answer; run `termada doctor`"))?;
    Ok(text.ok().and_then(|t| termada_agents::input_empty(&t)))
}

/// Types `/compact` into the agent, then presses Enter.
async fn type_compact(runtime: &Runtime, pane: PaneId) -> Result<(), String> {
    let sent = |cmd: PaneCmd| {
        runtime
            .panes
            .get(pane)
            .is_some_and(|handle| handle.send(cmd))
    };
    let typed = sent(PaneCmd::Text {
        text: "/compact".to_owned(),
        now: true,
    });
    if !typed {
        return Err("the pane closed".into());
    }
    tokio::time::sleep(TYPE_PAUSE).await;
    if !sent(PaneCmd::Keys(vec![KeyInput::press(KeyCode::Enter)])) {
        return Err("the pane closed".into());
    }
    Ok(())
}

/// Waits until `pane`'s transcript holds its conversation from a
/// compaction made after `since`, finding it as an agent started with
/// `env` would.
async fn wait_compacted(
    store: &Store,
    pane: PaneId,
    env: &Option<Arc<Environment>>,
    since: Timestamp,
) -> Result<(), String> {
    let deadline = Instant::now() + COMPACT_WAIT;
    loop {
        let session = model(store)
            .await?
            .session_in(pane)
            .cloned()
            .ok_or("the pane closed")?;
        let env = env.clone();
        let done = crate::blocking(move || {
            let var = crate::restart::var_in(env.as_deref());
            let Some(path) = crate::chat::saved_at(&session, var) else {
                return Ok(false);
            };
            match saving::compacted_since(&path, since) {
                Ok(done) => Ok(done),
                // The agent may not have written it yet.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
                Err(e) => Err(format!(
                    "the agent's transcript {} could not be read ({e}); it runs on as it was",
                    path.display()
                )),
            }
        })
        .await?;
        if done {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(
                "the agent's conversation did not reach its transcript after it compacted; \
                 it runs on as it was"
                    .into(),
            );
        }
        tokio::time::sleep(LOOK_EVERY).await;
    }
}

async fn model(store: &Store) -> Result<Arc<Model>, String> {
    store
        .model()
        .await
        .map_err(|e| crate::unreadable(&e).to_string())
}

/// Where Termada turned saving on: the settings files, kept in a file so
/// the setting is taken back even after the daemon restarts, and the
/// agents being saved now.
#[derive(Debug, Clone)]
pub struct Saving {
    file: PathBuf,
    /// Held while the file is read and written.
    lock: Arc<Mutex<()>>,
    running: Arc<Mutex<HashSet<PaneId>>>,
}

/// Marks a pane's agent as being saved until dropped.
struct Running {
    running: Arc<Mutex<HashSet<PaneId>>>,
    pane: PaneId,
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Ok(mut running) = self.running.lock() {
            running.remove(&self.pane);
        }
    }
}

impl Saving {
    /// Saving recorded in `file`.
    pub fn new(file: PathBuf) -> Self {
        Self {
            file,
            lock: Arc::default(),
            running: Arc::default(),
        }
    }

    /// Marks `pane`'s agent as being saved; `None` when it is already.
    fn start(&self, pane: PaneId) -> Option<Running> {
        let mut running = self.running.lock().ok()?;
        running.insert(pane).then(|| Running {
            running: Arc::clone(&self.running),
            pane,
        })
    }

    /// Turns saving on in `settings`, keeping a record when Termada is
    /// the one that turned it on. Blocks on file reads and writes.
    fn turn_on(&self, settings: &Path) -> Result<(), String> {
        let _held = self
            .lock
            .lock()
            .map_err(|_| "the save records are unusable")?;
        let Some(record) = saving::turn_on(settings).map_err(|e| e.to_string())? else {
            return Ok(());
        };
        let mut records = self.load()?;
        if !records.iter().any(|r| r.settings == record.settings) {
            records.push(record.clone());
        }
        if let Err(e) = self.store(&records) {
            // Unrecorded, it would never be taken back.
            let _ = saving::turn_off(&record);
            return Err(e);
        }
        Ok(())
    }

    /// Takes the setting back from every file Termada turned it on in, off
    /// the caller's task, once no agent needs it: no running agent in
    /// `model` saves only through it, and no save is under way. Judged
    /// against `model` at once: a save stays under way until the core has
    /// recorded that its agent saves, so `model` read on the core either
    /// shows that or sees the save under way.
    pub fn put_back(&self, model: &Model) {
        let needed = model
            .panes
            .values()
            .filter(|p| matches!(p.status, PaneStatus::Running { .. }))
            .filter_map(|p| model.sessions.get(&p.session))
            .any(|s| s.saving_turned_on);
        if needed || self.saving_now() {
            return;
        }
        let saving = self.clone();
        tokio::task::spawn_blocking(move || saving.take_back());
    }

    /// Whether a save is under way.
    fn saving_now(&self) -> bool {
        self.running
            .lock()
            .map_or(true, |running| !running.is_empty())
    }

    /// Takes the setting back from every recorded file, unless a save
    /// started since. Blocks on file reads and writes.
    fn take_back(&self) {
        // Checked under the lock: a save marks itself under way before it
        // turns saving on, which takes the lock too.
        let Ok(_held) = self.lock.lock() else {
            return;
        };
        if self.saving_now() {
            return;
        }
        let records = match self.load() {
            Ok(records) => records,
            Err(e) => {
                tracing::warn!(error = %e, "saving left on in agents' settings");
                return;
            }
        };
        let kept: Vec<SavingRecord> = records
            .into_iter()
            .filter(|record| match saving::turn_off(record) {
                Ok(()) => false,
                Err(e) => {
                    tracing::warn!(settings = %record.settings.display(), error = %e, "saving left on");
                    true
                }
            })
            .collect();
        if let Err(e) = self.store(&kept) {
            tracing::warn!(error = %e, "the save records were not updated");
        }
    }

    fn load(&self) -> Result<Vec<SavingRecord>, String> {
        match std::fs::read_to_string(&self.file) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|e| format!("cannot read {}: {e}", self.file.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(format!("cannot read {}: {e}", self.file.display())),
        }
    }

    /// Writes `records`, or deletes the file when none are left.
    fn store(&self, records: &[SavingRecord]) -> Result<(), String> {
        let failed = |e: std::io::Error| format!("cannot write {}: {e}", self.file.display());
        if records.is_empty() {
            return match std::fs::remove_file(&self.file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(failed(e)),
                _ => Ok(()),
            };
        }
        let text = serde_json::to_string_pretty(records).map_err(|e| e.to_string())?;
        std::fs::write(&self.file, text).map_err(failed)
    }
}
