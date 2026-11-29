//! Git actions from the review panel through a real daemon: staging and
//! unstaging files, and committing, pushing, and opening a pull request
//! in temporary panes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::agent::Agent;
use common::git;
use termada_proto::{
    Command, CommandError, DiffReply, DiffScope, PaneId, Query, QueryReply, ReplyBody,
    SplitDirection, Staged,
};
use termada_tui::card::GitAction;
use termada_tui::control::git_argv;

fn stage(a: &mut Agent, paths: &[&str], stage: bool) -> Result<ReplyBody, CommandError> {
    let paths = paths.iter().map(PathBuf::from).collect();
    a.c.command(Command::GitStage {
        pane: a.pane,
        paths,
        stage,
        place: None,
    })
}

fn staged(a: &mut Agent) -> Vec<(PathBuf, Staged)> {
    let query = Query::Diff {
        pane: a.pane,
        scope: DiffScope::Uncommitted,
        place: None,
        open: None,
        hide_whitespace: false,
    };
    match a.c.query(query).unwrap() {
        QueryReply::Diff(DiffReply { staged, .. }) => staged,
        other => panic!("{other:?}"),
    }
}

#[test]
fn stage_command_stages_and_unstages() {
    let mut a = Agent::start("");
    std::fs::write(a.repo.join("a.txt"), "two\n").unwrap();
    std::fs::write(a.repo.join("b.txt"), "new\n").unwrap();

    assert_eq!(stage(&mut a, &["a.txt"], true), Ok(ReplyBody::Done));
    assert_eq!(
        git(&a.repo, &["diff", "--cached", "--name-only"]),
        "a.txt\n"
    );
    assert_eq!(staged(&mut a), [(PathBuf::from("a.txt"), Staged::All)]);

    std::fs::write(a.repo.join("a.txt"), "three\n").unwrap();
    assert_eq!(staged(&mut a), [(PathBuf::from("a.txt"), Staged::Part)]);

    assert_eq!(stage(&mut a, &["a.txt"], false), Ok(ReplyBody::Done));
    assert_eq!(git(&a.repo, &["diff", "--cached", "--name-only"]), "");
    assert_eq!(staged(&mut a), []);
    assert_eq!(
        std::fs::read_to_string(a.repo.join("a.txt")).unwrap(),
        "three\n"
    );

    // A git failure comes back in git's words.
    let err = stage(&mut a, &["nope.txt"], true).unwrap_err();
    assert!(
        matches!(&err, CommandError::Invalid { reason }
            if reason.starts_with("git add failed: ") && reason.contains("nope.txt")),
        "{err:?}"
    );
}

#[test]
fn stage_refuses_paths_outside() {
    let mut a = Agent::start("");
    for path in ["../x", "/etc/hostname"] {
        let err = stage(&mut a, &[path], true).unwrap_err();
        assert!(
            matches!(&err, CommandError::Invalid { reason } if reason.contains(path)),
            "{err:?}"
        );
    }
    assert_eq!(
        stage(&mut a, &[], true),
        Err(CommandError::Invalid {
            reason: "nothing to stage".into()
        })
    );
}

/// `argv` with git kept from the user's own config and given a test
/// identity.
fn isolated(argv: Vec<String>) -> Vec<String> {
    [
        "env",
        "GIT_CONFIG_GLOBAL=/dev/null",
        "GIT_CONFIG_NOSYSTEM=1",
        "GIT_AUTHOR_NAME=test",
        "GIT_AUTHOR_EMAIL=test@example.com",
        "GIT_COMMITTER_NAME=test",
        "GIT_COMMITTER_EMAIL=test@example.com",
    ]
    .into_iter()
    .map(str::to_owned)
    .chain(argv)
    .collect()
}

/// Runs `argv` in a temporary pane beside the agent's.
fn run_beside(a: &mut Agent, argv: Vec<String>) -> PaneId {
    let reply = a.c.command(Command::PaneSplit {
        pane: a.pane,
        direction: SplitDirection::SideBySide,
        cwd: None,
        argv,
        temporary: true,
    });
    match reply {
        Ok(ReplyBody::Pane { pane }) => pane,
        other => panic!("{other:?}"),
    }
}

/// Waits for the temporary pane to close by itself.
fn closes(a: &mut Agent, pane: PaneId) {
    a.c.wait_model(Duration::from_secs(10), |m| !m.panes.contains_key(&pane));
}

fn head(repo: &Path) -> String {
    git(repo, &["rev-parse", "HEAD"]).trim().to_owned()
}

#[test]
fn commit_pane_commits_with_the_message() {
    let mut a = Agent::start("");
    std::fs::write(a.repo.join("a.txt"), "two\n").unwrap();
    stage(&mut a, &["a.txt"], true).unwrap();
    let pane = run_beside(
        &mut a,
        isolated(git_argv(GitAction::Commit, "first change", "")),
    );
    closes(&mut a, pane);
    assert_eq!(
        git(&a.repo, &["log", "-1", "--format=%s"]),
        "first change\n"
    );
    assert_eq!(staged(&mut a), []);
}

#[test]
fn failing_hook_keeps_the_pane_and_commits_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let mut a = Agent::start("");
    let before = head(&a.repo);
    let hook = a.repo.join(".git/hooks/pre-commit");
    std::fs::write(&hook, "#!/bin/sh\necho blocked by hook\nexit 1\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(a.repo.join("a.txt"), "two\n").unwrap();
    stage(&mut a, &["a.txt"], true).unwrap();
    let pane = run_beside(&mut a, isolated(git_argv(GitAction::Commit, "blocked", "")));
    let start = Instant::now();
    let text = loop {
        let text = a.c.pane_text(pane, 0);
        if text.contains("commit failed (exit 1)") {
            break text;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "{text}");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(text.contains("blocked by hook"), "{text}");
    assert!(text.contains("Press Enter to close."), "{text}");
    // Still open a moment later: it waits for Enter.
    a.c.drain(Duration::from_millis(500));
    assert!(a.c.snapshot().1.panes.contains_key(&pane));
    assert_eq!(head(&a.repo), before);
}

#[test]
fn push_pane_sets_upstream_then_pushes() {
    let mut a = Agent::start("");
    let origin = a.repo.with_file_name("origin.git");
    git(
        a.repo.parent().unwrap(),
        &["init", "-q", "--bare", "-b", "main", "origin.git"],
    );
    git(
        &a.repo,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );

    let pane = run_beside(&mut a, isolated(git_argv(GitAction::Push, "", "")));
    closes(&mut a, pane);
    assert_eq!(git(&origin, &["rev-parse", "main"]).trim(), head(&a.repo));
    assert_eq!(
        git(&a.repo, &["rev-parse", "--abbrev-ref", "@{u}"]).trim(),
        "origin/main"
    );

    std::fs::write(a.repo.join("a.txt"), "two\n").unwrap();
    git(&a.repo, &["commit", "-q", "-am", "second"]);
    let pane = run_beside(&mut a, isolated(git_argv(GitAction::Push, "", "")));
    closes(&mut a, pane);
    assert_eq!(git(&origin, &["rev-parse", "main"]).trim(), head(&a.repo));
}

#[test]
fn pull_request_pane_runs_gh() {
    use std::os::unix::fs::PermissionsExt;
    let mut a = Agent::start("");
    let bin = a.repo.with_file_name("bin");
    std::fs::create_dir(&bin).unwrap();
    let said = a.repo.with_file_name("gh-args");
    let gh = bin.join("gh");
    std::fs::write(
        &gh,
        format!("#!/bin/sh\necho \"$*\" > '{}'\n", said.display()),
    )
    .unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("PATH={}:/usr/bin:/bin", bin.display());
    let argv = ["env".to_owned(), path]
        .into_iter()
        .chain(git_argv(GitAction::CreatePr, "", ""))
        .collect();
    let pane = run_beside(&mut a, argv);
    closes(&mut a, pane);
    assert_eq!(
        std::fs::read_to_string(&said).unwrap().trim(),
        "pr create --fill"
    );
}
