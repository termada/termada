//! The domain rules: which events a command produces from the model as it
//! stands. `decide` is pure. The store runs it on its one writer thread,
//! then writes the events and applies them to the model in one
//! transaction, so the log and the model can never disagree.

use crate::store::Decision;
use termada_proto::attention::{Attention, rank};
use termada_proto::{
    Command, CommandError, Comment, CommentId, CommentStatus, Event, Layout, Model, Pane, PaneId,
    PaneStatus, ReplyBody, Session, SessionId, Tab, TabId, Workspace, WorkspaceId,
};

mod archive;
mod checkpoints;
mod decide;
mod deliveries;
mod groups;
mod handoff;
mod layout;
mod panes;
mod reports;
mod requests;
mod schedules;
pub mod scope;
mod turns;

pub(crate) use turns::ends_another_turn;

use archive::unarchivable;
pub use archive::{archivable, archived, bundles_removed, freed, unarchived, upload_done};
use checkpoints::not_working;
pub use checkpoints::{
    Restorable, RestoreJob, checkpoints_of, last_end, prune_by_age, prune_for_size, restorable,
    restore_job, restored, turn_checkpoints,
};
pub use deliveries::{
    Parcel, deliveries, interrupt_sessions, mid_turn_delivered, not_typed, to_wake, typed,
    unconfirmed,
};
use deliveries::{ack_messages, give_result, queued_comment, send_comments, send_message};
use layout::{
    clamp_index, close_tab_events, import_workspace, join_tab, move_pane, move_tab, new_tab,
    new_workspace, split_pane,
};
pub use panes::{
    ShellWhy, background_shells, close_exited_temporary, due_to_sleep, not_saving, open_shell,
    saving,
};
use panes::{agent_split, agent_start, pane_restart, pane_sleep, session_save, start_like};
pub use reports::{
    Dialog, Edits, close_outside, edits, heard, named, observe, owner, quiet, report, start_dirs,
    steer_on_report,
};
pub use requests::{answer_failed, confirm, release, released_on_start};
use requests::{answer_request, cancel_moot_requests};

/// Clears the agents list's view when plugin `id` set it, as that plugin
/// stops.
fn drop_plugin_view(model: &Model, id: &str) -> Option<Event> {
    model
        .agent_view
        .as_ref()
        .filter(|on| on.source.strip_prefix("plugin:") == Some(id))
        .map(|_| Event::AgentViewChanged { view: None })
}

/// Detaches surviving workers whose local lead pane closed in `events`.
fn unlead_orphans(model: &Model, mut events: Vec<Event>) -> Vec<Event> {
    let closed: std::collections::HashSet<PaneId> = events
        .iter()
        .filter_map(|e| match e {
            Event::PaneClosed { pane } => Some(*pane),
            _ => None,
        })
        .collect();
    if closed.is_empty() {
        return events;
    }
    let mut orphaned: Vec<PaneId> = model
        .panes
        .values()
        .filter(|p| {
            !closed.contains(&p.id)
                && matches!(p.lead, Some(termada_proto::Lead::Pane(lead)) if closed.contains(&lead))
        })
        .map(|p| p.id)
        .collect();
    orphaned.sort_unstable();
    events.extend(orphaned.into_iter().map(|pane| Event::PaneUnled { pane }));
    events
}

/// Checks `command` against `model` and returns the events it produces.
pub fn decide(model: &Model, command: &Command, now_ms: i64) -> Result<Decision, CommandError> {
    let d = decide_command(model, command, now_ms)?;
    let events = cancel_moot_requests(model, d.events, now_ms);
    Ok(Decision {
        events: unlead_orphans(model, events),
        ..d
    })
}

fn decide_command(model: &Model, command: &Command, now_ms: i64) -> Result<Decision, CommandError> {
    match command {
        Command::WorkspaceNew { .. }
        | Command::WorkspaceImport { .. }
        | Command::WorkspaceTokens { .. }
        | Command::WorkspaceRename { .. }
        | Command::WorkspaceClose { .. }
        | Command::TabNew { .. }
        | Command::TabRename { .. }
        | Command::TabClose { .. }
        | Command::PaneSplit { .. }
        | Command::PaneClose { .. }
        | Command::PaneClear { .. }
        | Command::PaneSize { .. }
        | Command::PaneSwap { .. }
        | Command::PaneResize { .. }
        | Command::PaneFlip { .. }
        | Command::PaneDivider { .. }
        | Command::TabEven { .. }
        | Command::PaneRename { .. }
        | Command::PaneLimit { .. }
        | Command::PaneLead { .. }
        | Command::PaneUnlead { .. }
        | Command::PaneWatchPr { .. }
        | Command::SessionReportPr { .. }
        | Command::SessionDiscoverPr { .. }
        | Command::SessionPrRedirected { .. }
        | Command::SessionRemovePr { .. }
        | Command::Within { .. }
        | Command::PaneRightClick { .. }
        | Command::PaneSendText { .. }
        | Command::PaneSendKeys { .. }
        | Command::PaneInterrupt { .. }
        | Command::PaneMove { .. }
        | Command::TabMove { .. }
        | Command::TabJoin { .. }
        | Command::WorkspaceMove { .. }
        | Command::WorkspaceReorder { .. } => decide::layout::decide(model, command, now_ms),
        Command::SessionPin { .. }
        | Command::SessionGroup { .. }
        | Command::SessionFork { .. }
        | Command::SessionStartFresh { .. }
        | Command::SessionSetBase { .. }
        | Command::SessionSnooze { .. }
        | Command::SessionSettle { .. }
        | Command::PaneRestart { .. }
        | Command::PaneSleep { .. }
        | Command::HandoffOffer { .. }
        | Command::HandoffAccept { .. }
        | Command::AgentStart { .. }
        | Command::SessionSave { .. }
        | Command::AgentSplit { .. }
        | Command::AgentViewSet { .. }
        | Command::AgentViewClear { .. }
        | Command::SessionSeen { .. } => decide::sessions::decide(model, command, now_ms),
        Command::WorkspaceGit { .. }
        | Command::PaneGit { .. }
        | Command::BriefingSeen { .. }
        | Command::RequestAnswer { .. }
        | Command::CommentAdd { .. }
        | Command::CommentEdit { .. }
        | Command::CommentDelete { .. }
        | Command::CommentSend { .. }
        | Command::MessageSend { .. }
        | Command::MessagesAck { .. }
        | Command::MessageResult { .. }
        | Command::ScheduleSet { .. }
        | Command::ScheduleDelete { .. }
        | Command::ScheduleRan { .. }
        | Command::TurnRestore { .. }
        | Command::ProcessStop { .. }
        | Command::GitStage { .. }
        | Command::TurnRestoreUndo { .. } => decide::work::decide(model, command, now_ms),
        Command::SessionArchive { .. }
        | Command::SessionDelete { .. }
        | Command::ArchiveKeyCreate
        | Command::ArchiveKeySaved
        | Command::ArchiveFree { .. }
        | Command::SessionUnarchive { .. } => decide::archive::decide(model, command),
        Command::PeerPair { .. }
        | Command::PeerRevoke { .. }
        | Command::PluginRegister { .. }
        | Command::PluginRemove { .. }
        | Command::PluginEnable { .. }
        | Command::PluginFailed { .. } => decide::outside::decide(model, command, now_ms),
    }
}

/// The answer for a command that reached a concern it does not belong to,
/// which the table in `decide_command` rules out.
fn misrouted() -> CommandError {
    CommandError::Invalid {
        reason: "this command reached the wrong handler".to_owned(),
    }
}

fn decision(reply: ReplyBody, events: Vec<Event>) -> Decision {
    Decision { reply, events }
}

/// The error for a plugin id the registry does not hold.
fn no_plugin(id: &str) -> CommandError {
    invalid(format!(
        "no plugin {id} is installed or linked; see `termada plugin list`"
    ))
}

fn invalid(reason: impl Into<String>) -> CommandError {
    CommandError::Invalid {
        reason: reason.into(),
    }
}

fn done(events: Vec<Event>) -> Decision {
    decision(ReplyBody::Done, events)
}

fn workspace(model: &Model, id: WorkspaceId) -> Result<&Workspace, CommandError> {
    model
        .workspaces
        .get(&id)
        .ok_or_else(|| CommandError::not_found("workspace", id))
}

/// Gives tab `t` `layout`; nothing when the layout is the one it has.
fn layout_change(t: &Tab, layout: Layout) -> Decision {
    if layout == t.layout {
        return done(Vec::new());
    }
    done(vec![Event::LayoutChanged { tab: t.id, layout }])
}

fn find_session(model: &Model, id: SessionId) -> Result<&Session, CommandError> {
    model
        .sessions
        .get(&id)
        .ok_or_else(|| CommandError::not_found("session", id))
}

fn tab(model: &Model, id: TabId) -> Result<&Tab, CommandError> {
    model
        .tabs
        .get(&id)
        .ok_or_else(|| CommandError::not_found("tab", id))
}

fn pane(model: &Model, id: PaneId) -> Result<&Pane, CommandError> {
    model
        .panes
        .get(&id)
        .ok_or_else(|| CommandError::not_found("pane", id))
}

fn non_empty(label: &str, what: &str) -> Result<String, CommandError> {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        return Err(invalid(format!("the {what} cannot be empty")));
    }
    Ok(trimmed.to_owned())
}

fn optional_label(label: &Option<String>) -> Option<String> {
    label
        .as_deref()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
}

/// Text typed into an agent waiting on the user could answer its prompt,
/// so it is refused. Keys stay allowed: they are how a prompt is answered on
/// purpose.
fn refuse_waiting(model: &Model, target: PaneId, now_ms: i64) -> Result<(), CommandError> {
    let Some(session) = model.session_in(target) else {
        return Ok(());
    };
    if rank(session, now_ms) != Attention::NeedsYou {
        return Ok(());
    }
    let state = session
        .pending
        .as_ref()
        .and_then(|p| p.message.as_deref())
        .map_or_else(|| "blocked".to_owned(), |m| format!("asking about {m}"));
    Err(CommandError::SessionBusy { state })
}

/// Whether an automatic Enter may still send what was typed for `session`:
/// the pane still shows it, and it waits on nothing Enter would answer.
pub fn may_submit(
    model: &Model,
    target: PaneId,
    session: SessionId,
    now_ms: i64,
) -> Result<(), CommandError> {
    input_accepted(model, target, Some(session), 1)?;
    refuse_waiting(model, target, now_ms)
}

fn input_accepted(
    model: &Model,
    target: PaneId,
    expect_session: Option<SessionId>,
    units: u32,
) -> Result<Decision, CommandError> {
    let p = pane(model, target)?;
    if matches!(p.status, PaneStatus::Exited { .. }) {
        return Err(CommandError::PaneExited);
    }
    if let Some(expected) = expect_session
        && expected != p.session
    {
        return Err(CommandError::SessionChanged {
            expected: expected.to_string(),
            actual: p.session.to_string(),
        });
    }
    Ok(done(vec![Event::InputAccepted {
        pane: target,
        units,
    }]))
}

#[cfg(test)]
mod tests;
