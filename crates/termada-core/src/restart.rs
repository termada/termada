//! Starting a pane's program again in place: the program ends, its keeper
//! goes, and the pane starts a new keeper running the given command, or,
//! for an agent, its login shell with the agent's command typed in. An
//! agent starts again from the environment it ran with, so its account,
//! keys and `PATH` hold; agents' session markers are dropped from it as
//! from every pane's.

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::time::Duration;

use crate::store::Store;
use termada_agents::Environment;
use termada_agents::resume::{SessionRef, continue_argv, fresh_argv, resume_argv};
use termada_proto::{Command, CommandId, Event, ExitReason, Model, PaneId, PaneStatus, Session};
use termada_support::process::{self, ENDINGS};

use crate::core::Runtime;
use crate::pane_actor::{Fact, Facts};

/// How long each step waits for the program to end: after a hangup, a
/// polite signal, then a forced one.
pub const STEP_WAIT: Duration = Duration::from_secs(5);

/// Ends `pane`'s program and starts it again running `program`, from `env`
/// when given, else from the daemon's environment. A program that will
/// not end is left running, and the log says so.
pub async fn restart(
    runtime: Runtime,
    store: Store,
    facts: Facts,
    asked: CommandId,
    pane: PaneId,
    program: Program,
    env: Option<Environment>,
) {
    if !end_program(&runtime, &store, pane).await {
        tracing::warn!(%pane, "a restarting pane's program did not end");
        return;
    }
    if let Some(env) = env {
        runtime.carried.keep(pane, env);
    }
    let Ok(model) = store.model().await else {
        return;
    };
    let Some(p) = model.panes.get(&pane) else {
        return;
    };
    let events = crate::recovery::restarted_as(&model, p, program);
    let _ = facts.send(Fact::Asked { by: asked, events });
}

/// Ends `pane`'s idle agent and leaves its chat waiting to resume, or says
/// why ending it now would lose something.
pub async fn sleep(
    runtime: Runtime,
    store: Store,
    facts: Facts,
    asked: CommandId,
    pane: PaneId,
) -> Result<(), String> {
    let agent = runtime
        .panes
        .get(pane)
        .and_then(|handle| handle.agent_pid())
        .ok_or("its agent is not in front of its shell")?;
    let model = store
        .model()
        .await
        .map_err(|e| crate::unreadable(&e).to_string())?;
    let session = model.session_in(pane).ok_or("the pane closed")?;
    let id = session.id;
    if !crate::tools::box_empty(&runtime.panes, pane, session.last_change_ms).await {
        return Err("text typed to its agent is not sent yet".into());
    }
    let env = crate::blocking(move || {
        let session = model.session_in(pane).ok_or("the pane closed")?;
        let env = start_env(termada_agents::environ(agent), Some(session))?;
        if session.resume_argv.is_none()
            || crate::chat::saved_at(session, var_in(env.as_ref())).is_none()
        {
            return Err("Termada cannot find its saved conversation to resume it from".into());
        }
        if let Some(command) = crate::processes::left_running(&model, pane, agent) {
            return Err(format!("`{command}` still runs in it"));
        }
        Ok(env)
    })
    .await?;
    // The user or a message may have reached it during those checks.
    let model = store
        .model()
        .await
        .map_err(|e| crate::unreadable(&e).to_string())?;
    crate::domain::decide(&model, &Command::PaneSleep { pane }, crate::now_ms())
        .map_err(|e| e.to_string())?;
    if !end_program(&runtime, &store, pane).await {
        return Err("its program did not end".into());
    }
    if let Some(env) = env {
        runtime.carried.keep(pane, env);
    }
    let events = vec![
        Event::PaneExited {
            pane,
            code: None,
            reason: ExitReason::WaitingToResume,
        },
        Event::SessionSlept { session: id },
    ];
    facts
        .send(Fact::Asked { by: asked, events })
        .map_err(|_| "Termada is stopping".into())
}

/// What a pane runs when it starts again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Program {
    /// This command, run as it is: a pane's own command or a Herdr viewer;
    /// the login shell when empty.
    Direct(Vec<String>),
    /// An agent's command, typed into the pane's login shell once it
    /// starts: the agent finds the aliases, `PATH` and
    /// account folders the shell's start-up files set, and quitting it
    /// leaves the pane at its shell.
    Typed(Vec<String>),
}

impl Program {
    /// The agent's command typed into the login shell; the login shell
    /// alone when there is none.
    pub fn agent(argv: Vec<String>) -> Self {
        if argv.is_empty() {
            Self::Direct(argv)
        } else {
            Self::Typed(argv)
        }
    }

    /// The event that starts `pane` running this.
    pub fn restart(self, pane: PaneId) -> Event {
        match self {
            Self::Direct(argv) => Event::PaneRestarted {
                pane,
                argv,
                typed: None,
            },
            Self::Typed(argv) => Event::PaneRestarted {
                pane,
                argv: Vec::new(),
                typed: Some(argv),
            },
        }
    }
}

/// The environment `session`'s agent starts again from: `read`, the one
/// it runs with, when that could be read. Else the daemon's, with the
/// agent's home set to where its reported transcript lies when the
/// daemon's names another (macOS keeps a program's environment private,
/// and an agent of another account keeps its conversations in its own
/// `CLAUDE_CONFIG_DIR`). `None` when the daemon's serves as it is. Blocks
/// on file reads.
pub fn agent_env(read: Option<Environment>, session: Option<&Session>) -> Option<Environment> {
    if read.is_some() {
        return read;
    }
    let (name, home) = crate::chat::home_elsewhere(session?, var_in(None))?;
    let env = std::env::vars_os()
        .filter(|(n, _)| n.as_os_str() != OsStr::new(name))
        .chain([(OsString::from(name), home.into_os_string())])
        .collect();
    Some(env)
}

/// The environment `session`'s agent starts again from (see
/// [`agent_env`]), given `read`, the one it runs with when that could be
/// read; or why ending the agent now would lose its conversation (see
/// [`losing`]). Blocks on file reads.
pub fn start_env(
    read: Option<Environment>,
    session: Option<&Session>,
) -> Result<Option<Environment>, &'static str> {
    let env = agent_env(read, session);
    match session.and_then(|s| losing(s, var_in(env.as_ref()))) {
        Some(reason) => Err(reason),
        None => Ok(env),
    }
}

/// Reads a variable from `env`, the environment an agent runs with, or
/// from the daemon's own when that is not known.
pub fn var_in(env: Option<&Environment>) -> impl Fn(&str) -> Option<OsString> + '_ {
    move |name| match env {
        Some(vars) => vars
            .iter()
            .find(|(n, _)| n.as_os_str() == OsStr::new(name))
            .map(|(_, value)| value.clone()),
        None => std::env::var_os(name),
    }
}

/// Why ending `session`'s agent now would lose its conversation: the
/// agent said it saves none, or a turn finished and the conversation is
/// not where the agent would resume it, in the home the environment
/// `var` reads names. `None` when ending it loses nothing. Blocks on
/// file reads.
pub fn losing(session: &Session, var: impl Fn(&str) -> Option<OsString>) -> Option<&'static str> {
    if session.not_saving {
        return Some(
            "its agent is not saving this conversation, so ending the agent now would lose it; \
             save it first with `termada pane save`, or ⚠ not saving in the sidebar",
        );
    }
    let missing = session.last_finished_ms.is_some()
        && session.agent_session_id.is_some()
        && !crate::chat::saved(session, var);
    missing.then_some(
        "its conversation is not saved where its agent would resume it, so ending the agent \
         now would lose it",
    )
}

/// What `pane` runs when it starts again: its agent (see [`agent_argv`])
/// through its shell, else its own command; `None` for a pane that is
/// gone. `saved` says whether the agent kept a session's conversation.
pub fn program(model: &Model, pane: PaneId, saved: impl Fn(&Session) -> bool) -> Option<Program> {
    let p = model.panes.get(&pane)?;
    let agent = model
        .sessions
        .get(&p.session)
        .and_then(|s| agent_argv(model, pane, s.agent.as_deref()?, saved(s)));
    Some(agent.map_or_else(|| Program::Direct(p.argv.clone()), Program::Typed))
}

/// What `pane`'s `agent` runs when it starts here: its conversation, when
/// this pane holds it (see [`Model::own_conversation`]) and it was
/// `saved`, else its latest one in this folder (see [`continue_here`]),
/// else the pane's own command when that is this agent, with its
/// arguments, else the agent anew; `None` for an agent with none of these.
pub fn agent_argv(model: &Model, pane: PaneId, agent: &str, saved: bool) -> Option<Vec<String>> {
    model
        .own_conversation(pane)
        .filter(|_| saved)
        .and_then(|id| resume_argv(agent, &SessionRef::Id(id.to_owned())))
        .or_else(|| continue_here(model, pane, agent))
        .or_else(|| own_command(model, pane, agent))
        .or_else(|| fresh_argv(agent))
}

/// The command `pane` was opened with, when it starts `agent`.
fn own_command(model: &Model, pane: PaneId, agent: &str) -> Option<Vec<String>> {
    let argv = &model.panes.get(&pane)?.argv;
    let program = termada_agents::detect::agent_named(argv.first()?)?;
    (program.as_str() == agent).then(|| argv.clone())
}

/// The command that reopens `agent`'s latest conversation in `pane`'s
/// folder. `None` before its first finished turn, since an agent can exit
/// when it has nothing to continue, and when another pane runs it there,
/// since both would open the same conversation.
pub(crate) fn continue_here(model: &Model, pane: PaneId, agent: &str) -> Option<Vec<String>> {
    model.session_in(pane)?.last_finished_ms?;
    let cwd = &model.panes.get(&pane)?.cwd;
    let shared = model.panes.values().any(|other| {
        other.id != pane
            && other.cwd == *cwd
            && model
                .sessions
                .get(&other.session)
                .is_some_and(|s| s.agent.as_deref() == Some(agent))
    });
    continue_argv(agent).filter(|_| !shared)
}

/// Ends the pane's program to start another in its place, and waits for
/// its keeper to go: first with the hangup a closing terminal sends,
/// which an interactive shell heeds though it ignores TERM, then asking,
/// then forcing it. The pane is marked as ending (`Runtime::ending`) from
/// before the first signal, so its exit does not open its shell.
pub async fn end_program(runtime: &Runtime, store: &Store, pane: PaneId) -> bool {
    runtime.ending.mark(pane);
    let socket = runtime.paths.keeper_sock(pane);
    let child = store
        .model()
        .await
        .ok()
        .and_then(|m| match m.panes.get(&pane)?.status {
            PaneStatus::Running { child_pid } => Some(child_pid),
            _ => None,
        });
    for &how in ENDINGS {
        if let Some(pid) = child {
            let _ = process::end(pid, how);
        }
        if keeper_gone(&socket).await {
            return true;
        }
    }
    runtime.ending.clear(pane);
    false
}

/// Waits for the pane's keeper socket to go, for at most [`STEP_WAIT`].
async fn keeper_gone(socket: &Path) -> bool {
    let deadline = tokio::time::Instant::now() + STEP_WAIT;
    while socket.exists() {
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    true
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use termada_proto::{Command, ReplyBody};

    use super::*;

    /// A running Claude Code pane in a new workspace, on conversation
    /// `conv-1`.
    fn on_conversation(model: &mut Model) -> PaneId {
        let new = Command::WorkspaceNew {
            label: None,
            cwd: PathBuf::from("/srv/demo"),
            argv: vec![],
        };
        let d = crate::domain::decide(model, &new, 0).unwrap();
        for e in &d.events {
            model.apply(e);
        }
        let ReplyBody::Workspace { pane, .. } = d.reply else {
            panic!("workspace reply expected, got {:?}", d.reply)
        };
        let p = model.panes.get_mut(&pane).unwrap();
        p.status = PaneStatus::Running { child_pid: 1 };
        let s = model.sessions.get_mut(&p.session).unwrap();
        s.agent = Some("claude".into());
        s.agent_session_id = Some("conv-1".into());
        pane
    }

    /// Regression: restarting one of two panes on one conversation
    /// resumed it there too, so two agents wrote one conversation.
    #[test]
    fn restarting_resumes_a_conversation_another_pane_runs_only_once() {
        let mut m = Model::default();
        let (a, b) = (on_conversation(&mut m), on_conversation(&mut m));
        assert_eq!(
            program(&m, a.max(b), |_| true),
            Some(Program::Typed(vec!["claude".to_owned()]))
        );
    }
}
