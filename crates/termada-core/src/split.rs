//! Giving a pane's agent a conversation of its own
//! (`Command::AgentSplit`): a copy of its own thread of the conversation
//! it shares with another pane, which its agent then resumes.

use std::io::Write;
use std::path::PathBuf;

use crate::store::Store;
use termada_agents::resume::{SessionRef, resume_argv};
use termada_agents::thread::{Thread, claude_copy, claude_threads, thread_ending_with};
use termada_proto::{CommandId, PaneId};

use crate::core::Runtime;
use crate::pane_actor::Facts;
use crate::restart::Program;

/// Copies `pane`'s thread of its conversation, or `thread`, into a new
/// conversation beside it and starts the agent again on that copy; the
/// new conversation's ID. The conversation file is only read.
pub async fn split(
    runtime: Runtime,
    store: Store,
    facts: Facts,
    asked: CommandId,
    pane: PaneId,
    thread: Option<String>,
) -> Result<String, String> {
    let model = store
        .model()
        .await
        .map_err(|e| crate::unreadable(&e).to_string())?;
    let session = model.session_in(pane).cloned().ok_or("the pane closed")?;
    let path = session
        .agent_session_path
        .clone()
        .ok_or("Termada has not heard where this conversation is saved")?;
    let last_reply = session.last_summary.clone();
    let (to, copy) =
        crate::blocking(move || copy(&path, thread.as_deref(), last_reply.as_deref())).await?;
    tracing::info!(%pane, conversation = %to, file = %copy.display(), "split a conversation");
    let read = runtime
        .panes
        .get(pane)
        .and_then(|handle| handle.agent_pid())
        .and_then(termada_agents::environ);
    let env = crate::restart::agent_env(read, Some(&session));
    let agent = session.agent.as_deref().ok_or("this pane runs no agent")?;
    let argv = resume_argv(agent, &SessionRef::Id(to.clone()))
        .ok_or_else(|| format!("Termada does not know how {agent} resumes a conversation"))?;
    crate::restart::restart(
        runtime,
        store,
        facts,
        asked,
        pane,
        Program::Typed(argv),
        env,
    )
    .await;
    Ok(to)
}

/// Writes the copy of the thread of the conversation at `path` that
/// `thread` names, or else that ends with `last_reply`, as a new
/// conversation in the same folder; its ID and file. Blocks.
pub(crate) fn copy(
    path: &std::path::Path,
    thread: Option<&str>,
    last_reply: Option<&str>,
) -> Result<(String, PathBuf), String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read the conversation at {}: {e}", path.display()))?;
    let from = path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or("the conversation file has no name")?;
    let threads = claude_threads(&text);
    let chosen = choose(&threads, thread, last_reply)?;
    let to = termada_agents::thread::new_conversation_id()
        .map_err(|e| format!("cannot make a conversation ID: {e}"))?;
    let body = claude_copy(&text, from, &chosen.leaf, &to).ok_or("that thread is gone")?;
    let dest = path.with_file_name(format!("{to}.jsonl"));
    termada_support::fs::private_file(std::fs::OpenOptions::new().write(true).create_new(true))
        .open(&dest)
        .and_then(|mut f| f.write_all(body.as_bytes()))
        .map_err(|e| format!("cannot write {}: {e}", dest.display()))?;
    Ok((to, dest))
}

/// The thread named by the start of its last record's ID, or the one
/// whose agent last said `last_reply`.
fn choose<'a>(
    threads: &'a [Thread],
    thread: Option<&str>,
    last_reply: Option<&str>,
) -> Result<&'a Thread, String> {
    let list = "list them with `termada agent split <pane> --list`";
    match thread {
        Some(id) => {
            let mut found = threads.iter().filter(|t| t.leaf.starts_with(id));
            match (found.next(), found.next()) {
                (Some(one), None) => Ok(one),
                (Some(_), Some(_)) => Err(format!("more than one thread starts {id}; {list}")),
                (None, _) => Err(format!("no thread starts {id}; {list}")),
            }
        }
        None => last_reply
            .and_then(|said| thread_ending_with(threads, said))
            .ok_or_else(|| {
                format!(
                    "cannot tell which thread is this pane's; {list} and name one with --thread"
                )
            }),
    }
}
