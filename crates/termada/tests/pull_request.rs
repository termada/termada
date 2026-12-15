//! The PR tab's query through a real daemon, with a fake `gh` on its
//! `PATH` that logs where it ran and what it was asked.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use common::{Client, Daemon, git, open};
use termada_proto::{Query, QueryReply};

const VIEW: &str = r#"{"number":12,"title":"Refactor the store","url":"https://example.com/pull/12",
"state":"OPEN","isDraft":false,"baseRefName":"main","headRefName":"work",
"reviewDecision":"","statusCheckRollup":[],
"reviews":[{"author":{"login":"rev"},"body":"Looks close.","submittedAt":"2026-10-19T10:00:00Z"}]}"#;

const COMMENTS: &str = r#"{"data":{"repository":{"pullRequest":{"reviewThreads":{"pageInfo":{"hasPreviousPage":false},"nodes":[
{"isResolved":false,"isOutdated":false,"path":"src/store.rs","line":12,"originalLine":12,
 "comments":{"nodes":[{"author":{"login":"rev"},"body":"Off by one.","diffHunk":"@@ -1 +1 @@\n-a\n+b",
 "createdAt":"2026-10-19T10:05:00Z","url":"https://example.com/pull/12#r1"}]}}]}}}}}"#;

/// Writes a fake `gh` in `bin` that logs to `log` and prints the fixtures.
fn fake_gh(bin: &Path, log: &Path) {
    std::fs::write(bin.join("view.json"), VIEW).unwrap();
    std::fs::write(bin.join("comments.json"), COMMENTS).unwrap();
    let script = format!(
        "#!/bin/sh\npwd >> '{log}'\necho \"$@\" >> '{log}'\n\
         case \"$1\" in pr) cat '{bin}/view.json' ;; api) cat '{bin}/comments.json' ;; esac\n",
        log = log.display(),
        bin = bin.display(),
    );
    let gh = bin.join("gh");
    std::fs::write(&gh, script).unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn pull_request_reads_the_branch_pr() {
    let bin = tempfile::tempdir().unwrap();
    let log = bin.path().join("log");
    fake_gh(bin.path(), &log);
    let repo = tempfile::tempdir().unwrap();
    let top = repo.path().canonicalize().unwrap();
    git(&top, &["init", "-q", "-b", "work"]);
    let inside = top.join("src");
    std::fs::create_dir(&inside).unwrap();

    let d = Daemon::start_with_path(bin.path());
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, &inside, common::STAND_IN);
    let reply = match c.query(Query::PullRequest { pane }).unwrap() {
        QueryReply::PullRequest(reply) => reply,
        other => panic!("{other:?}"),
    };

    assert_eq!(reply.problem, None);
    assert_eq!(reply.top.as_deref(), Some(top.as_path()));
    let pr = reply.pr.unwrap();
    assert_eq!(pr.number, 12);
    assert_eq!(pr.review, None);
    assert_eq!(pr.comments.len(), 2);
    let logged = std::fs::read_to_string(&log).unwrap();
    let lines: Vec<&str> = logged.lines().collect();
    assert_eq!(lines[0], top.to_str().unwrap());
    assert!(
        lines[1].starts_with("pr view --json number,title,url"),
        "{logged}"
    );
    assert_eq!(lines[2], top.to_str().unwrap());
    assert!(
        lines[3].starts_with("api graphql -F owner={owner} -F name={repo} -F number=12 -f query="),
        "{logged}"
    );
}

/// A slow question does not hold up the ones asked after it on the same
/// connection: with `gh` taking seconds, the model still comes at once.
#[test]
fn a_slow_query_does_not_hold_up_the_next() {
    let bin = tempfile::tempdir().unwrap();
    let gh = bin.path().join("gh");
    std::fs::write(&gh, "#!/bin/sh\nsleep 4\n").unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "work"]);

    let d = Daemon::start_with_path(bin.path());
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, repo.path(), common::STAND_IN);
    c.send(&termada_proto::ClientMsg::Query {
        id: termada_proto::CommandId::new(),
        query: Query::PullRequest { pane },
    });
    let asked = std::time::Instant::now();
    assert!(matches!(
        c.query(Query::Model),
        Ok(QueryReply::Model { .. })
    ));
    let waited = asked.elapsed();
    assert!(
        waited < std::time::Duration::from_secs(2),
        "the model waited {waited:?} behind gh"
    );
}

#[test]
fn gh_pr_create_shim_attaches_pr_only_to_the_pane_that_created_it() {
    let bin = tempfile::tempdir().unwrap();
    let gh = bin.path().join("gh");
    let script = r#"#!/bin/sh
if [ "$1" = "pr" ] && [ "$2" = "create" ]; then
  echo "https://github.com/acme/other/pull/77"
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "view" ] && [ "$3" = "https://github.com/acme/other/pull/77" ]; then
  cat <<'JSON'
{"number":77,"title":"Fix billing","url":"https://github.com/acme/other/pull/77","state":"OPEN","isDraft":false,"baseRefName":"main","headRefName":"fix/billing","reviewDecision":"","statusCheckRollup":[]}
JSON
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "view" ] && [ "$3" = "99" ]; then
  echo "https://github.com/acme/other/pull/99"
  exit 0
fi
exit 1
"#;
    std::fs::write(&gh, script).unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Two panes sharing the exact same non-git folder: `pane_a` creates a PR
    // in another repo via `gh pr create --fill`, while `pane_b` only views PR #99.
    let shared = tempfile::tempdir().unwrap();
    let d = Daemon::start_with_path(bin.path());
    let mut c = Client::ready(&d.sock());
    let pane_a = open(
        &mut c,
        shared.path(),
        &["/bin/sh", "-c", "gh pr create --fill; exec sleep 10"],
    );
    let pane_b = open(
        &mut c,
        shared.path(),
        &["/bin/sh", "-c", "gh pr view 99; exec sleep 10"],
    );

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(6);
    let mut found = None;
    while std::time::Instant::now() < deadline {
        if let Ok(QueryReply::Model { model, .. }) = c.query(Query::Model)
            && let Some(sa) = model.session_in(pane_a)
            && let Some(pr) = sa
                .prs
                .iter()
                .find(|p| p.url == "https://github.com/acme/other/pull/77" && p.state.is_some())
        {
            found = Some((
                pr.clone(),
                model
                    .session_in(pane_b)
                    .map(|sb| sb.prs.clone())
                    .unwrap_or_default(),
            ));
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    let (pr, sibling_prs) = found.expect("pane_a should track PR #77 via the gh shim");
    assert_eq!(pr.number, 77);
    assert_eq!(pr.title.as_deref(), Some("Fix billing"));
    assert_eq!(pr.state.as_deref(), Some("OPEN"));
    assert_eq!(pr.head.as_deref(), Some("fix/billing"));
    assert!(
        sibling_prs.is_empty(),
        "pane_b should never inherit pane_a's PR or attach a viewed PR: {sibling_prs:?}"
    );
}

#[test]
fn a_reported_create_tracks_the_worktree_pr_even_when_the_shell_filters_its_output() {
    use std::io::Write;
    use std::process::Stdio;

    let bin = tempfile::tempdir().unwrap();
    let gh = bin.path().join("gh");
    let earlier = jiff::Timestamp::from_millisecond(termada_proto::now_ms() - 90_000).unwrap();
    std::fs::write(bin.path().join("earlier"), earlier.to_string()).unwrap();
    std::fs::write(&gh, r#"#!/bin/sh
case "$1 $2" in
  'api user') echo dev ;;
  'pr view')
    test "$4" = --repo && test "$5" = acme/other || exit 1
    case "$3" in
      fix/billing) number=77; stamp=$(date -u +%Y-%m-%dT%H:%M:%SZ) ;;
      fix/earlier) number=78; stamp=$(cat "$(dirname "$0")/earlier") ;;
      *) exit 1 ;;
    esac
    printf '{"number":%s,"title":"Billing","url":"https://github.com/acme/other/pull/%s","state":"OPEN","isDraft":false,"baseRefName":"main","headRefName":"%s","author":{"login":"dev"},"createdAt":"%s","statusCheckRollup":[]}' "$number" "$number" "$3" "$stamp" ;;
  *) exit 1 ;;
esac
"#).unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "fix/billing"]);
    git(
        repo.path(),
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/other.git",
        ],
    );
    let shared = tempfile::tempdir().unwrap();
    let d = Daemon::start_with_path(bin.path());
    let mut c = Client::ready(&d.sock());
    let viewer = open(&mut c, shared.path(), common::STAND_IN);
    let creator = open(&mut c, shared.path(), common::STAND_IN);
    let second = open(&mut c, shared.path(), common::STAND_IN);
    let command = "gh pr create --base main --head fix/billing --fill 2>&1 | tail -3";
    let report = |pane: termada_proto::PaneId,
                  agent: &str,
                  cwd: &Path,
                  command: &str,
                  response: serde_json::Value| {
        let payload = serde_json::json!({
            "hook_event_name":"PostToolUse","tool_name":"Bash",
            "cwd":cwd,
            "tool_input":{"command":command},"tool_response":response
        });
        let mut hook = common::pane_cmd(
            &d.path().join("run/pane.sock"),
            &pane.to_string(),
            &["pane", "hook", agent],
        )
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
        hook.stdin
            .take()
            .unwrap()
            .write_all(payload.to_string().as_bytes())
            .unwrap();
        assert!(hook.wait().unwrap().success());
    };
    for skipped in [
        "gh pr view --head fix/billing",
        "false && gh pr create --head fix/billing --fill",
        "gh pr create --head fix/billing --dry-run=true",
        "gh pr create --head fix/billing --web=true",
        "gh pr create --head fix/billing --help=true",
        "gh pr create --head fix/earlier --fill",
    ] {
        report(
            viewer,
            "codex",
            repo.path(),
            skipped,
            serde_json::json!("filtered"),
        );
    }
    report(
        second,
        "codex",
        repo.path(),
        command,
        serde_json::json!("filtered"),
    );
    report(
        creator,
        "claude",
        shared.path(),
        &format!("cd '{}' && /opt/bin/{command}", repo.path().display()),
        serde_json::json!({"stdout":"done","interrupted":false}),
    );
    let model = c.wait_model(std::time::Duration::from_secs(5), |model| {
        [creator, second].iter().all(|pane| {
            model.session_in(*pane).is_some_and(|s| {
                s.prs
                    .iter()
                    .any(|p| p.number == 77 && p.state.as_deref() == Some("OPEN"))
            })
        })
    });
    let unexpected = &model.session_in(viewer).unwrap().prs;
    assert!(unexpected.is_empty(), "unexpected PRs: {unexpected:?}");
}

#[test]
fn both_reporting_panes_get_the_pr_after_a_temporary_lookup_failure() {
    let bin = tempfile::tempdir().unwrap();
    let gh = bin.path().join("gh");
    std::fs::write(&gh, r#"#!/bin/sh
case "$1 $2" in
  'pr create') echo https://github.com/acme/other/pull/77 ;;
  'pr view')
    if mkdir "$0.first" 2>/dev/null; then
      sleep 1
      echo 'gh: Service Unavailable (HTTP 503)' >&2
      exit 1
    fi
    echo '{"number":77,"title":"Billing","url":"https://github.com/acme/other/pull/77","state":"OPEN","isDraft":false,"baseRefName":"main","headRefName":"fix/billing"}' ;;
  *) exit 1 ;;
esac
"#).unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let shared = tempfile::tempdir().unwrap();
    let d = Daemon::start_with_path(bin.path());
    let mut c = Client::ready(&d.sock());
    let report = &["/bin/sh", "-c", "gh pr create --fill; exec sleep 15"];
    let a = open(&mut c, shared.path(), report);
    let b = open(&mut c, shared.path(), report);
    c.wait_model(std::time::Duration::from_secs(7), |model| {
        [a, b].iter().all(|id| {
            model
                .session_in(*id)
                .is_some_and(|s| s.prs.len() == 1 && s.prs[0].number == 77)
        })
    });
}
