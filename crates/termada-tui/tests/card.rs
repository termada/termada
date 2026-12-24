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
                resolved: false,
                outdated: false,
                automated: false,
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
                resolved: false,
                outdated: false,
                automated: false,
            },
        ],
        comments_capped: false,
        body: "## Summary\n\nRaise the store limit for larger payloads.".into(),
        author: Some("alice".into()),
        updated_ms: Some(NOW_MS - HOUR_MS),
        reviewers: vec!["bob".into()],
        labels: vec!["core".into()],
        additions: 18,
        deletions: 4,
        changed_files: 2,
        head_oid: Some("abc123def".into()),
        mergeable: Some("MERGEABLE".into()),
        merge_state: Some("BLOCKED".into()),
        auto_merge: None,
        allowed_merge_methods: vec![
            termada_proto::PrMergeMethod::Squash,
            termada_proto::PrMergeMethod::Merge,
        ],
        auto_merge_allowed: false,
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
        "Review feedback (3)",
        "Running",
    ] {
        assert!(got.contains(want), "{want}\n{got}");
    }
    golden("card_200x40", &got);
}

#[test]
fn enter_on_the_pull_request_opens_pr_preview_and_merge_prompt() {
    let mut view = view_at(200);
    card_with(&mut view, pr());
    // Before opening a PR, the panel has no dead PR tab.
    assert!(view.panel().is_none());

    choose(&mut view, &Act::PreviewPr(None));
    let effects = press(&mut view, KeyCode::Enter);
    assert!(
        effects.iter().any(|e| matches!(
            e,
            Effect::Query(Query::PullRequestByUrl { url, .. }, _)
                if url == "https://example.com/pull/12"
        )),
        "{effects:?}"
    );
    assert_eq!(view.overlay, None);
    let panel = view.panel().expect("PR preview panel should open");
    assert_eq!(panel.tab, termada_tui::panel::PanelTab::PullRequest);
    assert!(panel.focused);

    let screen = render(&view, 200, 40);
    for want in [
        "PR #12",
        "Raise the store limit",
        "Open",
        "main ← work",
        "+18",
        "-4",
        "@bob",
        "core",
        "Raise the store limit for larger payloads.",
        "Squash and merge",
    ] {
        assert!(screen.contains(want), "missing {want:?}\n{screen}");
    }

    // Pressing `m` opens the inline confirm drawer inside the PR side panel
    // (never a center-screen modal); `s` selects Squash, `Enter` confirms with
    // the expected head commit SHA, and completion clears `merging`.
    press(&mut view, KeyCode::Char('m'));
    assert!(
        view.prompt.is_none(),
        "PR merge confirm must stay inside the side panel, not open a global modal"
    );
    assert!(matches!(
        view.panel().unwrap().pr.as_ref().unwrap().confirm,
        Some(termada_tui::panel::PrConfirm::Merge { number: 12, .. })
    ));
    let drawer = render(&view, 200, 40);
    let panel_rect = termada_tui::draw::regions(&view, AREA).panel.unwrap();
    let (confirm_y, confirm_x) = drawer
        .lines()
        .enumerate()
        .find_map(|(y, line)| {
            line.find("Confirm squash and merge")
                .map(|b| (y, line[..b].chars().count()))
        })
        .expect("inline Confirm squash and merge button missing");
    assert!(
        u16::try_from(confirm_x).unwrap() >= panel_rect.x
            && u16::try_from(confirm_y).unwrap() > panel_rect.y,
        "confirm button must be drawn inside the PR side panel"
    );
    let selected = press(&mut view, KeyCode::Char('s'));
    assert!(selected.is_empty(), "selecting a method must not merge yet");
    let merged = press(&mut view, KeyCode::Enter);
    assert_eq!(
        merged,
        vec![Effect::PrMerge {
            pane: pane(&view),
            url: "https://example.com/pull/12".into(),
            method: termada_proto::PrMergeMethod::Squash,
            auto: false,
            expected_head_oid: Some("abc123def".into()),
        }]
    );
    assert!(view.panel().unwrap().pr.as_ref().unwrap().merging);
    let p = pane(&view);
    let _ = termada_tui::control::pr_merge_done(
        &mut view,
        p,
        "https://example.com/pull/12".into(),
        Ok("squash-merged pull request #12".into()),
    );
    assert!(!view.panel().unwrap().pr.as_ref().unwrap().merging);
}

#[test]
fn opening_a_pull_request_beside_a_chat_keeps_the_chats_size() {
    let mut view = view_at(200);
    let area = Rect::new(0, 0, 200, 40);
    let p = pane(&view);
    let size = |view: &ClientView| {
        let sizes = termada_tui::draw::program_sizes(view, area);
        sizes.into_iter().find(|(id, _)| *id == p).unwrap().1
    };
    let alone = size(&view);
    card_with(&mut view, pr());
    choose(&mut view, &Act::PreviewPr(None));
    press(&mut view, KeyCode::Enter);
    assert!(view.panel().is_some());
    assert_eq!(size(&view), alone);
}

#[test]
fn draft_and_conflicting_prs_show_state_appropriate_actions() {
    let mut view = view_at(200);
    let mut draft_pr = pr();
    draft_pr.draft = true;
    card_with(&mut view, draft_pr);
    choose(&mut view, &Act::PreviewPr(None));
    press(&mut view, KeyCode::Enter);

    let screen = render(&view, 200, 40);
    assert!(
        screen.contains("Ready"),
        "draft PR should offer Ready\n{screen}"
    );
    assert!(
        screen.contains("Draft"),
        "draft PR should show Draft pill\n{screen}"
    );

    // Pressing `m` on a draft PR asks to mark ready for review, not merge.
    press(&mut view, KeyCode::Char('m'));
    let effects = press(&mut view, KeyCode::Char('y'));
    assert_eq!(
        effects,
        vec![Effect::PrAction {
            pane: pane(&view),
            url: "https://example.com/pull/12".into(),
            action: termada_proto::PrLifecycleAction::Ready,
        }]
    );

    // A conflicting PR shows Resolve conflicts and offers to hand conflict
    // resolution to the pane's agent.
    let mut view2 = view_at(200);
    let mut conflict_pr = pr();
    conflict_pr.mergeable = Some("CONFLICTING".into());
    card_with(&mut view2, conflict_pr);
    choose(&mut view2, &Act::PreviewPr(None));
    press(&mut view2, KeyCode::Enter);
    let screen2 = render(&view2, 200, 40);
    assert!(
        screen2.contains("Resolve conflicts"),
        "conflicting PR should show Resolve conflicts\n{screen2}"
    );
    press(&mut view2, KeyCode::Char('m'));
    let sent = press(&mut view2, KeyCode::Char('y'));
    assert!(
        sent.iter().any(|e| matches!(
            e,
            Effect::Command(Command::CommentAdd { text, .. }, _) if text.contains("merge conflicts")
        )),
        "confirming conflict resolution should queue a prompt for the agent: {sent:?}"
    );
    assert!(
        sent.iter()
            .any(|e| matches!(e, Effect::Command(Command::CommentSend { .. }, _))),
        "confirming conflict resolution should send the prompt immediately: {sent:?}"
    );
}

#[test]
fn pr_preview_menus_switch_merge_method_live_and_run_lifecycle_actions() {
    let mut view = view_at(200);
    let mut behind_pr = pr();
    behind_pr.merge_state = Some("BEHIND".into());
    card_with(&mut view, behind_pr);
    choose(&mut view, &Act::PreviewPr(None));
    press(&mut view, KeyCode::Enter);

    // Default button shows the first allowed method (`Squash and merge`).
    let initial = render(&view, 200, 40);
    assert!(initial.contains("Squash and merge"), "{initial}");

    // `M` opens the merge-method menu; choosing the second option switches the
    // header button live to `Merge commit`.
    press(&mut view, KeyCode::Char('M'));
    let method_menu = render(&view, 200, 40);
    assert!(method_menu.contains("✓ Squash and merge"), "{method_menu}");
    assert!(method_menu.contains("Merge commit"), "{method_menu}");
    press(&mut view, KeyCode::Down);
    press(&mut view, KeyCode::Enter);
    let switched = render(&view, 200, 40);
    assert!(switched.contains("Merge commit"), "{switched}");

    // `.` opens the overflow actions menu with lifecycle actions.
    press(&mut view, KeyCode::Char('.'));
    let more_menu = render(&view, 200, 40);
    for want in [
        "Convert to draft",
        "Update branch",
        "Copy pull request URL",
        "Close pull request",
    ] {
        assert!(more_menu.contains(want), "missing {want:?}\n{more_menu}");
    }
    // Selecting the first item (`Convert to draft`) prompts and runs PrAction.
    press(&mut view, KeyCode::Enter);
    let effects = press(&mut view, KeyCode::Char('y'));
    assert_eq!(
        effects,
        vec![Effect::PrAction {
            pane: pane(&view),
            url: "https://example.com/pull/12".into(),
            action: termada_proto::PrLifecycleAction::ConvertToDraft,
        }]
    );
}

#[test]
fn review_feedback_opens_pr_timeline_and_sends_checked_items() {
    let mut view = view_at(200);
    card_with(&mut view, pr());
    choose(&mut view, &Act::ReviewFeedback(None));
    // Opening Review feedback opens the PR Preview panel on Timeline without sending.
    let opened = press(&mut view, KeyCode::Enter);
    assert!(
        !opened
            .iter()
            .any(|e| matches!(e, Effect::Command(Command::CommentSend { .. }, _)))
    );
    assert_eq!(view.overlay, None);
    let panel = view.panel().expect("PR preview panel should open");
    assert_eq!(panel.tab, termada_tui::panel::PanelTab::PullRequest);
    assert_eq!(
        panel.pr.as_ref().map(|t| t.sub_tab),
        Some(termada_tui::panel::PrSubTab::Timeline)
    );

    // Confirming inside Timeline sends all checked items.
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
fn pr_timeline_filters_resolved_toggles_and_sends_subset() {
    let mut view = view_at(200);
    let mut pr = pr();
    pr.comments.push(PrComment {
        author: "carol".into(),
        body: "Already fixed.".into(),
        path: Some("src/old.rs".into()),
        line: Some(4),
        hunk: vec!["+old".into()],
        at_ms: NOW_MS - HOUR_MS,
        url: Some("https://example.com/pull/12#r2".into()),
        resolved: true,
        outdated: false,
        automated: false,
    });
    card_with(&mut view, pr);
    // Resolved comments do not inflate the card's feedback count.
    let card_screen = render(&view, 200, 40);
    assert!(card_screen.contains("Review feedback (3)"), "{card_screen}");

    choose(&mut view, &Act::ReviewFeedback(None));
    press(&mut view, KeyCode::Enter);
    let desktop = render(&view, 200, 40);
    assert!(desktop.contains("Send to agent (3)"), "{desktop}");
    assert!(desktop.contains("Show resolved (+1)"), "{desktop}");
    assert!(!desktop.contains("Already fixed."), "{desktop}");

    // Uncheck the failing check (index 0) and send only the remaining 2 comments.
    press(&mut view, KeyCode::Char(' '));
    let after_uncheck = render(&view, 200, 40);
    assert!(
        after_uncheck.contains("Send to agent (2)"),
        "{after_uncheck}"
    );

    // `a` toggles resolved comments into view without checking them.
    press(&mut view, KeyCode::Char('a'));
    let showing_all = render(&view, 200, 40);
    assert!(showing_all.contains("[resolved]"), "{showing_all}");
    assert!(showing_all.contains("Send to agent (2)"), "{showing_all}");

    let got = press(&mut view, KeyCode::Char('s'));
    assert_eq!(
        got,
        vec![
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
    assert_eq!(view.note.as_deref(), Some("sent 2 to the agent's queue"));
}

#[test]
fn pr_timeline_queues_in_diff_opens_url_and_unfocuses_cleanly() {
    let mut view = view_at(200);
    card_with(&mut view, pr());
    choose(&mut view, &Act::ReviewFeedback(None));
    press(&mut view, KeyCode::Enter);

    // Move to the inline comment (index 2) and open its URL without closing.
    press(&mut view, KeyCode::Down);
    press(&mut view, KeyCode::Down);
    let opened = press(&mut view, KeyCode::Char('o'));
    assert_eq!(
        opened,
        vec![Effect::Open("https://example.com/pull/12#r1".into())]
    );
    assert_eq!(
        view.panel().map(|p| p.tab),
        Some(termada_tui::panel::PanelTab::PullRequest)
    );

    // Esc hands focus back to the pane without sending or queuing anything.
    assert!(press(&mut view, KeyCode::Esc).is_empty());
    assert!(!view.panel().unwrap().focused);

    // Reopen and queue in Diff (`Q`): emits CommentAdd without CommentSend and opens Diff on Branch.
    let p = pane(&view);
    control::toggle_card(&mut view, p);
    choose(&mut view, &Act::ReviewFeedback(None));
    press(&mut view, KeyCode::Enter);
    press(&mut view, KeyCode::Char(' ')); // uncheck failing check
    press(&mut view, KeyCode::Down);
    press(&mut view, KeyCode::Char(' ')); // uncheck bob's comment -> only alice checked
    let queued = press(&mut view, KeyCode::Char('Q'));
    assert!(
        queued.contains(&add(
            &view,
            "src/store.rs",
            Some(LineRange {
                side: DiffSide::New,
                start: 12,
                end: 12
            }),
            &[" fn limit() -> usize {", "-    100", "+    250"],
            "alice: Use a constant here."
        )),
        "{queued:?}"
    );
    assert!(!queued.contains(&send(&view)), "{queued:?}");
    let panel = view.panel().expect("diff panel should open on branch");
    assert_eq!(panel.scope, DiffScope::Branch);
}

#[test]
fn pr_timeline_on_shell_pane_allows_reading_without_sending() {
    let mut view = view_at(200);
    let session = view.focused_session().unwrap().id;
    view.model.sessions.get_mut(&session).unwrap().agent = None;
    card_with(&mut view, pr());
    choose(&mut view, &Act::ReviewFeedback(None));
    press(&mut view, KeyCode::Enter);
    let got = render(&view, 200, 40);
    assert!(got.contains("no agent in this pane"), "{got}");
    assert!(!got.contains("Send to agent"), "{got}");
    assert!(press(&mut view, KeyCode::Enter).is_empty());
    assert_eq!(
        view.message.as_deref(),
        Some("no agent session in this pane")
    );
}

#[test]
fn pr_preview_renders_at_phone_width_without_reverse_video() {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::style::Modifier;

    let mut view = view_at(46);
    card_with(&mut view, pr());
    choose(&mut view, &Act::ReviewFeedback(None));
    press(&mut view, KeyCode::Enter);
    // Highlight the inline comment so its body and diff hunk are shown.
    press(&mut view, KeyCode::Down);
    press(&mut view, KeyCode::Down);

    let mut terminal = Terminal::new(TestBackend::new(46, 30)).unwrap();
    terminal
        .draw(|f| {
            termada_tui::draw::frame(f, &view);
        })
        .unwrap();
    let buf = terminal.backend().buffer();
    for y in 0..30u16 {
        for x in 0..46u16 {
            assert!(
                !buf[(x, y)].modifier.contains(Modifier::REVERSED),
                "unexpected reverse video at ({x}, {y})"
            );
        }
    }
    let text = render(&view, 46, 30);
    for want in [
        "PR #12",
        "Raise the store limit",
        "Use a constant here.",
        "-    100",
        "+    250",
        "Send (3)",
        "Queue",
    ] {
        assert!(text.contains(want), "missing {want:?}\n{text}");
    }
}

#[test]
fn pr_timeline_cleans_html_and_scrolls_long_comments_with_mouse_and_keys() {
    use ratatui::layout::{Position, Rect};
    use termada_proto::{Mods, MouseInput, MouseKind};

    let mut view = view_at(160);
    let mut pr = pr();
    let long_body = format!(
        "<!-- bot-marker -->\n**Minor** · Check `Vec<String>`\n\n{}\n\n<details>\n<summary><a href=\"https://example.com/issue/9\">Prompt to fix issue</a></summary>\n<p>Hidden details instructions.</p>\n</details>\n\nFinal actionable paragraph.",
        (1..=45)
            .map(|n| format!("Line {n} of review explanation."))
            .collect::<Vec<_>>()
            .join("\n\n")
    );
    pr.checks.clear();
    pr.comments = vec![
        PrComment {
            author: "reviewer".into(),
            body: long_body,
            path: None,
            line: None,
            hunk: Vec::new(),
            at_ms: NOW_MS - HOUR_MS,
            url: Some("https://example.com/pull/12#c1".into()),
            resolved: false,
            outdated: false,
            automated: false,
        },
        PrComment {
            author: "alice".into(),
            body: "Second comment.".into(),
            path: Some("src/store.rs".into()),
            line: Some(12),
            hunk: vec!["+    250".into()],
            at_ms: NOW_MS - HOUR_MS,
            url: Some("https://example.com/pull/12#r1".into()),
            resolved: false,
            outdated: false,
            automated: false,
        },
    ];
    card_with(&mut view, pr);
    choose(&mut view, &Act::ReviewFeedback(None));
    press(&mut view, KeyCode::Enter);

    let area = Rect::new(0, 0, 160, 40);
    let top = render(&view, 160, 40);
    assert!(top.contains("Minor"), "{top}");
    assert!(top.contains("Vec<String>"), "{top}");
    assert!(!top.contains("<!-- bot-marker -->"), "{top}");
    assert!(!top.contains("Final actionable paragraph."), "{top}");

    // Mouse wheel over the detail pane inside the right-hand panel scrolls without moving list cursor.
    let detail_pos = Position::new(135, 24);
    for _ in 0..40 {
        control::mouse(
            &mut view,
            area,
            MouseInput {
                kind: MouseKind::ScrollDown,
                col: detail_pos.x,
                row: detail_pos.y,
                mods: Mods::NONE,
            },
        );
    }
    let bottom = render(&view, 160, 40);
    assert!(
        bottom.contains("Final actionable paragraph."),
        "scrolling down over the detail pane should reach the bottom\n{bottom}"
    );
    assert!(
        bottom.contains("▸ Prompt to fix issue"),
        "details block should stay collapsed by default\n{bottom}"
    );
    assert!(
        !bottom.contains("Hidden details instructions."),
        "collapsed details body should stay hidden\n{bottom}"
    );
    // `e` expands details; `G` jumps to the bottom cleanly.
    press(&mut view, KeyCode::Char('e'));
    press(&mut view, KeyCode::Char('G'));
    let expanded = render(&view, 160, 40);
    assert!(expanded.contains("▾ Prompt to fix issue"), "{expanded}");
    assert!(
        expanded.contains("Hidden details instructions."),
        "{expanded}"
    );
    // Still on row 0 (`reviewer`), not shifted to row 1 (`alice`).
    assert!(expanded.contains("@reviewer · comment"), "{expanded}");

    // `g` jumps back to top and `G` jumps straight to bottom.
    press(&mut view, KeyCode::Char('g'));
    let back_top = render(&view, 160, 40);
    assert!(back_top.contains("Minor"), "{back_top}");
    assert!(
        !back_top.contains("Final actionable paragraph."),
        "{back_top}"
    );
    press(&mut view, KeyCode::Char('G'));
    let back_bottom = render(&view, 160, 40);
    assert!(
        back_bottom.contains("Final actionable paragraph."),
        "{back_bottom}"
    );
}

#[test]
fn open_tracked_pr_fetches_feedback_by_url_and_hides_automated_summaries_by_default() {
    let mut view = view_at(200);
    let p = pane(&view);
    let tracked_url = "https://github.com/acme/repo/pull/88".to_owned();
    let mut tracked = termada_proto::TrackedPr::from_url(&tracked_url, NOW_MS).unwrap();
    tracked.title = Some("Worktree fix".into());
    tracked.state = Some("OPEN".into());
    tracked.checks_passed = 2;
    let session = view.focused_session().unwrap().id;
    view.model
        .sessions
        .get_mut(&session)
        .unwrap()
        .prs
        .push(tracked);

    // Opening the card triggers a by-URL fetch for the open tracked PR.
    control::toggle_card(&mut view, p);
    let asked = control::card_tick(&mut view);
    assert!(
        asked.contains(&Effect::Query(
            Query::PullRequestByUrl {
                pane: p,
                url: tracked_url.clone(),
            },
            QueryFor::TrackedPullRequest {
                pane: p,
                url: tracked_url.clone(),
            },
        )),
        "{asked:?}"
    );

    let wt_top = PathBuf::from("/home/me/repo-wt");
    let full = PullRequest {
        number: 88,
        title: "Worktree fix".into(),
        url: tracked_url.clone(),
        state: "OPEN".into(),
        draft: false,
        base: "main".into(),
        head: "fix/wt".into(),
        review: None,
        checks: Vec::new(),
        comments: vec![
            PrComment {
                author: "summary-bot".into(),
                body: "<!-- auto-summary -->\n<details><summary>Walkthrough</summary></details>"
                    .into(),
                path: None,
                line: None,
                hunk: Vec::new(),
                at_ms: NOW_MS - HOUR_MS,
                url: Some("https://github.com/acme/repo/pull/88#c1".into()),
                resolved: false,
                outdated: false,
                automated: true,
            },
            PrComment {
                author: "reviewer".into(),
                body: "Handle empty input here.".into(),
                path: Some("src/check.rs".into()),
                line: Some(26),
                hunk: vec!["+    check(v)".into()],
                at_ms: NOW_MS - HOUR_MS,
                url: Some("https://github.com/acme/repo/pull/88#r1".into()),
                resolved: false,
                outdated: false,
                automated: false,
            },
        ],
        comments_capped: false,
        ..Default::default()
    };
    control::on_query(
        &mut view,
        QueryFor::TrackedPullRequest {
            pane: p,
            url: tracked_url.clone(),
        },
        Ok(QueryReply::PullRequest(PullRequestReply {
            top: Some(wt_top.clone()),
            pr: Some(full),
            problem: None,
            missing: None,
        })),
    );

    let card_screen = render(&view, 200, 40);
    assert!(card_screen.contains("#88 Worktree fix"), "{card_screen}");
    // Card badge counts only actionable comments (excludes automated bot summaries).
    assert!(card_screen.contains("Review feedback (1)"), "{card_screen}");

    choose(&mut view, &Act::ReviewFeedback(Some(tracked_url)));
    press(&mut view, KeyCode::Enter);
    let overlay = render(&view, 200, 40);
    assert!(overlay.contains("Send to agent (1)"), "{overlay}");
    assert!(overlay.contains("Show resolved (+1)"), "{overlay}");
    assert!(overlay.contains("Handle empty input here."), "{overlay}");
    assert!(!overlay.contains("Walkthrough"), "{overlay}");

    // Pressing `a` reveals hidden bot summaries (still unchecked).
    press(&mut view, KeyCode::Char('a'));
    let revealed = render(&view, 200, 40);
    assert!(revealed.contains("Send to agent (1)"), "{revealed}");
    assert!(revealed.contains("[bot]"), "{revealed}");
    assert!(revealed.contains("Walkthrough"), "{revealed}");

    let sent = press(&mut view, KeyCode::Enter);
    assert!(
        sent.iter().any(|e| matches!(
            e,
            Effect::Command(
                Command::CommentAdd { top, path, text, .. },
                _
            ) if *top == wt_top
                && path == std::path::Path::new("src/check.rs")
                && text == "reviewer: Handle empty input here."
        )),
        "{sent:?}"
    );
    assert!(
        !sent.iter().any(|e| matches!(
            e,
            Effect::Command(Command::CommentAdd { text, .. }, _) if text.contains("summary-bot")
        )),
        "automated summary should remain unchecked by default: {sent:?}"
    );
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
    let collapsed = render(&view, 200, 40);
    assert!(collapsed.contains("1 past pull request"), "{collapsed}");
    assert!(!collapsed.contains("#88 Ship login modal"), "{collapsed}");
    choose(&mut view, &Act::ToggleSettledPrs);
    assert!(press(&mut view, KeyCode::Enter).is_empty());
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
        &Act::PreviewPr(Some("https://github.com/acme/web/pull/88".into())),
    );
    let effects = press(&mut view, KeyCode::Enter);
    assert!(
        effects.iter().any(|e| matches!(
            e,
            Effect::Query(
                Query::PullRequestByUrl { url, .. },
                QueryFor::TrackedPullRequest { .. }
            ) if url == "https://github.com/acme/web/pull/88"
        )),
        "{effects:?}"
    );
    assert_eq!(view.overlay, None);
    let panel = view.panel().expect("PR preview panel should open");
    assert_eq!(panel.tab, termada_tui::panel::PanelTab::PullRequest);
    assert_eq!(panel.pr.as_ref().map(|t| t.number), Some(88));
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
        pr.activity_ms = Some(at);
        pr.updated_ms = NOW_MS;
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

    let mut current = pr();
    current.number = 11;
    current.url = "https://github.com/acme/old/pull/11".into();
    current.title = "Older high number".into();
    current.state = "MERGED".into();
    current.updated_ms = Some(NOW_MS - 600);
    card_with(&mut view, current);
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
    assert_eq!(expanded.matches("#11 Older high number").count(), 1);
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

    assert!(narrow.find("#7 Active").unwrap() < narrow.find("#11 Older").unwrap());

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

    choose(&mut view, &Act::ToggleSettledPrs);
    assert!(press(&mut view, KeyCode::Enter).is_empty());
    let layout = termada_tui::draw::card::layout(&view, AREA, pane, 0, false, true);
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

#[test]
fn card_pr_arrow_opens_browser_and_sidebar_shows_open_pr_pill_with_room() {
    use termada_proto::{MouseButton, MouseInput, MouseKind, TrackedPr};

    let mut view = view_at(200);
    let session = view.focused_session().unwrap().id;
    view.model.sessions.get_mut(&session).unwrap().title = Some("Portal".into());
    let mut tracked = TrackedPr::from_url("https://github.com/acme/web/pull/156", NOW_MS).unwrap();
    tracked.title = Some("Improve preview".into());
    tracked.state = Some("OPEN".into());
    tracked.checks_passed = 2;
    view.model.sessions.get_mut(&session).unwrap().prs = vec![tracked];

    // Desktop sidebar shows the subtle PR pill beside a short title.
    let desktop = render(&view, 200, 40);
    assert!(
        desktop.contains("#156"),
        "expected sidebar PR pill:\n{desktop}"
    );

    // 46-col phone view never crowds the session row with a PR pill.
    let mut phone_view = view_at(46);
    let phone_session = phone_view.focused_session().unwrap().id;
    phone_view
        .model
        .sessions
        .get_mut(&phone_session)
        .unwrap()
        .title = Some("Portal".into());
    phone_view
        .model
        .sessions
        .get_mut(&phone_session)
        .unwrap()
        .prs = view.model.sessions.get(&session).unwrap().prs.clone();
    let phone = render(&phone_view, 46, 30);
    assert!(
        !phone.contains("#156"),
        "PR pill must not appear on 46-col phone:\n{phone}"
    );

    // Open card and click the right-hand `↗` icon: opens browser directly instead of PR Preview.
    let p = pane(&view);
    branch(&mut view, status());
    answer(&mut view, PullRequestReply::default());
    control::toggle_card(&mut view, p);
    let layout = termada_tui::draw::card::layout(&view, AREA, p, 0, false, false);
    let pr_line = layout
        .lines
        .iter()
        .find(|l| l.row.spans.iter().any(|(t, _)| t.contains("#156")))
        .expect("missing #156 row");
    let screen = render(&view, 200, 40);
    let line = screen
        .lines()
        .find(|line| line.contains("#156 Improve"))
        .unwrap();
    let col = line[..line.find("Remove").unwrap()].chars().count();
    let remove = control::mouse(
        &mut view,
        AREA,
        MouseInput {
            kind: MouseKind::Down(MouseButton::Left),
            col: u16::try_from(col).unwrap(),
            row: pr_line.rect.y,
            mods: Default::default(),
        },
    );
    assert_eq!(
        remove,
        vec![Effect::Command(
            Command::SessionRemovePr {
                pane: p,
                url: "https://github.com/acme/web/pull/156".into(),
            },
            After::Nothing
        )]
    );
    assert!(matches!(view.overlay, Some(Overlay::Card { .. })));
    let clicked_arrow = control::mouse(
        &mut view,
        AREA,
        MouseInput {
            kind: MouseKind::Down(MouseButton::Left),
            col: pr_line.rect.right().saturating_sub(1),
            row: pr_line.rect.y,
            mods: Default::default(),
        },
    );
    assert_eq!(
        clicked_arrow,
        vec![Effect::Open("https://github.com/acme/web/pull/156".into())]
    );
    assert!(view.panel().is_none());
}

#[test]
fn pr_preview_code_subtab_lazily_fetches_and_renders_pr_diff() {
    use termada_proto::{DiffFile, DiffLine, DiffReply, DiffView, FileStatus, Hunk, LineKind};

    let mut view = view_at(200);
    card_with(&mut view, pr());
    choose(&mut view, &Act::PreviewPr(None));
    press(&mut view, KeyCode::Enter);

    // Step from Summary -> Timeline -> Code; Code lazily queries PullRequestDiff.
    assert!(press(&mut view, KeyCode::Char('l')).is_empty());
    let asked = press(&mut view, KeyCode::Char('l'));
    let p = pane(&view);
    assert_eq!(
        asked,
        vec![Effect::Query(
            Query::PullRequestDiff {
                pane: p,
                url: "https://example.com/pull/12".into(),
            },
            QueryFor::PullRequestDiff {
                pane: p,
                url: "https://example.com/pull/12".into(),
            },
        )]
    );

    let reply = DiffReply {
        view: DiffView {
            files: vec![DiffFile {
                path: PathBuf::from("src/store.rs"),
                status: FileStatus::Modified,
                binary: false,
                added: 1,
                removed: 1,
                also: false,
                hunks: vec![Hunk {
                    header: "fn limit()".into(),
                    lines: vec![
                        DiffLine {
                            kind: LineKind::Removed,
                            old: Some(10),
                            new: None,
                            text: "    100".into(),
                            words: Vec::new(),
                            no_newline: false,
                        },
                        DiffLine {
                            kind: LineKind::Added,
                            old: None,
                            new: Some(10),
                            text: "    250".into(),
                            words: Vec::new(),
                            no_newline: false,
                        },
                    ],
                }],
                id: String::new(),
                withheld: None,
            }],
        },
        ..Default::default()
    };
    control::on_query(
        &mut view,
        QueryFor::PullRequestDiff {
            pane: p,
            url: "https://example.com/pull/12".into(),
        },
        Ok(QueryReply::Diff(reply)),
    );

    let desktop = render(&view, 200, 40);
    for want in ["Code (1)", "src/store.rs", "-    100", "+    250"] {
        assert!(desktop.contains(want), "missing {want:?}\n{desktop}");
    }

    // Enter folds the file heading cleanly, hiding its diff lines.
    press(&mut view, KeyCode::Enter);
    let folded = render(&view, 200, 40);
    assert!(folded.contains("▸ M src/store.rs"), "{folded}");
    assert!(!folded.contains("+    250"), "{folded}");
}

#[test]
fn pr_preview_details_ci_chips_links_and_header_crumb_respond_to_clicks_and_ctrl_scroll() {
    use ratatui::layout::Position;
    use termada_proto::{Mods, MouseButton, MouseInput, MouseKind};

    let mut view = view_at(160);
    let mut rich = pr();
    rich.body = "See [spec](https://example.com/spec).\n\n\
<details><summary>First section</summary>\nAlpha hidden body.\n</details>\n\
<details><summary>Second section</summary>\nBeta hidden body.\n</details>\n"
        .to_owned()
        + &"Filler line.\n".repeat(40)
        + "Bottom marker line.";
    rich.auto_merge_allowed = true;
    card_with(&mut view, rich);
    choose(&mut view, &Act::PreviewPr(None));
    press(&mut view, KeyCode::Enter);

    let area = Rect::new(0, 0, 160, 40);
    let screen = render(&view, 160, 40);
    assert!(screen.contains("▸ First section"), "{screen}");
    assert!(screen.contains("▸ Second section"), "{screen}");
    assert!(!screen.contains("Alpha hidden body."), "{screen}");
    assert!(!screen.contains("Beta hidden body."), "{screen}");

    // Locate the exact row and column of `▸ First section` on screen and click it.
    let find_pos = |rendered: &str, needle: &str| -> Position {
        for (row, line) in rendered.lines().enumerate() {
            if let Some(byte_idx) = line.find(needle) {
                let col = unicode_width::UnicodeWidthStr::width(&line[..byte_idx]);
                return Position::new(u16::try_from(col).unwrap(), u16::try_from(row).unwrap());
            }
        }
        panic!("could not find {needle:?} in:\n{rendered}");
    };

    let first_pos = find_pos(&screen, "▸ First section");
    control::mouse(
        &mut view,
        area,
        MouseInput {
            kind: MouseKind::Down(MouseButton::Left),
            col: first_pos.x + 1,
            row: first_pos.y,
            mods: Mods::NONE,
        },
    );
    let after_first = render(&view, 160, 40);
    assert!(after_first.contains("▾ First section"), "{after_first}");
    assert!(after_first.contains("Alpha hidden body."), "{after_first}");
    assert!(
        !after_first.contains("Beta hidden body."),
        "clicking First section must not expand Second section\n{after_first}"
    );

    // Clicking the inline Markdown link opens its URL.
    let link_pos = find_pos(&after_first, "spec");
    let opened_link = control::mouse(
        &mut view,
        area,
        MouseInput {
            kind: MouseKind::Down(MouseButton::Left),
            col: link_pos.x,
            row: link_pos.y,
            mods: Mods::NONE,
        },
    );
    assert_eq!(
        opened_link,
        vec![Effect::Open("https://example.com/spec".into())]
    );

    // Ctrl-d scrolls Summary down without being swallowed by panel_key.
    for _ in 0..4 {
        let mut ctrl_d = KeyInput::press(KeyCode::Char('d'));
        ctrl_d.mods = Mods::CTRL;
        let _ = control::key(&mut view, area, ctrl_d);
    }
    let scrolled = render(&view, 160, 40);
    assert!(
        scrolled.contains("Bottom marker line."),
        "Ctrl-d must scroll PR Preview Summary\n{scrolled}"
    );

    // Switch to Timeline: clicking the CI check chip opens the check URL, while
    // clicking the header `PR #12 ↗` always opens the PR URL (not the selected item).
    press(&mut view, KeyCode::Char('l'));
    let timeline = render(&view, 160, 40);
    let check_pos = find_pos(&timeline, "test");
    let opened_check = control::mouse(
        &mut view,
        area,
        MouseInput {
            kind: MouseKind::Down(MouseButton::Left),
            col: check_pos.x,
            row: check_pos.y,
            mods: Mods::NONE,
        },
    );
    assert_eq!(
        opened_check,
        vec![Effect::Open("https://ci.example.com/test".into())]
    );

    let crumb_pos = find_pos(&timeline, "PR #12 ↗");
    let opened_pr = control::mouse(
        &mut view,
        area,
        MouseInput {
            kind: MouseKind::Down(MouseButton::Left),
            col: crumb_pos.x,
            row: crumb_pos.y,
            mods: Mods::NONE,
        },
    );
    assert_eq!(
        opened_pr,
        vec![Effect::Open("https://example.com/pull/12".into())]
    );

    // Inline merge drawer inside the side panel exposes a clickable auto-merge toggle
    // when the repo allows it. Because checks are failing and auto_merge_allowed is true,
    // auto starts enabled.
    press(&mut view, KeyCode::Char('m'));
    assert!(view.prompt.is_none());
    let drawer = render(&view, 160, 40);
    let panel_rect = termada_tui::draw::regions(&view, area).panel.unwrap();
    assert!(
        drawer.contains("[✓] Auto-merge when checks pass"),
        "expected auto-merge checked initially:\n{drawer}"
    );
    let auto_pos = find_pos(&drawer, "Auto-merge when checks pass");
    assert!(
        auto_pos.x >= panel_rect.x,
        "inline merge drawer must render inside the side panel"
    );
    control::mouse(
        &mut view,
        area,
        MouseInput {
            kind: MouseKind::Down(MouseButton::Left),
            col: auto_pos.x + 1,
            row: auto_pos.y,
            mods: Mods::NONE,
        },
    );
    let toggled_off = render(&view, 160, 40);
    assert!(
        toggled_off.contains("[ ] Auto-merge when checks pass")
            && toggled_off.contains("Squash and merge into main"),
        "clicking auto-merge row should toggle it off:\n{toggled_off}"
    );
    control::mouse(
        &mut view,
        area,
        MouseInput {
            kind: MouseKind::Down(MouseButton::Left),
            col: auto_pos.x + 1,
            row: auto_pos.y,
            mods: Mods::NONE,
        },
    );
    let toggled_on = render(&view, 160, 40);
    assert!(
        toggled_on.contains("[✓] Auto-merge when checks pass")
            && toggled_on.contains("Auto-merge (squash) into main"),
        "clicking auto-merge row again should toggle it back on:\n{toggled_on}"
    );
    // Phone width (46 cols) also renders the inline confirm drawer cleanly.
    view.width_class = termada_tui::layout::WidthClass::Phone;
    let phone = render(&view, 46, 30);
    assert!(phone.contains("Cancel"), "{phone}");
}

#[test]
fn pr_preview_overflow_menu_removes_tracked_pr_from_chat() {
    let mut view = view_at(200);
    let p = pane(&view);
    let url = "https://github.com/acme/other/pull/99".to_owned();
    let mut tracked = termada_proto::TrackedPr::from_url(&url, NOW_MS).unwrap();
    tracked.title = Some("Unrelated PR".into());
    tracked.state = Some("OPEN".into());
    let session = view.focused_session().unwrap().id;
    view.model
        .sessions
        .get_mut(&session)
        .unwrap()
        .prs
        .push(tracked);
    let loaded = PullRequest {
        number: 99,
        title: "Unrelated PR".into(),
        url: url.clone(),
        state: "OPEN".into(),
        base: "main".into(),
        head: "feat/other".into(),
        ..Default::default()
    };
    branch(&mut view, status());
    answer(&mut view, PullRequestReply::default());
    control::on_query(
        &mut view,
        QueryFor::TrackedPullRequest {
            pane: p,
            url: url.clone(),
        },
        Ok(QueryReply::PullRequest(PullRequestReply {
            top: None,
            pr: Some(loaded),
            problem: None,
            missing: None,
        })),
    );
    control::toggle_card(&mut view, p);
    choose(&mut view, &Act::PreviewPr(Some(url.clone())));
    press(&mut view, KeyCode::Enter);

    // Overflow menu lists `Remove from chat` for tracked PRs.
    press(&mut view, KeyCode::Char('.'));
    let menu = render(&view, 200, 40);
    assert!(menu.contains("Remove from chat"), "{menu}");

    // Move to `Remove from chat` and press Enter: emits SessionRemovePr and drops PR tab.
    let items = termada_tui::menu::items(&view, termada_tui::menu::MenuTarget::PrActions(p));
    let target_idx = items
        .iter()
        .position(|i| i.label == "Remove from chat")
        .expect("Remove from chat item missing");
    let mut cursor = 0usize;
    while cursor != target_idx {
        press(&mut view, KeyCode::Down);
        cursor = termada_tui::menu::step(&items, cursor, true);
    }
    let effects = press(&mut view, KeyCode::Enter);
    assert_eq!(
        effects,
        vec![Effect::Command(
            Command::SessionRemovePr { pane: p, url },
            termada_tui::control::After::Nothing,
        )]
    );
    let panel = view.panel().expect("panel should stay open on Diff tab");
    assert!(panel.pr.is_none());
    assert_eq!(panel.tab, termada_tui::panel::PanelTab::Diff);
}

#[test]
fn sending_feedback_or_starting_a_turn_keeps_pr_preview_open() {
    use termada_proto::{Event, TurnId};

    let mut view = view_at(200);
    let first = common::add_turn(&mut view);
    let p = pane(&view);
    let pr_data = pr();
    branch(&mut view, status());
    answer(
        &mut view,
        PullRequestReply {
            top: Some(top()),
            pr: Some(pr_data),
            problem: None,
            missing: None,
        },
    );
    control::toggle_card(&mut view, p);
    choose(&mut view, &Act::PreviewPr(None));
    press(&mut view, KeyCode::Enter);
    assert_eq!(
        view.panel().unwrap().tab,
        termada_tui::panel::PanelTab::PullRequest
    );
    assert!(view.panel().unwrap().pr.is_some());

    // Starting a new turn (as happens right after sending PR feedback to the agent)
    // must keep the PR Preview tab and its state intact instead of showing a blank screen.
    let turn = TurnId::new();
    let mut running = view.model.turns[&first].clone();
    running.id = turn;
    running.number = 5;
    running.prompt = Some("Address review feedback".into());
    running.started_ms = NOW_MS + 10_000;
    running.ended_ms = None;
    running.outcome = None;
    running.authored.clear();
    let started = Event::TurnStarted { turn: running };
    view.model.apply(&started);
    control::panel_event(&mut view, &started);
    let authored = Event::TurnAuthored {
        turn,
        paths: vec![top().join("src/check.rs")],
    };
    view.model.apply(&authored);
    control::panel_event(&mut view, &authored);

    let panel = view.panel().expect("panel must remain open");
    assert_eq!(panel.tab, termada_tui::panel::PanelTab::PullRequest);
    assert!(panel.pr.is_some(), "PR tab state must survive turn updates");
    let screen = render(&view, 200, 40);
    assert!(!screen.contains("No pull request selected."), "{screen}");
    assert!(screen.contains("PR #12"), "{screen}");
}

#[test]
fn pr_code_tab_supports_auto_fold_viewed_collapse_all_filter_sticky_and_tree_scroll() {
    use termada_proto::{DiffReply, Mods, MouseButton, MouseInput, MouseKind};

    let mut view = view_at(200);
    let p = pane(&view);
    let pr_data = pr();
    let pr_url = pr_data.url.clone();
    branch(&mut view, status());
    answer(
        &mut view,
        PullRequestReply {
            top: Some(top()),
            pr: Some(pr_data),
            problem: None,
            missing: None,
        },
    );
    control::toggle_card(&mut view, p);
    choose(&mut view, &Act::PreviewPr(None));
    press(&mut view, KeyCode::Enter);
    // Switch from Summary -> Timeline -> Code.
    press(&mut view, KeyCode::Char('l'));
    press(&mut view, KeyCode::Char('l'));

    // Build a PR diff with 35 small files across two folders plus 1 huge file (>400 lines)
    // so the file tree overflows a 40-row window and exercises independent tree scrolling.
    let mut diff = String::new();
    for i in 0..35 {
        let dir = if i < 20 { "src" } else { "tests" };
        diff.push_str(&format!(
            "diff --git a/{dir}/m{i:02}.rs b/{dir}/m{i:02}.rs\n\
             new file mode 100644\nindex 0000000..1111111\n\
             --- /dev/null\n+++ b/{dir}/m{i:02}.rs\n@@ -0,0 +1,20 @@\n"
        ));
        for ln in 0..20 {
            if i == 0 && ln == 5 {
                diff.push_str(
                    "+fn line_0_5_with_very_long_identifier_name_that_must_wrap_cleanly_tail_token() {}\n",
                );
            } else {
                diff.push_str(&format!("+fn line_{i}_{ln}() {{}}\n"));
            }
        }
    }
    diff.push_str(
        "diff --git a/generated/big.rs b/generated/big.rs\n\
         new file mode 100644\nindex 0000000..1111111\n\
         --- /dev/null\n+++ b/generated/big.rs\n@@ -0,0 +1,420 @@\n",
    );
    for ln in 0..420 {
        diff.push_str(&format!("+const ROW_{ln}: usize = {ln};\n"));
    }
    let reply = DiffReply {
        top: Some(top()),
        view: termada_review::diff::parse(diff.as_bytes()),
        ..DiffReply::default()
    };
    control::on_query(
        &mut view,
        QueryFor::PullRequestDiff {
            pane: p,
            url: pr_url,
        },
        Ok(QueryReply::Diff(reply)),
    );

    // Huge file (>400 lines) starts auto-folded while normal files start open.
    let code = &view.panel().unwrap().pr.as_ref().unwrap().code;
    assert!(
        code.folded
            .contains(std::path::Path::new("generated/big.rs")),
        "huge files should start auto-folded in PR Code"
    );
    assert!(
        !code.folded.contains(std::path::Path::new("src/m00.rs")),
        "normal files should start open in PR Code"
    );

    // Scroll inside src/m00.rs: sticky header shows clean `▲ ▼` (no `[ ] Viewed` clutter),
    // and long code lines wrap by default so the end of the line is never cut off.
    view.panel_mut().unwrap().pr.as_mut().unwrap().code.scroll = 5;
    view.panel_mut().unwrap().pr.as_mut().unwrap().code.cursor = 6;
    let screen = render(&view, 200, 40);
    assert!(screen.contains("36 files"), "{screen}");
    assert!(screen.contains("▸ Collapse all"), "{screen}");
    assert!(screen.contains("▲ ▼"), "{screen}");
    assert!(!screen.contains("[ ] Viewed"), "{screen}");
    assert!(
        screen.contains("tail_token"),
        "long code lines in PR Code must wrap instead of getting cut off:\n{screen}"
    );

    // Clicking `▼` on the sticky header jumps cleanly to src/m01.rs.
    let (next_y, next_x) = screen
        .lines()
        .enumerate()
        .find_map(|(y, line)| line.find("▼").map(|byte| (y, line[..byte].chars().count())))
        .expect("missing ▼ button");
    control::mouse(
        &mut view,
        AREA,
        MouseInput {
            kind: MouseKind::Down(MouseButton::Left),
            col: u16::try_from(next_x).unwrap(),
            row: u16::try_from(next_y).unwrap(),
            mods: Mods::NONE,
        },
    );
    assert_eq!(view.panel().unwrap().pr.as_ref().unwrap().code.file, 1);

    // Clicking `▸ Collapse all` folds every file and flips the button to `▾ Expand all`.
    let after_viewed = render(&view, 200, 40);
    let (fold_y, fold_x) = after_viewed
        .lines()
        .enumerate()
        .find_map(|(y, line)| {
            line.find("Collapse all")
                .map(|byte| (y, line[..byte].chars().count()))
        })
        .expect("missing Collapse all button");
    control::mouse(
        &mut view,
        AREA,
        MouseInput {
            kind: MouseKind::Down(MouseButton::Left),
            col: u16::try_from(fold_x + 1).unwrap(),
            row: u16::try_from(fold_y).unwrap(),
            mods: Mods::NONE,
        },
    );
    assert!(view.panel().unwrap().pr.as_ref().unwrap().code.all_folded());
    let collapsed = render(&view, 200, 40);
    assert!(collapsed.contains("▾ Expand all"), "{collapsed}");

    // Wheel over the PR Code file tree scrolls tree_scroll without moving body scroll.
    let (tree_y, tree_x) = collapsed
        .lines()
        .enumerate()
        .find_map(|(y, line)| {
            line.find("▾ src/")
                .map(|byte| (y, line[..byte].chars().count()))
        })
        .expect("missing src/ folder in PR Code tree");
    let body_scroll = view.panel().unwrap().pr.as_ref().unwrap().code.scroll;
    control::mouse(
        &mut view,
        AREA,
        MouseInput {
            kind: MouseKind::ScrollDown,
            col: u16::try_from(tree_x + 1).unwrap(),
            row: u16::try_from(tree_y + 1).unwrap(),
            mods: Mods::NONE,
        },
    );
    let code = &view.panel().unwrap().pr.as_ref().unwrap().code;
    assert!(code.tree_scroll > 0);
    assert_eq!(code.scroll, body_scroll);

    // `/` filters files in PR Code; Esc clears the filter without leaving the panel.
    press(&mut view, KeyCode::Char('/'));
    for ch in "big".chars() {
        press(&mut view, KeyCode::Char(ch));
    }
    press(&mut view, KeyCode::Enter);
    let code = &view.panel().unwrap().pr.as_ref().unwrap().code;
    assert_eq!(code.filter, "big");
    assert!(!code.filtering);
    assert!(
        !code
            .folded
            .contains(std::path::Path::new("generated/big.rs")),
        "Enter on filter should unfold and jump to the first matching file"
    );
    press(&mut view, KeyCode::Esc);
    assert!(view.panel().unwrap().focused);
    assert!(
        view.panel()
            .unwrap()
            .pr
            .as_ref()
            .unwrap()
            .code
            .filter
            .is_empty()
    );
}

#[test]
fn pr_preview_auto_refreshes_and_manual_refresh_replaces_stale_open_state_with_merged() {
    use termada_proto::{Event, Mods, MouseButton, MouseInput, MouseKind, TrackedPr};

    let mut view = view_at(200);
    let p = pane(&view);
    let session = view.focused_session().unwrap().id;
    let mut initial_pr = pr();
    initial_pr.url = "https://github.com/acme/api/pull/12".into();
    let url = initial_pr.url.clone();
    branch(&mut view, status());
    // Seed the branch cache with OPEN PR #12.
    answer(
        &mut view,
        PullRequestReply {
            top: Some(top()),
            pr: Some(initial_pr.clone()),
            problem: None,
            missing: None,
        },
    );
    control::toggle_card(&mut view, p);
    choose(&mut view, &Act::PreviewPr(None));
    let open_effects = press(&mut view, KeyCode::Enter);
    assert!(
        open_effects.iter().any(|e| matches!(
            e,
            Effect::Query(Query::PullRequestByUrl { url: u, .. }, _) if u == &url
        )),
        "{open_effects:?}"
    );
    // Complete the initial fetch as still OPEN.
    control::on_query(
        &mut view,
        QueryFor::TrackedPullRequest {
            pane: p,
            url: url.clone(),
        },
        Ok(QueryReply::PullRequest(PullRequestReply {
            top: Some(top()),
            pr: Some(initial_pr.clone()),
            problem: None,
            missing: None,
        })),
    );
    let before = render(&view, 200, 40);
    assert!(before.contains("Squash and merge"), "{before}");

    // 1. After 15s while viewing an OPEN PR (card closed), panel_tick auto-refreshes by URL.
    view.now_ms += 15_000;
    let tick_effects = control::panel_tick(&mut view, AREA);
    assert!(
        tick_effects.iter().any(|e| matches!(
            e,
            Effect::Query(Query::PullRequestByUrl { url: u, .. }, _) if u == &url
        )),
        "expected panel_tick to auto-refresh open PR preview: {tick_effects:?}"
    );

    // 2. When the daemon's watcher notices the PR merged, Event::SessionPrUpdated
    // immediately triggers a fresh by-URL fetch even before the next tick.
    let mut tracked_merged = TrackedPr::from_url(&url, view.now_ms).unwrap();
    tracked_merged.title = Some(initial_pr.title.clone());
    tracked_merged.state = Some("MERGED".into());
    let updated_ev = Event::SessionPrUpdated {
        session,
        pr: tracked_merged,
    };
    view.model.apply(&updated_ev);
    let ev_effects = control::panel_event(&mut view, &updated_ev);
    assert!(
        ev_effects.iter().any(|e| matches!(
            e,
            Effect::Query(Query::PullRequestByUrl { url: u, .. }, _) if u == &url
        )),
        "expected SessionPrUpdated(MERGED) to trigger immediate refresh: {ev_effects:?}"
    );

    // 3. Clicking the header refresh icon also triggers a by-URL query.
    let panel_rect = termada_tui::draw::regions(&view, AREA).panel.unwrap();
    let click_effects = control::mouse(
        &mut view,
        AREA,
        MouseInput {
            kind: MouseKind::Down(MouseButton::Left),
            col: panel_rect.right().saturating_sub(2),
            row: panel_rect.y + 1,
            mods: Mods::NONE,
        },
    );
    assert!(
        click_effects.iter().any(|e| matches!(
            e,
            Effect::Query(Query::PullRequestByUrl { url: u, .. }, _) if u == &url
        )),
        "clicking refresh icon must query by URL: {click_effects:?}"
    );

    // 4. Delivering the MERGED reply must update both caches (never shadowed by the
    // stale OPEN branch PR reply) and remove the Squash and merge button immediately.
    let mut merged_pr = initial_pr;
    merged_pr.state = "MERGED".into();
    control::on_query(
        &mut view,
        QueryFor::TrackedPullRequest { pane: p, url },
        Ok(QueryReply::PullRequest(PullRequestReply {
            top: Some(top()),
            pr: Some(merged_pr),
            problem: None,
            missing: None,
        })),
    );
    assert_eq!(
        view.facts
            .get(&p)
            .and_then(|f| f.pr())
            .map(|pr| pr.state.as_str()),
        Some("MERGED"),
        "branch PR cache must stay in sync with fresh by-URL reply"
    );
    let after = render(&view, 200, 40);
    assert!(after.contains("Merged"), "{after}");
    assert!(
        !after.contains("Squash and merge"),
        "merged PR must not offer Squash and merge:\n{after}"
    );
}
