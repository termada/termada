//! How events change the model. Pure, and shared by the daemon (inside its
//! store transaction) and every client (to follow the event stream).

mod archive;
mod layout;
mod outside;
mod sessions;
mod work;

use std::collections::BTreeMap;

use crate::agent_message::{MESSAGES_KEPT_MS, MessageStatus};
use crate::check::CHECKS_KEPT;
use crate::comment::{CommentStatus, DELIVERED_KEPT_MS};
use crate::event::Event;
use crate::ids::{CommentId, MessageId, RequestId, SessionId, TurnId};
use crate::model::{AgentState, Model, PaneStatus, Pending, Session, StateSource};
use crate::request::{Request, RequestStatus, Resolution};
use crate::turn::{TURNS_KEPT, TurnEdge, TurnPlace, TurnSource};

impl Model {
    /// Applies one event.
    pub fn apply(&mut self, event: &Event) {
        match event {
            Event::WorkspaceCreated { .. }
            | Event::WorkspaceRenamed { .. }
            | Event::WorkspaceClosed { .. }
            | Event::TabCreated { .. }
            | Event::TabRenamed { .. }
            | Event::TabClosed { .. }
            | Event::LayoutChanged { .. }
            | Event::PaneMoved { .. }
            | Event::TabMoved { .. }
            | Event::WorkspacesReordered { .. }
            | Event::WorkspaceMoved { .. }
            | Event::PaneCreated { .. }
            | Event::PaneStarted { .. }
            | Event::PaneExited { .. }
            | Event::PaneRestarted { .. }
            | Event::PaneClosed { .. }
            | Event::PaneRenamed { .. }
            | Event::PaneRightClick { .. }
            | Event::PaneLimited { .. }
            | Event::PaneLed { .. }
            | Event::PaneUnled { .. }
            | Event::PanePrWatched { .. }
            | Event::PaneSizePinned { .. }
            | Event::PaneCwdChanged { .. }
            | Event::WorkspaceTokens { .. }
            | Event::WorkspaceGit { .. }
            | Event::PaneGit { .. } => self.apply_layout(event),
            Event::InputAccepted { .. }
            | Event::SessionAgentChanged { .. }
            | Event::SessionIdentified { .. }
            | Event::SessionActivity { .. }
            | Event::SessionPending { .. }
            | Event::SessionTurnFinished { .. }
            | Event::SessionTokens { .. }
            | Event::SessionTitled { .. }
            | Event::SessionBaseChosen { .. }
            | Event::SessionPinned { .. }
            | Event::SessionGrouped { .. }
            | Event::SessionSlept { .. }
            | Event::SessionWakesItself { .. }
            | Event::SessionSnoozed { .. }
            | Event::SessionSettled { .. }
            | Event::SessionQuiet { .. }
            | Event::SessionModeChanged { .. }
            | Event::SessionUsage { .. }
            | Event::SessionSeen { .. }
            | Event::SessionNoticed { .. }
            | Event::SubagentSeen { .. }
            | Event::SubagentEnded { .. }
            | Event::SessionNotSaving { .. }
            | Event::SessionSaving { .. }
            | Event::SessionBackground { .. }
            | Event::SessionPlanned { .. }
            | Event::SessionPrUpdated { .. }
            | Event::SessionPrRedirected { .. }
            | Event::SessionPrRemoved { .. }
            | Event::SessionNoticeDelivered { .. }
            | Event::SessionArchived { .. }
            | Event::SessionUnarchived { .. }
            | Event::AgentViewChanged { .. } => self.apply_sessions(event),
            Event::RequestOpened { .. }
            | Event::RequestAnswering { .. }
            | Event::RequestAnswerFailed { .. }
            | Event::RequestResolved { .. }
            | Event::TurnStarted { .. }
            | Event::TurnReported { .. }
            | Event::TurnAuthored { .. }
            | Event::TurnEnded { .. }
            | Event::TurnCheckpointed { .. }
            | Event::TurnSummarized { .. }
            | Event::TurnChangesUnavailable { .. }
            | Event::TurnRestored { .. }
            | Event::CheckpointsPruned { .. }
            | Event::TurnRestoreUndone { .. }
            | Event::TurnChecked { .. }
            | Event::CommentAdded { .. }
            | Event::CommentEdited { .. }
            | Event::CommentDeleted { .. }
            | Event::CommentsSending { .. }
            | Event::CommentsSent { .. }
            | Event::CommentsDelivered { .. }
            | Event::CommentsReturned { .. }
            | Event::MessageQueued { .. }
            | Event::MessageAnswered { .. }
            | Event::ScheduleSet { .. }
            | Event::ScheduleDeleted { .. }
            | Event::ScheduleRan { .. }
            | Event::MessagesTyped { .. }
            | Event::MessagesDelivered { .. }
            | Event::MessagesFailed { .. }
            | Event::BriefingSeen { .. } => self.apply_work(event),
            Event::ArchivedDeleted { .. }
            | Event::ArchiveKeySaved
            | Event::ArchiveUploadStarted { .. }
            | Event::ArchivePartUploaded { .. }
            | Event::ArchiveUploadVerified { .. }
            | Event::ArchiveUploadFailed { .. }
            | Event::ArchiveFreed { .. }
            | Event::ArchiveBundleRemoved { .. } => self.apply_archive(event),
            Event::PeerPaired { .. }
            | Event::PeerRevoked { .. }
            | Event::PluginRegistered { .. }
            | Event::PluginRemoved { .. }
            | Event::PluginFailed { .. }
            | Event::PluginEnabled { .. } => self.apply_outside(event),
        }
    }

    /// The copy of `session`'s bundle in `store`.
    fn upload_mut(&mut self, session: &SessionId, store: &str) -> Option<&mut crate::Upload> {
        self.archived.get_mut(session)?.uploads.get_mut(store)
    }

    /// Moves comments to `status`, with the reason for a failed delivery.
    fn set_comments(
        &mut self,
        ids: &[CommentId],
        status: CommentStatus,
        reason: Option<&String>,
        at_ms: i64,
    ) {
        for id in ids {
            if let Some(c) = self.comments.get_mut(id) {
                c.status = status;
                c.reason = reason.cloned();
                c.changed_ms = at_ms;
            }
        }
    }

    /// Moves messages to `status`, with the reason for a failure.
    fn set_messages(
        &mut self,
        ids: &[MessageId],
        status: MessageStatus,
        reason: Option<&String>,
        at_ms: i64,
    ) {
        for id in ids {
            if let Some(m) = self.messages.get_mut(id) {
                m.status = status;
                m.reason = reason.cloned();
                m.changed_ms = at_ms;
            }
        }
    }

    /// Points the session's waiting marker at its oldest open request, or
    /// clears it when none is left and the agent is not blocked.
    fn refresh_pending(&mut self, session: SessionId, at_ms: i64) {
        let pending = request_pending(&self.requests, session);
        if let Some(s) = self.sessions.get_mut(&session) {
            if pending.is_some() || s.activity != AgentState::Blocked {
                s.pending = pending;
            }
            // A question from the agent brings a settled session back.
            s.settled &= s.pending.is_none();
            s.last_change_ms = at_ms;
        }
    }
}

/// How long resolved requests stay in the model, so a late answer can be
/// told who answered first.
const RESOLVED_KEPT_MS: i64 = 24 * 3_600_000;

/// A turn of `s` finished at `at_ms`: finished now, or held while
/// subagents it started still run.
fn finish(s: &mut Session, at_ms: i64) {
    if s.awaits_background() {
        s.held_finish_ms = Some(at_ms);
    } else {
        s.finished_unseen = true;
        s.last_finished_ms = Some(at_ms);
    }
}

/// A held finish of `s` counts at `at_ms` once its subagents have ended,
/// unless the agent is working again.
fn release_finish(s: &mut Session, at_ms: i64) {
    if s.held_finish_ms.is_some() && !s.awaits_background() {
        s.held_finish_ms = None;
        if s.activity != AgentState::Working {
            s.finished_unseen = true;
            s.last_finished_ms = Some(at_ms);
        }
    }
}

/// The waiting marker for a session's oldest open request.
fn request_pending(requests: &BTreeMap<RequestId, Request>, session: SessionId) -> Option<Pending> {
    requests
        .values()
        .filter(|r| r.session == session && r.status.is_open())
        .min_by_key(|r| r.opened_ms)
        .map(|r| Pending {
            kind: r.kind.pending_kind(),
            message: Some(r.title.clone()),
            since_ms: r.opened_ms,
        })
}

/// Inserts `item` at `index`, or last when `index` is past the end.
fn insert_at<T>(list: &mut Vec<T>, item: T, index: u32) {
    let at = usize::try_from(index).unwrap_or(usize::MAX).min(list.len());
    list.insert(at, item);
}
