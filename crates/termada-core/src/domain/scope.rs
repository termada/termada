//! Scoped control's rule: which panes a command acts on, and whether a
//! caller in a scope may send it ([`termada_proto::scope`]).
//!
//! Opening panes and tabs, and reading, are open to every caller; the
//! panes opened join the caller's scopes. Acting on a pane, or on a tab or
//! workspace, takes every pane it holds to be in the caller's innermost
//! scope. What changes the whole machine (pairing, plugins, archives,
//! Herdr) is refused to a caller in a scope.

use crate::store::Decision;
use termada_proto::scope::{OUT_OF_SCOPE, ScopeRoot, within};
use termada_proto::{
    Command, CommandError, Event, Job, Model, MoveTarget, PaneId, SessionId, TabId,
};

/// What a command acts on.
enum Acts {
    /// Nothing that is there already: it opens something, or reads.
    Nothing,
    /// These panes.
    Panes(Vec<PaneId>),
    /// The whole machine, or something no pane holds; the words say what.
    Machine(&'static str),
}

/// The scopes a caller in `pane` is in; none outside a pane, or once it
/// has closed.
pub fn scopes_in(model: &Model, pane: PaneId) -> Vec<ScopeRoot> {
    model
        .panes
        .get(&pane)
        .map(|p| p.scopes.clone())
        .unwrap_or_default()
}

/// The scopes a caller from plugin `id` is in: its own when its manifest
/// limits it to the panes it opens.
pub fn scopes_of_plugin(model: &Model, id: &str) -> Vec<ScopeRoot> {
    model
        .plugins
        .get(id)
        .filter(|p| p.own_panes)
        .map(|_| vec![ScopeRoot::Plugin(id.to_owned())])
        .unwrap_or_default()
}

/// Refuses `command` from a caller in `scopes` when it acts on a pane
/// outside the innermost one, or on the whole machine.
pub fn check(model: &Model, scopes: &[ScopeRoot], command: &Command) -> Result<(), CommandError> {
    if scopes.is_empty() || answers_its_sender(model, scopes, command) {
        return Ok(());
    }
    refuse_outside(model, scopes, acts_on(model, command))
}

/// Whether `command` is a pane in `scopes` answering an agent that wrote to
/// it: the one thing a scoped agent may send outside its scope.
fn answers_its_sender(model: &Model, scopes: &[ScopeRoot], command: &Command) -> bool {
    let Command::MessageSend {
        to,
        from: Some(from),
        far: None,
        ..
    } = command
    else {
        return false;
    };
    let in_scope = model
        .panes
        .get(from)
        .is_some_and(|p| within(scopes, &p.scopes));
    let Some(session) = model.session_in(*from).filter(|_| in_scope) else {
        return false;
    };
    model.messages.values().any(|m| {
        m.to == session.id
            && m.from.as_ref().is_some_and(|sender| {
                sender.pane == *to
                    && model
                        .session_in(*to)
                        .is_some_and(|s| s.id == sender.session)
            })
    })
}

/// Whether `pane`, when the model has it, is outside `scopes`.
pub fn outside(model: &Model, scopes: &[ScopeRoot], pane: PaneId) -> bool {
    model
        .panes
        .get(&pane)
        .is_some_and(|p| !within(scopes, &p.scopes))
}

fn refuse_outside(model: &Model, scopes: &[ScopeRoot], acts: Acts) -> Result<(), CommandError> {
    let Some(root) = scopes.last() else {
        return Ok(());
    };
    let refused = |what: String| CommandError::OutOfScope {
        reason: format!("{what} {OUT_OF_SCOPE}: it may act only on {}", root.reach()),
    };
    match acts {
        Acts::Nothing => Ok(()),
        Acts::Machine(what) => Err(refused(what.to_owned())),
        Acts::Panes(panes) => match panes.into_iter().find(|&id| outside(model, scopes, id)) {
            Some(id) => Err(refused(format!("pane {id}"))),
            None => Ok(()),
        },
    }
}

/// `decision`, with every pane it creates in `scopes` as well.
pub(super) fn opened_within(decision: Decision, scopes: &[ScopeRoot]) -> Decision {
    let events = decision
        .events
        .into_iter()
        .map(|event| match event {
            Event::PaneCreated { mut pane, session } => {
                let own: Vec<ScopeRoot> = std::mem::take(&mut pane.scopes);
                pane.scopes = scopes.iter().cloned().chain(own).collect();
                Event::PaneCreated { pane, session }
            }
            other => other,
        })
        .collect();
    Decision { events, ..decision }
}

/// The scopes `pane` is in once limited to the panes it opens.
pub(super) fn limited(model: &Model, pane: PaneId) -> Option<Vec<ScopeRoot>> {
    let p = model.panes.get(&pane)?;
    let own = ScopeRoot::Pane(pane);
    (!p.scopes.contains(&own)).then(|| p.scopes.iter().cloned().chain([own]).collect())
}

fn tab_panes(model: &Model, tab: TabId) -> impl Iterator<Item = PaneId> + '_ {
    model
        .panes
        .values()
        .filter(move |p| p.tab == tab)
        .map(|p| p.id)
}

fn workspace_panes(model: &Model, workspace: termada_proto::WorkspaceId) -> Vec<PaneId> {
    model
        .tabs
        .values()
        .filter(|t| t.workspace == workspace)
        .flat_map(|t| tab_panes(model, t.id))
        .collect()
}

/// The pane a session is in; a session whose pane has gone, such as an
/// archived one, is no pane's.
fn session_pane(model: &Model, session: SessionId) -> Acts {
    match model.sessions.get(&session) {
        Some(s) if model.panes.contains_key(&s.pane) => Acts::Panes(vec![s.pane]),
        Some(_) => Acts::Machine("a session no open pane holds"),
        None if model.archived.contains_key(&session) => Acts::Machine("an archived session"),
        None => Acts::Nothing,
    }
}

fn acts_on(model: &Model, command: &Command) -> Acts {
    let panes = |ids: &[PaneId]| Acts::Panes(ids.to_vec());
    match command {
        Command::WorkspaceNew { .. }
        | Command::WorkspaceImport { .. }
        | Command::TabNew { .. }
        | Command::PaneSplit { .. }
        | Command::AgentViewSet { .. }
        | Command::AgentViewClear { .. } => Acts::Nothing,
        Command::WorkspaceRename { id, .. }
        | Command::WorkspaceTokens { id, .. }
        | Command::WorkspaceClose { id }
        | Command::WorkspaceMove { id, .. } => Acts::Panes(workspace_panes(model, *id)),
        Command::TabRename { id, .. } | Command::TabClose { id } => {
            Acts::Panes(tab_panes(model, *id).collect())
        }
        Command::TabEven { tab } | Command::TabMove { tab, .. } => {
            Acts::Panes(tab_panes(model, *tab).collect())
        }
        Command::TabJoin { tab, into } => Acts::Panes(
            tab_panes(model, *tab)
                .chain(tab_panes(model, *into))
                .collect(),
        ),
        Command::PaneClose { pane }
        | Command::PaneClear { pane }
        | Command::PaneSize { pane, .. }
        | Command::PaneFlip { pane }
        | Command::PaneResize { pane, .. }
        | Command::PaneRename { pane, .. }
        | Command::PaneRightClick { pane, .. }
        | Command::PaneSendText { pane, .. }
        | Command::PaneSendKeys { pane, .. }
        | Command::PaneInterrupt { pane, .. }
        | Command::GitStage { pane, .. }
        | Command::ProcessStop { pane, .. }
        | Command::AgentStart { pane, .. }
        | Command::PaneLimit { pane }
        | Command::PaneLead { pane, .. }
        | Command::PaneUnlead { pane }
        | Command::PaneWatchPr { pane, .. }
        | Command::SessionReportPr { pane, .. }
        | Command::SessionDiscoverPr { pane, .. }
        | Command::SessionPrRedirected { pane, .. }
        | Command::SessionRemovePr { pane, .. }
        | Command::PaneRestart { pane }
        | Command::PaneSleep { pane }
        | Command::AgentSplit { pane, .. }
        | Command::SessionSave { pane }
        | Command::HandoffAccept { pane }
        | Command::MessageSend { to: pane, .. }
        | Command::MessagesAck { pane, .. }
        | Command::MessageResult { pane, .. } => panes(&[*pane]),
        Command::HandoffOffer { from, to, .. } => panes(&[*from, *to]),
        Command::PaneMove { pane, to } => match to {
            MoveTarget::Beside { pane: beside, .. } => panes(&[*pane, *beside]),
            MoveTarget::NewTab
            | MoveTarget::Tab(_)
            | MoveTarget::Workspace(_)
            | MoveTarget::NewWorkspace => panes(&[*pane]),
        },
        Command::PaneSwap { a, b } | Command::PaneDivider { a, b, .. } => panes(&[*a, *b]),
        Command::SessionPin { session, .. }
        | Command::SessionGroup { session, .. }
        | Command::SessionSetBase { session, .. }
        | Command::SessionSnooze { session, .. }
        | Command::SessionSettle { session, .. }
        | Command::SessionFork { session }
        | Command::SessionStartFresh { session }
        | Command::SessionSeen { session }
        | Command::CommentAdd { session, .. }
        | Command::CommentSend { session }
        | Command::SessionArchive { session }
        | Command::SessionUnarchive { session }
        | Command::SessionDelete { session } => session_pane(model, *session),
        Command::CommentEdit { comment, .. } | Command::CommentDelete { comment } => {
            match model.comments.get(comment) {
                Some(c) => session_pane(model, c.session),
                None => Acts::Nothing,
            }
        }
        Command::TurnRestore { turn, .. } | Command::TurnRestoreUndo { turn } => {
            match model.turns.get(turn) {
                Some(t) => session_pane(model, t.session),
                None => Acts::Nothing,
            }
        }
        Command::RequestAnswer { request, .. } => match model.requests.get(request) {
            Some(r) => panes(&[r.pane]),
            None => Acts::Nothing,
        },
        Command::WorkspaceReorder { .. } => Acts::Machine("the order of every workspace"),
        Command::ArchiveKeyCreate | Command::ArchiveKeySaved | Command::ArchiveFree { .. } => {
            Acts::Machine("the archive")
        }
        Command::BriefingSeen { .. } => Acts::Machine("the briefing"),
        // A schedule runs later, outside whatever scope set it.
        Command::ScheduleSet { .. }
        | Command::ScheduleDelete { .. }
        | Command::ScheduleRan { .. } => Acts::Machine("the schedules"),
        Command::WorkspaceGit { .. } | Command::PaneGit { .. } => Acts::Machine("what git found"),
        Command::PeerPair { .. } | Command::PeerRevoke { .. } => Acts::Machine("pairing"),
        Command::PluginRegister { .. }
        | Command::PluginRemove { .. }
        | Command::PluginEnable { .. }
        | Command::PluginFailed { .. } => Acts::Machine("the plugins"),
        // Only the daemon wraps a command, once.
        Command::Within { .. } => Acts::Machine("a wrapped command"),
    }
}

/// Refuses machine work from a caller in `scopes` that acts on a pane
/// outside its innermost one, changes the whole machine, or runs a plugin
/// command, which would run outside the scope.
pub fn check_job(model: &Model, scopes: &[ScopeRoot], job: &Job) -> Result<(), CommandError> {
    if scopes.is_empty() {
        return Ok(());
    }
    let acts = match job {
        Job::WorktreeNew { .. }
        | Job::Clone { .. }
        | Job::SaveText { .. }
        | Job::ResolveFile { .. }
        | Job::ConfigFile
        | Job::Spawn { .. }
        | Job::Rules { .. }
        | Job::UpdateCheck
        | Job::Status { .. }
        | Job::Unconnected
        | Job::Folders { .. }
        | Job::MakeFolder { .. }
        | Job::NewProject { .. }
        | Job::Tools { .. }
        | Job::PluginListings => Acts::Nothing,
        Job::WorktreeRemove { workspace, .. } => Acts::Panes(workspace_panes(model, *workspace)),
        Job::PutAttachment { pane, .. }
        | Job::Triage { pane }
        | Job::Handoff { pane, .. }
        | Job::PrMerge { pane, .. }
        | Job::PrAction { pane, .. }
        | Job::PrRerun { pane, .. } => Acts::Panes(vec![*pane]),
        Job::PluginAction(_) => Acts::Machine("a plugin's action"),
        Job::Invite { .. } => Acts::Machine("pairing"),
        Job::InstallPart(_) | Job::ReadBuild { .. } | Job::Update => {
            Acts::Machine("Termada's build")
        }
        Job::Connect { .. } | Job::NotNow { .. } => Acts::Machine("connecting agents"),
        Job::ToolInstall { .. } | Job::ToolUpdate { .. } => Acts::Machine("the installed agents"),
    };
    refuse_outside(model, scopes, acts)
}
