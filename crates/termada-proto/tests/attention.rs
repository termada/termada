//! Attention order and the navigator.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use termada_proto::attention::{Attention, Filter, Sort, navigator, rank};
use termada_proto::{
    AgentState, Event, Layout, Model, Pane, PaneId, PaneStatus, Pending, PendingKind, Session,
    SessionId, SplitDirection, StateSource, Tab, TabId, Workspace, WorkspaceId,
};

/// A model with one workspace per entry, each holding sessions in the given
/// states; `last_change_ms` is the position in the list.
fn fixture(workspaces: &[(&str, &[&str])]) -> (Model, Vec<(String, PaneId)>) {
    let mut model = Model::default();
    let mut names = Vec::new();
    let mut at = 0;
    for (label, states) in workspaces {
        let ws = WorkspaceId::new();
        let tab = TabId::new();
        model.apply(&Event::WorkspaceCreated {
            workspace: Workspace {
                id: ws,
                label: (*label).into(),
                cwd: PathBuf::from("/srv"),
                tabs: vec![],
                tokens: Default::default(),
            },
        });
        let mut panes = Vec::new();
        for state in *states {
            at += 1;
            let pane = PaneId::new();
            let id = SessionId::new();
            let mut s = Session::new(id, pane, at);
            s.agent = Some("agent".into());
            s.state_source = StateSource::Report;
            match *state {
                "needs" => {
                    s.activity = AgentState::Blocked;
                    s.pending = Some(Pending {
                        kind: PendingKind::Question,
                        message: None,
                        since_ms: at,
                    });
                }
                "pending" => {
                    // Waiting on the user while the agent still says working.
                    s.activity = AgentState::Working;
                    s.pending = Some(Pending {
                        kind: PendingKind::Permission,
                        message: None,
                        since_ms: at,
                    });
                }
                "failed" => s.activity = AgentState::Failed,
                "finished" => {
                    s.activity = AgentState::Idle;
                    s.finished_unseen = true;
                }
                "working" => s.activity = AgentState::Working,
                "idle" => s.activity = AgentState::Idle,
                "shell" => {
                    s.agent = None;
                    s.state_source = StateSource::None;
                }
                other => panic!("unknown state {other}"),
            }
            model.panes.insert(
                pane,
                Pane {
                    id: pane,
                    tab,
                    label: None,
                    cwd: PathBuf::from("/srv"),
                    argv: vec![],
                    status: PaneStatus::Running { child_pid: 1 },
                    session: id,
                    temporary: false,
                    pinned_size: None,
                    right_click_to_program: false,
                    scopes: Vec::new(),
                    lead: None,
                    watches_pr: false,
                },
            );
            model.sessions.insert(id, s);
            names.push((format!("{label}/{state}"), pane));
            panes.push(pane);
        }
        let layout = panes[1..].iter().fold(Layout::Pane(panes[0]), |l, p| {
            l.split(*l.panes().last().unwrap(), *p, SplitDirection::SideBySide)
                .unwrap()
        });
        model.apply(&Event::TabCreated {
            tab: Tab {
                id: tab,
                workspace: ws,
                label: None,
                layout,
            },
        });
    }
    (model, names)
}

fn names_in(model: &Model, names: &[(String, PaneId)], sort: Sort, filter: Filter) -> Vec<String> {
    navigator(model, sort, filter, 0)
        .groups
        .iter()
        .flat_map(|g| g.panes.iter())
        .map(|p| names.iter().find(|(_, q)| q == p).unwrap().0.clone())
        .collect()
}

#[test]
fn attention_order_matches_prd() {
    let (model, names) = fixture(&[(
        "w",
        &[
            "idle", "shell", "working", "finished", "failed", "needs", "pending",
        ],
    )]);
    let ranks: Vec<Attention> = names
        .iter()
        .map(|(_, p)| rank(model.session_in(*p).unwrap(), 0))
        .collect();
    assert_eq!(
        ranks,
        [
            Attention::Idle,
            Attention::Idle,
            Attention::Working,
            Attention::FinishedUnseen,
            Attention::Failed,
            Attention::NeedsYou,
            Attention::NeedsYou,
        ]
    );
    // Needs you (longest waiting first), failed, finished and unseen,
    // working, idle (latest first).
    assert_eq!(
        names_in(&model, &names, Sort::Attention, Filter::All),
        [
            "w/needs",
            "w/pending",
            "w/failed",
            "w/finished",
            "w/working",
            "w/shell",
            "w/idle",
        ]
    );
}

#[test]
fn workspaces_order_by_their_most_urgent_session_and_stay_grouped() {
    let (model, names) = fixture(&[
        ("calm", &["idle", "working"]),
        ("hot", &["idle", "needs"]),
        ("done", &["finished"]),
    ]);
    let nav = navigator(&model, Sort::Attention, Filter::All, 0);
    let order: Vec<&str> = nav.groups.iter().map(|g| g.label.as_str()).collect();
    assert_eq!(order, ["hot", "done", "calm"]);
    assert_eq!(nav.groups[0].top, Some(Attention::NeedsYou));
    assert_eq!(
        names_in(&model, &names, Sort::Attention, Filter::All),
        [
            "hot/needs",
            "hot/idle",
            "done/finished",
            "calm/working",
            "calm/idle"
        ]
    );
    assert_eq!(
        names_in(&model, &names, Sort::Manual, Filter::All),
        [
            "calm/idle",
            "calm/working",
            "hot/idle",
            "hot/needs",
            "done/finished"
        ]
    );
    // Recent: the workspace and session that changed last come first.
    assert_eq!(
        names_in(&model, &names, Sort::Recent, Filter::All),
        [
            "done/finished",
            "hot/needs",
            "hot/idle",
            "calm/working",
            "calm/idle"
        ]
    );
}

#[test]
fn filters_keep_only_matching_sessions_and_drop_empty_groups() {
    let (model, names) = fixture(&[("calm", &["idle", "working"]), ("hot", &["idle", "needs"])]);
    assert_eq!(
        names_in(&model, &names, Sort::Attention, Filter::NeedsYou),
        ["hot/needs"]
    );
    assert_eq!(
        names_in(&model, &names, Sort::Attention, Filter::Working),
        ["calm/working"]
    );
    assert_eq!(
        navigator(&model, Sort::Attention, Filter::NeedsYou, 0)
            .groups
            .len(),
        1
    );
}

#[test]
fn finished_clears_when_seen() {
    let (mut model, names) = fixture(&[("w", &["working"])]);
    let pane = names[0].1;
    let session = model.session_in(pane).unwrap().id;
    model.apply(&Event::SessionTurnFinished {
        session,
        summary: Some("done".into()),
        at_ms: 50,
    });
    model.apply(&Event::SessionActivity {
        session,
        state: AgentState::Idle,
        source: StateSource::Report,
        report_source: Some("test".into()),
        at_ms: 51,
    });
    assert_eq!(
        rank(model.session_in(pane).unwrap(), 0),
        Attention::FinishedUnseen
    );
    model.apply(&Event::SessionSeen { session });
    assert_eq!(rank(model.session_in(pane).unwrap(), 0), Attention::Idle);
}

#[test]
fn sort_cycles_attention_recent_manual() {
    assert_eq!(Sort::Attention.next(), Sort::Recent);
    assert_eq!(Sort::Recent.next(), Sort::Manual);
    assert_eq!(Sort::Manual.next(), Sort::Attention);
}

fn session_mut<'a>(
    model: &'a mut Model,
    names: &[(String, PaneId)],
    name: &str,
) -> &'a mut Session {
    let pane = names.iter().find(|(n, _)| n == name).unwrap().1;
    let id = model.panes[&pane].session;
    model.sessions.get_mut(&id).unwrap()
}

#[test]
fn snoozed_ranks_last_until_it_expires() {
    let (mut model, names) = fixture(&[("w", &["working", "idle"])]);
    session_mut(&mut model, &names, "w/working").snoozed_until_ms = Some(100);
    let s = model.session_in(names[0].1).unwrap();
    assert_eq!(rank(s, 50), Attention::Snoozed);
    assert_eq!(rank(s, 100), Attention::Working);
    assert_eq!(
        names_at(&model, &names, 50),
        vec!["w/idle", "w/working"],
        "snoozed sorts after idle"
    );
}

#[test]
fn needs_you_beats_snooze() {
    let (mut model, names) = fixture(&[("w", &["needs"])]);
    session_mut(&mut model, &names, "w/needs").snoozed_until_ms = Some(i64::MAX);
    assert_eq!(
        rank(model.session_in(names[0].1).unwrap(), 0),
        Attention::NeedsYou
    );
}

#[test]
fn pinned_sessions_lead_their_workspace_in_every_sort() {
    let (mut model, names) = fixture(&[("a", &["needs"]), ("b", &["working", "idle"])]);
    session_mut(&mut model, &names, "b/idle").pinned = true;
    for sort in [Sort::Attention, Sort::Recent, Sort::Manual] {
        let got = names_in(&model, &names, sort, Filter::All);
        let b: Vec<&String> = got.iter().filter(|n| n.starts_with("b/")).collect();
        assert_eq!(b, ["b/idle", "b/working"], "{sort:?}");
    }
    // Pins never outrank urgency between workspaces.
    assert_eq!(
        names_in(&model, &names, Sort::Attention, Filter::All)[0],
        "a/needs"
    );
}

fn names_at(model: &Model, names: &[(String, PaneId)], now_ms: i64) -> Vec<String> {
    navigator(model, Sort::Attention, Filter::All, now_ms)
        .groups
        .iter()
        .flat_map(|g| g.panes.iter())
        .map(|p| names.iter().find(|(_, q)| q == p).unwrap().0.clone())
        .collect()
}

#[test]
fn open_request_needs_you_even_while_working() {
    use termada_proto::{AnswerBy, Request, RequestId, RequestKind, RequestMatch, RequestStatus};
    let (mut model, names) = fixture(&[("api", &["working"])]);
    let pane = names[0].1;
    let session = model.session_in(pane).unwrap().id;
    let request = Request {
        id: RequestId::new(),
        pane,
        session,
        agent: Some("agent".into()),
        kind: RequestKind::Permission,
        title: "Bash: date".into(),
        body: None,
        tool: Some("Bash".into()),
        tool_input: None,
        questions: vec![],
        answer_by: AnswerBy::Reply,
        matcher: RequestMatch::default(),
        status: RequestStatus::Pending,
        resolution: None,
        opened_ms: 10,
        hold_until_ms: None,
    };
    model.apply(&Event::RequestOpened { request });
    // A parallel tool finishing reports working; the request still waits.
    model.apply(&Event::SessionActivity {
        session,
        state: AgentState::Working,
        source: StateSource::Report,
        report_source: Some("test".into()),
        at_ms: 11,
    });
    let s = model.session_in(pane).unwrap();
    assert_eq!(rank(s, 12), Attention::NeedsYou);
    assert_eq!(
        s.pending.as_ref().unwrap().message.as_deref(),
        Some("Bash: date")
    );
}

#[test]
fn settled_by_the_user_not_by_age() {
    let hour = 3_600_000;
    let now = 30 * hour;
    let at = |activity: AgentState, age: i64, settled: bool| {
        let mut s = Session::new(SessionId::new(), PaneId::new(), now - age);
        s.activity = activity;
        s.settled = settled;
        s
    };
    // Age alone settles nothing.
    assert_eq!(
        rank(&at(AgentState::Idle, 25 * hour, false), now),
        Attention::Idle
    );
    assert_eq!(
        rank(&at(AgentState::Idle, 0, true), now),
        Attention::Settled
    );
    assert_eq!(
        rank(&at(AgentState::Unknown, 0, true), now),
        Attention::Settled
    );
    // Whatever its last turn did, until it works or needs the user.
    let mut unseen = at(AgentState::Idle, 0, true);
    unseen.finished_unseen = true;
    assert_eq!(rank(&unseen, now), Attention::Settled);
    assert_eq!(
        rank(&at(AgentState::Failed, 0, true), now),
        Attention::Settled
    );
    assert_eq!(
        rank(&at(AgentState::Working, 0, true), now),
        Attention::Working
    );
    assert_eq!(
        rank(&at(AgentState::Blocked, 0, true), now),
        Attention::NeedsYou
    );
    assert!(Attention::Idle < Attention::Settled);
    assert!(Attention::Settled < Attention::Snoozed);
}
