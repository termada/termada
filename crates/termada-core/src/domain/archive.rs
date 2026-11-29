//! Archiving a closed session to a bundle, and opening it again.

use crate::store::Decision;
use termada_proto::{
    AgentState, ArchivedSession, Command, CommandError, Event, ExitReason, Model, PaneStatus,
    ReplyBody, Session, SessionId, Workspace, WorkspaceId,
};

use super::layout::{label_from_cwd, new_tab};
use super::turns::resume_for;
use super::{decide, decision, find_session, invalid};

/// The session, when it can be archived now: not archived already, and
/// its agent not in a turn or waiting for an answer.
pub fn archivable(model: &Model, session: SessionId) -> Result<&Session, CommandError> {
    if model.archived.contains_key(&session) {
        return Err(invalid("this session is archived already"));
    }
    let s = find_session(model, session)?;
    if s.activity == AgentState::Working || model.open_turn(session).is_some() {
        return Err(invalid(
            "the agent is working: wait until it is idle, then archive the session",
        ));
    }
    if s.activity == AgentState::Blocked || model.open_requests(session).next().is_some() {
        return Err(invalid(
            "the agent is waiting for an answer: answer it, then archive the session",
        ));
    }
    Ok(s)
}

/// Records a written bundle: the session moves to the archive and its pane
/// closes. Refused when the session changed while the bundle was written,
/// so it is archived again from where it is now.
pub fn archived(
    model: &Model,
    archived: ArchivedSession,
    now_ms: i64,
) -> Result<Vec<Event>, CommandError> {
    let pane = archivable(model, archived.session.id)?.pane;
    let mut events = vec![Event::SessionArchived { archived }];
    if model.panes.contains_key(&pane) {
        events.extend(decide(model, &Command::PaneClose { pane }, now_ms)?.events);
    }
    Ok(events)
}

/// Records the agent files removed from archived sessions still in the
/// archive.
pub fn freed(model: &Model, removed: &[(SessionId, u32, u64)], now_ms: i64) -> Vec<Event> {
    removed
        .iter()
        .filter(|(s, files, _)| *files > 0 && model.archived.contains_key(s))
        .map(|&(session, files, bytes)| Event::ArchiveFreed {
            session,
            files,
            bytes,
            at_ms: now_ms,
        })
        .collect()
}

/// Records the local bundles the sweep removed, for sessions still in the
/// archive and not recorded as removed already.
pub fn bundles_removed(model: &Model, sessions: &[SessionId], now_ms: i64) -> Vec<Event> {
    sessions
        .iter()
        .filter(|s| {
            model
                .archived
                .get(s)
                .is_some_and(|a| a.bundle_removed_ms.is_none())
        })
        .map(|&session| Event::ArchiveBundleRemoved {
            session,
            at_ms: now_ms,
        })
        .collect()
}

/// Records how an upload of the bundle with `sha256` to `store` came out.
/// Nothing is recorded when the session left the archive, or was archived
/// again with another bundle, while the upload ran: that copy is not this
/// bundle's.
pub fn upload_done(
    model: &Model,
    session: SessionId,
    store: &str,
    sha256: &str,
    outcome: Result<(), String>,
    now_ms: i64,
) -> Vec<Event> {
    let current = model
        .archived
        .get(&session)
        .is_some_and(|a| a.entry.sha256 == sha256 && a.uploads.contains_key(store));
    let store = store.to_owned();
    match outcome {
        _ if !current => Vec::new(),
        Ok(()) => vec![Event::ArchiveUploadVerified {
            session,
            store,
            at_ms: now_ms,
        }],
        Err(reason) => vec![Event::ArchiveUploadFailed {
            session,
            store,
            reason,
            at_ms: now_ms,
        }],
    }
}

/// The archived session, when it can come back.
pub(super) fn unarchivable(
    model: &Model,
    session: SessionId,
) -> Result<&ArchivedSession, CommandError> {
    let archived = model
        .archived
        .get(&session)
        .ok_or_else(|| CommandError::not_found("archived session", session))?;
    if model.sessions.contains_key(&session) {
        return Err(invalid("this session is open already"));
    }
    Ok(archived)
}

/// Records a session's files back in place: it leaves the archive and
/// opens in a new workspace in its project folder, under its own ID so its
/// turns stay its own. An agent that can resume waits to; a session
/// without one opens the login shell.
pub fn unarchived(
    model: &Model,
    session: SessionId,
    notes: Vec<String>,
    now_ms: i64,
) -> Result<Decision, CommandError> {
    let archived = unarchivable(model, session)?;
    let cwd = &archived.project;
    let workspace = WorkspaceId::new();
    let mut new = new_tab(workspace, cwd, &[], now_ms);
    let old = &archived.session;
    let mut s = Session::new(session, new.pane.id, now_ms);
    s.agent.clone_from(&old.agent);
    s.agent_session_id.clone_from(&old.agent_session_id);
    s.agent_session_path.clone_from(&old.agent_session_path);
    s.title.clone_from(&old.title);
    s.last_summary.clone_from(&old.last_summary);
    s.pinned = old.pinned;
    s.review_base.clone_from(&old.review_base);
    s.plan.clone_from(&old.plan);
    let resume = old.agent.as_deref().and_then(|agent| {
        resume_for(
            agent,
            old.agent_session_id.as_ref(),
            old.agent_session_path.as_ref(),
            old.resume_argv.as_ref(),
        )
    });
    if let Some(argv) = resume {
        new.pane.status = PaneStatus::Exited {
            code: None,
            reason: ExitReason::WaitingToResume,
        };
        s.resume_argv = Some(argv);
    }
    new.pane.session = session;
    new.session = s;
    let reply = ReplyBody::Unarchived {
        workspace,
        tab: new.tab.id,
        pane: new.pane.id,
        notes,
    };
    let mut events = vec![
        Event::SessionUnarchived { session },
        Event::WorkspaceCreated {
            workspace: Workspace {
                id: workspace,
                label: label_from_cwd(cwd),
                cwd: cwd.clone(),
                tabs: Vec::new(),
                tokens: Default::default(),
            },
        },
    ];
    events.extend(new.events());
    Ok(decision(reply, events))
}
