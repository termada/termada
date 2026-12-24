//! `termada events`: what changes in the daemon, as one JSON line each.
//!
//! The lines come from comparing the model before and after each logged
//! event, so they name what a script cares about (a pane closed, an agent
//! finished) however the daemon's log records it.

use std::collections::BTreeMap;
use std::io::Write;

use anyhow::anyhow;
use clap::ValueEnum;
use serde::Serialize;
use termada_core::Paths;
use termada_proto::{
    ClientMsg, CommentId, Model, PaneId, PaneStatus, RequestId, RequestKind, RequestStatus,
    ServerMsg, TabId, TurnId, TurnOutcome, WorkspaceId,
};

use crate::agent::{self, Status};
use crate::client::Client;

/// What a line says happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum Kind {
    #[value(name = "workspace.created")]
    WorkspaceCreated,
    #[value(name = "workspace.renamed")]
    WorkspaceRenamed,
    #[value(name = "workspace.closed")]
    WorkspaceClosed,
    #[value(name = "tab.created")]
    TabCreated,
    #[value(name = "tab.renamed")]
    TabRenamed,
    #[value(name = "tab.closed")]
    TabClosed,
    #[value(name = "pane.created")]
    PaneCreated,
    #[value(name = "pane.renamed")]
    PaneRenamed,
    #[value(name = "pane.moved")]
    PaneMoved,
    #[value(name = "pane.exited")]
    PaneExited,
    #[value(name = "pane.closed")]
    PaneClosed,
    #[value(name = "pane.agent_detected")]
    AgentDetected,
    #[value(name = "pane.agent_status_changed")]
    AgentStatusChanged,
    #[value(name = "turn.started")]
    TurnStarted,
    #[value(name = "turn.finished")]
    TurnFinished,
    #[value(name = "request.asked")]
    RequestAsked,
    #[value(name = "request.answered")]
    RequestAnswered,
    #[value(name = "comment.added")]
    CommentAdded,
    #[value(name = "pr.updated")]
    PrUpdated,
}

impl Kind {
    /// The name a line carries as its `type`.
    fn name(self) -> &'static str {
        match self {
            Self::WorkspaceCreated => "workspace.created",
            Self::WorkspaceRenamed => "workspace.renamed",
            Self::WorkspaceClosed => "workspace.closed",
            Self::TabCreated => "tab.created",
            Self::TabRenamed => "tab.renamed",
            Self::TabClosed => "tab.closed",
            Self::PaneCreated => "pane.created",
            Self::PaneRenamed => "pane.renamed",
            Self::PaneMoved => "pane.moved",
            Self::PaneExited => "pane.exited",
            Self::PaneClosed => "pane.closed",
            Self::AgentDetected => "pane.agent_detected",
            Self::AgentStatusChanged => "pane.agent_status_changed",
            Self::TurnStarted => "turn.started",
            Self::TurnFinished => "turn.finished",
            Self::RequestAsked => "request.asked",
            Self::RequestAnswered => "request.answered",
            Self::CommentAdded => "comment.added",
            Self::PrUpdated => "pr.updated",
        }
    }
}

/// One line of output.
#[derive(Debug, Serialize)]
struct Line {
    #[serde(rename = "type")]
    kind: &'static str,
    at_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace: Option<WorkspaceId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tab: Option<TabId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pane: Option<PaneId>,
    /// The workspace's, tab's or pane's name, or the agent's or request's name.
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<Status>,
    #[serde(skip_serializing_if = "Option::is_none")]
    previous_status: Option<Status>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    turn: Option<TurnId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    turn_number: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    outcome: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    files_changed: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    request: Option<RequestId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    request_kind: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    request_status: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    comment: Option<CommentId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pr_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pr_number: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pr_state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pr_draft: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pr_review: Option<String>,
}

/// What a pane looks like to a script.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PaneLook {
    workspace: Option<WorkspaceId>,
    tab: TabId,
    label: Option<String>,
    exited: Option<Option<i32>>,
    agent: Option<String>,
    status: Option<Status>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TurnLook {
    pane: Option<PaneId>,
    workspace: Option<WorkspaceId>,
    tab: Option<TabId>,
    number: u32,
    agent: Option<String>,
    outcome: Option<TurnOutcome>,
    summary: Option<String>,
    files_changed: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RequestLook {
    pane: PaneId,
    workspace: Option<WorkspaceId>,
    tab: Option<TabId>,
    agent: Option<String>,
    kind: RequestKind,
    status: RequestStatus,
    title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CommentLook {
    pane: Option<PaneId>,
    workspace: Option<WorkspaceId>,
    tab: Option<TabId>,
    path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PrLook {
    workspace: Option<WorkspaceId>,
    tab: Option<TabId>,
    pane: PaneId,
    agent: Option<String>,
    number: u64,
    title: Option<String>,
    state: Option<String>,
    draft: bool,
    review: Option<String>,
    checks: (u16, u16, u16),
}

/// The parts of the model the lines compare.
#[derive(Debug, Default)]
struct Look {
    workspaces: BTreeMap<WorkspaceId, String>,
    tabs: BTreeMap<TabId, (WorkspaceId, Option<String>)>,
    panes: BTreeMap<PaneId, PaneLook>,
    turns: BTreeMap<TurnId, TurnLook>,
    requests: BTreeMap<RequestId, RequestLook>,
    comments: BTreeMap<CommentId, CommentLook>,
    prs: BTreeMap<(PaneId, String), PrLook>,
}

fn outcome_name(outcome: TurnOutcome) -> &'static str {
    match outcome {
        TurnOutcome::Finished => "finished",
        TurnOutcome::Interrupted => "interrupted",
        TurnOutcome::Failed => "failed",
    }
}

fn request_kind_name(kind: RequestKind) -> &'static str {
    match kind {
        RequestKind::Permission => "permission",
        RequestKind::Question => "question",
        RequestKind::Plan => "plan",
    }
}

fn request_status_name(status: RequestStatus) -> &'static str {
    match status {
        RequestStatus::Pending => "pending",
        RequestStatus::Answering => "answering",
        RequestStatus::Answered => "answered",
        RequestStatus::AnsweredInAgent => "answered_in_agent",
        RequestStatus::Released => "released",
        RequestStatus::Cancelled => "cancelled",
        RequestStatus::Unconfirmed => "unconfirmed",
    }
}

fn look(model: &Model) -> Look {
    Look {
        workspaces: model
            .workspaces
            .values()
            .map(|w| (w.id, w.label.clone()))
            .collect(),
        tabs: model
            .tabs
            .values()
            .map(|t| (t.id, (t.workspace, t.label.clone())))
            .collect(),
        panes: model
            .panes
            .values()
            .map(|p| {
                let session = model.sessions.get(&p.session);
                let agent = session.and_then(|s| s.agent.clone());
                let look = PaneLook {
                    workspace: model.workspace_of(p.id),
                    tab: p.tab,
                    label: p.label.clone(),
                    exited: match p.status {
                        PaneStatus::Exited { code, .. } => Some(code),
                        _ => None,
                    },
                    status: session.filter(|_| agent.is_some()).map(agent::status),
                    agent,
                };
                (p.id, look)
            })
            .collect(),
        turns: model
            .turns
            .values()
            .map(|t| {
                let session = model.sessions.get(&t.session);
                let pane = session.map(|s| s.pane);
                let workspace = pane.and_then(|p| model.workspace_of(p));
                let tab = pane.and_then(|p| model.panes.get(&p)).map(|p| p.tab);
                let agent = session.and_then(|s| s.agent.clone());
                (
                    t.id,
                    TurnLook {
                        pane,
                        workspace,
                        tab,
                        number: t.number,
                        agent,
                        outcome: t.outcome,
                        summary: t.summary.clone(),
                        files_changed: t.changed(),
                    },
                )
            })
            .collect(),
        requests: model
            .requests
            .values()
            .map(|r| {
                let workspace = model.workspace_of(r.pane);
                let tab = model.panes.get(&r.pane).map(|p| p.tab);
                (
                    r.id,
                    RequestLook {
                        pane: r.pane,
                        workspace,
                        tab,
                        agent: r.agent.clone(),
                        kind: r.kind,
                        status: r.status,
                        title: r.title.clone(),
                    },
                )
            })
            .collect(),
        comments: model
            .comments
            .values()
            .map(|c| {
                let pane = model.sessions.get(&c.session).map(|s| s.pane);
                let workspace = pane.and_then(|p| model.workspace_of(p));
                let tab = pane.and_then(|p| model.panes.get(&p)).map(|p| p.tab);
                (
                    c.id,
                    CommentLook {
                        pane,
                        workspace,
                        tab,
                        path: c.path.display().to_string(),
                    },
                )
            })
            .collect(),
        prs: model
            .sessions
            .values()
            .flat_map(|s| {
                let workspace = model.workspace_of(s.pane);
                let tab = model.panes.get(&s.pane).map(|p| p.tab);
                s.prs.iter().map(move |pr| {
                    (
                        (s.pane, pr.url.clone()),
                        PrLook {
                            workspace,
                            tab,
                            pane: s.pane,
                            agent: s.agent.clone(),
                            number: pr.number,
                            title: pr.title.clone(),
                            state: pr.state.clone(),
                            draft: pr.draft,
                            review: pr.review.clone(),
                            checks: (pr.checks_passed, pr.checks_failed, pr.checks_pending),
                        },
                    )
                })
            })
            .collect(),
    }
}

/// The lines for what changed from `before` to `after`, which `model` is.
fn lines(before: &Look, after: &Look, model: &Model, at_ms: i64) -> Vec<Line> {
    let base = |kind: Kind| Line {
        kind: kind.name(),
        at_ms,
        workspace: None,
        tab: None,
        pane: None,
        name: None,
        agent: None,
        status: None,
        previous_status: None,
        exit_code: None,
        turn: None,
        turn_number: None,
        outcome: None,
        summary: None,
        files_changed: None,
        request: None,
        request_kind: None,
        request_status: None,
        comment: None,
        path: None,
        pr_url: None,
        pr_number: None,
        pr_state: None,
        pr_draft: None,
        pr_review: None,
    };
    let mut out = Vec::new();
    for (id, label) in &after.workspaces {
        let kind = match before.workspaces.get(id) {
            None => Kind::WorkspaceCreated,
            Some(old) if old != label => Kind::WorkspaceRenamed,
            Some(_) => continue,
        };
        out.push(Line {
            workspace: Some(*id),
            name: Some(label.clone()),
            ..base(kind)
        });
    }
    for (id, (ws, label)) in &after.tabs {
        let kind = match before.tabs.get(id) {
            None => Kind::TabCreated,
            Some((_, old)) if old != label => Kind::TabRenamed,
            Some(_) => continue,
        };
        out.push(Line {
            workspace: Some(*ws),
            tab: Some(*id),
            name: label.clone(),
            ..base(kind)
        });
    }
    for (id, new) in &after.panes {
        let pane = |kind: Kind| Line {
            workspace: new.workspace,
            tab: Some(new.tab),
            pane: Some(*id),
            name: Some(agent::name_of(model, *id)),
            agent: new.agent.clone(),
            ..base(kind)
        };
        let Some(old) = before.panes.get(id) else {
            out.push(pane(Kind::PaneCreated));
            continue;
        };
        if old.label != new.label {
            out.push(pane(Kind::PaneRenamed));
        }
        if old.tab != new.tab {
            out.push(pane(Kind::PaneMoved));
        }
        if let (None, Some(code)) = (old.exited, new.exited) {
            out.push(Line {
                exit_code: code,
                ..pane(Kind::PaneExited)
            });
        }
        if new.agent.is_some() && old.agent != new.agent {
            out.push(Line {
                status: new.status,
                ..pane(Kind::AgentDetected)
            });
        } else if new.status.is_some() && old.status != new.status {
            out.push(Line {
                status: new.status,
                previous_status: old.status,
                ..pane(Kind::AgentStatusChanged)
            });
        }
    }
    let closed = |kind: Kind| Line { ..base(kind) };
    for (id, old) in &before.panes {
        if !after.panes.contains_key(id) {
            out.push(Line {
                workspace: old.workspace,
                tab: Some(old.tab),
                pane: Some(*id),
                agent: old.agent.clone(),
                ..closed(Kind::PaneClosed)
            });
        }
    }
    for (id, (ws, _)) in &before.tabs {
        if !after.tabs.contains_key(id) {
            out.push(Line {
                workspace: Some(*ws),
                tab: Some(*id),
                ..closed(Kind::TabClosed)
            });
        }
    }
    for id in before.workspaces.keys() {
        if !after.workspaces.contains_key(id) {
            out.push(Line {
                workspace: Some(*id),
                ..closed(Kind::WorkspaceClosed)
            });
        }
    }
    for (id, new) in &after.turns {
        let turn_line = |kind: Kind| Line {
            workspace: new.workspace,
            tab: new.tab,
            pane: new.pane,
            name: new.pane.map(|p| agent::name_of(model, p)),
            agent: new.agent.clone(),
            turn: Some(*id),
            turn_number: Some(new.number),
            ..base(kind)
        };
        let old = before.turns.get(id);
        if old.is_none() {
            out.push(turn_line(Kind::TurnStarted));
        }
        if let Some(outcome) = new.outcome
            && old.is_none_or(|prev| prev.outcome.is_none())
        {
            out.push(Line {
                outcome: Some(outcome_name(outcome)),
                summary: new.summary.clone(),
                files_changed: new.files_changed,
                ..turn_line(Kind::TurnFinished)
            });
        }
    }
    for (id, new) in &after.requests {
        let request_line = |kind: Kind| Line {
            workspace: new.workspace,
            tab: new.tab,
            pane: Some(new.pane),
            name: Some(new.title.clone()),
            agent: new.agent.clone(),
            request: Some(*id),
            request_kind: Some(request_kind_name(new.kind)),
            ..base(kind)
        };
        let old = before.requests.get(id);
        if old.is_none() && new.status.is_open() {
            out.push(request_line(Kind::RequestAsked));
        } else if old.is_some_and(|prev| prev.status.is_open()) && !new.status.is_open() {
            out.push(Line {
                request_status: Some(request_status_name(new.status)),
                ..request_line(Kind::RequestAnswered)
            });
        }
    }
    for (id, new) in &after.comments {
        if !before.comments.contains_key(id) {
            out.push(Line {
                workspace: new.workspace,
                tab: new.tab,
                pane: new.pane,
                comment: Some(*id),
                path: Some(new.path.clone()),
                ..base(Kind::CommentAdded)
            });
        }
    }
    for ((_, url), new) in &after.prs {
        if before.prs.get(&(new.pane, url.clone())) != Some(new) {
            out.push(Line {
                workspace: new.workspace,
                tab: new.tab,
                pane: Some(new.pane),
                name: new.title.clone(),
                agent: new.agent.clone(),
                pr_url: Some(url.clone()),
                pr_number: Some(new.number),
                pr_state: new.state.clone(),
                pr_draft: Some(new.draft),
                pr_review: new.review.clone(),
                ..base(Kind::PrUpdated)
            });
        }
    }
    out
}

/// `termada events`: prints a line for each change of the kinds in
/// `kinds` (every kind when empty) that concerns `pane` (every pane when
/// `None`), until the daemon goes away or output closes.
pub fn run(kinds: Vec<Kind>, pane: Option<String>) -> anyhow::Result<()> {
    let mut client = Client::connect(&Paths::resolve()?)?;
    let pane = match pane {
        Some(target) => Some(agent::find_pane(&client.model()?, &target)?),
        None => None,
    };
    client.send(&ClientMsg::Subscribe { from_seq: None })?;
    let mut model = match client.next()? {
        ServerMsg::Snapshot { model, .. } => model,
        other => return Err(anyhow!("the daemon answered with {other:?}")),
    };
    let mut seen = look(&model);
    let mut out = std::io::stdout().lock();
    loop {
        let ServerMsg::Event(envelope) = client.next()? else {
            continue;
        };
        model.apply(&envelope.event);
        let now = look(&model);
        for line in lines(&seen, &now, &model, envelope.at_ms) {
            let wanted = kinds.is_empty() || kinds.iter().any(|k| k.name() == line.kind);
            if wanted && (pane.is_none() || line.pane == pane) {
                // A closed pipe ends the stream, as `head` expects.
                if writeln!(out, "{}", serde_json::to_string(&line)?)
                    .and_then(|()| out.flush())
                    .is_err()
                {
                    return Ok(());
                }
            }
        }
        seen = now;
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use termada_proto::{
        Answer, AnswerBy, Comment, CommentStatus, DiffScope, Pane, Request, RequestMatch, Session,
        Tab, Turn, TurnSource, Workspace,
    };

    use super::*;

    fn sample_model() -> (Model, WorkspaceId, TabId, PaneId, termada_proto::SessionId) {
        let mut model = Model::default();
        let ws = WorkspaceId::new();
        let tab = TabId::new();
        let pane = PaneId::new();
        let session = termada_proto::SessionId::new();
        model.workspaces.insert(
            ws,
            Workspace {
                id: ws,
                label: "app".into(),
                cwd: PathBuf::from("/home/me/app"),
                tabs: vec![tab],
                tokens: BTreeMap::new(),
            },
        );
        model.tabs.insert(
            tab,
            Tab {
                id: tab,
                workspace: ws,
                label: None,
                layout: termada_proto::Layout::Pane(pane),
            },
        );
        model.panes.insert(
            pane,
            Pane {
                id: pane,
                tab,
                session,
                label: Some("worker".into()),
                cwd: PathBuf::from("/home/me/app"),
                argv: vec!["bash".into()],
                status: PaneStatus::Running { child_pid: 1 },
                temporary: false,
                pinned_size: None,
                right_click_to_program: false,
                scopes: Vec::new(),
                lead: None,
                watches_pr: false,
            },
        );
        let mut s = Session::new(session, pane, 1);
        s.agent = Some("claude".into());
        model.sessions.insert(session, s);
        (model, ws, tab, pane, session)
    }

    #[test]
    fn turn_request_and_comment_changes_emit_typed_event_lines() {
        let (mut model, _ws, _tab, pane, session) = sample_model();
        let before = look(&model);

        let turn_id = TurnId::new();
        model.turns.insert(
            turn_id,
            Turn {
                id: turn_id,
                session,
                number: 1,
                agent_turn_id: None,
                prompt: Some("fix tests".into()),
                started_ms: 10,
                ended_ms: None,
                outcome: None,
                summary: None,
                places: Vec::new(),
                authored: Vec::new(),
                checks: Vec::new(),
                changes_unavailable: false,
                restored: None,
                source: TurnSource::Report,
            },
        );
        let mid = look(&model);
        let started = lines(&before, &mid, &model, 10);
        assert_eq!(started.len(), 1);
        assert_eq!(started[0].kind, "turn.started");
        assert_eq!(started[0].turn, Some(turn_id));
        assert_eq!(started[0].pane, Some(pane));

        if let Some(t) = model.turns.get_mut(&turn_id) {
            t.ended_ms = Some(20);
            t.outcome = Some(TurnOutcome::Finished);
            t.summary = Some("all green".into());
        }
        let req_id = RequestId::new();
        model.requests.insert(
            req_id,
            Request {
                id: req_id,
                pane,
                session,
                agent: Some("claude".into()),
                kind: RequestKind::Permission,
                title: "Run tests".into(),
                body: None,
                tool: Some("Bash".into()),
                tool_input: None,
                questions: Vec::new(),
                answer_by: AnswerBy::Reply,
                matcher: RequestMatch::default(),
                status: RequestStatus::Pending,
                resolution: None,
                opened_ms: 20,
                hold_until_ms: None,
            },
        );
        let comment_id = CommentId::new();
        model.comments.insert(
            comment_id,
            Comment {
                id: comment_id,
                session,
                conversation: None,
                scope: DiffScope::Uncommitted,
                top: PathBuf::from("/home/me/app"),
                path: PathBuf::from("src/lib.rs"),
                lines: None,
                excerpt: Vec::new(),
                text: "nice".into(),
                status: CommentStatus::Queued,
                reason: None,
                created_ms: 20,
                changed_ms: 20,
            },
        );
        let after_ask = look(&model);
        let emitted = lines(&mid, &after_ask, &model, 20);
        let kinds: Vec<&str> = emitted.iter().map(|l| l.kind).collect();
        assert!(kinds.contains(&"turn.finished"));
        assert!(kinds.contains(&"request.asked"));
        assert!(kinds.contains(&"comment.added"));

        if let Some(r) = model.requests.get_mut(&req_id) {
            r.status = RequestStatus::Answered;
            r.resolution = Some(termada_proto::Resolution {
                status: RequestStatus::Answered,
                answer: Some(Answer::Allow),
                surface: "cli".into(),
                device: None,
                at_ms: 30,
            });
        }
        let after_answer = look(&model);
        let answered = lines(&after_ask, &after_answer, &model, 30);
        assert_eq!(answered.len(), 1);
        assert_eq!(answered[0].kind, "request.answered");
        assert_eq!(answered[0].request_status, Some("answered"));
    }
}
