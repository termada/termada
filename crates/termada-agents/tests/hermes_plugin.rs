//! The Hermes plugin's turn hooks, run in Python against a stand-in
//! `termada` that logs the reports it gets.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

/// One user turn, with Hermes's background review (a fork in its own
/// thread that shares the session) and a subagent (its own session)
/// calling the same hooks before the turn ends. Compression gave the
/// session a new ID mid-turn, so the turn ends under that one.
const DRIVER: &str = r#"
import importlib.util, sys, threading
spec = importlib.util.spec_from_file_location("plugin", sys.argv[1])
p = importlib.util.module_from_spec(spec)
spec.loader.exec_module(p)
p._turn_started(platform="cli", session_id="s", user_message="fix it")
def review():
    p._turn_started(platform="cli", session_id="s", user_message="Review the conversation above")
    p._turn_ended(platform="cli", session_id="s", assistant_response="saved")
t = threading.Thread(target=review, name="bg-review")
t.start()
t.join()
p._turn_ended(platform="subagent", session_id="child", assistant_response="sub done")
p._turn_ended(platform="cli", session_id="s2", assistant_response="done")
"#;

#[test]
fn a_review_fork_or_subagent_leaves_the_user_turn_alone() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("reports.log");
    let bin = dir.path().join("termada");
    // Log the subcommand and what follows `--source <s> --seq <n>`.
    let stand_in = format!(
        "#!/bin/sh\ns=$2; shift 6; printf '%s %s\\n' \"$s\" \"$*\" >> '{}'\n",
        log.display()
    );
    fs::write(&bin, stand_in).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let plugin = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/integrations/hermes/__init__.py"
    );
    let status = Command::new("python3")
        .args(["-I", "-B", "-c", DRIVER, plugin])
        .env("TERMADA_ENV", "1")
        .env("TERMADA_PANE_ID", "pane_1")
        .env("TERMADA_BIN_PATH", &bin)
        .status()
        .unwrap();
    assert!(status.success());
    let reports = fs::read_to_string(&log).unwrap();
    let turns: Vec<&str> = reports
        .lines()
        .filter(|line| line.starts_with("report-turn"))
        .collect();
    assert_eq!(
        turns,
        [
            "report-turn --phase start --agent-session-id s --prompt=fix it",
            "report-turn --phase end --agent-session-id s --summary=done",
        ],
        "{reports}"
    );
}
