use std::collections::HashMap;
use std::path::PathBuf;

use termada_proto::{
    AgentState, Answer, AnswerBy, ArchivedSession, Check, CheckKind, Checkpoint, CommentId,
    CommentStatus, DiffScope, DiffSide, ExitReason, ImportLayout, ImportPane, ImportTab, LineRange,
    MoveTarget, PaneReport, PlanStep, Question, QuestionAnswer, ReportBody, Request, RequestId,
    RequestKind, RequestMatch, RequestOption, RequestStatus, ResolvedHow, SplitDirection,
    StateSource, StepStatus, TurnEdge, TurnId, TurnOutcome, TurnPhase, Usage, comment_prompt,
};

use super::*;
use crate::detection::Observation;

fn run(model: &mut Model, command: Command) -> Result<ReplyBody, CommandError> {
    let d = decide(model, &command, 0)?;
    for e in &d.events {
        Model::apply(model, e);
    }
    Ok(d.reply)
}

/// The first is in `/srv/demo`, and each after it in a folder of its own.
fn new_workspace(model: &mut Model) -> (WorkspaceId, TabId, PaneId) {
    let cwd = match model.workspaces.len() {
        0 => PathBuf::from("/srv/demo"),
        n => PathBuf::from(format!("/srv/demo-{n}")),
    };
    let reply = run(
        model,
        Command::WorkspaceNew {
            label: None,
            cwd,
            argv: vec![],
        },
    );
    let Ok(ReplyBody::Workspace {
        workspace,
        tab,
        pane,
    }) = reply
    else {
        panic!("workspace reply expected, got {reply:?}")
    };
    (workspace, tab, pane)
}

fn observation(pane: PaneId, new_occupant: bool, agent: Option<&str>) -> Observation {
    Observation {
        pane,
        new_occupant,
        agent: agent.map(str::to_owned),
        agent_pid: None,
        cwd: None,
        state: agent.map(|_| AgentState::Working),
        after_escape: false,
        blocker: None,
        dialog_closed: false,
    }
}

fn observe_into(m: &mut Model, obs: &Observation) -> Vec<Event> {
    observe_dialog(m, obs, None)
}

fn observe_dialog(m: &mut Model, obs: &Observation, shown: Option<RequestId>) -> Vec<Event> {
    let events = observe(m, obs, shown, 5);
    for e in &events {
        Model::apply(m, e);
    }
    events
}

#[test]
fn screen_guess_names_the_agent_and_its_state() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let events = observe_into(&mut m, &observation(pane, false, Some("codex")));
    // Named, working, and its turn started.
    assert_eq!(events.len(), 3);
    let s = m.session_in(pane).unwrap();
    assert_eq!(s.agent.as_deref(), Some("codex"));
    assert_eq!(s.activity, AgentState::Working);
    assert_eq!(s.state_source, StateSource::ScreenGuess);
    // The same reading again changes nothing.
    assert!(observe_into(&mut m, &observation(pane, false, Some("codex"))).is_empty());
}

#[test]
fn reports_win_over_screen_guesses_until_the_occupant_changes() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let session = m.session_in(pane).unwrap().id;
    for e in [
        Event::SessionAgentChanged {
            session,
            agent: Some("claude".into()),
            at_ms: 1,
        },
        Event::SessionActivity {
            session,
            state: AgentState::Blocked,
            source: StateSource::Report,
            report_source: Some("claude-hooks".into()),
            at_ms: 2,
        },
    ] {
        Model::apply(&mut m, &e);
    }
    // The screen cannot name the agent: ignored.
    assert!(observe_into(&mut m, &observation(pane, false, None)).is_empty());
    // The screen guesses idle with no Esc before it: ignored.
    let mut guess = observation(pane, false, Some("claude"));
    guess.state = Some(AgentState::Idle);
    assert!(observe_into(&mut m, &guess).is_empty());
    assert_eq!(m.session_in(pane).unwrap().activity, AgentState::Blocked);
    // A new program clears the reported identity.
    let events = observe_into(&mut m, &observation(pane, true, None));
    assert_eq!(events.len(), 1);
    let s = m.session_in(pane).unwrap();
    assert_eq!(s.agent, None);
    assert_eq!(s.report_source, None);
    assert_eq!(s.activity, AgentState::Unknown);
}

fn split(m: &mut Model, pane: PaneId) -> PaneId {
    let Ok(ReplyBody::Pane { pane: new }) = run(
        m,
        Command::PaneSplit {
            pane,
            direction: SplitDirection::SideBySide,
            cwd: None,
            argv: vec![],
            temporary: false,
        },
    ) else {
        panic!("split failed")
    };
    new
}

fn new_tab_in(m: &mut Model, workspace: WorkspaceId) -> (TabId, PaneId) {
    let Ok(ReplyBody::Tab { tab, pane }) = run(
        m,
        Command::TabNew {
            workspace,
            cwd: None,
            argv: vec![],
            label: None,
        },
    ) else {
        panic!("new tab failed")
    };
    (tab, pane)
}

#[test]
fn move_to_new_tab_keeps_the_pane() {
    let mut m = Model::default();
    let (ws, tab, first) = new_workspace(&mut m);
    let second = split(&mut m, first);
    let session = m.panes[&second].session;
    let reply = run(
        &mut m,
        Command::PaneMove {
            pane: second,
            to: MoveTarget::NewTab,
        },
    );
    assert_eq!(reply, Ok(ReplyBody::Pane { pane: second }));
    let moved_to = m.panes[&second].tab;
    assert_ne!(moved_to, tab);
    assert_eq!(m.tabs[&moved_to].layout, Layout::Pane(second));
    assert_eq!(m.tabs[&moved_to].workspace, ws);
    assert_eq!(m.tabs[&tab].layout, Layout::Pane(first));
    assert_eq!(m.workspaces[&ws].tabs, vec![tab, moved_to]);
    assert_eq!(m.panes[&second].session, session, "same session");
    assert!(m.sessions.contains_key(&session));
}

#[test]
fn moving_last_pane_closes_its_tab_and_workspace() {
    let mut m = Model::default();
    let (from_ws, from_tab, pane) = new_workspace(&mut m);
    let (to_ws, _, _) = new_workspace(&mut m);
    run(
        &mut m,
        Command::PaneMove {
            pane,
            to: MoveTarget::Workspace(to_ws),
        },
    )
    .unwrap();
    assert!(!m.tabs.contains_key(&from_tab));
    assert!(!m.workspaces.contains_key(&from_ws));
    assert_eq!(m.workspace_order, vec![to_ws]);
    assert!(m.panes.contains_key(&pane), "the pane survives");
}

#[test]
fn move_to_other_workspace_opens_a_tab_there() {
    let mut m = Model::default();
    let (_, _, first) = new_workspace(&mut m);
    let second = split(&mut m, first);
    let (to_ws, to_tab, _) = new_workspace(&mut m);
    run(
        &mut m,
        Command::PaneMove {
            pane: second,
            to: MoveTarget::Workspace(to_ws),
        },
    )
    .unwrap();
    let tab = m.panes[&second].tab;
    assert_eq!(m.workspaces[&to_ws].tabs, vec![to_tab, tab]);
    assert_eq!(m.tabs[&tab].layout, Layout::Pane(second));
}

#[test]
fn move_to_tab_splits_its_last_pane() {
    let mut m = Model::default();
    let (ws, _, first) = new_workspace(&mut m);
    let second = split(&mut m, first);
    let (other, third) = new_tab_in(&mut m, ws);
    run(
        &mut m,
        Command::PaneMove {
            pane: second,
            to: MoveTarget::Tab(other),
        },
    )
    .unwrap();
    assert_eq!(m.tabs[&other].layout.panes(), vec![third, second]);
    assert_eq!(m.panes[&second].tab, other);
}

#[test]
fn move_to_new_workspace_names_it_after_the_folder() {
    let mut m = Model::default();
    let (_, _, first) = new_workspace(&mut m);
    let second = split(&mut m, first);
    run(
        &mut m,
        Command::PaneMove {
            pane: second,
            to: MoveTarget::NewWorkspace,
        },
    )
    .unwrap();
    let ws = m.workspace_of(second).unwrap();
    assert_eq!(m.workspaces[&ws].label, "demo");
    assert_eq!(m.workspace_order.last(), Some(&ws));
}

#[test]
fn move_into_own_tab_is_invalid() {
    let mut m = Model::default();
    let (_, tab, first) = new_workspace(&mut m);
    split(&mut m, first);
    let err = decide(
        &m,
        &Command::PaneMove {
            pane: first,
            to: MoveTarget::Tab(tab),
        },
        0,
    )
    .unwrap_err();
    assert!(err.to_string().contains("already in that tab"), "{err}");
    let ws = m.workspace_order[0];
    let alone = new_tab_in(&mut m, ws).1;
    let err = decide(
        &m,
        &Command::PaneMove {
            pane: alone,
            to: MoveTarget::NewTab,
        },
        0,
    )
    .unwrap_err();
    assert!(err.to_string().contains("already alone"), "{err}");
}

#[test]
fn tab_join_puts_both_layouts_side_by_side() {
    let mut m = Model::default();
    let (ws, into, first) = new_workspace(&mut m);
    let (tab, second) = new_tab_in(&mut m, ws);
    run(&mut m, Command::TabJoin { tab, into }).unwrap();
    assert!(!m.tabs.contains_key(&tab));
    assert_eq!(m.tabs[&into].layout.panes(), vec![first, second]);
    assert_eq!(m.panes[&second].tab, into);
    assert_eq!(m.workspaces[&ws].tabs, vec![into]);
}

#[test]
fn tab_move_reorders_and_moves_between_workspaces() {
    let mut m = Model::default();
    let (ws, a, _) = new_workspace(&mut m);
    let (b, _) = new_tab_in(&mut m, ws);
    run(
        &mut m,
        Command::TabMove {
            tab: b,
            workspace: ws,
            index: 0,
        },
    )
    .unwrap();
    assert_eq!(m.workspaces[&ws].tabs, vec![b, a]);
    let (other, c, _) = new_workspace(&mut m);
    run(
        &mut m,
        Command::TabMove {
            tab: b,
            workspace: other,
            index: 99,
        },
    )
    .unwrap();
    assert_eq!(m.workspaces[&ws].tabs, vec![a]);
    assert_eq!(m.workspaces[&other].tabs, vec![c, b]);
    assert_eq!(m.tabs[&b].workspace, other);
}

#[test]
fn workspace_move_reorders_and_clamps_index() {
    let mut m = Model::default();
    let (a, _, _) = new_workspace(&mut m);
    let (b, _, _) = new_workspace(&mut m);
    let (c, _, _) = new_workspace(&mut m);
    run(&mut m, Command::WorkspaceMove { id: a, index: 99 }).unwrap();
    assert_eq!(m.workspace_order, vec![b, c, a]);
    run(&mut m, Command::WorkspaceMove { id: c, index: 0 }).unwrap();
    assert_eq!(m.workspace_order, vec![c, b, a]);
    let unchanged = decide(&m, &Command::WorkspaceMove { id: c, index: 0 }, 0).unwrap();
    assert!(unchanged.events.is_empty());
}

/// A workspace whose session is working with the pane running, last
/// changed at 0.
fn working(m: &mut Model) -> (PaneId, SessionId) {
    let (_, _, pane) = new_workspace(m);
    let session = m.session_in(pane).unwrap().id;
    for e in [
        Event::PaneStarted { pane, child_pid: 7 },
        Event::SessionActivity {
            session,
            state: AgentState::Working,
            source: StateSource::Report,
            report_source: Some("claude-hooks".into()),
            at_ms: 0,
        },
    ] {
        Model::apply(m, &e);
    }
    (pane, session)
}

#[test]
fn a_scoped_agent_answers_only_who_wrote_to_it() {
    let mut m = Model::default();
    let (lead, _) = working(&mut m);
    let (worker, _) = working(&mut m);
    let (other, _) = working(&mut m);
    for pane in [lead, worker, other] {
        let id = m.session_in(pane).unwrap().id;
        m.sessions.get_mut(&id).unwrap().agent = Some("claude".into());
    }
    let scopes = scope::limited(&m, worker).unwrap();
    m.panes.get_mut(&worker).unwrap().scopes = scopes.clone();
    let send = |to, from| Command::MessageSend {
        to,
        from: Some(from),
        far: None,
        text: "done".into(),
        mode: termada_proto::MessageMode::Auto,
        result_schema: None,
    };
    assert!(scope::check(&m, &scopes, &send(lead, worker)).is_err());

    run(&mut m, send(worker, lead)).unwrap();
    assert!(scope::check(&m, &scopes, &send(lead, worker)).is_ok());
    assert!(scope::check(&m, &scopes, &send(other, worker)).is_err());
    assert!(scope::check(&m, &scopes, &send(lead, other)).is_err());
}

const MIN: i64 = 60_000;

#[test]
fn a_silent_working_agent_goes_quiet() {
    let mut m = Model::default();
    let (pane, session) = working(&mut m);
    let heard = HashMap::from([(pane, 2 * MIN)]);
    let after = Some(10 * MIN);
    assert!(quiet(&m, &heard, 0, 12 * MIN - 1, after).is_empty());
    let events = quiet(&m, &heard, 0, 12 * MIN, after);
    assert_eq!(
        events,
        vec![Event::SessionQuiet {
            session,
            since_ms: Some(2 * MIN)
        }]
    );
    Model::apply(&mut m, &events[0]);
    assert_eq!(m.sessions[&session].quiet_since_ms, Some(2 * MIN));
    // Marked once, not again on every sweep.
    assert!(quiet(&m, &heard, 0, 20 * MIN, after).is_empty());
}

#[test]
fn output_or_a_report_ends_quiet() {
    let mut m = Model::default();
    let (pane, session) = working(&mut m);
    assert!(heard(&m, pane).is_empty());
    Model::apply(
        &mut m,
        &Event::SessionQuiet {
            session,
            since_ms: Some(0),
        },
    );
    assert_eq!(
        heard(&m, pane),
        vec![Event::SessionQuiet {
            session,
            since_ms: None
        }]
    );
}

#[test]
fn a_name_never_replaces_the_users_or_another() {
    let mut m = Model::default();
    let (pane, session) = working(&mut m);
    let events = named(&m, session, "Login Timeout Fix".into());
    assert_eq!(
        events,
        vec![Event::SessionTitled {
            session,
            title: Some("Login Timeout Fix".into())
        }]
    );
    Model::apply(&mut m, &events[0]);
    // A second, late answer changes nothing.
    assert!(named(&m, session, "Timeout Fix".into()).is_empty());
    // Nor does one for a chat the user named while it was asked.
    m.sessions.get_mut(&session).unwrap().title = None;
    m.panes.get_mut(&pane).unwrap().label = Some("Login bug".into());
    assert!(named(&m, session, "Timeout Fix".into()).is_empty());
}

#[test]
fn quiet_waits_the_threshold_after_startup() {
    let mut m = Model::default();
    working(&mut m);
    // Nothing heard since the daemon started at 30 min.
    let started = 30 * MIN;
    let after = Some(10 * MIN);
    assert!(quiet(&m, &HashMap::new(), started, 39 * MIN, after).is_empty());
    assert_eq!(
        quiet(&m, &HashMap::new(), started, 40 * MIN, after).len(),
        1
    );
}

#[test]
fn quiet_off_clears_marks() {
    let mut m = Model::default();
    let (_, session) = working(&mut m);
    assert!(quiet(&m, &HashMap::new(), 0, 99 * MIN, None).is_empty());
    Model::apply(
        &mut m,
        &Event::SessionQuiet {
            session,
            since_ms: Some(0),
        },
    );
    assert_eq!(
        quiet(&m, &HashMap::new(), 0, 99 * MIN, None),
        vec![Event::SessionQuiet {
            session,
            since_ms: None
        }]
    );
}

#[test]
fn only_working_agents_in_running_panes_go_quiet() {
    let mut m = Model::default();
    let (pane, session) = working(&mut m);
    Model::apply(
        &mut m,
        &Event::SessionActivity {
            session,
            state: AgentState::Idle,
            source: StateSource::Report,
            report_source: None,
            at_ms: 0,
        },
    );
    assert!(quiet(&m, &HashMap::new(), 0, 99 * MIN, Some(MIN)).is_empty());
    let (other, _) = working(&mut m);
    Model::apply(
        &mut m,
        &Event::PaneExited {
            pane: other,
            code: Some(0),
            reason: termada_proto::ExitReason::ProcessEnded,
        },
    );
    assert!(quiet(&m, &HashMap::new(), 0, 99 * MIN, Some(MIN)).is_empty());
    assert!(heard(&m, pane).is_empty());
}

#[test]
fn a_state_change_clears_quiet() {
    let mut m = Model::default();
    let (_, session) = working(&mut m);
    Model::apply(
        &mut m,
        &Event::SessionQuiet {
            session,
            since_ms: Some(0),
        },
    );
    Model::apply(
        &mut m,
        &Event::SessionActivity {
            session,
            state: AgentState::Idle,
            source: StateSource::Report,
            report_source: None,
            at_ms: 1,
        },
    );
    assert_eq!(m.sessions[&session].quiet_since_ms, None);
}

/// A workspace whose pane runs `agent`, with its conversation `id`
/// reported when given.
fn agent_pane(m: &mut Model, agent: &str, id: Option<&str>) -> (PaneId, SessionId) {
    let (_, _, pane) = new_workspace(m);
    let session = m.session_in(pane).unwrap().id;
    Model::apply(
        m,
        &Event::SessionAgentChanged {
            session,
            agent: Some(agent.into()),
            at_ms: 1,
        },
    );
    if let Some(id) = id {
        Model::apply(
            m,
            &Event::SessionIdentified {
                session,
                agent_session_id: Some(id.into()),
                agent_session_path: None,
                resume_argv: None,
            },
        );
    }
    (pane, session)
}

/// The new tab's pane and its session after `command`.
fn opened(m: &mut Model, command: Command) -> (PaneId, Session) {
    let Ok(ReplyBody::Tab { pane, .. }) = run(m, command) else {
        panic!("a new tab expected")
    };
    (pane, m.session_in(pane).unwrap().clone())
}

#[test]
fn fork_opens_a_tab_with_the_agents_fork() {
    let mut m = Model::default();
    let (source, session) = agent_pane(&mut m, "claude", Some("abc-1"));
    let (pane, fork) = opened(&mut m, Command::SessionFork { session });
    let p = &m.panes[&pane];
    assert_eq!(
        p.argv,
        vec!["claude", "--resume", "abc-1", "--fork-session"]
    );
    assert_eq!(p.cwd, m.panes[&source].cwd);
    let ws = |p: PaneId| m.tabs[&m.panes[&p].tab].workspace;
    assert_eq!(ws(pane), ws(source));
    assert_ne!(m.panes[&pane].tab, m.panes[&source].tab);
    assert_eq!(fork.forked_from, Some(session));
}

#[test]
fn fork_needs_a_reported_conversation() {
    let mut m = Model::default();
    let (_, session) = agent_pane(&mut m, "claude", None);
    let (_, other) = agent_pane(&mut m, "qwen", Some("q1"));
    let (_, _, shell) = new_workspace(&mut m);
    let plain = m.session_in(shell).unwrap().id;
    let panes = m.panes.len();
    for (session, want) in [
        (session, "claude has not reported its conversation yet"),
        (other, "qwen cannot fork"),
        (plain, "this pane runs no agent"),
    ] {
        let err = run(&mut m, Command::SessionFork { session }).unwrap_err();
        assert!(err.to_string().contains(want), "{err}");
    }
    assert_eq!(m.panes.len(), panes, "no pane opens");
}

#[test]
fn start_fresh_opens_the_agent_plain() {
    let mut m = Model::default();
    let (_, session) = agent_pane(&mut m, "codex", Some("c1"));
    let (pane, fresh) = opened(&mut m, Command::SessionStartFresh { session });
    assert_eq!(m.panes[&pane].argv, vec!["codex"]);
    assert_eq!(fresh.forked_from, None);
}

#[test]
fn pin_and_snooze_are_events() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let session = m.panes[&pane].session;
    run(
        &mut m,
        Command::SessionPin {
            session,
            pinned: true,
        },
    )
    .unwrap();
    run(
        &mut m,
        Command::SessionSnooze {
            session,
            until_ms: Some(i64::MAX),
        },
    )
    .unwrap();
    assert!(m.sessions[&session].pinned);
    assert_eq!(m.sessions[&session].snoozed_until_ms, Some(i64::MAX));
    let again = decide(
        &m,
        &Command::SessionPin {
            session,
            pinned: true,
        },
        0,
    )
    .unwrap();
    assert!(again.events.is_empty(), "no change, no event");
}

#[test]
fn workspace_label_defaults_to_cwd_name() {
    let mut m = Model::default();
    let (ws, tab, pane) = new_workspace(&mut m);
    assert_eq!(m.workspaces[&ws].label, "demo");
    assert_eq!(m.workspaces[&ws].tabs, vec![tab]);
    assert_eq!(m.tabs[&tab].layout, Layout::Pane(pane));
    assert_eq!(m.sessions.len(), 1);
}

#[test]
fn closing_last_pane_closes_tab_and_workspace() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    run(&mut m, Command::PaneClose { pane }).unwrap();
    assert_eq!(m, Model::default());
}

#[test]
fn closing_one_of_two_panes_keeps_the_tab() {
    let mut m = Model::default();
    let (_, tab, pane) = new_workspace(&mut m);
    let Ok(ReplyBody::Pane { pane: second }) = run(
        &mut m,
        Command::PaneSplit {
            pane,
            direction: SplitDirection::SideBySide,
            cwd: None,
            argv: vec![],
            temporary: false,
        },
    ) else {
        panic!("pane reply expected")
    };
    assert_eq!(m.panes[&second].cwd, PathBuf::from("/srv/demo"));
    run(&mut m, Command::PaneClose { pane }).unwrap();
    assert_eq!(m.tabs[&tab].layout, Layout::Pane(second));
    assert_eq!(m.sessions.len(), 1);
}

#[test]
fn closing_last_tab_of_workspace_closes_it_but_not_others() {
    let mut m = Model::default();
    let (ws, tab, _) = new_workspace(&mut m);
    let (other, _, _) = new_workspace(&mut m);
    run(&mut m, Command::TabClose { id: tab }).unwrap();
    assert!(!m.workspaces.contains_key(&ws));
    assert_eq!(m.workspace_order, vec![other]);
}

#[test]
fn split_unknown_pane_is_not_found() {
    let m = Model::default();
    let id = PaneId::new();
    let err = decide(
        &m,
        &Command::PaneSplit {
            pane: id,
            direction: SplitDirection::Stacked,
            cwd: None,
            argv: vec![],
            temporary: false,
        },
        0,
    )
    .unwrap_err();
    assert_eq!(err, CommandError::not_found("pane", id));
}

#[test]
fn working_to_idle_marks_finished_until_seen() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let session = m.panes[&pane].session;
    for state in [AgentState::Working, AgentState::Idle] {
        Model::apply(
            &mut m,
            &Event::SessionActivity {
                session,
                state,
                source: StateSource::Report,
                report_source: None,
                at_ms: 1,
            },
        );
    }
    assert!(m.sessions[&session].finished_unseen);
    run(&mut m, Command::SessionSeen { session }).unwrap();
    assert!(!m.sessions[&session].finished_unseen);
}

#[test]
fn started_never_revives_an_exited_pane() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let exited = PaneStatus::Exited {
        code: Some(0),
        reason: termada_proto::ExitReason::ProcessEnded,
    };
    Model::apply(
        &mut m,
        &Event::PaneExited {
            pane,
            code: Some(0),
            reason: termada_proto::ExitReason::ProcessEnded,
        },
    );
    Model::apply(&mut m, &Event::PaneStarted { pane, child_pid: 7 });
    assert_eq!(m.panes[&pane].status, exited);
}

#[test]
fn send_text_refuses_changed_session() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let err = decide(
        &m,
        &Command::PaneSendText {
            pane,
            text: "hi".into(),
            expect_session: Some(SessionId::new()),
            now: true,
        },
        0,
    )
    .unwrap_err();
    assert!(
        matches!(err, CommandError::SessionChanged { .. }),
        "{err:?}"
    );
}

#[test]
fn send_text_refuses_waiting_session() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let session = m.panes[&pane].session;
    Model::apply(
        &mut m,
        &Event::SessionActivity {
            session,
            state: AgentState::Blocked,
            source: StateSource::Report,
            report_source: Some("termada:claude".into()),
            at_ms: 1,
        },
    );
    let send = |m: &Model| {
        decide(
            m,
            &Command::PaneSendText {
                pane,
                text: "yes".into(),
                expect_session: None,
                now: true,
            },
            2,
        )
    };
    let err = send(&m).unwrap_err();
    assert!(matches!(err, CommandError::SessionBusy { .. }), "{err:?}");
    // Keys stay allowed: they are how the user answers the prompt.
    assert!(
        decide(
            &m,
            &Command::PaneSendKeys {
                pane,
                keys: vec![],
                expect_session: None,
                unless_asking: false,
            },
            2,
        )
        .is_ok()
    );
    Model::apply(
        &mut m,
        &Event::SessionActivity {
            session,
            state: AgentState::Working,
            source: StateSource::Report,
            report_source: Some("termada:claude".into()),
            at_ms: 3,
        },
    );
    assert!(send(&m).is_ok());
}

#[test]
fn same_agent_taking_the_foreground_keeps_its_reports() {
    // The integration reports before detection notices the agent took
    // the foreground from the shell.
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let session = m.panes[&pane].session;
    Model::apply(
        &mut m,
        &Event::SessionAgentChanged {
            session,
            agent: Some("claude".into()),
            at_ms: 1,
        },
    );
    Model::apply(
        &mut m,
        &Event::SessionActivity {
            session,
            state: AgentState::Working,
            source: StateSource::Report,
            report_source: Some("termada:claude".into()),
            at_ms: 2,
        },
    );
    let events = observe_into(&mut m, &observation(pane, true, Some("claude")));
    assert!(events.is_empty(), "{events:?}");
    assert_eq!(m.sessions[&session].state_source, StateSource::Report);
}

/// A request in `pane`'s session, opened at `at_ms`.
fn open_request(m: &mut Model, pane: PaneId, answer_by: AnswerBy, at_ms: i64) -> RequestId {
    let session = m.panes[&pane].session;
    let request = Request {
        id: RequestId::new(),
        pane,
        session,
        agent: Some("agent".into()),
        kind: RequestKind::Question,
        title: "Which fruit?".into(),
        body: None,
        tool: None,
        tool_input: None,
        questions: vec![Question {
            id: "fruit".into(),
            header: None,
            text: "Which fruit?".into(),
            options: vec![
                RequestOption {
                    label: "Apple".into(),
                    description: None,
                },
                RequestOption {
                    label: "Pear".into(),
                    description: None,
                },
            ],
            multi_select: false,
            free_text: false,
        }],
        answer_by,
        matcher: RequestMatch::default(),
        status: RequestStatus::Pending,
        resolution: None,
        opened_ms: at_ms,
        hold_until_ms: None,
    };
    let id = request.id;
    Model::apply(m, &Event::RequestOpened { request });
    id
}

fn pick(label: &str) -> Answer {
    Answer::Answers(vec![QuestionAnswer {
        id: "fruit".into(),
        chosen: vec![label.into()],
        text: None,
    }])
}

fn answer(request: RequestId, answer: Answer) -> Command {
    Command::RequestAnswer {
        request,
        answer,
        surface: "cli".into(),
        device: None,
    }
}

#[test]
fn reply_request_answers_once() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let id = open_request(&mut m, pane, AnswerBy::Reply, 0);
    let d = decide(&m, &answer(id, pick("Pear")), 7).unwrap();
    let [
        Event::RequestResolved {
            id: got,
            resolution,
        },
    ] = d.events.as_slice()
    else {
        panic!("one resolution expected, got {:?}", d.events)
    };
    assert_eq!(*got, id);
    assert_eq!(resolution.status, RequestStatus::Answered);
    assert_eq!(resolution.surface, "cli");
    assert_eq!(resolution.at_ms, 7);
    assert_eq!(resolution.answer, Some(pick("Pear")));
}

#[test]
fn second_answer_is_already_resolved() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let id = open_request(&mut m, pane, AnswerBy::Reply, 0);
    run(&mut m, answer(id, pick("Pear"))).unwrap();
    let err = decide(&m, &answer(id, pick("Apple")), 9).unwrap_err();
    assert!(
        matches!(
            &err,
            CommandError::AlreadyResolved { status: RequestStatus::Answered, surface, .. }
                if surface == "cli"
        ),
        "{err:?}"
    );
    assert_eq!(err.to_string(), "already resolved (answered) from cli");
}

#[test]
fn keys_request_moves_to_answering() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let id = open_request(&mut m, pane, AnswerBy::Keys, 0);
    run(&mut m, answer(id, pick("Apple"))).unwrap();
    assert_eq!(m.requests[&id].status, RequestStatus::Answering);
    // While it is being typed, nobody else can answer.
    assert!(matches!(
        decide(&m, &answer(id, pick("Pear")), 1),
        Err(CommandError::AlreadyResolved {
            status: RequestStatus::Answering,
            ..
        })
    ));
}

#[test]
fn typing_settles_with_who_answered() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let id = open_request(&mut m, pane, AnswerBy::Keys, 0);
    let typed = |m: &mut Model| {
        let mut cmd = answer(id, pick("Apple"));
        if let Command::RequestAnswer { device, .. } = &mut cmd {
            *device = Some("laptop".into());
        }
        run(m, cmd).unwrap();
    };
    // The pane did not show the prompt: the request waits again.
    typed(&mut m);
    for e in answer_failed(&m, id, "no prompt") {
        Model::apply(&mut m, &e);
    }
    assert_eq!(m.requests[&id].status, RequestStatus::Pending);
    assert_eq!(m.requests[&id].resolution, None);
    // Typed, and the agent's turn ends before the screen check: the
    // answer typed is the one it took.
    typed(&mut m);
    let session = m.requests[&id].session;
    let turn = ReportBody::Turn {
        agent_session_id: None,
        turn_id: None,
        phase: TurnPhase::End,
        prompt: None,
        summary: None,
        error: None,
        wakes_itself: false,
    };
    send(&mut m, pane, turn, 5);
    let r = &m.requests[&id];
    assert_eq!(r.status, RequestStatus::Answered);
    let by = r.resolution.as_ref().unwrap();
    assert_eq!(by.device.as_deref(), Some("laptop"));
    assert_eq!(by.answer, Some(pick("Apple")));
    assert!(confirm(&m, id, false, 6).is_empty());
    assert_eq!(m.sessions[&session].pending, None);
}

#[test]
fn answer_must_fit_the_request() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let id = open_request(&mut m, pane, AnswerBy::Reply, 0);
    let err = decide(&m, &answer(id, pick("Nope")), 1).unwrap_err();
    assert!(err.to_string().contains("Nope"), "{err}");
    // A question needs answers, not a bare allow.
    assert!(matches!(
        decide(&m, &answer(id, Answer::Allow), 1),
        Err(CommandError::Invalid { .. })
    ));
}

#[test]
fn resolved_requests_age_out_after_a_day() {
    const HOUR: i64 = 3_600_000;
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let first = open_request(&mut m, pane, AnswerBy::Reply, 0);
    run(&mut m, answer(first, pick("Pear"))).unwrap();
    open_request(&mut m, pane, AnswerBy::Reply, 23 * HOUR);
    assert!(m.requests.contains_key(&first));
    open_request(&mut m, pane, AnswerBy::Reply, 25 * HOUR);
    assert!(!m.requests.contains_key(&first));
}

fn send(m: &mut Model, pane: PaneId, body: ReportBody, now_ms: i64) -> Vec<Event> {
    let events = report(
        m,
        &PaneReport {
            pane,
            source: "termada:agent".into(),
            seq: 1,
            body,
            unplaced: None,
        },
        false,
        now_ms,
    );
    for e in &events {
        Model::apply(m, e);
    }
    events
}

fn bash(digest: &str, wait_s: Option<u32>) -> ReportBody {
    ReportBody::Request {
        kind: RequestKind::Permission,
        title: "Bash: date".into(),
        body: None,
        tool: Some("Bash".into()),
        tool_input: Some(r#"{"command":"date"}"#.into()),
        questions: vec![],
        answer_by: AnswerBy::Reply,
        matcher: RequestMatch {
            agent_session_id: Some("s1".into()),
            turn_id: Some("t1".into()),
            tool: Some("Bash".into()),
            input_digest: Some(digest.into()),
        },
        wait_s,
    }
}

fn resolved(tool: &str, digest: &str, how: ResolvedHow) -> ReportBody {
    ReportBody::RequestResolved {
        matcher: RequestMatch {
            agent_session_id: Some("s1".into()),
            turn_id: None,
            tool: Some(tool.into()),
            input_digest: Some(digest.into()),
        },
        how,
    }
}

fn turn(phase: TurnPhase) -> ReportBody {
    ReportBody::Turn {
        agent_session_id: Some("s1".into()),
        turn_id: None,
        phase,
        prompt: None,
        summary: None,
        error: None,
        wakes_itself: false,
    }
}

fn status_of(m: &Model, title_digest: &str) -> RequestStatus {
    m.requests
        .values()
        .find(|r| r.matcher.input_digest.as_deref() == Some(title_digest))
        .map(|r| r.status)
        .expect("request exists")
}

#[test]
fn request_report_opens_a_record() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    send(&mut m, pane, bash("d1", Some(3900)), 1000);
    let r = m.requests.values().next().expect("one request");
    assert_eq!(r.pane, pane);
    assert_eq!(r.session, m.panes[&pane].session);
    assert_eq!(r.kind, RequestKind::Permission);
    assert_eq!(r.title, "Bash: date");
    assert_eq!(r.tool_input.as_deref(), Some(r#"{"command":"date"}"#));
    assert_eq!(r.status, RequestStatus::Pending);
    assert_eq!(r.opened_ms, 1000);
    assert_eq!(r.hold_until_ms, Some(1000 + 3_885_000));
    // A short limit leaves no time to hold.
    send(&mut m, pane, bash("d2", Some(10)), 1000);
    let short = m
        .requests
        .values()
        .find(|r| r.matcher.input_digest.as_deref() == Some("d2"));
    assert_eq!(short.unwrap().hold_until_ms, None);
}

#[test]
fn resolved_report_matches_by_fields() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    send(&mut m, pane, bash("d1", None), 1);
    send(&mut m, pane, bash("d2", None), 2);
    send(
        &mut m,
        pane,
        resolved("Bash", "d1", ResolvedHow::InAgent),
        3,
    );
    assert_eq!(status_of(&m, "d1"), RequestStatus::AnsweredInAgent);
    assert_eq!(status_of(&m, "d2"), RequestStatus::Pending);
    let by = m
        .requests
        .values()
        .find(|r| r.status == RequestStatus::AnsweredInAgent)
        .and_then(|r| r.resolution.clone())
        .unwrap();
    assert_eq!(by.surface, "agent");
}

#[test]
fn other_tool_finishing_keeps_the_request() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    send(&mut m, pane, bash("d1", None), 1);
    send(
        &mut m,
        pane,
        ReportBody::Agent {
            agent: "agent".into(),
            state: AgentState::Working,
            message: None,
            agent_session_id: Some("s1".into()),
            agent_session_path: None,
            resume_argv: None,
            permission_mode: None,
        },
        2,
    );
    send(
        &mut m,
        pane,
        resolved("Read", "d9", ResolvedHow::InAgent),
        3,
    );
    observe_into(&mut m, &observation(pane, false, Some("agent")));
    assert_eq!(status_of(&m, "d1"), RequestStatus::Pending);
    let s = m.session_in(pane).unwrap();
    assert_eq!(
        termada_proto::attention::rank(s, 4),
        termada_proto::attention::Attention::NeedsYou
    );
}

#[test]
fn answering_one_question_keeps_the_other_requests_and_the_turn_open() {
    use serde_json::{Value, json};
    use termada_agents::codex::{CodexEnv, reports};
    use termada_proto::attention::{Attention, rank};

    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let session = m.session_in(pane).unwrap().id;
    let hook = |m: &mut Model, event: &str, mut data: Value| {
        data["session_id"] = json!("s1");
        data["turn_id"] = json!("t1");
        data["hook_event_name"] = json!(event);
        for report in reports(&data.to_string(), &CodexEnv::default()).unwrap() {
            send(m, pane, report, 1);
        }
    };
    hook(&mut m, "UserPromptSubmit", json!({"prompt":"Plan a trip"}));
    let turn = m.open_turn(session).unwrap().id;
    let mut ask = json!({
        "tool_name":"request_user_input_async", "tool_use_id":"call_1",
        "tool_input":{"questions":[
            {"title":"Where?", "options":["Hill", "Lake"]}, {"title":"When?"}
        ]}
    });
    hook(&mut m, "PreToolUse", ask.clone());
    ask["tool_response"] = json!(r#"{"accepted":false}"#);
    hook(&mut m, "PostToolUse", ask.clone());
    assert_eq!(m.open_requests(session).count(), 0);

    ask["tool_response"] = json!(r#"{"accepted":true}"#);
    hook(&mut m, "PostToolUse", ask.clone());
    hook(&mut m, "PostToolUse", ask.clone());
    assert_eq!(m.open_requests(session).count(), 2);
    let s = m.session_in(pane).unwrap();
    assert_eq!(rank(s, 1), Attention::NeedsYou);
    assert_eq!(s.activity, AgentState::Working);
    let first = m
        .open_requests(session)
        .find(|q| q.title == "Where?")
        .unwrap();
    assert_eq!(first.questions[0].options[1].label, "Lake");
    // A child's command can need a decision while the parent keeps working.
    // Dismissing the command leaves both background questions in place.
    hook(
        &mut m,
        "PermissionRequest",
        json!({"agent_id":"worker", "tool_name":"Bash", "tool_input":{"command":"pwd"}}),
    );
    assert_eq!(m.open_requests(session).count(), 3);
    let dialog = Dialog::visible(&m, pane, crate::detection::Blocker::Prompt).unwrap();
    let closed = Observation {
        dialog_closed: true,
        ..observation(pane, false, Some("codex"))
    };
    observe_dialog(&mut m, &closed, dialog.request());
    assert_eq!(m.open_requests(session).count(), 2);
    assert!(
        m.open_requests(session)
            .all(|r| r.kind == RequestKind::Question)
    );

    send(&mut m, pane, bash("date", None), 1);
    hook(
        &mut m,
        "UserPromptSubmit",
        json!({"prompt":"Check the weather"}),
    );
    assert_eq!(m.open_requests(session).count(), 3);

    let reply = json!([{
        "answer":"Lake", "question":"Where?",
        "questionItemId":r#"["request_user_input_async","call_1",0]"#
    }]);
    let prompt =
        format!("<send_user_message_question_reply>\n{reply}\n</send_user_message_question_reply>");
    hook(&mut m, "UserPromptSubmit", json!({"prompt":prompt}));
    hook(&mut m, "PostToolUse", ask.clone());
    assert_eq!(m.open_turn(session).unwrap().id, turn);
    assert_eq!(m.open_requests(session).count(), 2);
    assert!(m.open_requests(session).any(|r| r.title == "When?"));
    assert_eq!(status_of(&m, "date"), RequestStatus::Pending);
    let one = json!({
        "answer":"Friday", "question":"When?",
        "questionItemId":r#"["request_user_input_async","call_1",1]"#
    });
    let prompt = format!(
        "# Context from my IDE setup:\n\n## My request for Codex:\n\n<send_user_message_question_reply>\n{one}\n</send_user_message_question_reply>"
    );
    hook(&mut m, "UserPromptSubmit", json!({"prompt":prompt}));
    assert_eq!(m.open_requests(session).count(), 1);
    assert_eq!(status_of(&m, "date"), RequestStatus::Pending);
    hook(&mut m, "Interrupt", json!({}));
    ask["tool_use_id"] = json!("late");
    hook(&mut m, "PostToolUse", ask);
    assert_eq!(m.open_requests(session).count(), 0);
}

#[test]
fn turn_end_resolves_in_agent() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    send(&mut m, pane, bash("d1", None), 1);
    send(&mut m, pane, turn(TurnPhase::End), 2);
    assert_eq!(status_of(&m, "d1"), RequestStatus::AnsweredInAgent);
    assert!(m.session_in(pane).unwrap().pending.is_none());
}

#[test]
fn interrupt_cancels() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    send(&mut m, pane, bash("d1", None), 1);
    send(&mut m, pane, turn(TurnPhase::Interrupted), 2);
    assert_eq!(status_of(&m, "d1"), RequestStatus::Cancelled);
}

#[test]
fn pane_exit_cancels() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    send(&mut m, pane, bash("d1", None), 1);
    let exit = Event::PaneExited {
        pane,
        code: Some(0),
        reason: ExitReason::ProcessEnded,
    };
    for e in close_exited_temporary(&m, vec![exit], 5) {
        Model::apply(&mut m, &e);
    }
    assert_eq!(status_of(&m, "d1"), RequestStatus::Cancelled);
    // Closing the pane cancels too.
    send(&mut m, pane, bash("d2", None), 6);
    run(&mut m, Command::PaneClose { pane }).unwrap();
    assert_eq!(status_of(&m, "d2"), RequestStatus::Cancelled);
}

#[test]
fn restart_releases_reply_requests() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    send(&mut m, pane, bash("d1", Some(3900)), 1);
    let mut keys = bash("d2", None);
    if let ReportBody::Request { answer_by, .. } = &mut keys {
        *answer_by = AnswerBy::Keys;
    }
    send(&mut m, pane, keys, 2);
    for e in released_on_start(&m, 10) {
        Model::apply(&mut m, &e);
    }
    assert_eq!(status_of(&m, "d1"), RequestStatus::Released);
    assert_eq!(status_of(&m, "d2"), RequestStatus::Pending);
}

fn turn_report(phase: TurnPhase, text: Option<&str>) -> ReportBody {
    ReportBody::Turn {
        agent_session_id: None,
        turn_id: Some("agent-turn".into()),
        phase,
        prompt: (phase == TurnPhase::Start)
            .then(|| text.map(str::to_owned))
            .flatten(),
        summary: (phase == TurnPhase::End)
            .then(|| text.map(str::to_owned))
            .flatten(),
        error: None,
        wakes_itself: false,
    }
}

fn ran(command: &str, exit_code: i32) -> ReportBody {
    ReportBody::CommandRan {
        command: command.into(),
        exit_code,
    }
}

#[test]
fn command_ran_records_checks_on_the_open_turn() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let session = m.session_in(pane).unwrap().id;
    assert!(send(&mut m, pane, ran("cargo test", 101), 5).is_empty());
    send(&mut m, pane, turn_report(TurnPhase::Start, Some("fix")), 10);
    assert!(send(&mut m, pane, ran("ls", 0), 11).is_empty());
    let events = send(&mut m, pane, ran("cargo test", 101), 12);
    let [Event::TurnChecked { checks, .. }] = events.as_slice() else {
        panic!("{events:?}")
    };
    assert_eq!(
        checks.as_slice(),
        [Check {
            kind: CheckKind::Test,
            command: "cargo test".into(),
            exit_code: 101,
            at_ms: 12,
        }]
    );
    let turn = m.open_turn(session).unwrap();
    assert!(!turn.latest_check(CheckKind::Test).unwrap().passed());
}

fn edited(paths: &[&str]) -> ReportBody {
    ReportBody::FilesEdited {
        paths: paths.iter().map(PathBuf::from).collect(),
    }
}

#[test]
fn turn_reports_make_turns() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let session = m.session_in(pane).unwrap().id;
    send(
        &mut m,
        pane,
        turn_report(TurnPhase::Start, Some("fix it")),
        10,
    );
    send(
        &mut m,
        pane,
        edited(&["/srv/demo/b.rs", "/srv/demo/a.rs"]),
        11,
    );
    let again = send(&mut m, pane, edited(&["/srv/demo/a.rs"]), 12);
    assert!(
        !again
            .iter()
            .any(|e| matches!(e, Event::TurnAuthored { .. })),
        "{again:?}"
    );
    send(&mut m, pane, turn_report(TurnPhase::End, Some("fixed")), 20);
    let turns = m.turns_of(session);
    let [turn] = turns.as_slice() else {
        panic!("{turns:?}")
    };
    assert_eq!(turn.number, 1);
    assert_eq!(turn.prompt.as_deref(), Some("fix it"));
    assert_eq!(turn.agent_turn_id.as_deref(), Some("agent-turn"));
    assert_eq!(turn.summary.as_deref(), Some("fixed"));
    assert_eq!(turn.outcome, Some(TurnOutcome::Finished));
    assert_eq!((turn.started_ms, turn.ended_ms), (10, Some(20)));
    assert_eq!(
        turn.authored,
        vec![
            PathBuf::from("/srv/demo/a.rs"),
            PathBuf::from("/srv/demo/b.rs")
        ]
    );
    // An end with no open turn adds nothing.
    let late = send(&mut m, pane, turn_report(TurnPhase::End, None), 21);
    assert!(!late.iter().any(|e| matches!(e, Event::TurnEnded { .. })));

    // A start without an end interrupts the open turn.
    send(&mut m, pane, turn_report(TurnPhase::Start, Some("two")), 30);
    send(
        &mut m,
        pane,
        turn_report(TurnPhase::Start, Some("three")),
        40,
    );
    let turns = m.turns_of(session);
    assert_eq!(turns.len(), 3);
    assert_eq!(turns[0].number, 3);
    assert_eq!(turns[0].ended_ms, None);
    assert_eq!(turns[1].outcome, Some(TurnOutcome::Interrupted));
    assert_eq!(turns[1].ended_ms, Some(40));
}

#[test]
fn background_woken_work_and_summary_ends_record_turns_on_reporting_sessions() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let session = m.session_in(pane).unwrap().id;
    let turn_report = |phase, summary: Option<&str>| ReportBody::Turn {
        agent_session_id: Some("s1".into()),
        turn_id: None,
        phase,
        prompt: None,
        summary: summary.map(str::to_owned),
        error: None,
        wakes_itself: false,
    };

    // Establish a normal reported turn so `session.reports_turns` is true.
    send(&mut m, pane, turn_report(TurnPhase::Start, None), 10);
    send(&mut m, pane, turn_report(TurnPhase::End, Some("first")), 20);
    assert!(m.sessions[&session].reports_turns);
    assert_eq!(m.turns_of(session).len(), 1);

    // Background-woken work: hook reports Working without a user prompt, then
    // ends with a summary. Both start and end timestamps and summary are kept.
    send(
        &mut m,
        pane,
        ReportBody::Agent {
            agent: "claude".into(),
            state: AgentState::Working,
            message: None,
            agent_session_id: Some("s1".into()),
            agent_session_path: None,
            resume_argv: None,
            permission_mode: None,
        },
        100,
    );
    assert!(m.open_turn(session).is_some());
    send(
        &mut m,
        pane,
        turn_report(
            TurnPhase::End,
            Some("Opened https://github.com/acme/app/pull/246"),
        ),
        200,
    );
    let turns = m.turns_of(session);
    assert_eq!(turns.len(), 2);
    assert_eq!((turns[0].started_ms, turns[0].ended_ms), (100, Some(200)));
    assert_eq!(
        turns[0].summary.as_deref(),
        Some("Opened https://github.com/acme/app/pull/246")
    );
    assert_eq!(turns[0].outcome, Some(TurnOutcome::Finished));

    // A duplicate End with the exact same summary adds nothing.
    let dup = send(
        &mut m,
        pane,
        turn_report(
            TurnPhase::End,
            Some("Opened https://github.com/acme/app/pull/246"),
        ),
        201,
    );
    assert!(!dup.iter().any(|e| matches!(e, Event::TurnEnded { .. })));

    // A zero-tool background wake that only sends End with a fresh summary
    // still records a finished turn so its summary is not lost.
    send(
        &mut m,
        pane,
        turn_report(TurnPhase::End, Some("Check passed without tools")),
        300,
    );
    let turns = m.turns_of(session);
    assert_eq!(turns.len(), 3);
    assert_eq!(
        turns[0].summary.as_deref(),
        Some("Check passed without tools")
    );
    assert_eq!(turns[0].outcome, Some(TurnOutcome::Finished));
}

#[test]
fn a_late_end_for_an_earlier_turn_leaves_the_open_one() {
    // Grok reports a cancelled turn off its command loop, so the report
    // can come after the next turn's prompt.
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let session = m.session_in(pane).unwrap().id;
    let report = |phase, id: &str, prompt: Option<&str>| ReportBody::Turn {
        agent_session_id: None,
        turn_id: Some(id.into()),
        phase,
        prompt: prompt.map(str::to_owned),
        summary: None,
        error: None,
        wakes_itself: false,
    };
    send(
        &mut m,
        pane,
        report(TurnPhase::Start, "p1", Some("one")),
        10,
    );
    send(
        &mut m,
        pane,
        report(TurnPhase::Start, "p2", Some("two")),
        20,
    );
    send(&mut m, pane, report(TurnPhase::Interrupted, "p1", None), 21);
    let turns = m.turns_of(session);
    assert_eq!(turns[0].prompt.as_deref(), Some("two"));
    assert_eq!(turns[0].ended_ms, None);
    assert_eq!(m.session_in(pane).unwrap().activity, AgentState::Working);
    // Its own end closes it.
    send(&mut m, pane, report(TurnPhase::End, "p2", None), 30);
    assert_eq!(m.turns_of(session)[0].outcome, Some(TurnOutcome::Finished));
}

#[test]
fn edits_outside_a_turn_are_ignored() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let events = send(&mut m, pane, edited(&["/srv/demo/a.rs"]), 5);
    assert!(events.is_empty(), "{events:?}");
    assert!(m.turns.is_empty());
}

#[test]
fn limit_survives_a_report_without_one() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let working = ReportBody::Agent {
        agent: "claude".into(),
        state: AgentState::Working,
        message: None,
        agent_session_id: None,
        agent_session_path: None,
        resume_argv: None,
        permission_mode: None,
    };
    send(&mut m, pane, working, 1);
    let usage = |used: u64, resets: Option<i64>| ReportBody::Usage {
        usage: Usage {
            context_used: Some(used),
            context_window: Some(200_000),
            limit_resets_at: resets,
        },
    };
    let hour = 3_600_000;
    send(&mut m, pane, usage(10, Some(hour)), 2);
    // Claude starting again reports its context without the limit.
    send(&mut m, pane, usage(20, None), 3);
    let s = m.session_in(pane).unwrap().usage.clone().unwrap();
    assert_eq!(s.context_used, Some(20));
    assert_eq!(s.limit_resets_at, Some(hour));
    // Once the limit has lifted, a report without one clears it.
    send(&mut m, pane, usage(30, None), hour + 1);
    let s = m.session_in(pane).unwrap().usage.clone().unwrap();
    assert_eq!(s.limit_resets_at, None);
}

#[test]
fn mode_and_usage_are_recorded() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let agent = |mode: &str| ReportBody::Agent {
        agent: "claude".into(),
        state: AgentState::Working,
        message: None,
        agent_session_id: None,
        agent_session_path: None,
        resume_argv: None,
        permission_mode: Some(mode.into()),
    };
    send(&mut m, pane, agent("plan"), 1);
    let s = m.session_in(pane).unwrap();
    assert_eq!(s.permission_mode.as_deref(), Some("plan"));
    let since = s.last_change_ms;
    // The same mode again records nothing.
    let again = send(&mut m, pane, agent("plan"), 2);
    assert!(
        !again
            .iter()
            .any(|e| matches!(e, Event::SessionModeChanged { .. })),
        "{again:?}"
    );
    let usage = Usage {
        context_used: Some(124_000),
        context_window: Some(200_000),
        limit_resets_at: None,
    };
    let made = send(
        &mut m,
        pane,
        ReportBody::Usage {
            usage: usage.clone(),
        },
        3,
    );
    assert_eq!(made.len(), 1, "{made:?}");
    let s = m.session_in(pane).unwrap();
    assert_eq!(s.usage, Some(usage.clone()));
    // Usage is not news: the row's age stays.
    assert_eq!(s.last_change_ms, since);
    assert!(send(&mut m, pane, ReportBody::Usage { usage }, 4).is_empty());
}

#[test]
fn import_creates_layout_and_waits_to_resume() {
    let mut m = Model::default();
    let pane = |label: Option<&str>, agent: Option<&str>, id: Option<&str>| {
        ImportLayout::Pane(ImportPane {
            cwd: PathBuf::from("/srv/api"),
            label: label.map(str::to_owned),
            agent: agent.map(str::to_owned),
            agent_session_id: id.map(str::to_owned),
            resume_argv: None,
        })
    };
    let import = Command::WorkspaceImport {
        label: "api".into(),
        cwd: PathBuf::from("/srv/api"),
        tabs: vec![
            ImportTab {
                label: Some("main".into()),
                layout: ImportLayout::Split {
                    direction: SplitDirection::SideBySide,
                    ratio_permille: 300,
                    first: Box::new(pane(Some("planner"), Some("claude"), Some("s1"))),
                    second: Box::new(pane(None, None, None)),
                },
            },
            // An agent with no conversation to resume gets a shell.
            ImportTab {
                label: None,
                layout: pane(None, Some("claude"), None),
            },
        ],
    };
    let Ok(ReplyBody::Workspace { workspace, .. }) = run(&mut m, import.clone()) else {
        panic!("workspace reply expected")
    };
    let ws = &m.workspaces[&workspace];
    assert_eq!(ws.label, "api");
    assert_eq!(ws.tabs.len(), 2);
    let first = &m.tabs[&ws.tabs[0]];
    assert_eq!(first.label.as_deref(), Some("main"));
    let Layout::Split {
        ratio_permille, a, ..
    } = &first.layout
    else {
        panic!("split expected, got {:?}", first.layout)
    };
    assert_eq!(*ratio_permille, 300);
    let panes = first.layout.panes();
    assert_eq!(**a, Layout::Pane(panes[0]));
    let planner = &m.panes[&panes[0]];
    assert_eq!(planner.label.as_deref(), Some("planner"));
    assert_eq!(
        planner.status,
        PaneStatus::Exited {
            code: None,
            reason: ExitReason::WaitingToResume
        }
    );
    let session = m.session_in(panes[0]).unwrap();
    assert_eq!(session.agent.as_deref(), Some("claude"));
    assert_eq!(
        session.resume_argv,
        Some(vec!["claude".into(), "--resume".into(), "s1".into()])
    );
    assert_eq!(m.panes[&panes[1]].status, PaneStatus::Starting);
    let second = m.tabs[&ws.tabs[1]].layout.panes()[0];
    assert_eq!(m.panes[&second].status, PaneStatus::Starting);
    assert_eq!(m.session_in(second).unwrap().agent, None);
    // The same name again is refused.
    assert!(matches!(
        run(&mut m, import),
        Err(CommandError::Invalid { .. })
    ));
}

fn step(text: &str, status: StepStatus) -> PlanStep {
    PlanStep {
        text: text.into(),
        status,
    }
}

#[test]
fn plan_report_merges_text_and_steps() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let plan = |m: &Model| m.session_in(pane).unwrap().plan.clone();
    let text = ReportBody::Plan {
        text: Some("1. read\n2. write".into()),
        steps: None,
    };
    let events = send(&mut m, pane, text.clone(), 5);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::SessionPlanned { .. })),
        "{events:?}"
    );
    let got = plan(&m).unwrap();
    assert_eq!(got.text.as_deref(), Some("1. read\n2. write"));
    assert!(got.steps.is_empty());
    assert_eq!(got.at_ms, 5);

    let steps = vec![
        step("read", StepStatus::Done),
        step("write", StepStatus::Active),
    ];
    let body = ReportBody::Plan {
        text: None,
        steps: Some(steps.clone()),
    };
    send(&mut m, pane, body, 9);
    let got = plan(&m).unwrap();
    assert_eq!(got.text.as_deref(), Some("1. read\n2. write"));
    assert_eq!(got.steps, steps);
    assert_eq!(got.done(), 1);
    assert_eq!(got.at_ms, 9);

    // The same plan again changes nothing.
    assert!(
        !send(&mut m, pane, text, 12)
            .iter()
            .any(|e| matches!(e, Event::SessionPlanned { .. }))
    );
}

#[test]
fn new_conversation_clears_the_plan() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let session = |id: &str| ReportBody::AgentSession {
        agent: "claude".into(),
        agent_session_id: id.into(),
        agent_session_path: None,
        session_start_source: None,
        resume_argv: None,
    };
    send(&mut m, pane, session("abc"), 1);
    let body = ReportBody::Plan {
        text: Some("plan".into()),
        steps: None,
    };
    send(&mut m, pane, body, 2);
    send(&mut m, pane, session("abc"), 3);
    assert!(m.session_in(pane).unwrap().plan.is_some());
    send(&mut m, pane, session("def"), 4);
    assert_eq!(m.session_in(pane).unwrap().plan, None);
}

#[test]
fn session_report_derives_resume_command() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let session = |id: &str, resume: Option<Vec<String>>| ReportBody::AgentSession {
        agent: "droid".into(),
        agent_session_id: id.into(),
        agent_session_path: None,
        session_start_source: None,
        resume_argv: resume,
    };
    send(&mut m, pane, session("abc", None), 1);
    let resume = |m: &Model| m.session_in(pane).unwrap().resume_argv.clone();
    assert_eq!(
        resume(&m),
        Some(vec!["droid".into(), "--resume".into(), "abc".into()])
    );
    // A reported command that is not a plain command name is dropped
    // for the derived one.
    send(
        &mut m,
        pane,
        session("def", Some(vec!["/tmp/droid".into(), "def".into()])),
        2,
    );
    assert_eq!(
        resume(&m),
        Some(vec!["droid".into(), "--resume".into(), "def".into()])
    );
}

/// `claude` reporting `state`.
fn claude_state(state: AgentState) -> ReportBody {
    ReportBody::Agent {
        agent: "claude".into(),
        state,
        message: None,
        agent_session_id: None,
        agent_session_path: None,
        resume_argv: None,
        permission_mode: None,
    }
}

/// A pane reporting `claude` in state `reported` with request `d1`
/// open, and the screen read as `read`, after an Esc or not.
fn screen_reads(
    reported: AgentState,
    read: AgentState,
    after_escape: bool,
) -> (Model, PaneId, Vec<Event>) {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    send(&mut m, pane, claude_state(reported), 1);
    send(&mut m, pane, bash("d1", None), 2);
    let obs = Observation {
        state: Some(read),
        after_escape,
        ..observation(pane, false, Some("claude"))
    };
    let events = observe_into(&mut m, &obs);
    (m, pane, events)
}

fn idle_screen(after_escape: bool) -> (Model, PaneId, Vec<Event>) {
    screen_reads(AgentState::Working, AgentState::Idle, after_escape)
}

#[test]
fn work_resuming_settles_only_a_dismissed_dialog() {
    let (mut m, pane, _) = screen_reads(AgentState::Blocked, AgentState::Working, false);
    assert_eq!(status_of(&m, "d1"), RequestStatus::Pending);
    // A denial or timeout in the agent's own dialog can have no hook.
    let closed = Observation {
        dialog_closed: true,
        ..observation(pane, false, Some("claude"))
    };
    let shown = Dialog::visible(&m, pane, crate::detection::Blocker::Prompt)
        .unwrap()
        .request();
    observe_dialog(&mut m, &closed, shown);
    let s = m.session_in(pane).unwrap();
    assert_eq!(s.activity, AgentState::Working);
    assert_eq!(s.state_source, StateSource::ScreenGuess);
    assert_eq!(s.report_source.as_deref(), Some("termada:agent"));
    assert!(s.pending.is_none());
    assert_eq!(status_of(&m, "d1"), RequestStatus::AnsweredInAgent);
    // The integration's next report wins again.
    send(&mut m, pane, claude_state(AgentState::Blocked), 5);
    send(&mut m, pane, bash("d2", None), 6);
    observe_dialog(&mut m, &closed, shown);
    assert_eq!(status_of(&m, "d2"), RequestStatus::Pending);
    let s = m.session_in(pane).unwrap();
    assert_eq!(s.activity, AgentState::Blocked);
    assert_eq!(s.state_source, StateSource::Report);
}

#[test]
fn closed_dialog_settles_a_request_no_hook_reported() {
    // A denial that ends the turn leaves the prompt and reports nothing.
    let (mut m, pane, _) = screen_reads(AgentState::Blocked, AgentState::Blocked, false);
    let closed = Observation {
        state: Some(AgentState::Idle),
        dialog_closed: true,
        ..observation(pane, false, Some("claude"))
    };
    let shown = Dialog::visible(&m, pane, crate::detection::Blocker::Prompt)
        .unwrap()
        .request();
    observe_dialog(&mut m, &closed, shown);
    let s = m.session_in(pane).unwrap();
    assert_eq!(s.activity, AgentState::Idle);
    assert!(s.pending.is_none());
    assert_eq!(status_of(&m, "d1"), RequestStatus::AnsweredInAgent);
}

#[test]
fn escape_then_idle_screen_ends_the_turn() {
    let (mut m, pane, events) = idle_screen(true);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::SessionTurnFinished { .. })),
        "an interrupted turn is not a finished one: {events:?}"
    );
    let s = m.session_in(pane).unwrap();
    assert_eq!(s.activity, AgentState::Idle);
    assert_eq!(s.state_source, StateSource::ScreenGuess);
    assert_eq!(s.report_source.as_deref(), Some("termada:agent"));
    assert!(s.pending.is_none());
    assert_eq!(status_of(&m, "d1"), RequestStatus::Cancelled);
    // The integration's next report wins again.
    send(&mut m, pane, turn(TurnPhase::Start), 5);
    let s = m.session_in(pane).unwrap();
    assert_eq!(s.activity, AgentState::Working);
    assert_eq!(s.state_source, StateSource::Report);
}

#[test]
fn idle_screen_keeps_a_reported_failure() {
    // An integration that reports turns but not every state: the screen
    // settles idle after the failed turn, which says less.
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    observe_into(&mut m, &observation(pane, true, Some("qwen")));
    send(&mut m, pane, turn(TurnPhase::Start), 6);
    send(&mut m, pane, turn(TurnPhase::Failed), 7);
    assert_eq!(m.session_in(pane).unwrap().activity, AgentState::Failed);
    let idle = Observation {
        state: Some(AgentState::Idle),
        ..observation(pane, false, Some("qwen"))
    };
    observe_into(&mut m, &idle);
    assert_eq!(m.session_in(pane).unwrap().activity, AgentState::Failed);
    // A working screen moves it on.
    observe_into(&mut m, &observation(pane, false, Some("qwen")));
    assert_eq!(m.session_in(pane).unwrap().activity, AgentState::Working);
}

#[test]
fn idle_screen_without_escape_keeps_the_report() {
    let (m, pane, events) = idle_screen(false);
    assert!(events.is_empty(), "{events:?}");
    let s = m.session_in(pane).unwrap();
    assert_eq!(s.activity, AgentState::Working);
    assert_eq!(s.state_source, StateSource::Report);
    assert_eq!(status_of(&m, "d1"), RequestStatus::Pending);
}

#[test]
fn restart_marks_typing_unconfirmed() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let mut keys = bash("d1", None);
    if let ReportBody::Request { answer_by, .. } = &mut keys {
        *answer_by = AnswerBy::Keys;
    }
    send(&mut m, pane, keys, 1);
    let id = *m.requests.keys().next().unwrap();
    run(
        &mut m,
        Command::RequestAnswer {
            request: id,
            answer: Answer::Allow,
            surface: "cli".into(),
            device: None,
        },
    )
    .unwrap();
    assert_eq!(status_of(&m, "d1"), RequestStatus::Answering);
    // The daemon died while confirming: nobody will, so say so.
    for e in released_on_start(&m, 10) {
        Model::apply(&mut m, &e);
    }
    assert_eq!(status_of(&m, "d1"), RequestStatus::Unconfirmed);
    let by = m.requests[&id].resolution.clone().unwrap();
    assert_eq!(by.surface, "cli");
    assert_eq!(by.answer, Some(Answer::Allow));
}

/// A model with one idle agent session in conversation `s1`.
fn idle_agent() -> (Model, PaneId, SessionId) {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let session = m.session_in(pane).unwrap().id;
    let s = m.sessions.get_mut(&session).unwrap();
    s.agent = Some("claude".into());
    s.agent_session_id = Some("s1".into());
    s.activity = AgentState::Idle;
    s.state_source = StateSource::Report;
    s.report_source = Some("termada:agent".into());
    (m, pane, session)
}

fn add(
    m: &mut Model,
    session: SessionId,
    lines: Option<LineRange>,
    text: &str,
) -> Result<ReplyBody, CommandError> {
    run(
        m,
        Command::CommentAdd {
            session,
            scope: DiffScope::Uncommitted,
            top: PathBuf::from("/srv/demo"),
            path: PathBuf::from("src/a.rs"),
            lines,
            excerpt: vec!["+ a line".into()],
            text: text.into(),
        },
    )
}

fn add_comment(m: &mut Model, session: SessionId, line: u32, text: &str) -> CommentId {
    let lines = LineRange {
        side: DiffSide::New,
        start: line,
        end: line,
    };
    match add(m, session, Some(lines), text) {
        Ok(ReplyBody::Comment { comment }) => comment,
        other => panic!("{other:?}"),
    }
}

fn statuses(m: &Model, session: SessionId) -> Vec<CommentStatus> {
    m.comments_of(session).iter().map(|c| c.status).collect()
}

fn apply_all(m: &mut Model, events: &[Event]) {
    for e in events {
        Model::apply(m, e);
    }
}

/// Sends the session's queued comments and types them, as the core does.
fn typed(m: &mut Model, session: SessionId) -> (Vec<CommentId>, String) {
    run(m, Command::CommentSend { session }).unwrap();
    let (ready, events) = deliveries(m, 20);
    assert!(events.is_empty(), "{events:?}");
    let [d] = ready.as_slice() else {
        panic!("{ready:?}")
    };
    let Parcel::Comments(ids) = d.parcel.clone() else {
        panic!("{d:?}")
    };
    let events = super::typed(m, &d.parcel, 21);
    apply_all(m, &events);
    (ids, d.prompt.clone())
}

#[test]
fn comments_queue_and_send() {
    let (mut m, _, session) = idle_agent();
    let a = add_comment(&mut m, session, 3, "first");
    let b = add_comment(&mut m, session, 7, "second");
    run(
        &mut m,
        Command::CommentEdit {
            comment: a,
            text: "first, edited".into(),
        },
    )
    .unwrap();
    assert_eq!(m.comments[&a].text, "first, edited");
    assert_eq!(m.comments[&a].conversation.as_deref(), Some("s1"));
    run(&mut m, Command::CommentSend { session }).unwrap();
    assert_eq!(statuses(&m, session), [CommentStatus::Sending; 2]);
    assert_eq!(
        run(&mut m, Command::CommentSend { session }),
        Err(CommandError::Invalid {
            reason: "no comments to send".into()
        })
    );
    for cmd in [
        Command::CommentEdit {
            comment: b,
            text: "x".into(),
        },
        Command::CommentDelete { comment: b },
    ] {
        let refused = run(&mut m, cmd);
        assert!(
            matches!(&refused, Err(CommandError::Invalid { reason }) if reason.contains("being sent")),
            "{refused:?}"
        );
    }
    // A comment written after the send queues on its own.
    let c = add_comment(&mut m, session, 9, "third");
    run(&mut m, Command::CommentDelete { comment: c }).unwrap();
    assert!(!m.comments.contains_key(&c));
}

#[test]
fn blank_comment_is_invalid() {
    let (mut m, _, session) = idle_agent();
    assert!(matches!(
        add(&mut m, session, None, " \n\t"),
        Err(CommandError::Invalid { .. })
    ));
    let backwards = LineRange {
        side: DiffSide::Old,
        start: 5,
        end: 4,
    };
    assert!(matches!(
        add(&mut m, session, Some(backwards), "why"),
        Err(CommandError::Invalid { .. })
    ));
    assert!(matches!(
        add(&mut m, SessionId::new(), None, "why"),
        Err(CommandError::NotFound { .. })
    ));
    assert!(m.comments.is_empty());
}

#[test]
fn matching_turn_start_delivers() {
    let (mut m, pane, session) = idle_agent();
    add_comment(&mut m, session, 3, "first");
    add_comment(&mut m, session, 7, "second");
    let (_, prompt) = typed(&mut m, session);
    assert_eq!(statuses(&m, session), [CommentStatus::Sent; 2]);
    // Someone else's prompt is not the delivery.
    send(
        &mut m,
        pane,
        turn_report(TurnPhase::Start, Some("other")),
        22,
    );
    assert_eq!(statuses(&m, session), [CommentStatus::Sent; 2]);
    let wrapped = format!(
        "<pasted_content>\n{}\n</pasted_content>",
        prompt.replace('\n', "\n\t")
    );
    let events = send(
        &mut m,
        pane,
        turn_report(TurnPhase::Start, Some(&wrapped)),
        23,
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::CommentsDelivered { .. })),
        "{events:?}"
    );
    assert_eq!(statuses(&m, session), [CommentStatus::Delivered; 2]);
}

#[test]
fn a_paste_wrapper_with_an_id_still_delivers() {
    let (mut m, pane, session) = idle_agent();
    add_comment(&mut m, session, 3, "first");
    let (_, prompt) = typed(&mut m, session);
    let wrapped = format!("<pasted_content id=\"1\">\n{prompt}\n</pasted_content id=\"1\">");
    send(
        &mut m,
        pane,
        turn_report(TurnPhase::Start, Some(&wrapped)),
        23,
    );
    assert_eq!(statuses(&m, session), [CommentStatus::Delivered]);
}

#[test]
fn a_prompt_with_the_agents_own_text_around_it_delivers() {
    let (mut m, pane, session) = idle_agent();
    add_comment(&mut m, session, 3, "first");
    let (_, prompt) = typed(&mut m, session);
    let reported = format!("<context>open files</context>\n{prompt}\n(sent from the terminal)");
    send(
        &mut m,
        pane,
        turn_report(TurnPhase::Start, Some(&reported)),
        23,
    );
    assert_eq!(statuses(&m, session), [CommentStatus::Delivered]);
}

#[test]
fn an_agent_reporting_no_turns_confirms_on_working() {
    let (mut m, pane, session) = idle_agent();
    add_comment(&mut m, session, 3, "first");
    typed(&mut m, session);
    send(
        &mut m,
        pane,
        ReportBody::Agent {
            agent: "claude".into(),
            state: AgentState::Working,
            message: None,
            agent_session_id: Some("s1".into()),
            agent_session_path: None,
            resume_argv: None,
            permission_mode: None,
        },
        23,
    );
    assert_eq!(statuses(&m, session), [CommentStatus::Delivered]);
}

#[test]
fn screen_only_session_confirms_on_working() {
    let (mut m, pane, session) = idle_agent();
    let s = m.sessions.get_mut(&session).unwrap();
    s.state_source = StateSource::ScreenGuess;
    s.report_source = None;
    add_comment(&mut m, session, 3, "first");
    typed(&mut m, session);
    observe_into(&mut m, &observation(pane, false, Some("claude")));
    assert_eq!(statuses(&m, session), [CommentStatus::Delivered]);
}

#[test]
fn deliveries_wait_for_idle() {
    let (mut m, pane, session) = idle_agent();
    add_comment(&mut m, session, 3, "first");
    m.sessions.get_mut(&session).unwrap().activity = AgentState::Working;
    run(&mut m, Command::CommentSend { session }).unwrap();
    let (ready, events) = deliveries(&m, 20);
    assert!(
        ready.is_empty() && events.is_empty(),
        "{ready:?} {events:?}"
    );
    m.sessions.get_mut(&session).unwrap().activity = AgentState::Idle;
    let (ready, _) = deliveries(&m, 21);
    let [d] = ready.as_slice() else {
        panic!("{ready:?}")
    };
    assert_eq!((d.session, d.pane), (session, pane));
    assert_eq!(d.prompt, comment_prompt(&m.comments_of(session)));
    // Another conversation in the pane never gets them.
    m.sessions.get_mut(&session).unwrap().agent_session_id = Some("s2".into());
    let (ready, events) = deliveries(&m, 22);
    assert!(ready.is_empty(), "{ready:?}");
    apply_all(&mut m, &events);
    assert_eq!(statuses(&m, session), [CommentStatus::Queued]);
    assert_eq!(
        m.comments_of(session)[0].reason.as_deref(),
        Some("not delivered: the conversation changed")
    );
}

#[test]
fn comment_written_before_identification_is_delivered() {
    let (mut m, _, session) = idle_agent();
    m.sessions.get_mut(&session).unwrap().agent_session_id = None;
    add_comment(&mut m, session, 3, "first");
    // The agent's first report names its conversation: that is not a
    // change of conversation.
    m.sessions.get_mut(&session).unwrap().agent_session_id = Some("s1".into());
    run(&mut m, Command::CommentSend { session }).unwrap();
    let (ready, events) = deliveries(&m, 20);
    assert!(events.is_empty(), "{events:?}");
    assert_eq!(ready.len(), 1, "{ready:?}");
}

#[test]
fn unconfirmed_comments_return() {
    let (mut m, pane, session) = idle_agent();
    add_comment(&mut m, session, 3, "first");
    let (ids, _) = typed(&mut m, session);
    let events = unconfirmed(&m, &Parcel::Comments(ids), 30);
    apply_all(&mut m, &events);
    assert_eq!(statuses(&m, session), [CommentStatus::Queued]);
    let reason = m.comments_of(session)[0].reason.clone().unwrap();
    assert!(reason.contains("did not confirm"), "{reason}");
    // Delivered comments are past returning.
    let (ids, prompt) = typed(&mut m, session);
    send(
        &mut m,
        pane,
        turn_report(TurnPhase::Start, Some(&prompt)),
        31,
    );
    assert_eq!(statuses(&m, session), [CommentStatus::Delivered]);
    assert!(m.comments_of(session)[0].reason.is_none());
    assert!(unconfirmed(&m, &Parcel::Comments(ids), 40).is_empty());
}

#[test]
fn restart_returns_sent_comments() {
    let (mut m, _, session) = idle_agent();
    let sent = add_comment(&mut m, session, 3, "typed");
    typed(&mut m, session);
    let waiting = add_comment(&mut m, session, 5, "not typed");
    m.sessions.get_mut(&session).unwrap().activity = AgentState::Working;
    run(&mut m, Command::CommentSend { session }).unwrap();
    let events = released_on_start(&m, 50);
    apply_all(&mut m, &events);
    // Comments written in the same millisecond have no order: look
    // each up by ID.
    assert_eq!(m.comments[&sent].status, CommentStatus::Queued);
    assert_eq!(m.comments[&waiting].status, CommentStatus::Sending);
    let reason = m.comments[&sent].reason.clone().unwrap();
    assert!(reason.contains("daemon restarted"), "{reason}");
}

fn start_checkpoint(commit: &str, skipped: &[&str]) -> Checkpoint {
    Checkpoint {
        opened_from: None,
        top: PathBuf::from("/srv/demo"),
        commit: commit.into(),
        head: Some("h1".into()),
        captured_ms: 1,
        skipped: skipped.iter().map(PathBuf::from).collect(),
        repo: None,
    }
}

/// One finished turn that authored `paths` (absolute), with a start
/// checkpoint when `checkpointed`.
fn authored_turn(
    m: &mut Model,
    pane: PaneId,
    paths: &[&str],
    at: i64,
    checkpointed: bool,
) -> TurnId {
    send(m, pane, turn_report(TurnPhase::Start, Some("go")), at);
    let session = m.session_in(pane).unwrap().id;
    let turn = m.open_turn(session).unwrap().id;
    if checkpointed {
        Model::apply(
            m,
            &Event::TurnCheckpointed {
                turn,
                edge: TurnEdge::Start,
                checkpoint: start_checkpoint(&format!("c{at}"), &[]),
            },
        );
    }
    send(m, pane, edited(paths), at + 1);
    send(m, pane, turn_report(TurnPhase::End, Some("done")), at + 2);
    turn
}

fn rel(names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(PathBuf::from).collect()
}

fn invalid(reason: &str) -> Result<ReplyBody, CommandError> {
    Err(CommandError::Invalid {
        reason: reason.into(),
    })
}

#[test]
fn restore_validates() {
    let (mut m, pane, _) = idle_agent();
    let bare = authored_turn(&mut m, pane, &["/srv/demo/a.rs"], 10, false);
    let turn = authored_turn(&mut m, pane, &["/srv/demo/a.rs"], 20, true);
    let restore = |turn: TurnId, files: &[&str]| Command::TurnRestore {
        turn,
        files: rel(files),
        place: None,
    };
    let unknown = TurnId::new();
    assert_eq!(
        run(&mut m, restore(unknown, &["a.rs"])),
        Err(CommandError::not_found("turn", unknown))
    );
    assert_eq!(
        run(&mut m, restore(bare, &["a.rs"])),
        invalid("this turn has no checkpoint to restore from")
    );
    assert_eq!(
        run(&mut m, restore(turn, &["b.rs"])),
        invalid("only files this turn changed can be restored")
    );
    assert_eq!(
        run(&mut m, restore(turn, &[])),
        invalid("nothing to restore")
    );
    let ok = decide(&m, &restore(turn, &["a.rs"]), 30).unwrap();
    assert_eq!(ok.reply, ReplyBody::Done);
    assert!(ok.events.is_empty(), "{:?}", ok.events);

    send(
        &mut m,
        pane,
        turn_report(TurnPhase::Start, Some("more")),
        40,
    );
    assert_eq!(
        run(&mut m, restore(turn, &["a.rs"])),
        invalid("the agent is working; restore once its turn ends")
    );
}

/// Regression: a written path that climbed out of the worktree stayed
/// restorable, and the restore worker deletes files the checkpoint
/// lacks.
#[test]
fn restore_refuses_a_path_outside_the_worktree() {
    let (mut m, pane, _) = idle_agent();
    let turn = authored_turn(&mut m, pane, &["/srv/demo/../outside.rs"], 20, true);
    let restore = Command::TurnRestore {
        turn,
        files: rel(&["../outside.rs"]),
        place: None,
    };
    assert_eq!(
        run(&mut m, restore),
        invalid("only files this turn changed can be restored")
    );
}

#[test]
fn restorable_includes_later_turns() {
    let (mut m, pane, _) = idle_agent();
    let first = authored_turn(&mut m, pane, &["/srv/demo/a.rs"], 10, true);
    let second = authored_turn(
        &mut m,
        pane,
        &["/srv/demo/src/b.rs", "/elsewhere/c.rs"],
        20,
        true,
    );
    assert_eq!(
        restorable(&m, first, None).unwrap().files,
        rel(&["a.rs", "src/b.rs"])
    );
    assert_eq!(
        restorable(&m, second, None).unwrap().files,
        rel(&["src/b.rs"])
    );
}

#[test]
fn restored_records_and_notices_claude() {
    let (mut m, pane, session) = idle_agent();
    let turn = authored_turn(
        &mut m,
        pane,
        &["/srv/demo/a.rs", "/srv/demo/b.rs"],
        10,
        true,
    );
    let command = Command::TurnRestore {
        turn,
        files: rel(&["a.rs", "b.rs"]),
        place: None,
    };
    let job = restore_job(&m, &command).unwrap();
    assert!(job.save_first);
    assert_eq!(job.commit, "c10");
    let point = start_checkpoint("point", &[]);
    let events = restored(&m, &job, Some(point.clone()), 50);
    let [
        Event::TurnRestored { restore, .. },
        Event::SessionNoticed { text, .. },
    ] = events.as_slice()
    else {
        panic!("{events:?}")
    };
    assert_eq!(restore.point, point);
    assert_eq!(restore.files, rel(&["a.rs", "b.rs"]));
    assert_eq!(
        text,
        "Termada restored 2 files in /srv/demo to how they were before turn 1, at the \
         user's request: a.rs, b.rs. Read them again before relying on what you remember \
         of them."
    );

    m.sessions.get_mut(&session).unwrap().agent = Some("codex".into());
    let events = restored(&m, &job, Some(point), 50);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::SessionNoticed { .. })),
        "{events:?}"
    );
}

/// Regression: a second restore of the same turn saved the first
/// restore's result as the point to undo to, so undo returned there
/// instead of to before the first restore.
#[test]
fn undo_after_two_restores_returns_to_before_the_first() {
    let (mut m, pane, _) = idle_agent();
    let turn = authored_turn(
        &mut m,
        pane,
        &["/srv/demo/a.rs", "/srv/demo/b.rs"],
        10,
        true,
    );
    for (files, point) in [(["a.rs"], "before"), (["b.rs"], "after-first")] {
        let job = restore_job(
            &m,
            &Command::TurnRestore {
                turn,
                files: rel(&files),
                place: None,
            },
        )
        .unwrap();
        let events = restored(&m, &job, Some(start_checkpoint(point, &[])), 50);
        apply_all(&mut m, &events);
    }
    let job = restore_job(&m, &Command::TurnRestoreUndo { turn }).unwrap();
    assert_eq!(job.commit, "before");
    assert_eq!(job.files, rel(&["a.rs", "b.rs"]));
}

/// Regression: the restore notice named every file, so a large restore
/// put one very long line in the agent's context.
#[test]
fn a_large_restore_notice_names_the_first_files() {
    let (mut m, pane, _) = idle_agent();
    let names: Vec<String> = (0..30).map(|n| format!("f{n:02}.rs")).collect();
    let paths: Vec<String> = names.iter().map(|n| format!("/srv/demo/{n}")).collect();
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    let turn = authored_turn(&mut m, pane, &paths, 10, true);
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let job = restore_job(
        &m,
        &Command::TurnRestore {
            turn,
            files: rel(&names),
            place: None,
        },
    )
    .unwrap();
    let events = restored(&m, &job, Some(start_checkpoint("point", &[])), 50);
    let text = events
        .iter()
        .find_map(|e| match e {
            Event::SessionNoticed { text, .. } => Some(text.clone()),
            _ => None,
        })
        .unwrap();
    assert!(text.contains("f19.rs, and 10 more"), "{text}");
    assert!(!text.contains("f20.rs"), "{text}");
}

#[test]
fn undo_needs_a_restore() {
    let (mut m, pane, _) = idle_agent();
    let turn = authored_turn(&mut m, pane, &["/srv/demo/a.rs"], 10, true);
    let undo = Command::TurnRestoreUndo { turn };
    assert_eq!(run(&mut m, undo.clone()), invalid("nothing to undo"));
    let job = restore_job(
        &m,
        &Command::TurnRestore {
            turn,
            files: rel(&["a.rs"]),
            place: None,
        },
    )
    .unwrap();
    let events = restored(&m, &job, Some(start_checkpoint("point", &[])), 50);
    apply_all(&mut m, &events);
    assert_eq!(run(&mut m, undo.clone()), Ok(ReplyBody::Done));
    let job = restore_job(&m, &undo).unwrap();
    assert!(!job.save_first);
    assert_eq!(job.commit, "point");
    let events = restored(&m, &job, None, 60);
    assert!(
        matches!(events.first(), Some(Event::TurnRestoreUndone { .. })),
        "{events:?}"
    );
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::SessionNoticed { text, .. } if text.starts_with("Termada undid that restore")
        )),
        "{events:?}"
    );
    apply_all(&mut m, &events);
    assert_eq!(m.turns[&turn].restored, None);
}

#[test]
fn prompt_start_delivers_the_notice() {
    let (mut m, pane, session) = idle_agent();
    m.sessions.get_mut(&session).unwrap().notice = Some("files restored".into());
    let start = |source: &str| PaneReport {
        pane,
        source: source.into(),
        seq: 1,
        body: turn_report(TurnPhase::Start, Some("next")),
        unplaced: None,
    };
    let other = report(&m, &start("termada:agent"), false, 10);
    assert!(
        !other
            .iter()
            .any(|e| matches!(e, Event::SessionNoticeDelivered { .. })),
        "{other:?}"
    );
    let events = report(&m, &start("termada:claude"), false, 10);
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::SessionNoticeDelivered { text, .. } if text == "files restored"
        )),
        "{events:?}"
    );
    apply_all(&mut m, &events);
    assert_eq!(m.sessions[&session].notice, None);
}

const DAY: i64 = 86_400_000;

/// A turn from `start_ms` to `end_ms` (open when `None`), checkpointed.
fn timed_turn(m: &mut Model, pane: PaneId, start_ms: i64, end_ms: Option<i64>) -> TurnId {
    send(m, pane, turn_report(TurnPhase::Start, Some("go")), start_ms);
    let session = m.session_in(pane).unwrap().id;
    let turn = m.open_turn(session).unwrap().id;
    Model::apply(
        m,
        &Event::TurnCheckpointed {
            turn,
            edge: TurnEdge::Start,
            checkpoint: start_checkpoint(&format!("c{start_ms}"), &[]),
        },
    );
    if let Some(end) = end_ms {
        send(m, pane, turn_report(TurnPhase::End, Some("done")), end);
    }
    turn
}

fn pruned(events: &[Event]) -> Vec<TurnId> {
    match events {
        [] => Vec::new(),
        [Event::CheckpointsPruned { turns }] => turns.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn age_prune_clears_old_checkpoints() {
    let mut m = Model::default();
    let (_, _, one) = new_workspace(&mut m);
    let (_, _, two) = new_workspace(&mut m);
    let now = 100 * DAY;
    let old = timed_turn(&mut m, one, 60 * DAY, Some(now - 31 * DAY));
    timed_turn(&mut m, one, now - 30 * DAY, Some(now - 29 * DAY));
    timed_turn(&mut m, two, now - 40 * DAY, None);
    let events = prune_by_age(&m, now, 30);
    assert_eq!(pruned(&events), vec![old]);
    apply_all(&mut m, &events);
    assert_eq!(m.turns[&old].places[0].start, None);
    assert!(prune_by_age(&m, now, 30).is_empty());
    assert_eq!(checkpoints_of(&m).len(), 2);
}

#[test]
fn size_prune_keeps_newest_and_open_turns() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let first = timed_turn(&mut m, pane, 10, Some(11));
    assert!(prune_for_size(&m).is_empty(), "the only turn stays");
    for at in [20, 30, 40, 50] {
        timed_turn(&mut m, pane, at, Some(at + 1));
    }
    assert_eq!(pruned(&prune_for_size(&m)), vec![first]);
    // An open turn is never taken, nor the newest finished one.
    let (_, _, other) = new_workspace(&mut m);
    timed_turn(&mut m, other, 5, None);
    assert_eq!(pruned(&prune_for_size(&m)), vec![first]);
}

/// An archived session with a waiting upload to `box`.
fn archived_one(m: &mut Model) -> SessionId {
    let id = SessionId::new();
    let archived = ArchivedSession {
        session: Session::new(id, PaneId::new(), 0),
        project: PathBuf::from("/srv/demo"),
        title: None,
        first_ms: None,
        last_ms: None,
        summary: None,
        turns: 0,
        base: None,
        entry: termada_proto::ArchiveEntry {
            bundle: PathBuf::from("/archive/a.termada"),
            size: 1,
            sha256: "new".into(),
            created_ms: 0,
        },
        uploads: [("box".to_owned(), termada_proto::Upload::waiting("a"))].into(),
        bundle_removed_ms: None,
        files: Vec::new(),
        freed_ms: None,
        worktree: None,
    };
    Model::apply(m, &Event::SessionArchived { archived });
    id
}

#[test]
fn delete_removes_only_the_record() {
    let mut m = Model::default();
    let id = archived_one(&mut m);
    let d = decide(&m, &Command::SessionDelete { session: id }, 0).unwrap();
    assert_eq!(d.events, vec![Event::ArchivedDeleted { session: id }]);
    Model::apply(&mut m, &d.events[0]);
    assert!(!m.archived.contains_key(&id));
    // Twice: it is gone.
    assert!(decide(&m, &Command::SessionDelete { session: id }, 0).is_err());
    // An open session is closed, not deleted.
    let (_, _, pane) = new_workspace(&mut m);
    let open = m.session_in(pane).unwrap().id;
    let err = decide(&m, &Command::SessionDelete { session: open }, 0).unwrap_err();
    assert!(err.to_string().contains("only archived sessions"), "{err}");
}

/// Regression: a deleted record's turns stayed in the model for good,
/// copied on every write.
#[test]
fn deleting_a_record_drops_its_turns() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let turn = timed_turn(&mut m, pane, 10, Some(11));
    let session = m.session_in(pane).unwrap().id;
    Model::apply(&mut m, &Event::PaneClosed { pane });
    assert!(
        m.turns.contains_key(&turn),
        "a closed session keeps its turns"
    );
    Model::apply(&mut m, &Event::ArchivedDeleted { session });
    assert!(!m.turns.contains_key(&turn));
}

#[test]
fn a_late_upload_after_delete_changes_nothing() {
    let mut m = Model::default();
    let id = archived_one(&mut m);
    Model::apply(&mut m, &Event::ArchivedDeleted { session: id });
    assert_eq!(upload_done(&m, id, "box", "new", Ok(()), 5), vec![]);
    assert_eq!(freed(&m, &[(id, 2, 10)], 5), vec![]);
    assert_eq!(bundles_removed(&m, &[id], 5), vec![]);
    assert!(unarchived(&m, id, Vec::new(), 5).is_err());
}

#[test]
fn an_upload_of_an_older_bundle_is_not_recorded() {
    let mut m = Model::default();
    let id = SessionId::new();
    let archived = ArchivedSession {
        session: Session::new(id, PaneId::new(), 0),
        project: PathBuf::from("/srv/demo"),
        title: None,
        first_ms: None,
        last_ms: None,
        summary: None,
        turns: 0,
        base: None,
        entry: termada_proto::ArchiveEntry {
            bundle: PathBuf::from("/archive/a.termada"),
            size: 1,
            sha256: "new".into(),
            created_ms: 0,
        },
        uploads: [("box".to_owned(), termada_proto::Upload::waiting("a"))].into(),
        bundle_removed_ms: None,
        files: Vec::new(),
        freed_ms: None,
        worktree: None,
    };
    Model::apply(&mut m, &Event::SessionArchived { archived });
    // An upload started before the session was archived again.
    assert_eq!(upload_done(&m, id, "box", "old", Ok(()), 5), vec![]);
    assert!(matches!(
        upload_done(&m, id, "box", "new", Ok(()), 5)[..],
        [Event::ArchiveUploadVerified { at_ms: 5, .. }]
    ));
    assert!(matches!(
        upload_done(&m, id, "box", "new", Err("no".into()), 5)[..],
        [Event::ArchiveUploadFailed { .. }]
    ));
    assert_eq!(upload_done(&m, id, "gone", "new", Ok(()), 5), vec![]);
}

/// Regression: an agent restarted mid-turn kept its working state, so its
/// first idle after the restart read as a finished turn and notified.
#[test]
fn an_agent_restarted_mid_turn_does_not_finish_at_its_first_idle() {
    let mut m = Model::default();
    let (pane, session) = working(&mut m);
    let restart = crate::recovery::restarted_as(
        &m,
        &m.panes[&pane],
        crate::restart::Program::agent(vec!["claude".into()]),
    );
    for e in &restart {
        m.apply(e);
    }
    m.apply(&Event::SessionActivity {
        session,
        state: AgentState::Idle,
        source: StateSource::Report,
        report_source: None,
        at_ms: 2,
    });
    assert!(!m.sessions[&session].finished_unseen);
}

#[test]
fn pr_hook_reports_wait_for_github_verification() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let session = m.session_in(pane).unwrap().id;
    let events = send(
        &mut m,
        pane,
        ReportBody::Pr {
            url: "https://github.com/owner/repo/pull/123".into(),
        },
        10,
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::SessionPrUpdated { .. })),
        "unverified hook report should not persist a PR: {events:?}"
    );
    assert!(m.sessions[&session].prs.is_empty());
}

#[test]
fn session_report_pr_emits_update_when_check_details_change_with_same_counts() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let session = m.session_in(pane).unwrap().id;
    let mut initial = termada_proto::TrackedPr::from_url("https://github.com/acme/web/pull/7", 10)
        .expect("valid PR url");
    initial.state = Some("OPEN".into());
    initial.checks_pending = 1;
    run(&mut m, Command::SessionReportPr { pane, pr: initial }).unwrap();
    assert!(m.sessions[&session].prs[0].checks.is_empty());

    let mut refreshed =
        termada_proto::TrackedPr::from_url("https://github.com/acme/web/pull/7", 20)
            .expect("valid PR url");
    refreshed.state = Some("OPEN".into());
    refreshed.checks_pending = 1;
    refreshed.checks = vec![termada_proto::PrCheck {
        name: "Test (Linux)".into(),
        state: termada_proto::PrCheckState::Pending,
        url: None,
    }];
    let d = decide(
        &m,
        &Command::SessionReportPr {
            pane,
            pr: refreshed,
        },
        20,
    )
    .unwrap();
    for e in &d.events {
        m.apply(e);
    }
    assert!(
        d.events
            .iter()
            .any(|e| matches!(e, Event::SessionPrUpdated { .. })),
        "expected SessionPrUpdated when individual checks changed"
    );
    assert_eq!(m.sessions[&session].prs[0].checks.len(), 1);
    assert_eq!(m.sessions[&session].prs[0].checks[0].name, "Test (Linux)");
}

#[test]
fn settling_a_snoozed_session_clears_its_snooze() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let session = m.session_in(pane).unwrap().id;
    run(
        &mut m,
        Command::SessionSnooze {
            session,
            until_ms: Some(i64::MAX),
        },
    )
    .unwrap();
    assert_eq!(
        termada_proto::attention::rank(&m.sessions[&session], 10),
        termada_proto::attention::Attention::Snoozed
    );

    run(
        &mut m,
        Command::SessionSettle {
            session,
            settled: true,
        },
    )
    .unwrap();
    assert!(m.sessions[&session].settled);
    assert_eq!(m.sessions[&session].snoozed_until_ms, None);
    assert_eq!(
        termada_proto::attention::rank(&m.sessions[&session], 10),
        termada_proto::attention::Attention::Settled
    );
}

#[test]
fn starting_new_work_wakes_a_snoozed_session() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let session = m.session_in(pane).unwrap().id;
    let agent_state = |state| ReportBody::Agent {
        agent: "claude".into(),
        state,
        message: None,
        agent_session_id: None,
        agent_session_path: None,
        resume_argv: None,
        permission_mode: None,
    };
    send(&mut m, pane, agent_state(AgentState::Idle), 1);
    run(
        &mut m,
        Command::SessionSnooze {
            session,
            until_ms: Some(i64::MAX),
        },
    )
    .unwrap();

    // A reported turn start wakes the snoozed session.
    send(
        &mut m,
        pane,
        ReportBody::Turn {
            agent_session_id: None,
            phase: TurnPhase::Start,
            turn_id: Some("t1".into()),
            prompt: Some("fix tests".into()),
            summary: None,
            error: None,
            wakes_itself: false,
        },
        2,
    );
    assert_eq!(m.sessions[&session].snoozed_until_ms, None);

    // A screen-observed transition from Idle to Working also wakes a snoozed session.
    let (_, _, other) = new_workspace(&mut m);
    let other_session = m.session_in(other).unwrap().id;
    let mut obs_idle = observation(other, true, Some("codex"));
    obs_idle.state = Some(AgentState::Idle);
    observe_into(&mut m, &obs_idle);
    run(
        &mut m,
        Command::SessionSnooze {
            session: other_session,
            until_ms: Some(i64::MAX),
        },
    )
    .unwrap();
    observe_into(&mut m, &observation(other, false, Some("codex")));
    assert_eq!(m.sessions[&other_session].snoozed_until_ms, None);
    assert_eq!(
        termada_proto::attention::rank(&m.sessions[&other_session], 4),
        termada_proto::attention::Attention::Working
    );
}

#[test]
fn working_reports_keep_an_already_working_snoozed_session_snoozed() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let session = m.session_in(pane).unwrap().id;
    let working = || ReportBody::Agent {
        agent: "claude".into(),
        state: AgentState::Working,
        message: None,
        agent_session_id: None,
        agent_session_path: None,
        resume_argv: None,
        permission_mode: None,
    };
    send(
        &mut m,
        pane,
        ReportBody::Turn {
            agent_session_id: None,
            phase: TurnPhase::Start,
            turn_id: Some("t1".into()),
            prompt: Some("build".into()),
            summary: None,
            error: None,
            wakes_itself: false,
        },
        1,
    );
    send(&mut m, pane, working(), 2);
    run(
        &mut m,
        Command::SessionSnooze {
            session,
            until_ms: Some(i64::MAX),
        },
    )
    .unwrap();

    send(&mut m, pane, working(), 3);
    assert_eq!(m.sessions[&session].snoozed_until_ms, Some(i64::MAX));
}

#[test]
fn pane_unlead_clears_a_workers_lead_idempotently() {
    let mut m = Model::default();
    let (ws, _, lead) = new_workspace(&mut m);
    let ReplyBody::Tab { pane: worker, .. } = run(
        &mut m,
        Command::TabNew {
            workspace: ws,
            cwd: None,
            argv: vec![],
            label: None,
        },
    )
    .unwrap() else {
        panic!("expected Tab");
    };
    run(
        &mut m,
        Command::PaneLead {
            pane: worker,
            lead: termada_proto::Lead::Pane(lead),
        },
    )
    .unwrap();
    assert_eq!(m.panes[&worker].lead, Some(termada_proto::Lead::Pane(lead)));

    let first = decide(&m, &Command::PaneUnlead { pane: worker }, 10).unwrap();
    assert_eq!(first.events, vec![Event::PaneUnled { pane: worker }]);
    for e in &first.events {
        m.apply(e);
    }
    assert_eq!(m.panes[&worker].lead, None);

    let second = decide(&m, &Command::PaneUnlead { pane: worker }, 11).unwrap();
    assert!(second.events.is_empty());
}

#[test]
fn closing_a_lead_pane_detaches_its_surviving_workers() {
    let mut m = Model::default();
    let (ws, _, lead) = new_workspace(&mut m);
    let ReplyBody::Tab { pane: worker, .. } = run(
        &mut m,
        Command::TabNew {
            workspace: ws,
            cwd: None,
            argv: vec![],
            label: None,
        },
    )
    .unwrap() else {
        panic!("expected Tab");
    };
    run(
        &mut m,
        Command::PaneLead {
            pane: worker,
            lead: termada_proto::Lead::Pane(lead),
        },
    )
    .unwrap();

    let decision = decide(&m, &Command::PaneClose { pane: lead }, 10).unwrap();
    assert!(
        decision.events.contains(&Event::PaneUnled { pane: worker }),
        "expected PaneUnled for surviving worker, got {:?}",
        decision.events
    );
    for e in &decision.events {
        m.apply(e);
    }
    assert_eq!(m.panes[&worker].lead, None);
}

#[test]
fn redirecting_a_pr_url_replaces_the_old_entry_and_deduplicates_without_duplicating() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let session = m.session_in(pane).unwrap().id;

    let mut old_pr =
        termada_proto::TrackedPr::from_url("https://github.com/old-org/app/pull/235", 100).unwrap();
    old_pr.state = Some("OPEN".into());
    old_pr.checks_failed = 7;
    run(&mut m, Command::SessionReportPr { pane, pr: old_pr }).unwrap();

    // Simulate an existing duplicate already stored under the new org URL.
    let mut new_pr =
        termada_proto::TrackedPr::from_url("https://github.com/new-org/app/pull/235", 200).unwrap();
    new_pr.state = Some("OPEN".into());
    new_pr.checks_pending = 1;
    run(
        &mut m,
        Command::SessionReportPr {
            pane,
            pr: new_pr.clone(),
        },
    )
    .unwrap();
    assert_eq!(m.sessions[&session].prs.len(), 2);

    // Refreshing the old URL returns the canonical new-org URL -> removes old
    // entry and merges into the single canonical PR.
    let mut refreshed = new_pr;
    refreshed.checks_pending = 0;
    refreshed.checks_passed = 8;
    refreshed.updated_ms = 300;
    run(
        &mut m,
        Command::SessionPrRedirected {
            pane,
            from_url: "https://github.com/old-org/app/pull/235".into(),
            pr: Box::new(refreshed.clone()),
        },
    )
    .unwrap();

    let prs = &m.sessions[&session].prs;
    assert_eq!(prs.len(), 1);
    assert_eq!(prs[0].url, "https://github.com/new-org/app/pull/235");
    assert_eq!(prs[0].repo, "new-org/app");
    assert_eq!(prs[0].checks_passed, 8);
    assert_eq!(prs[0].checks_failed, 0);

    // Repeating the redirect after the old entry is gone emits no events.
    let again = decide(
        &m,
        &Command::SessionPrRedirected {
            pane,
            from_url: "https://github.com/old-org/app/pull/235".into(),
            pr: Box::new(refreshed),
        },
        400,
    )
    .unwrap();
    assert!(again.events.is_empty());
}

#[test]
fn session_remove_pr_detaches_tracked_pr_and_is_idempotent() {
    let mut m = Model::default();
    let (_, _, pane) = new_workspace(&mut m);
    let session = m.session_in(pane).unwrap().id;
    let tracked =
        termada_proto::TrackedPr::from_url("https://github.com/acme/app/pull/42", 100).unwrap();
    run(
        &mut m,
        Command::SessionReportPr {
            pane,
            pr: tracked.clone(),
        },
    )
    .unwrap();
    assert_eq!(m.sessions[&session].prs.len(), 1);

    // Removing with a non-canonical URL (trailing slash / subpath) still matches and detaches.
    run(
        &mut m,
        Command::SessionRemovePr {
            pane,
            url: "https://github.com/acme/app/pull/42/files".into(),
        },
    )
    .unwrap();
    assert!(m.sessions[&session].prs.is_empty());

    // A replayed discovery or a late refresh cannot undo a removal.
    run(
        &mut m,
        Command::SessionDiscoverPr {
            pane,
            pr: Box::new(tracked.clone()),
        },
    )
    .unwrap();
    assert!(m.sessions[&session].prs.is_empty());

    // Removing again emits no event.
    let again = decide(
        &m,
        &Command::SessionRemovePr {
            pane,
            url: tracked.url.clone(),
        },
        200,
    )
    .unwrap();
    assert!(again.events.is_empty());
    run(&mut m, Command::SessionReportPr { pane, pr: tracked }).unwrap();
    assert_eq!(m.sessions[&session].prs.len(), 1);
    assert!(m.sessions[&session].removed_prs.is_empty());
}

#[test]
fn message_delivery_modes_steer_auto_queue_and_interrupt_on_working_agent() {
    let mut m = Model::default();
    let (pane, session) = working(&mut m);
    m.sessions.get_mut(&session).unwrap().agent = Some("codex".into());

    // Queue waits while the agent is working.
    let d_queue = decide(
        &m,
        &Command::MessageSend {
            to: pane,
            from: None,
            far: None,
            text: "wait for idle".into(),
            mode: termada_proto::MessageMode::Queue,
            result_schema: None,
        },
        1_000,
    )
    .unwrap();
    for e in &d_queue.events {
        m.apply(e);
    }
    let (ready, _) = deliveries(&m, 5_000);
    assert!(ready.is_empty(), "Queue must wait while Working");
    assert!(interrupt_sessions(&m).is_empty());

    // Auto never blasts raw PTY stdin while Working; it waits for inbox/hook
    // consumption or turn end.
    let d_auto = decide(
        &m,
        &Command::MessageSend {
            to: pane,
            from: None,
            far: None,
            text: "auto inbox".into(),
            mode: termada_proto::MessageMode::Auto,
            result_schema: None,
        },
        10_000,
    )
    .unwrap();
    for e in &d_auto.events {
        m.apply(e);
    }
    assert!(
        deliveries(&m, 60_000).0.is_empty(),
        "Auto must not paste into live PTY while Working"
    );

    // Explicit Steer pastes immediately into a Working agent's PTY.
    let d_steer = decide(
        &m,
        &Command::MessageSend {
            to: pane,
            from: None,
            far: None,
            text: "immediate steer".into(),
            mode: termada_proto::MessageMode::Steer,
            result_schema: None,
        },
        10_050,
    )
    .unwrap();
    for e in &d_steer.events {
        m.apply(e);
    }
    let (ready, _) = deliveries(&m, 10_050);
    assert_eq!(ready.len(), 1);
    assert!(ready[0].mid_turn);
    assert!(ready[0].prompt.contains("immediate steer"));
    assert!(!ready[0].prompt.contains("auto inbox"));
    assert!(!ready[0].prompt.contains("wait for idle"));

    // Interrupt marks the message for Escape and validates conversation identity.
    m.sessions.get_mut(&session).unwrap().agent_session_id = Some("conv-1".into());
    let d_int = decide(
        &m,
        &Command::MessageSend {
            to: pane,
            from: None,
            far: None,
            text: "stop and pivot".into(),
            mode: termada_proto::MessageMode::Interrupt,
            result_schema: None,
        },
        10_060,
    )
    .unwrap();
    let ReplyBody::Message { message: int_id } = d_int.reply else {
        panic!("expected Message reply");
    };
    for e in &d_int.events {
        m.apply(e);
    }
    assert_eq!(interrupt_sessions(&m), vec![(int_id, pane)]);

    // Stale conversation must not trigger Escape on a new conversation.
    m.sessions.get_mut(&session).unwrap().agent_session_id = Some("conv-2".into());
    assert!(interrupt_sessions(&m).is_empty());
}

#[test]
fn hook_report_delivers_waiting_steer_messages_as_context_and_ignores_queue() {
    let mut m = Model::default();
    let (pane, session) = working(&mut m);
    m.sessions.get_mut(&session).unwrap().agent = Some("claude".into());

    for (text, mode) in [
        ("queued note", termada_proto::MessageMode::Queue),
        ("mid-turn update", termada_proto::MessageMode::Auto),
    ] {
        let d = decide(
            &m,
            &Command::MessageSend {
                to: pane,
                from: None,
                far: None,
                text: text.into(),
                mode,
                result_schema: None,
            },
            1_000,
        )
        .unwrap();
        for e in &d.events {
            m.apply(e);
        }
    }

    // Blocked report (from PermissionRequest) must NOT emit steer context.
    let blocked = PaneReport {
        pane,
        source: "termada:claude".into(),
        seq: 1,
        body: ReportBody::Agent {
            agent: "claude".into(),
            state: AgentState::Blocked,
            agent_session_id: None,
            agent_session_path: None,
            resume_argv: None,
            permission_mode: None,
            message: None,
        },
        unplaced: None,
    };
    assert!(steer_on_report(&m, &blocked, 1_050).is_none());

    // PreToolUse (FilesEditing) and subagent hooks must NOT consume main-session messages.
    let pre_tool = PaneReport {
        pane,
        source: "termada:claude".into(),
        seq: 2,
        body: ReportBody::FilesEditing {
            paths: vec![PathBuf::from("/home/me/a.rs")],
        },
        unplaced: None,
    };
    assert!(steer_on_report(&m, &pre_tool, 1_060).is_none());

    let subagent_working = PaneReport {
        pane,
        source: "termada:claude:subagent".into(),
        seq: 3,
        body: ReportBody::Agent {
            agent: "claude".into(),
            state: AgentState::Working,
            agent_session_id: None,
            agent_session_path: None,
            resume_argv: None,
            permission_mode: None,
            message: None,
        },
        unplaced: None,
    };
    assert!(steer_on_report(&m, &subagent_working, 1_070).is_none());

    // PostToolUse Working report delivers Auto/Steer messages and leaves Queue waiting.
    let working_report = PaneReport {
        pane,
        source: "termada:claude".into(),
        seq: 4,
        body: ReportBody::Agent {
            agent: "claude".into(),
            state: AgentState::Working,
            agent_session_id: None,
            agent_session_path: None,
            resume_argv: None,
            permission_mode: None,
            message: None,
        },
        unplaced: None,
    };
    let (context, event) = steer_on_report(&m, &working_report, 1_100).unwrap();
    assert!(context.contains("mid-turn update"));
    assert!(!context.contains("queued note"));
    m.apply(&event);

    let still_waiting: Vec<&str> = m
        .messages
        .values()
        .filter(|msg| msg.status == termada_proto::MessageStatus::Waiting)
        .map(|msg| msg.text.as_str())
        .collect();
    assert_eq!(still_waiting, vec!["queued note"]);
}

#[test]
fn acknowledging_messages_marks_waiting_messages_delivered() {
    let mut m = Model::default();
    let (pane, session) = working(&mut m);
    m.sessions.get_mut(&session).unwrap().agent = Some("claude".into());

    let d = decide(
        &m,
        &Command::MessageSend {
            to: pane,
            from: None,
            far: None,
            text: "inbox item".into(),
            mode: termada_proto::MessageMode::Queue,
            result_schema: None,
        },
        1_000,
    )
    .unwrap();
    let ReplyBody::Message { message: id } = d.reply else {
        panic!("expected Message reply");
    };
    for e in &d.events {
        m.apply(e);
    }

    let ack = decide(
        &m,
        &Command::MessagesAck {
            pane,
            messages: vec![id],
        },
        1_050,
    )
    .unwrap();
    for e in &ack.events {
        m.apply(e);
    }
    assert_eq!(
        m.messages[&id].status,
        termada_proto::MessageStatus::Delivered
    );
    assert!(deliveries(&m, 5_000).0.is_empty());
}
