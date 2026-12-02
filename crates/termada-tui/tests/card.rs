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
    let (more, settled_prs) = match view.overlay {
        Some(Overlay::Card {
            more, settled_prs, ..
        }) => (more, settled_prs),
        _ => (false, false),
    };
    let at = termada_tui::draw::card::rows(view, pane, more, settled_prs)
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
        "Open · ✗ 1 of 4 checks failing · changes",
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
fn card_hides_unverified_prs_sorts_open_first_and_collapses_settled_prs() {
    use termada_proto::TrackedPr;

    let mut view = view_at(200);
    let session = view.focused_session().unwrap().id;
    let ghost = TrackedPr::from_url("https://github.com/owner/repo/pull/123", NOW_MS).unwrap();
    let make = |repo: &str, num: u64, state: &str, title: &str, at: i64| {
        let mut pr =
            TrackedPr::from_url(&format!("https://github.com/{repo}/pull/{num}"), at).unwrap();
        pr.state = Some(state.into());
        pr.title = Some(title.into());
        pr.checks_failed = 2;
        pr
    };
    view.model.sessions.get_mut(&session).unwrap().prs = vec![
        ghost,
        make("acme/old", 11, "MERGED", "Older high number", NOW_MS - 600),
        make("acme/old", 10, "MERGED", "Second older", NOW_MS - 500),
        make("acme/new", 2, "MERGED", "Newest low number", NOW_MS - 100),
        make("acme/api", 7, "OPEN", "Active work", NOW_MS),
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

    // While an open PR is active, multiple settled PRs start collapsed behind one toggle row.
    assert!(got.contains("#7 Active work"), "missing open PR:\n{got}");
    assert!(
        got.contains("▸  3 past pull requests"),
        "missing past PRs toggle:\n{got}"
    );
    assert!(
        !got.contains("#11 Older high number"),
        "settled PRs should start collapsed:\n{got}"
    );

    // Expanding shows settled PRs newest-activity-first across repos, without stale check counts.
    choose(&mut view, &Act::ToggleSettledPrs);
    assert!(press(&mut view, KeyCode::Enter).is_empty());
    let expanded = render(&view, 200, 40);
    assert!(
        expanded.contains("▾  Hide past pull requests"),
        "missing hide toggle:\n{expanded}"
    );
    let pos_open = expanded.find("#7 Active work").expect("missing #7");
    let pos_new = expanded.find("#2 Newest low number").expect("missing #2");
    let pos_old = expanded.find("#11 Older high number").expect("missing #11");
    assert!(
        pos_open < pos_new && pos_new < pos_old,
        "expected newest activity first across repos:\n{expanded}"
    );
    // Settled PRs render compactly without red failing check noise (only the open PR has checks).
    assert_eq!(
        expanded.matches("failing").count(),
        1,
        "merged PRs should not show failing checks:\n{expanded}"
    );

    // Same ordering and collapse toggle work cleanly at phone width (46 columns).
    let narrow = render(&view, 46, 40);
    assert!(
        narrow.contains("#7 Active work"),
        "missing #7 at 46 cols:\n{narrow}"
    );
    assert!(
        narrow.contains("#2 Newest"),
        "missing #2 at 46 cols:\n{narrow}"
    );
    assert!(
        narrow.contains("Hide past"),
        "missing hide toggle at 46 cols:\n{narrow}"
    );

    // Collapsing again hides settled PRs cleanly.
    choose(&mut view, &Act::ToggleSettledPrs);
    assert!(press(&mut view, KeyCode::Enter).is_empty());
    let collapsed = render(&view, 200, 40);
    assert!(collapsed.contains("▸  3 past pull requests"), "{collapsed}");
    assert!(!collapsed.contains("#2 Newest low number"), "{collapsed}");
}

#[test]
fn card_shows_two_recent_merged_prs_and_collapses_older_when_none_are_open() {
    use termada_proto::TrackedPr;

    let mut view = view_at(200);
    let session = view.focused_session().unwrap().id;
    let make = |num: u64, title: &str, at: i64| {
        let mut pr =
            TrackedPr::from_url(&format!("https://github.com/acme/api/pull/{num}"), at).unwrap();
        pr.state = Some("MERGED".into());
        pr.title = Some(title.into());
        pr.checks_failed = 2;
        pr
    };
    view.model.sessions.get_mut(&session).unwrap().prs = vec![
        make(1, "First merged", NOW_MS - 400),
        make(2, "Second merged", NOW_MS - 300),
        make(3, "Third merged", NOW_MS - 200),
        make(4, "Fourth merged", NOW_MS - 100),
    ];

    let mut clean = status();
    clean.branch = Some("main".into());
    clean.upstream = Some("origin/main".into());
    clean.changed = 0;
    clean.on_base = true;
    clean.past_base = 0;
    branch(&mut view, clean);
    answer(&mut view, PullRequestReply::default());
    let pane = pane(&view);
    control::toggle_card(&mut view, pane);
    let got = render(&view, 200, 40);

    // Clean branch shows one concise status line rather than repeating "Up to date".
    assert!(
        got.contains("✓  Clean, up to date with origin/main"),
        "{got}"
    );
    assert_eq!(
        got.matches("up to date").count() + got.matches("Up to date").count(),
        1,
        "{got}"
    );

    // Two newest merged PRs are shown as single lines, and the rest collapse.
    assert!(got.contains("#4 Fourth merged"), "{got}");
    assert!(got.contains("#3 Third merged"), "{got}");
    assert!(!got.contains("#2 Second merged"), "{got}");
    assert!(got.contains("▸  2 older pull requests"), "{got}");
    assert!(
        !got.contains("failing"),
        "merged PRs should not show failing checks:\n{got}"
    );
}

#[test]
fn hovering_a_pr_row_shows_ci_details_in_side_popover_on_desktop_only() {
    use termada_proto::{MouseInput, MouseKind, TrackedPr};

    let mut view = view_at(200);
    let session = view.focused_session().unwrap().id;
    let mut merged =
        TrackedPr::from_url("https://github.com/acme/web/pull/88", NOW_MS - 100).unwrap();
    merged.title = Some("Ship login modal".into());
    merged.state = Some("MERGED".into());
    merged.checks_passed = 1;
    merged.checks_pending = 1;
    merged.checks = vec![
        check("Lint", PrCheckState::Passed),
        check("Test (Linux)", PrCheckState::Pending),
    ];
    merged.head = Some("feat/login".into());
    view.model.sessions.get_mut(&session).unwrap().prs = vec![merged];
    card_with(&mut view, pr());

    // Initially cursor is on `Commit & push`: no side popover yet.
    let initial = render(&view, 200, 40);
    assert!(
        !initial.contains("deploy"),
        "unexpected popover:\n{initial}"
    );

    // Hover the open branch PR's checks line: side popover lists individual checks (failures first).
    let pane = pane(&view);
    let layout = termada_tui::draw::card::layout(&view, AREA, pane, 0, false, false);
    let checks_line = layout
        .lines
        .iter()
        .find(|l| {
            l.row
                .spans
                .iter()
                .any(|(t, _)| t.contains("checks failing"))
        })
        .expect("missing checks row");
    control::mouse(
        &mut view,
        AREA,
        MouseInput {
            kind: MouseKind::Moved,
            col: checks_line.rect.x + 1,
            row: checks_line.rect.y,
            mods: Default::default(),
        },
    );
    let hovered = render(&view, 200, 40);
    for want in ["✗ test", "● deploy", "✓ lint", "· docs"] {
        assert!(hovered.contains(want), "missing {want:?} in:\n{hovered}");
    }
    let pos_fail = hovered.find("✗ test").unwrap();
    let pos_pass = hovered.find("✓ lint").unwrap();
    assert!(
        pos_fail < pos_pass,
        "expected failed checks first:\n{hovered}"
    );

    // Hover the merged tracked PR: side popover shows repo slug, branch, and check summary.
    let merged_line = layout
        .lines
        .iter()
        .find(|l| l.row.spans.iter().any(|(t, _)| t.contains("#88")))
        .expect("missing #88 row");
    control::mouse(
        &mut view,
        AREA,
        MouseInput {
            kind: MouseKind::Moved,
            col: merged_line.rect.x + 1,
            row: merged_line.rect.y,
            mods: Default::default(),
        },
    );
    let merged_hover = render(&view, 200, 40);
    for want in ["acme/web", "feat/login", "● Test (Linux)", "✓ Lint"] {
        assert!(
            merged_hover.contains(want),
            "missing {want:?} in:\n{merged_hover}"
        );
    }

    // At 46-column phone width the side popover never draws over the card.
    let narrow = render(&view, 46, 40);
    assert!(
        !narrow.contains("acme/web"),
        "popover should not render on phone width:\n{narrow}"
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
