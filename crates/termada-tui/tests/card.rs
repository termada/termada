//! The chat card: the pill at the top right, and the card under it with
//! the branch, its pull request, the git button and the way to the
//! review panel, with no daemon.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::PathBuf;

use common::{NOW_MS, golden, render, view_at};
use ratatui::layout::Rect;
use termada_proto::{
    BranchReply, BranchStatus, Command, DiffScope, DiffSide, KeyCode, KeyInput, LineRange, PaneId,
    PrCheck, PrCheckState, PrComment, PrMissing, PullRequest, PullRequestReply, Query, QueryReply,
};
use termada_tui::control::{self, After, Effect, QueryFor};
use termada_tui::draw::card::Act;
use termada_tui::view::{ClientView, Overlay};

const AREA: Rect = Rect {
    x: 0,
    y: 0,
    width: 200,
    height: 40,
};

const HOUR_MS: i64 = 3_600_000;

fn press(view: &mut ClientView, code: KeyCode) -> Vec<Effect> {
    control::key(view, AREA, KeyInput::press(code))
}

fn pane(view: &ClientView) -> PaneId {
    view.focused().unwrap()
}

fn check(name: &str, state: PrCheckState) -> PrCheck {
    PrCheck {
        name: name.into(),
        state,
        url: Some(format!("https://ci.example.com/{name}")),
    }
}

/// Pull request 12: four checks, a review body, and an inline comment.
fn pr() -> PullRequest {
    PullRequest {
        number: 12,
        title: "Raise the store limit".into(),
        url: "https://example.com/pull/12".into(),
        state: "OPEN".into(),
        draft: false,
        base: "main".into(),
        head: "work".into(),
        review: Some("CHANGES_REQUESTED".into()),
        checks: vec![
            check("test", PrCheckState::Failed),
            check("deploy", PrCheckState::Pending),
            check("lint", PrCheckState::Passed),
            check("docs", PrCheckState::Skipped),
        ],
        comments: vec![
            PrComment {
                author: "bob".into(),
                body: "Split the refactor out.".into(),
                path: None,
                line: None,
                hunk: Vec::new(),
                at_ms: NOW_MS - 3 * HOUR_MS,
                url: None,
            },
            PrComment {
                author: "alice".into(),
                body: "Use a constant here.".into(),
                path: Some("src/store.rs".into()),
                line: Some(12),
                hunk: vec![
                    " fn limit() -> usize {".into(),
                    "-    100".into(),
                    "+    250".into(),
                ],
                at_ms: NOW_MS - 2 * HOUR_MS,
                url: Some("https://example.com/pull/12#r1".into()),
            },
        ],
        comments_capped: false,
    }
}

fn top() -> PathBuf {
    PathBuf::from("/srv/demo")
}

/// Branch `work`: two files changed, pushed to its upstream, three
/// commits past `main`.
fn status() -> BranchStatus {
    BranchStatus {
        top: top(),
        branch: Some("work".into()),
        upstream: Some("origin/work".into()),
        ahead: 0,
        behind: 0,
        changed: 2,
        staged: 0,
        has_remote: true,
        base: Some("origin/main".into()),
        on_base: false,
        past_base: 3,
    }
}

/// Hands the card the branch `status`.
fn branch(view: &mut ClientView, status: BranchStatus) {
    let pane = pane(view);
    control::on_query(
        view,
        QueryFor::Branch { pane },
        Ok(QueryReply::Branch(BranchReply {
            status: Some(status),
            problem: None,
        })),
    );
}

/// Hands the card `reply` for the pull request.
fn answer(view: &mut ClientView, reply: PullRequestReply) {
    let pane = pane(view);
    control::on_query(
        view,
        QueryFor::PullRequest { pane },
        Ok(QueryReply::PullRequest(reply)),
    );
}

/// The focused chat's card, open, on branch `work` with pull request `pr`.
/// Moves the open card's cursor onto the row that does `act`.
fn choose(view: &mut ClientView, act: &Act) {
    let pane = pane(view);
    let at = termada_tui::draw::card::rows(view, pane, false)
        .into_iter()
        .filter_map(|r| r.act)
        .position(|a| &a == act)
        .unwrap();
    if let Some(Overlay::Card { cursor, .. }) = &mut view.overlay {
        *cursor = at;
    }
}

fn card_with(view: &mut ClientView, pr: PullRequest) {
    branch(view, status());
    answer(
        view,
        PullRequestReply {
            top: Some(top()),
            pr: Some(pr),
            problem: None,
            missing: None,
        },
    );
    let pane = pane(view);
    control::toggle_card(view, pane);
}

fn add(
    view: &ClientView,
    path: &str,
    lines: Option<LineRange>,
    excerpt: &[&str],
    text: &str,
) -> Effect {
    Effect::Command(
        Command::CommentAdd {
            session: view.focused_session().unwrap().id,
            scope: DiffScope::Branch,
            top: top(),
            path: path.into(),
            lines,
            excerpt: excerpt.iter().map(|l| (*l).to_owned()).collect(),
            text: text.into(),
        },
        After::Nothing,
    )
}

fn send(view: &ClientView) -> Effect {
    Effect::Command(
        Command::CommentSend {
            session: view.focused_session().unwrap().id,
        },
        After::Nothing,
    )
}

#[test]
fn card_asks_the_branch_then_the_pull_request() {
    let mut view = view_at(200);
    let pane = pane(&view);
    let asked = control::card_tick(&mut view);
    let ask = |query, purpose| Effect::Query(query, purpose);
    assert!(asked.contains(&ask(Query::Branch { pane }, QueryFor::Branch { pane })));
    // No pull request is asked before the branch says it has a remote.
    assert!(!asked.contains(&ask(
        Query::PullRequest { pane },
        QueryFor::PullRequest { pane }
    )));
    branch(&mut view, status());
    let pr_asked = |view: &mut ClientView| {
        control::card_tick(view).contains(&ask(
            Query::PullRequest { pane },
            QueryFor::PullRequest { pane },
        ))
    };
    assert!(pr_asked(&mut view));
    answer(&mut view, PullRequestReply::default());
    view.now_ms += control::REFRESH_MS;
    assert!(!pr_asked(&mut view));
    view.now_ms = NOW_MS + 60_000;
    assert!(pr_asked(&mut view));
}

#[test]
fn card_asks_again_after_its_daemon_is_lost() {
    let mut view = view_at(200);
    let pane = pane(&view);
    let branch_asked = |view: &mut ClientView| {
        control::card_tick(view).contains(&Effect::Query(
            Query::Branch { pane },
            QueryFor::Branch { pane },
        ))
    };
    assert!(branch_asked(&mut view));
    // The daemon goes away with the question out: no answer will come.
    control::card_lost(&mut view, &[pane]);
    assert!(branch_asked(&mut view));
}

#[test]
fn card_draws_the_branch_pull_request_and_next_step() {
    let mut view = view_at(200);
    card_with(&mut view, pr());
    let got = render(&view, 200, 40);
    for want in [
        "Changes",
        "Review ›",
        "work",
        "2 files changed",
        "Commit & push",
        "Pull request",
        "#12 Raise the store limit",
        "✗ 1 of 4 checks failing · changes requested",
        "Send the feedback to the agent",
        "Running",
    ] {
        assert!(got.contains(want), "{want}\n{got}");
    }
    golden("card_200x40", &got);
}

#[test]
fn enter_on_the_pull_request_opens_it() {
    let mut view = view_at(200);
    card_with(&mut view, pr());
    choose(&mut view, &Act::OpenPr);
    assert_eq!(
        press(&mut view, KeyCode::Enter),
        vec![Effect::Open("https://example.com/pull/12".into())]
    );
    assert_eq!(view.overlay, None);
}

#[test]
fn sending_the_feedback_queues_failing_checks_and_comments() {
    let mut view = view_at(200);
    card_with(&mut view, pr());
    choose(&mut view, &Act::SendFeedback);
    let got = press(&mut view, KeyCode::Enter);
    assert_eq!(
        got,
        vec![
            add(
                &view,
                "",
                None,
                &[],
                "The check test failed: https://ci.example.com/test"
            ),
            add(&view, "", None, &[], "bob: Split the refactor out."),
            add(
                &view,
                "src/store.rs",
                Some(LineRange {
                    side: DiffSide::New,
                    start: 12,
                    end: 12
                }),
                &[" fn limit() -> usize {", "-    100", "+    250"],
                "alice: Use a constant here."
            ),
            send(&view),
        ]
    );
    assert_eq!(view.note.as_deref(), Some("sent 3 to the agent's queue"));
}

#[test]
fn feedback_is_offered_only_to_an_agent() {
    let mut view = view_at(200);
    // A plain shell's session: no agent to read the feedback.
    let session = view.focused_session().unwrap().id;
    view.model.sessions.get_mut(&session).unwrap().agent = None;
    card_with(&mut view, pr());
    let got = render(&view, 200, 40);
    assert!(!got.contains("Send the feedback"), "{got}");
}

#[test]
fn card_says_why_there_is_no_pull_request() {
    let mut view = view_at(200);
    branch(&mut view, status());
    answer(
        &mut view,
        PullRequestReply {
            top: Some(top()),
            pr: None,
            problem: Some("gh is not signed in: run gh auth login".into()),
            missing: Some(PrMissing::SignedOut),
        },
    );
    let pane = pane(&view);
    control::toggle_card(&mut view, pane);
    let got = render(&view, 200, 40);
    assert!(got.contains("GitHub CLI is not signed in"), "{got}");
    assert!(got.contains("Sign in to GitHub"), "{got}");
    assert!(!got.contains("run gh auth login"), "{got}");
}

#[test]
fn card_lists_all_session_tracked_prs_with_live_state_and_opens_them() {
    use termada_proto::TrackedPr;

    let mut view = view_at(200);
    let session = view.focused_session().unwrap().id;
    let mut pr1 = TrackedPr::from_url("https://github.com/acme/api/pull/41", NOW_MS).unwrap();
    pr1.title = Some("Add auth retry".into());
    pr1.state = Some("OPEN".into());
    pr1.checks_passed = 3;
    pr1.review = Some("APPROVED".into());
    let mut pr2 = TrackedPr::from_url("https://github.com/acme/web/pull/88", NOW_MS).unwrap();
    pr2.title = Some("Ship login modal".into());
    pr2.state = Some("MERGED".into());
    view.model.sessions.get_mut(&session).unwrap().prs = vec![pr1, pr2];

    branch(&mut view, status());
    answer(&mut view, PullRequestReply::default());
    let pane = pane(&view);
    control::toggle_card(&mut view, pane);
    let got = render(&view, 200, 40);
    for want in [
        "Pull requests",
        "#41 Add auth retry",
        "Open · ✓ 3 checks passed · approved",
        "#88 Ship login modal",
        "Merged",
    ] {
        assert!(got.contains(want), "missing {want:?} in:\n{got}");
    }
    choose(
        &mut view,
        &Act::OpenUrl("https://github.com/acme/web/pull/88".into()),
    );
    assert_eq!(
        press(&mut view, KeyCode::Enter),
        vec![Effect::Open("https://github.com/acme/web/pull/88".into())]
    );
    assert_eq!(view.overlay, None);
}

#[test]
fn card_hides_unverified_prs_sorts_open_first_and_caps_older_merged() {
    use termada_proto::TrackedPr;

    let mut view = view_at(200);
    let session = view.focused_session().unwrap().id;
    let ghost = TrackedPr::from_url("https://github.com/owner/repo/pull/123", NOW_MS).unwrap();
    let make = |num: u64, state: &str, title: &str| {
        let mut pr =
            TrackedPr::from_url(&format!("https://github.com/acme/api/pull/{num}"), NOW_MS)
                .unwrap();
        pr.state = Some(state.into());
        pr.title = Some(title.into());
        pr
    };
    view.model.sessions.get_mut(&session).unwrap().prs = vec![
        ghost,
        make(1, "MERGED", "First merged"),
        make(2, "MERGED", "Second merged"),
        make(3, "MERGED", "Third merged"),
        make(4, "MERGED", "Fourth merged"),
        make(5, "MERGED", "Fifth merged"),
        make(6, "MERGED", "Sixth merged"),
        make(7, "OPEN", "Active work"),
    ];

    branch(&mut view, status());
    answer(&mut view, PullRequestReply::default());
    let pane = pane(&view);
    control::toggle_card(&mut view, pane);
    let got = render(&view, 200, 40);

    // Unverified PRs are never rendered and never show `Checking…`.
    assert!(!got.contains("#123"), "unverified PR leaked:\n{got}");
    assert!(
        !got.contains("Checking"),
        "Checking placeholder leaked:\n{got}"
    );

    // Open PRs appear ahead of merged PRs, and merged PRs appear newest first.
    let pos_open = got.find("#7 Active work").expect("missing open PR #7");
    let pos_six = got.find("#6 Sixth merged").expect("missing merged PR #6");
    let pos_two = got.find("#2 Second merged").expect("missing merged PR #2");
    assert!(
        pos_open < pos_six && pos_six < pos_two,
        "wrong order:\n{got}"
    );

    // Older merged PRs beyond the recent cap collapse into one summary row.
    assert!(
        !got.contains("#1 First merged"),
        "oldest merged PR not capped:\n{got}"
    );
    assert!(
        got.contains("+ 1 older pull request"),
        "missing older-PR summary:\n{got}"
    );

    // Same ordering, filtering, and cap hold at phone width (46 columns).
    let narrow = render(&view, 46, 40);
    assert!(!narrow.contains("#123"), "unverified PR leaked:\n{narrow}");
    assert!(!narrow.contains("Checking"), "Checking leaked:\n{narrow}");
    let narrow_open = narrow
        .find("#7 Active work")
        .expect("missing #7 at 46 cols");
    let narrow_six = narrow
        .find("#6 Sixth merged")
        .expect("missing #6 at 46 cols");
    assert!(
        narrow_open < narrow_six,
        "wrong order at 46 cols:\n{narrow}"
    );
    assert!(
        narrow.contains("+ 1 older pull request"),
        "missing summary at 46 cols:\n{narrow}"
    );
}

#[test]
fn review_from_clean_feature_branch_opens_branch_diff_and_shows_branch_name() {
    let mut view = view_at(200);
    let mut clean_branch = status();
    clean_branch.branch = Some("feat/widget".into());
    clean_branch.changed = 0;
    clean_branch.on_base = false;
    clean_branch.past_base = 2;
    branch(&mut view, clean_branch);
    answer(&mut view, PullRequestReply::default());
    let pane = pane(&view);
    control::toggle_card(&mut view, pane);

    choose(&mut view, &Act::Review);
    let _ = press(&mut view, KeyCode::Enter);
    let panel = view.panel().expect("expected review panel to open");
    assert_eq!(panel.scope, DiffScope::Branch);
    let label = termada_tui::draw::panel::scope_label(&view, panel);
    assert!(
        label.starts_with("feat/widget vs "),
        "expected branch name in review scope label, got {label:?}"
    );
}
