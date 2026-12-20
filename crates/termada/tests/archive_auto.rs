//! Archiving on its own: an agent session idle for its rule's days, or
//! whose pull request merged, is archived by the sweep at startup; busy
//! sessions, plain shells, and a daemon without a saved archive key are
//! left alone.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use common::archive::{Agent, WAIT, archived, codex_session, rule_config, save_key, shell};
use common::{Client, Daemon};
use termada_fake_s3::FakeS3;
use termada_proto::Command;

fn rule(d: &Daemon, lines: &str) {
    std::fs::write(d.path().join("config.toml"), format!("[archive]\n{lines}")).unwrap();
}

/// Stops the daemon hard and starts it again, which runs the sweep.
fn restart(d: &mut Daemon, c: Client) -> Client {
    drop(c);
    d.kill9();
    d.restart();
    Client::ready(&d.sock())
}

#[test]
fn an_idle_session_is_archived_after_its_days() {
    let mut d = Daemon::start();
    rule(&d, "auto_archive_days = 0\n");
    let mut c = Client::ready(&d.sock());
    let agent = Agent::start(&d, &mut c);
    save_key(&mut c);

    let mut c = restart(&mut d, c);

    let session = agent.session;
    c.wait_model(WAIT, |m| m.archived.contains_key(&session));
}

#[test]
fn a_merged_pull_request_archives_its_session() {
    let bin = tempfile::tempdir().unwrap();
    let mut d = Daemon::start_with_path(bin.path());
    rule(&d, "auto_archive_merged = true\n");
    let mut c = Client::ready(&d.sock());
    let agent = Agent::start(&d, &mut c);
    let repo = agent.dir.path().join("project");
    merged_gh(bin.path(), &repo);
    save_key(&mut c);

    let mut c = restart(&mut d, c);

    let session = agent.session;
    c.wait_model(WAIT, |m| m.archived.contains_key(&session));
}

/// Reports a merge of the current commit in the project's origin.
fn merged_gh(bin: &std::path::Path, repo: &std::path::Path) {
    common::git(
        repo,
        &["remote", "add", "origin", "https://github.com/acme/app.git"],
    );
    let head = common::git(repo, &["rev-parse", "HEAD"]);
    let head = head.trim();
    let gh = bin.join("gh");
    std::fs::write(
        &gh,
        format!(
            r#"#!/bin/sh
test "$1 $2" = "pr view" || exit 1
echo '{{"number":1,"state":"MERGED","headRefOid":"{head}","headRefName":"main","headRepository":{{"nameWithOwner":"acme/app"}}}}'
"#
        ),
    )
    .unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Regression: a session was archived when its branch's pull request had
/// merged even though work went on on that branch after the merge.
#[test]
fn work_after_the_merge_keeps_the_session() {
    let bin = tempfile::tempdir().unwrap();
    let mut d = Daemon::start_with_path(bin.path());
    rule(&d, "auto_archive_merged = true\n");
    let mut c = Client::ready(&d.sock());
    let agent = Agent::start(&d, &mut c);
    let repo = agent.dir.path().join("project");
    merged_gh(bin.path(), &repo);
    common::git(
        &repo,
        &["commit", "-q", "--allow-empty", "-m", "after the merge"],
    );
    save_key(&mut c);

    let mut c = restart(&mut d, c);

    std::thread::sleep(Duration::from_secs(2));
    assert!(archived(&mut c).is_empty());
}

#[test]
fn auto_archive_skips_busy_and_unready_sessions() {
    let mut d = Daemon::start();
    rule(&d, "auto_archive_days = 0\n");
    let mut c = Client::ready(&d.sock());
    let busy = Agent::start(&d, &mut c);
    busy.prompt(&d, &mut c);
    let (_shell_dir, _pane, plain) = shell(&d, &mut c);
    let dir = tempfile::tempdir().unwrap();
    let (_, idle, _) = codex_session(&d, &mut c, dir.path(), "idle-1", "{}");

    // Without a saved archive key nothing is archived.
    let mut c = restart(&mut d, c);
    std::thread::sleep(Duration::from_secs(1));
    assert!(archived(&mut c).is_empty());

    save_key(&mut c);
    let mut c = restart(&mut d, c);
    c.wait_model(WAIT, |m| m.archived.contains_key(&idle));
    let model = c.snapshot().1;
    assert!(!model.archived.contains_key(&busy.session));
    assert!(!model.archived.contains_key(&plain));
}

#[test]
fn a_checked_upload_does_not_ask_gh() {
    let bin = tempfile::tempdir().unwrap();
    let log = bin.path().join("gh.log");
    let gh = bin.path().join("gh");
    std::fs::write(
        &gh,
        format!(
            "#!/bin/sh\necho \"$@\" >> '{}'\necho '{{\"state\":\"OPEN\"}}'\n",
            log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let s3 = FakeS3::start("archive");
    let d = Daemon::start_with_path(bin.path());
    rule_config(d.path(), &[("box", &s3)], "auto_archive_merged = true\n");
    let mut c = Client::ready(&d.sock());
    let _agent = Agent::start(&d, &mut c);
    let (_dir, _pane, session) = shell(&d, &mut c);
    save_key(&mut c);

    c.command(Command::SessionArchive { session }).unwrap();
    c.wait_model(WAIT, |m| {
        m.archived
            .get(&session)
            .is_some_and(|a| a.uploads["box"].verified_ms.is_some())
    });
    std::thread::sleep(Duration::from_millis(500));

    assert!(
        !log.exists(),
        "gh ran: {}",
        std::fs::read_to_string(&log).unwrap_or_default()
    );
}
