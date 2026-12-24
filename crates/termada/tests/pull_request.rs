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

#[test]
fn a_cancelled_job_does_not_take_focus_from_a_failed_step() {
    use termada_proto::PrCheckState;
    use termada_proto::checks::{LogRequest, Target};

    let bin = tempfile::tempdir().unwrap();
    let gh = bin.path().join("gh");
    std::fs::write(
        &gh,
        r#"#!/bin/sh
test "$1 $2" = "run view" || exit 1
cat <<'JSON'
{"databaseId":7,"status":"completed","jobs":[
  {"databaseId":11,"name":"docs","status":"completed","conclusion":"cancelled",
   "steps":[{"number":1,"name":"build","status":"completed","conclusion":"cancelled"}]},
  {"databaseId":12,"name":"test","status":"completed","conclusion":"failure",
   "steps":[{"number":1,"name":"test","status":"completed","conclusion":"failure"}]}
]}
JSON
"#,
    )
    .unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let d = Daemon::start_with_path(bin.path());
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), common::STAND_IN);
    let reply = c
        .query(Query::PrChecks {
            pane,
            target: Target {
                url: "https://github.com/example/app/pull/2".into(),
                run: 7,
                job: 11,
            },
            step: LogRequest::FirstFailure,
        })
        .unwrap();
    let QueryReply::PrChecks(run) = reply else {
        panic!("{reply:?}")
    };
    assert_eq!(run.focus, Some((12, 1)));
    assert_eq!(run.jobs[0].state, PrCheckState::Skipped);
    assert_eq!(run.jobs[0].steps[0].state, PrCheckState::Skipped);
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
fn sessions_pick_up_created_prs_before_the_turn_ends_even_when_a_hook_or_url_is_missing() {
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
    if test "$3" = https://github.com/acme/other/pull/79; then
      if mkdir "$0.first" 2>/dev/null || mkdir "$0.second" 2>/dev/null; then
        echo 'HTTP 503' >&2
        exit 1
      fi
      set -- pr view fix/payment
    elif test "${3%?}" = https://github.com/acme/other/pull/8; then
      set -- pr view "fix/${3##*/}"
    elif test "$3" = https://github.com/acme/other/pull/77; then
      set -- pr view fix/billing
    else
      test "$4" = --repo && test "$5" = acme/other || exit 1
    fi
    case "$3" in
      fix/8[1-4]) number=${3##*/}; stamp=$(date -u +%Y-%m-%dT%H:%M:%SZ) ;;
      fix/payment) number=79; stamp=$(date -u +%Y-%m-%dT%H:%M:%SZ) ;;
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
    let send = |pane: termada_proto::PaneId, agent: &str, payload: serde_json::Value| {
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
        send(pane, agent, payload);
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
        &format!("cd . && {command}"),
        serde_json::json!("filtered"),
    );
    report(
        creator,
        "claude",
        shared.path(),
        &format!("cd '{}' && /opt/bin/{command}", repo.path().display()),
        serde_json::json!({"stdout":"done","interrupted":false}),
    );
    let chained = open(&mut c, shared.path(), common::STAND_IN);
    let recorded = open(&mut c, shared.path(), common::STAND_IN);
    let filtered = open(&mut c, shared.path(), common::STAND_IN);
    let push = "cd /home/me/work && git push -u origin fix/billing && gh pr create -R acme/other --draft --fill";
    let output = "branch pushed\nhttps://github.com/acme/other/pull/77\n";
    report(
        chained,
        "codex",
        shared.path(),
        push,
        serde_json::json!(output),
    );
    for command in [
        "echo 'gh pr create'",
        "false && gh pr create --head fix/billing >result; head result",
        "gh pr create || gh pr view --json url --jq .url",
        "gh pr view --json url --jq .url; gh pr create --fill >receipt",
        "gh pr view --json url --jq .url && gh pr create --fill | tail -0",
        "gh pr view --json url --jq .url; gh pr create --fill >receipt; echo done",
        "gh pr view --json url --jq .url; gh pr create --fill | head -1",
        "gh pr view --json url >lookup; cat lookup; gh pr create --fill | head -1",
        "gh pr create --fill | cat <another",
        "gh pr create --fill | cat <<< \"$other\"",
        "gh pr create | cat another",
        "gh pr create --title Other",
        "gh pr create --title Other; gh pr view --json url --jq .url",
    ] {
        report(
            viewer,
            "codex",
            shared.path(),
            command,
            serde_json::json!(output),
        );
    }
    report(
        filtered,
        "claude",
        shared.path(),
        &format!("{push} --head fix/billing | tail -1"),
        serde_json::json!({"stdout":"done","interrupted":false}),
    );
    let nested = open(&mut c, shared.path(), common::STAND_IN);
    let published = open(&mut c, shared.path(), common::STAND_IN);
    let redirected = open(&mut c, shared.path(), common::STAND_IN);
    let unrelated = open(&mut c, shared.path(), common::STAND_IN);
    let guarded = open(&mut c, shared.path(), common::STAND_IN);
    let continued = open(&mut c, shared.path(), common::STAND_IN);
    let publish = r#"set -e; cd /home/me && test -f notes.md && runner release:open --title="Billing" --body-file=notes.md >result 2>&1 || { tail -4 result | cut -c1-99; exit 1; }; tail -4 result | cut -c1-99; gh pr list --json number"#;
    let redirect = format!(
        "cd '{}' && gh pr create --head fix/billing >result 2>&1; head result",
        shared.path().display()
    );
    let batch = open(&mut c, shared.path(), common::STAND_IN);
    let mixed = open(&mut c, shared.path(), common::STAND_IN);
    let urls = (81..=84)
        .map(|n| format!("https://github.com/acme/other/pull/{n}\n"))
        .collect::<String>();
    let script = r#"set -e
for row in '81 main' '82 main' '83 main' '84 main'; do
  set -- ${=row}
  (cd "work-$1"
   export REV=$(git rev-parse HEAD)
   python3 - <<'END'
pass
END
   if grep -q private notes; then exit 1; fi
   gh pr create -R acme/other --head "fix/$1" --base "$2" --title "$(git log -1 --format=%s)" --body-file notes)
done"#;
    let reads = script.replace(
        "export REV=$(git rev-parse HEAD)",
        "gh pr view --json url --jq .url",
    );
    let receipt = "Opened release review PR: https://github.com/acme/other/pull/77\n";
    for (pane, turn, script, result) in [
        (batch, "batch", script, urls.as_str()),
        (mixed, "mixed", reads.as_str(), urls.as_str()),
        (
            recorded,
            "recorded",
            "gh pr view --json url >lookup; gh pr create --fill | head -n 1",
            "https://github.com/acme/other/pull/77\n",
        ),
        (
            nested,
            "nested",
            "export MODE=test; cd /home/me && (set -e; gh pr create --base main --head fix/billing --title Billing --body-file - <<'END'\nDetails\nEND\n)",
            output,
        ),
        (published, "published", publish, receipt),
        (
            guarded,
            "guarded",
            "gh -R acme/other pr create --head fix/billing >result && cat result",
            output,
        ),
        (redirected, "redirected", redirect.as_str(), output),
        (
            continued,
            "continued",
            "cd /home/me && /opt/bin/gh pr create -R acme/other --head fix/billing --title Billing --body-file notes 2>/dev/null; sleep 5; /opt/bin/gh pr view fix/billing --json url,state 2>/dev/null",
            "https://github.com/acme/other/pull/77\nhttps://github.com/acme/other/pull/77 OPEN\n",
        ),
        (
            unrelated,
            "unrelated",
            "runner publish --title=Other --body-file=notes.md",
            receipt,
        ),
    ] {
        let log = shared.path().join(format!("{turn}.jsonl"));
        std::fs::write(&log, "").unwrap();
        send(
            pane,
            "codex",
            serde_json::json!({
                "hook_event_name":"UserPromptSubmit", "session_id":turn, "turn_id":turn,
                "transcript_path":log, "cwd":shared.path(), "prompt":"publish"
            }),
        );
        let event = serde_json::json!({"type":"event_msg","payload":{
            "type":"item_completed", "turn_id":turn, "completed_at_ms":termada_proto::now_ms(),
            "item":{"type":"CommandExecution","status":"completed","exit_code":0,
                    "command":["sh","-lc",script],"aggregated_output":result}
        }});
        // A different command can finish in the same millisecond.
        let mut events = String::new();
        if pane == published {
            let other = event.to_string().replace("Billing", "Other");
            events.push_str(&other);
            events.push('\n');
        }
        events.push_str(&format!("{event}\n"));
        std::fs::write(&log, events).unwrap();
    }
    let model = c.wait_model(std::time::Duration::from_secs(5), |model| {
        model.session_in(batch).is_some_and(|s| s.prs.len() == 4)
            && [
                creator, second, chained, recorded, filtered, nested, published, redirected,
                guarded, continued,
            ]
            .iter()
            .all(|pane| {
                model.session_in(*pane).is_some_and(|s| {
                    s.prs
                        .iter()
                        .any(|p| p.number == 77 && p.state.as_deref() == Some("OPEN"))
                })
            })
    });
    for pane in [recorded, nested, published, redirected] {
        assert!(
            model
                .open_turn(model.session_in(pane).unwrap().id)
                .is_some()
        );
    }
    assert!(model.session_in(mixed).unwrap().prs.is_empty());
    assert!(model.session_in(unrelated).unwrap().prs.is_empty());
    let unexpected = &model.session_in(viewer).unwrap().prs;
    assert!(unexpected.is_empty(), "unexpected PRs: {unexpected:?}");

    // A transient outage can outlast the first retry.
    report(
        creator,
        "codex",
        shared.path(),
        "gh pr create --head fix/payment; echo done",
        serde_json::json!("https://github.com/acme/other/pull/79\ndone"),
    );
    c.wait_model(std::time::Duration::from_secs(8), |model| {
        model
            .session_in(creator)
            .unwrap()
            .prs
            .iter()
            .any(|pr| pr.number == 79)
    });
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

#[test]
fn branch_prs_follow_one_checkout_even_when_repositories_share_a_branch_name() {
    use termada_proto::{Command, PaneStatus, TrackedPr};

    let bin = tempfile::tempdir().unwrap();
    let gh = bin.path().join("gh");
    std::fs::write(&gh, r#"#!/bin/sh
branch=$(git symbolic-ref --short HEAD) || exit 1
case "$1 $2 $3" in
  'api graphql '*) echo '{}'; exit 0 ;;
  'pr view --json') number=13; source=acme/app ;;
  'pr list --head')
    echo '[{"number":13,"headRefName":"work","headRepository":{"nameWithOwner":"acme/app"}},{"number":12,"headRefName":"work","headRepository":{"nameWithOwner":"Fork/App"}}]'
    exit 0 ;;
  'pr view 12') number=12; source=Fork/App ;;
  *) exit 1 ;;
esac
printf '{"number":%s,"title":"Review","url":"https://github.com/acme/app/pull/%s","state":"OPEN","isDraft":false,"baseRefName":"main","headRefName":"%s","headRepository":{"nameWithOwner":"%s"}}' "$number" "$number" "$branch" "$source"
"#).unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let project = tempfile::tempdir().unwrap();
    let root = project.path().join("app");
    let alias = project.path().join("alias");
    let linked = root.join("work");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::os::unix::fs::symlink(root.join("src"), &alias).unwrap();
    git(&root, &["init", "-q", "-b", "shared"]);
    git(&root, &["commit", "--allow-empty", "-qm", "start"]);
    git(&root, &["worktree", "add", "-q", "work"]);

    let d = Daemon::start_with_path(bin.path());
    let mut c = Client::ready(&d.sock());
    let first = open(&mut c, &root, common::STAND_IN);
    let second = open(&mut c, &alias, common::STAND_IN);
    let sole = open(&mut c, &linked, common::STAND_IN);
    c.wait_model(std::time::Duration::from_secs(5), |m| {
        [first, second, sole]
            .iter()
            .all(|id| matches!(m.panes[id].status, PaneStatus::Running { .. }))
    });
    let mut other = TrackedPr::from_url("https://github.com/shop/app/pull/88", 0).unwrap();
    other.state = Some("OPEN".into());
    other.head = Some("work".into());
    c.command(Command::SessionReportPr {
        pane: sole,
        pr: other,
    })
    .unwrap();
    git(
        &root,
        &["remote", "add", "origin", "git@github.com:acme/app.git"],
    );
    git(
        &root,
        &["remote", "add", "publish", "git@github.com:fork/app.git"],
    );
    git(&root, &["config", "branch.work.pushRemote", "publish"]);
    // The card reads the branch even for a chat that merely shares the checkout.
    let QueryReply::PullRequest(reply) = c.query(Query::PullRequest { pane: first }).unwrap()
    else {
        panic!("expected a branch preview")
    };
    assert_eq!(reply.pr.unwrap().number, 13);
    c.command(Command::PaneGit {
        found: vec![
            (first, Some("shared".into())),
            (second, Some("shared".into())),
            (sole, Some("work".into())),
        ],
    })
    .unwrap();
    let model = c.wait_model(std::time::Duration::from_secs(5), |m| {
        m.session_in(sole).unwrap().prs.len() >= 2
    });
    let prs = |pane| &model.session_in(pane).unwrap().prs;
    let found = prs(sole).iter().find(|pr| pr.repo == "acme/app").unwrap();
    assert_eq!(found.head.as_deref(), Some("work"));
    assert_eq!(found.number, 12, "the branch pushes to the fork");
    assert_eq!(
        (prs(first).len(), prs(second).len(), prs(sole).len()),
        (0, 0, 2),
        "the ambiguous checkout must remain unlinked"
    );
}

#[test]
fn a_checkpoint_for_an_earlier_turn_does_not_claim_its_branch() {
    use serde_json::json;
    use std::time::Duration;

    let mut agent = common::agent::Agent::start("");
    let bin = tempfile::tempdir().unwrap();
    let gh = bin.path().join("gh");
    std::fs::write(&gh, r#"#!/bin/sh
test "$1 $2" = 'pr view' || exit 1
branch=$(git symbolic-ref --short HEAD) || exit 1
case "$branch" in first) n=21 ;; next) n=22 ;; *) exit 1 ;; esac
printf '{"number":%s,"title":"Review","url":"https://github.com/acme/extra/pull/%s","state":"OPEN","isDraft":false,"baseRefName":"main","headRefName":"%s","headRepository":{"nameWithOwner":"acme/extra"}}' "$n" "$n" "$branch"
"#).unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:/usr/bin:/bin", bin.path().display());
    agent.d.restart_with_env(&[("PATH", &path)]);
    agent.c = Client::ready(&agent.d.sock());
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().canonicalize().unwrap();
    git(&repo, &["init", "-q", "-b", "first"]);
    git(&repo, &["commit", "--allow-empty", "-qm", "start"]);
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/extra.git",
        ],
    );
    let file = repo.join("one.txt");
    let edit = json!({"tool_name":"Write","tool_input":{"file_path":file}});
    agent.hook(
        "UserPromptSubmit",
        json!({"prompt":"edit the second checkout"}),
    );
    agent.hook("PreToolUse", edit.clone());
    std::fs::write(&file, "one").unwrap();
    agent.hook("PostToolUse", edit);
    agent.hook("Stop", json!({"last_assistant_message":"done"}));
    let session = agent.session;
    let has_pr = |m: &termada_proto::Model, number| {
        m.sessions[&session].prs.iter().any(|p| p.number == number)
    };
    let wait = Duration::from_secs(5);
    agent.c.wait_model(wait, |m| {
        has_pr(m, 21)
            && m.turns_of(session)
                .first()
                .is_some_and(|t| t.changed() == Some(1))
    });

    git(&repo, &["checkout", "-qb", "next"]);
    let second = agent.turn(|_| {}, &[]);
    agent.c.drain(Duration::from_millis(500));
    let model = agent.c.snapshot().1;
    assert!(
        model.turns[&second].place(&repo).is_some(),
        "review keeps the checkpoint"
    );
    assert!(
        !has_pr(&model, 22),
        "this turn did nothing in that checkout"
    );
}
