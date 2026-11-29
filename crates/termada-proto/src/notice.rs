//! What is worth telling the user about: pure, two models in, notices out.
//! The window shows them and the daemon runs the notice command for them.

use crate::attention::{Attention, rank};
use crate::{ExitReason, Model, PaneId, PaneStatus, Session};

/// Something worth telling the user about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// The pane it concerns.
    pub pane: PaneId,
    /// The first line.
    pub title: String,
    /// The second line.
    pub body: String,
    /// What happened.
    pub kind: NoticeKind,
}

/// What a notice is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    /// A session started waiting on the user.
    NeedsYou,
    /// An agent finished a turn.
    Finished,
    /// An agent's program ended unexpectedly.
    Exited,
}

/// The notices for what changed from `before` to `after`; only
/// `before`'s panes and sessions are read. The pane shown and focused
/// gets none while the host terminal has focus.
pub fn notices(
    before: &Model,
    after: &Model,
    visible: Option<PaneId>,
    host_focused: bool,
) -> Vec<Notice> {
    after
        .sessions
        .values()
        .filter(|s| !(host_focused && visible == Some(s.pane)))
        .filter_map(|s| {
            let old = before.session_in(s.pane);
            let kind = what_changed(before, after, old, s)?;
            Some(notice(after, s, kind))
        })
        .collect()
}

/// How a pane's program ended, as said after its name.
pub fn exit_words(code: Option<i32>, reason: ExitReason) -> String {
    match (reason, code) {
        (ExitReason::ProcessEnded, Some(code)) => format!("exited with code {code}"),
        (ExitReason::ProcessEnded, None) => "exited".into(),
        (ExitReason::KeeperGone, _) => "lost its terminal".into(),
        (ExitReason::SpawnFailed, _) => "could not start".into(),
        (ExitReason::WaitingToResume, _) => "waiting to resume".into(),
    }
}

/// What became worth a notice for one session, if anything.
fn what_changed(
    before: &Model,
    after: &Model,
    old: Option<&Session>,
    new: &Session,
) -> Option<NoticeKind> {
    let needs = |s: &Session| rank(s, 0) == Attention::NeedsYou;
    if needs(new) && !old.is_some_and(needs) {
        return Some(NoticeKind::NeedsYou);
    }
    if new.finished_unseen && !old.is_some_and(|s| s.finished_unseen) {
        return Some(NoticeKind::Finished);
    }
    let exited = |m: &Model| {
        m.panes
            .get(&new.pane)
            .is_some_and(|p| matches!(p.status, PaneStatus::Exited { .. }))
    };
    let unexpected = after
        .panes
        .get(&new.pane)
        .is_some_and(|p| p.status.ended_unexpectedly());
    (new.agent.is_some() && unexpected && !exited(before)).then_some(NoticeKind::Exited)
}

fn notice(model: &Model, s: &Session, kind: NoticeKind) -> Notice {
    let who = s.agent.clone().unwrap_or_else(|| "a pane".into());
    let title = match kind {
        NoticeKind::NeedsYou => format!("{who} needs you"),
        NoticeKind::Finished => format!("{who} finished"),
        NoticeKind::Exited => match model.panes.get(&s.pane).map(|p| &p.status) {
            Some(PaneStatus::Exited { code, reason }) => {
                format!("{who} {}", exit_words(*code, *reason))
            }
            _ => format!("{who} lost its terminal"),
        },
    };
    let detail = match kind {
        NoticeKind::NeedsYou => s
            .pending
            .as_ref()
            .and_then(|p| p.message.clone())
            .or_else(|| s.title.clone()),
        NoticeKind::Finished | NoticeKind::Exited => s.title.clone(),
    };
    let workspace = workspace_label(model, s.pane).unwrap_or_default();
    let body = match detail {
        Some(d) => format!("{workspace}: {d}"),
        None => workspace,
    };
    Notice {
        pane: s.pane,
        title,
        body,
        kind,
    }
}

/// True while what `notice` says is still so and its pane is not the one
/// the user is looking at: a held notice that is no longer so is dropped.
pub fn still_so(
    notice: &Notice,
    model: &Model,
    visible: Option<PaneId>,
    host_focused: bool,
) -> bool {
    if host_focused && visible == Some(notice.pane) {
        return false;
    }
    let Some(s) = model.session_in(notice.pane) else {
        return false;
    };
    match notice.kind {
        NoticeKind::NeedsYou => rank(s, 0) == Attention::NeedsYou,
        NoticeKind::Finished => s.finished_unseen,
        NoticeKind::Exited => model
            .panes
            .get(&notice.pane)
            .is_some_and(|p| matches!(p.status, PaneStatus::Exited { .. })),
    }
}

/// The name of the workspace `pane` is in.
pub fn workspace_label(model: &Model, pane: PaneId) -> Option<String> {
    let ws = model.workspace_of(pane)?;
    Some(model.workspaces.get(&ws)?.label.clone())
}
