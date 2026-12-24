//! The events each kind of report from an agent adds.

use super::*;
use termada_proto::SessionId;

/// The events a report adds, worked out against the model as each earlier
/// one leaves it.
struct Reporting<'m> {
    /// The model so far, copied at the first event: most reports change
    /// nothing.
    scratch: Cow<'m, Model>,
    out: Vec<Event>,
    session: SessionId,
    now_ms: i64,
    source: Option<String>,
}

impl Reporting<'_> {
    fn emit(&mut self, event: Event) {
        self.scratch.to_mut().apply(&event);
        self.out.push(event);
    }

    /// The session as the events so far leave it.
    fn now(&self) -> Option<Session> {
        self.scratch.sessions.get(&self.session).cloned()
    }
}

pub(super) fn report_events(
    model: &Model,
    report: &PaneReport,
    dialog_visible: bool,
    now_ms: i64,
) -> Vec<Event> {
    let Some(session) = model.session_in(report.pane).map(|s| s.id) else {
        return Vec::new();
    };
    let Some(current) = model.sessions.get(&session).cloned() else {
        return Vec::new();
    };
    if report.source == termada_proto::STATUS_SOURCE
        && current
            .report_source
            .as_ref()
            .is_some_and(|source| source != termada_proto::STATUS_SOURCE)
    {
        return Vec::new();
    }
    let mut r = Reporting {
        scratch: Cow::Borrowed(model),
        out: Vec::new(),
        session,
        now_ms,
        source: Some(report.source.clone()),
    };

    let named = match &report.body {
        ReportBody::Agent { agent, .. } | ReportBody::AgentSession { agent, .. } => Some(agent),
        ReportBody::Metadata { .. }
        | ReportBody::Turn { .. }
        | ReportBody::Request { .. }
        | ReportBody::RequestResolved { .. }
        | ReportBody::Usage { .. }
        | ReportBody::FilesEdited { .. }
        | ReportBody::FilesEditing { .. }
        | ReportBody::CommandRan { .. }
        | ReportBody::Plan { .. }
        | ReportBody::Pr { .. }
        | ReportBody::PrCandidate(_)
        | ReportBody::Subagent { .. }
        | ReportBody::Released { .. } => None,
    };
    if let Some(agent) = named
        && current.agent.as_ref() != Some(agent)
    {
        r.emit(Event::SessionAgentChanged {
            session,
            agent: Some(agent.clone()),
            at_ms: now_ms,
        });
    }

    match &report.body {
        ReportBody::Agent { .. } => agent(&mut r, report),
        ReportBody::AgentSession { .. } => agent_session(&mut r, report),
        ReportBody::Metadata { .. } => metadata(&mut r, report, &current),
        ReportBody::Turn { phase, turn_id, .. }
            if ends_another_turn(&r.scratch, session, *phase, turn_id.as_deref()) => {}
        ReportBody::Turn { .. } => turn(&mut r, report),
        ReportBody::Request { .. } => request(&mut r, report),
        ReportBody::RequestResolved { .. } => request_resolved(&mut r, report),
        ReportBody::Usage { .. } => usage(&mut r, report, &current),
        ReportBody::FilesEdited { .. } => files_edited(&mut r, report),
        // The checkpoint worker answers it; the model keeps nothing.
        ReportBody::FilesEditing { .. } => {}
        ReportBody::CommandRan { .. } => command_ran(&mut r, report),
        ReportBody::Plan { .. } => plan(&mut r, report, &current),
        // Hook PR reports are verified against GitHub off-core before anything is
        // recorded in the event log.
        ReportBody::Pr { .. } | ReportBody::PrCandidate(_) => {}
        ReportBody::Released { .. } => released(&mut r, report, &current),
        ReportBody::Subagent { .. } => subagent(&mut r, report, &current),
    }
    // Answering a question need not dismiss a separate on-screen prompt.
    if dialog_visible
        && !r.out.is_empty()
        && matches!(
            report.body,
            ReportBody::RequestResolved { .. }
                | ReportBody::Agent {
                    state: AgentState::Working,
                    ..
                }
        )
        && let Some(cur) = r.scratch.sessions.get(&session)
    {
        r.out.extend(screen_prompt(cur, now_ms));
    }
    r.out
}

/// What an `Agent` report changes.
fn agent(r: &mut Reporting<'_>, report: &PaneReport) {
    let session = r.session;
    let now_ms = r.now_ms;
    let ReportBody::Agent {
        agent,
        state,
        message,
        agent_session_id,
        agent_session_path,
        resume_argv,
        permission_mode,
    } = &report.body
    else {
        return;
    };
    let source = r.source.clone();
    let activity = |state: AgentState| Event::SessionActivity {
        session,
        state,
        source: StateSource::Report,
        report_source: source.clone(),
        at_ms: now_ms,
    };
    let changes_activity = |cur: &Session, state: AgentState| {
        cur.activity != state
            || cur.state_source != StateSource::Report
            || cur.report_source != source
    };
    if let Some(cur) = r.now()
        && let Some(event) = identify(
            &cur,
            agent_session_id.as_ref(),
            agent_session_path.as_ref(),
            resume_for(
                agent,
                agent_session_id.as_ref(),
                agent_session_path.as_ref(),
                resume_argv.as_ref(),
            ),
        )
    {
        r.emit(event);
    }
    // A report without a mode says nothing about it.
    if permission_mode.is_some()
        && let Some(cur) = r.now()
        && cur.permission_mode != *permission_mode
    {
        r.emit(Event::SessionModeChanged {
            session,
            mode: permission_mode.clone(),
        });
    }
    if let Some(cur) = r.now()
        && changes_activity(&cur, *state)
    {
        r.emit(activity(*state));
    }
    if *state == AgentState::Blocked
        && let Some(cur) = r.now()
        && cur.pending.as_ref().map(|p| &p.message) != Some(message)
    {
        r.emit(Event::SessionPending {
            session,
            pending: Some(Pending {
                kind: PendingKind::Permission,
                message: message.clone(),
                since_ms: now_ms,
            }),
            at_ms: now_ms,
        });
    }
}

/// What an `AgentSession` report changes.
fn agent_session(r: &mut Reporting<'_>, report: &PaneReport) {
    let ReportBody::AgentSession {
        agent,
        agent_session_id,
        agent_session_path,
        resume_argv,
        ..
    } = &report.body
    else {
        return;
    };
    if let Some(cur) = r.now()
        && let Some(event) = identify(
            &cur,
            Some(agent_session_id),
            agent_session_path.as_ref(),
            resume_for(
                agent,
                Some(agent_session_id),
                agent_session_path.as_ref(),
                resume_argv.as_ref(),
            ),
        )
    {
        r.emit(event);
    }
}

/// What a `Metadata` report changes.
fn metadata(r: &mut Reporting<'_>, report: &PaneReport, current: &Session) {
    let session = r.session;
    let now_ms = r.now_ms;
    let ReportBody::Metadata {
        title,
        tokens,
        ttl_ms,
        ..
    } = &report.body
    else {
        return;
    };
    if title.is_some() && current.title != *title {
        r.emit(Event::SessionTitled {
            session,
            title: title.clone(),
        });
    }
    // Tokens past the limit, or with a lifetime out of range, are
    // dropped: a report's answer carries no reason.
    let patched = termada_proto::token_expiry(now_ms, *ttl_ms)
        .ok()
        .and_then(|expires| {
            termada_proto::patched_tokens(&current.tokens, tokens, expires, now_ms)
        });
    if let Some(tokens) = patched.filter(|t| *t != current.tokens) {
        r.emit(Event::SessionTokens { session, tokens });
    }
}

/// What a `Turn` report changes.
fn turn(r: &mut Reporting<'_>, report: &PaneReport) {
    let session = r.session;
    let now_ms = r.now_ms;
    let ReportBody::Turn {
        agent_session_id,
        phase,
        summary,
        error,
        turn_id,
        prompt,
        wakes_itself,
    } = &report.body
    else {
        return;
    };
    // A steer or an answer can arrive as another prompt on the same turn.
    // Its checkpoint and the other outstanding questions still apply.
    if *phase == TurnPhase::Start
        && let (Some(conversation), Some(id)) = (agent_session_id, turn_id)
        && !conversation.is_empty()
        && !id.is_empty()
        && r.scratch.sessions[&session].agent_session_id.as_ref() == Some(conversation)
        && r.scratch
            .open_turn(session)
            .and_then(|t| t.agent_turn_id.as_ref())
            == Some(id)
    {
        return;
    }
    let report = TurnReport {
        phase: *phase,
        agent_turn_id: turn_id.clone(),
        prompt: prompt.clone(),
        closing: summary.clone().or_else(|| error.clone()),
    };
    for event in turn_edges(&r.scratch, session, report, now_ms) {
        r.emit(event);
    }
    // A new turn ends the subagents of turns before it: not every
    // subagent reports its own end, and one still at work in the
    // background shows again with its next event.
    if *phase == TurnPhase::Start {
        let before: Vec<String> = r
            .now()
            .map(|cur| cur.subagents.iter().map(|a| a.id.clone()).collect())
            .unwrap_or_default();
        for id in before {
            r.emit(Event::SubagentEnded { session, id });
        }
    }
    let (finished, state) = match phase {
        TurnPhase::Start => (None, AgentState::Working),
        TurnPhase::End => (Some(summary.clone()), AgentState::Idle),
        TurnPhase::Failed => (Some(error.clone()), AgentState::Failed),
        TurnPhase::Interrupted => (None, AgentState::Idle),
    };
    // A turn boundary means the agent moved past anything it asked.
    let status = match phase {
        TurnPhase::Start | TurnPhase::End => RequestStatus::AnsweredInAgent,
        TurnPhase::Failed | TurnPhase::Interrupted => RequestStatus::Cancelled,
    };
    let open: Vec<Event> = r
        .scratch
        .open_requests(session)
        .map(|r| moved_past(r, status, now_ms))
        .collect();
    for event in open {
        r.emit(event);
    }
    if *phase == TurnPhase::End && r.scratch.sessions[&session].wakes_itself != Some(*wakes_itself)
    {
        r.emit(Event::SessionWakesItself {
            session,
            wakes: *wakes_itself,
        });
    }
    if let Some(summary) = finished {
        r.emit(Event::SessionTurnFinished {
            session,
            summary,
            at_ms: now_ms,
        });
    }
    // A turn edge moves the state without taking it over: an
    // integration that reports turns but not every state (a
    // permission prompt) leaves the rest to the screen.
    if let Some(cur) = r.now()
        && cur.activity != state
    {
        r.emit(Event::SessionActivity {
            session,
            state,
            source: StateSource::Report,
            report_source: cur.report_source,
            at_ms: now_ms,
        });
    }
}

/// What a `Request` report changes.
fn request(r: &mut Reporting<'_>, report: &PaneReport) {
    let session = r.session;
    let now_ms = r.now_ms;
    let ReportBody::Request {
        kind,
        title,
        body,
        tool,
        tool_input,
        questions,
        answer_by,
        matcher,
        wait_s,
    } = &report.body
    else {
        return;
    };
    // A redelivered item is the same question even after its answer.
    // Ordinary requests can repeat the same tool input in a single turn.
    if background_question(questions, matcher) {
        let model = &r.scratch;
        if model
            .requests
            .values()
            .any(|q| q.session == session && q.matcher == *matcher)
            || model.sessions[&session]
                .agent_session_id
                .as_ref()
                .is_some_and(|id| Some(id) != matcher.agent_session_id.as_ref())
            || model.turns.values().any(|t| {
                t.session == session && t.ended_ms.is_some() && t.agent_turn_id == matcher.turn_id
            })
        {
            return;
        }
    }
    let request = Request {
        id: RequestId::new(),
        pane: report.pane,
        session,
        agent: r.now().and_then(|cur| cur.agent),
        kind: *kind,
        title: title.clone(),
        body: body.clone(),
        tool: tool.clone(),
        tool_input: tool_input.clone(),
        questions: questions.clone(),
        answer_by: *answer_by,
        matcher: matcher.clone(),
        status: RequestStatus::Pending,
        resolution: None,
        opened_ms: now_ms,
        hold_until_ms: wait_s
            .filter(|w| *w > HOLD_MARGIN_S)
            .map(|w| now_ms + i64::from(w - HOLD_MARGIN_S) * 1000),
    };
    r.emit(Event::RequestOpened { request });
}

/// What a `RequestResolved` report changes.
fn request_resolved(r: &mut Reporting<'_>, report: &PaneReport) {
    let session = r.session;
    let now_ms = r.now_ms;
    let ReportBody::RequestResolved { matcher, how } = &report.body else {
        return;
    };
    let status = match how {
        ResolvedHow::InAgent => RequestStatus::AnsweredInAgent,
        ResolvedHow::Cancelled => RequestStatus::Cancelled,
    };
    // A completion can name more than one open approval. Leave those
    // for an explicit answer or the turn boundary.
    let hits: Vec<_> = r
        .scratch
        .open_requests(session)
        .filter(|r| r.matcher.matches(matcher))
        .take(2)
        .collect();
    if let [only] = hits.as_slice() {
        r.emit(moved_past(only, status, now_ms));
    }
}

/// What a `Usage` report changes.
fn usage(r: &mut Reporting<'_>, report: &PaneReport, current: &Session) {
    let session = r.session;
    let now_ms = r.now_ms;
    let ReportBody::Usage { usage } = &report.body else {
        return;
    };
    // A report without a reset keeps one still ahead: an agent may say
    // nothing about the limit when it starts again.
    let held = current
        .usage
        .as_ref()
        .and_then(|u| u.limit_resets_at)
        .filter(|at| *at > now_ms);
    let usage = termada_proto::Usage {
        limit_resets_at: usage.limit_resets_at.or(held),
        ..usage.clone()
    };
    if current.usage.as_ref() != Some(&usage) {
        r.emit(Event::SessionUsage { session, usage });
    }
}

/// What a `FilesEdited` report changes.
fn files_edited(r: &mut Reporting<'_>, report: &PaneReport) {
    let session = r.session;
    let ReportBody::FilesEdited { paths } = &report.body else {
        return;
    };
    if let Some(turn) = r.scratch.open_turn(session) {
        let new: Vec<PathBuf> = paths
            .iter()
            .filter(|p| turn.authored.binary_search(p).is_err())
            .cloned()
            .collect();
        if !new.is_empty() {
            let turn = turn.id;
            r.emit(Event::TurnAuthored { turn, paths: new });
        }
    }
}

/// What a `CommandRan` report changes.
fn command_ran(r: &mut Reporting<'_>, report: &PaneReport) {
    let session = r.session;
    let now_ms = r.now_ms;
    let ReportBody::CommandRan { command, exit_code } = &report.body else {
        return;
    };
    let checks: Vec<Check> = termada_proto::check_kinds(command)
        .into_iter()
        .map(|kind| Check {
            kind,
            command: command.clone(),
            exit_code: *exit_code,
            at_ms: now_ms,
        })
        .collect();
    if let (Some(turn), false) = (r.scratch.open_turn(session), checks.is_empty()) {
        let turn = turn.id;
        r.emit(Event::TurnChecked { turn, checks });
    }
}

/// What a `Plan` report changes.
fn plan(r: &mut Reporting<'_>, report: &PaneReport, current: &Session) {
    let session = r.session;
    let now_ms = r.now_ms;
    let ReportBody::Plan { text, steps } = &report.body else {
        return;
    };
    let before = current.plan.as_ref();
    let text = text.clone().or_else(|| before.and_then(|p| p.text.clone()));
    let steps = steps
        .clone()
        .or_else(|| before.map(|p| p.steps.clone()))
        .unwrap_or_default();
    let same = before.is_some_and(|p| p.text == text && p.steps == steps);
    // An emptied list clears the steps of a plan already held.
    if !same && (before.is_some() || text.is_some() || !steps.is_empty()) {
        let plan = Plan {
            text,
            steps,
            at_ms: now_ms,
        };
        r.emit(Event::SessionPlanned { session, plan });
    }
}

/// What a `Released` report changes.
fn released(r: &mut Reporting<'_>, report: &PaneReport, current: &Session) {
    let session = r.session;
    let now_ms = r.now_ms;
    let ReportBody::Released { agent } = &report.body else {
        return;
    };
    let source = r.source.clone();
    let holds = current.state_source == StateSource::Report
        && (report.source.is_empty() || current.report_source == source)
        && agent
            .as_ref()
            .is_none_or(|a| current.agent.as_ref() == Some(a));
    if holds {
        r.emit(Event::SessionActivity {
            session,
            state: AgentState::Unknown,
            source: StateSource::None,
            report_source: None,
            at_ms: now_ms,
        });
        if current.agent.is_some() {
            r.emit(Event::SessionAgentChanged {
                session,
                agent: None,
                at_ms: now_ms,
            });
        }
    }
}

/// What a `Subagent` report changes.
fn subagent(r: &mut Reporting<'_>, report: &PaneReport, current: &Session) {
    let session = r.session;
    let now_ms = r.now_ms;
    let ReportBody::Subagent {
        id,
        kind,
        worktree,
        ended,
    } = &report.body
    else {
        return;
    };
    let known = current.subagents.iter().find(|a| a.id == *id);
    if *ended {
        if known.is_some() {
            r.emit(Event::SubagentEnded {
                session,
                id: id.clone(),
            });
        }
    } else {
        // A worktree the pane already runs in is not the subagent's own.
        let cwd = r.scratch.panes.get(&report.pane).map(|p| p.cwd.clone());
        let worktree = worktree
            .clone()
            .filter(|w| cwd.as_ref().is_none_or(|c| !c.starts_with(w)));
        let news = known.is_none_or(|k| {
            (kind.is_some() && k.kind != *kind) || (worktree.is_some() && k.worktree != worktree)
        });
        if news {
            r.emit(Event::SubagentSeen {
                session,
                subagent: Subagent {
                    id: id.clone(),
                    kind: kind.clone(),
                    worktree,
                    started_ms: known.map_or(now_ms, |k| k.started_ms),
                },
            });
        }
    }
}
