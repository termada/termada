//! The scripting commands, through the real binary and a real daemon.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::io::Write;
use std::path::Path;
use std::process::Command as Process;
use std::time::{Duration, Instant};

use common::{BIN, Client, Daemon, ok, pane_cmd, termada};
use serde_json::Value;
use termada_proto::{ClientKind, ServerMsg, Steer};

fn json(home: &Path, args: &[&str]) -> Value {
    serde_json::from_str(&ok(termada(home, args))).unwrap()
}

/// Polls `pane read` until `pred` holds.
fn read_until(home: &Path, args: &[&str], pred: impl Fn(&str) -> bool) -> String {
    let start = Instant::now();
    loop {
        let text = ok(termada(home, args));
        if pred(&text) {
            return text;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "screen:\n{text}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn cli_json_lists_workspaces_and_panes() {
    let d = Daemon::start();
    let home = d.path();
    let cwd = tempfile::tempdir().unwrap();
    // Resolved, as the daemon keeps it: macOS's temporary folder is a link.
    let cwd_path = cwd.path().canonicalize().unwrap();
    let cwd_text = cwd_path.to_str().unwrap();
    let made = json(
        home,
        &[
            "workspace",
            "new",
            "--label",
            "alpha",
            "--cwd",
            cwd_text,
            "--json",
        ],
    );
    let workspace = made["workspace"].as_str().unwrap().to_owned();
    let pane = made["pane"].as_str().unwrap().to_owned();

    let list = json(home, &["workspace", "list", "--json"]);
    let ws = list
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["id"] == workspace.as_str())
        .unwrap();
    assert_eq!(ws["label"], "alpha");
    assert_eq!(ws["cwd"], cwd_text);
    assert_eq!(ws["panes"][0], pane.as_str());

    let panes = json(home, &["pane", "list", "--json"]);
    let p = panes
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == pane.as_str())
        .unwrap();
    assert_eq!(p["workspace"], workspace.as_str());
    assert_eq!(p["cwd"], cwd_text);
    assert_eq!(p["needs_you"], false);

    // The plain listings name the same things.
    assert!(ok(termada(home, &["workspace", "list"])).contains("alpha"));
    assert!(ok(termada(home, &["pane", "list"])).contains(&pane));
}

#[test]
fn pane_read_returns_screen_text() {
    let d = Daemon::start();
    let home = d.path();
    let made = json(home, &["workspace", "new", "--json"]);
    let pane = made["pane"].as_str().unwrap().to_owned();

    // Typed text and keys reach the shell; the output shows in `pane read`.
    ok(termada(
        home,
        &["pane", "send-text", &pane, "printf 'mark%s\\n' er", "--now"],
    ));
    ok(termada(home, &["pane", "send-keys", &pane, "Enter"]));
    // dash prints its prompt after the echoed command, so output can
    // follow `$ `.
    read_until(home, &["pane", "read", &pane], |t| {
        t.lines().any(|l| matches!(l.trim(), "marker" | "$ marker"))
    });

    // History above the screen comes back with --lines.
    ok(termada(
        home,
        &["pane", "send-text", &pane, "seq 1 200\n", "--now"],
    ));
    let screen = read_until(home, &["pane", "read", &pane], |t| {
        t.lines().any(|l| l.trim() == "200")
    });
    assert!(!screen.lines().any(|l| l.trim() == "100"), "{screen}");
    let history = ok(termada(home, &["pane", "read", &pane, "--lines", "150"]));
    assert!(history.lines().any(|l| l.trim() == "100"), "{history}");
    assert!(history.lines().count() <= 150, "{history}");

    // Asking for a pane that does not exist says how to find one.
    let missing = termada(home, &["pane", "read", "pane_01M00000000000000000000000"]);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("pane list"));
}

#[test]
fn doctor_reports_the_daemon() {
    let d = Daemon::start();
    let report = json(d.path(), &["doctor", "--json"]);
    assert_eq!(report["daemon"]["running"], true);
    assert_eq!(report["sockets"]["daemon"]["mode"], "600");
    assert_eq!(report["sockets"]["pane"]["mode"], "600");
    assert!(report["agents"].is_array());
    let secrets = report["secrets"].as_str().unwrap();
    assert!(secrets.contains("secrets.toml"), "{secrets}");
    let plain = ok(termada(d.path(), &["doctor"]));
    assert!(plain.lines().any(|l| l.starts_with("secrets")), "{plain}");
}

#[test]
fn doctor_fails_when_it_finds_something_to_fix() {
    use std::os::unix::fs::PermissionsExt;
    let d = Daemon::start();
    let sock = json(d.path(), &["doctor", "--json"])["sockets"]["daemon"]["path"]
        .as_str()
        .unwrap()
        .to_owned();
    std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o666)).unwrap();
    let out = termada(d.path(), &["doctor"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("should be 600"),
        "{out:?}"
    );
}

#[test]
fn connections_to_two_settings_files_are_both_removed_cleanly() {
    let home = common::home();
    let home = home.path();
    // Neither file exists, so disconnect must delete each one connect created.
    let first = home.join("first/settings.json");
    let second = home.join("second/settings.json");
    for settings in [&first, &second] {
        let path = settings.to_str().unwrap();
        ok(termada(home, &["connect", "claude", "--settings", path]));
        assert!(settings.exists());
    }
    for settings in [&first, &second] {
        let path = settings.to_str().unwrap();
        ok(termada(home, &["disconnect", "claude", "--settings", path]));
        assert!(!settings.exists(), "{} was left behind", settings.display());
    }
}

#[test]
fn sockets_stay_out_of_the_login_session_folder() {
    // systemd deletes $XDG_RUNTIME_DIR at the last logout, while keepers
    // keep running; their sockets must outlive it.
    let home = common::home();
    let home = home.path();
    let out = Process::new(BIN)
        .args(["doctor", "--json"])
        .env_clear()
        .env("HOME", home)
        .env("XDG_RUNTIME_DIR", home.join("session"))
        .output()
        .unwrap();
    let report: Value = serde_json::from_str(&ok(out)).unwrap();
    let sock = report["sockets"]["daemon"]["path"].as_str().unwrap();
    assert_eq!(
        Path::new(sock),
        home.join(".local/state/termada/run/daemon.sock")
    );
}

#[test]
fn pane_move_from_the_cli() {
    let d = Daemon::start();
    let home = d.path();
    let made = json(home, &["workspace", "new", "--json"]);
    let (ws, pane) = (
        made["workspace"].as_str().unwrap(),
        made["pane"].as_str().unwrap(),
    );
    let other = json(home, &["workspace", "new", "--label", "other", "--json"]);
    let target = format!("workspace:{}", other["workspace"].as_str().unwrap());
    ok(termada(home, &["pane", "move", pane, "--to", &target]));
    let panes = json(home, &["pane", "list", "--json"]);
    let p = panes
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == pane)
        .unwrap();
    assert_eq!(p["workspace"], other["workspace"]);
    let list = json(home, &["workspace", "list", "--json"]);
    assert!(
        !list.as_array().unwrap().iter().any(|w| w["id"] == ws),
        "the emptied workspace closed: {list}"
    );
    let bad = termada(home, &["pane", "move", pane, "--to", "sideways"]);
    assert!(!bad.status.success());
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("new-tab"),
        "lists the choices"
    );
}

#[test]
fn pin_and_snooze_from_the_cli() {
    let d = Daemon::start();
    let home = d.path();
    let made = json(home, &["workspace", "new", "--json"]);
    let pane = made["pane"].as_str().unwrap();
    let row = |home: &Path| {
        json(home, &["pane", "list", "--json"])
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == pane)
            .unwrap()
            .clone()
    };
    ok(termada(home, &["pane", "pin", pane]));
    ok(termada(home, &["pane", "snooze", pane, "--for", "1h"]));
    let r = row(home);
    assert_eq!(
        (r["pinned"].clone(), r["snoozed"].clone()),
        (true.into(), true.into())
    );
    ok(termada(home, &["pane", "pin", pane, "--off"]));
    ok(termada(home, &["pane", "snooze", pane, "--for", "off"]));
    let r = row(home);
    assert_eq!(
        (r["pinned"].clone(), r["snoozed"].clone()),
        (false.into(), false.into())
    );
    let bad = termada(home, &["pane", "snooze", pane, "--for", "soon"]);
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("until-needed"));
}

/// Opens a request in `pane` through the integration command.
fn report_request(home: &Path, pane: &str, args: &[&str]) {
    let args: Vec<&str> = ["pane", "request"]
        .into_iter()
        .chain(args.iter().copied())
        .collect();
    let out = pane_cmd(&home.join("run/pane.sock"), pane, &args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

/// The open requests as `request list --json` prints them, once there are
/// `n`.
fn requests(home: &Path, n: usize) -> Vec<Value> {
    let start = Instant::now();
    loop {
        let list = json(home, &["request", "list", "--json"]);
        let list = list.as_array().unwrap().clone();
        if list.len() == n {
            return list;
        }
        assert!(start.elapsed() < Duration::from_secs(3), "{list:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn request_list_and_answer() {
    let d = Daemon::start();
    let home = d.path();
    let made = json(home, &["workspace", "new", "--json"]);
    let pane = made["pane"].as_str().unwrap();
    report_request(
        home,
        pane,
        &[
            "--kind",
            "permission",
            "--title",
            "Bash: date",
            "--tool",
            "Bash",
        ],
    );
    let list = requests(home, 1);
    assert_eq!(list[0]["title"], "Bash: date");
    assert_eq!(list[0]["status"], "Pending");
    let id = list[0]["id"].as_str().unwrap();
    let prefix = &id[..12];
    let shown = ok(termada(home, &["request", "list"]));
    assert!(shown.contains("Bash: date"), "{shown}");
    let answered = ok(termada(home, &["request", "answer", prefix, "--allow"]));
    assert_eq!(answered.trim(), "answered");
    let again = termada(home, &["request", "answer", prefix, "--allow"]);
    assert!(!again.status.success());
    assert!(
        String::from_utf8_lossy(&again.stderr).contains("already resolved (answered) from cli"),
        "{again:?}"
    );
    requests(home, 0);
    let all = json(home, &["request", "list", "--all", "--json"]);
    assert_eq!(all[0]["status"], "Answered");
}

#[test]
fn answer_question_by_label() {
    let d = Daemon::start();
    let home = d.path();
    let made = json(home, &["workspace", "new", "--json"]);
    let pane = made["pane"].as_str().unwrap();
    let questions = r#"[{"id":"fruit","header":"Fruit","text":"Which fruit?","options":[{"label":"Apple","description":null},{"label":"Pear","description":null}],"multi_select":false,"free_text":false}]"#;
    report_request(
        home,
        pane,
        &[
            "--kind",
            "question",
            "--title",
            "Which fruit?",
            "--questions",
            questions,
        ],
    );
    let id = requests(home, 1)[0]["id"].as_str().unwrap().to_owned();
    let shown = ok(termada(home, &["request", "show", &id]));
    assert!(
        shown.contains("1. Apple") && shown.contains("2. Pear"),
        "{shown}"
    );
    let bad = termada(home, &["request", "answer", &id, "--choose", "fruit=Plum"]);
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("Plum"),
        "{bad:?}"
    );
    ok(termada(
        home,
        &["request", "answer", &id, "--choose", "fruit=Pear"],
    ));
    let all = json(home, &["request", "list", "--all", "--json"]);
    assert_eq!(
        all[0]["resolution"]["answer"],
        serde_json::json!({ "Answers": [{ "id": "fruit", "chosen": ["Pear"], "text": null }] })
    );
}

#[test]
fn run_types_a_command() {
    let d = Daemon::start();
    let home = d.path();
    let made = json(home, &["workspace", "new", "--json"]);
    let pane = made["pane"].as_str().unwrap().to_owned();

    ok(termada(home, &["pane", "run", &pane, "echo", "ran-ok"]));
    // The typed command line holds the text too; only the output is alone
    // on its line, or after the prompt in a shell such as dash.
    let found = json(
        home,
        &[
            "pane",
            "wait-output",
            &pane,
            "--regex",
            "^(\\$ )?ran-ok$",
            "--timeout",
            "5000",
            "--json",
        ],
    );
    assert_eq!(found["pane"], pane.as_str());
    let text = found["text"].as_str().unwrap();
    assert!(text.ends_with("ran-ok"), "{text}");
}

/// A program reading raw keys gets the byte the Enter key sends.
#[test]
fn run_submits_with_the_enter_key() {
    let d = Daemon::start();
    let home = d.path();
    let made = json(home, &["workspace", "new", "--json"]);
    let pane = made["pane"].as_str().unwrap().to_owned();
    let wait = |regex: &str| {
        ok(termada(
            home,
            &[
                "pane",
                "wait-output",
                &pane,
                "--regex",
                regex,
                "--timeout",
                "5000",
            ],
        ))
    };

    ok(termada(
        home,
        &[
            "pane",
            "run",
            &pane,
            "stty -icanon -icrnl -echo min 1; echo raw-ready; head -c 3 | od -An -c",
        ],
    ));
    wait("^(\\$ )?raw-ready$");
    ok(termada(home, &["pane", "run", &pane, "ab"]));
    wait("a +b +\\\\r");
}

/// A test's shell pane runs a plain `sh` in the test's own home: never the
/// developer's login shell, which reads their startup files, can take its
/// time to start, and keeps the test's commands in their history.
#[test]
fn a_test_pane_runs_sh_in_the_tests_home() {
    let d = Daemon::start();
    let home = d.path();
    let made = json(home, &["workspace", "new", "--json"]);
    let pane = made["pane"].as_str().unwrap().to_owned();

    ok(termada(
        home,
        &["pane", "run", &pane, "echo", "found:$0:$HOME"],
    ));
    let found = json(
        home,
        &[
            "pane",
            "wait-output",
            &pane,
            "--regex",
            "found:/",
            "--timeout",
            "5000",
            "--json",
        ],
    );
    // A shell without line editing, such as dash, prints its prompt
    // after the echoed command, so the output follows `$ `.
    let text = found["text"].as_str().unwrap();
    assert!(
        text.ends_with(&format!("found:/bin/sh:{}", home.display())),
        "{text}"
    );
}

#[test]
fn wait_output_times_out() {
    let d = Daemon::start();
    let home = d.path();
    let made = json(home, &["workspace", "new", "--json"]);
    let pane = made["pane"].as_str().unwrap().to_owned();

    let start = Instant::now();
    let out = termada(
        home,
        &[
            "pane",
            "wait-output",
            &pane,
            "--match",
            "never",
            "--timeout",
            "300",
        ],
    );
    assert!(start.elapsed() < Duration::from_secs(2));
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("no match after 300 ms"), "{err}");
}

#[test]
fn pane_focus_reaches_the_client() {
    let d = Daemon::start();
    let home = d.path();
    let made = json(home, &["workspace", "new", "--json"]);
    let pane = made["pane"].as_str().unwrap().to_owned();
    let mut tui = Client::ready_as(&d.sock(), ClientKind::Tui);

    ok(termada(home, &["pane", "focus", &pane]));
    let want = Steer::FocusPane(pane.parse().unwrap());
    let start = Instant::now();
    loop {
        if tui.recv() == ServerMsg::Steer(want.clone()) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}

#[test]
fn steer_without_a_client_fails() {
    let d = Daemon::start();
    let home = d.path();
    let made = json(home, &["workspace", "new", "--json"]);
    let pane = made["pane"].as_str().unwrap().to_owned();

    let out = termada(home, &["pane", "zoom", &pane]);
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("no terminal client is attached"), "{err}");
}

/// Regression: a state folder too long for a pane's socket path started the
/// daemon anyway, and then no pane started, with nothing saying why.
#[test]
fn a_state_folder_too_long_for_sockets_is_refused() {
    let base = tempfile::tempdir().unwrap();
    // A pane's socket overflows every system's limit; the daemon's own fits.
    let name = 80 - 1 - base.path().as_os_str().len();
    let home = base.path().join("a".repeat(name));
    let mut daemon = common::termada_process(&home, &["daemon"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    let status = loop {
        if let Some(status) = daemon.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() > Duration::from_secs(10) {
            let _ = daemon.kill();
            let _ = daemon.wait();
            panic!("the daemon started under {}", home.display());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let mut err = String::new();
    std::io::Read::read_to_string(&mut daemon.stderr.take().unwrap(), &mut err).unwrap();
    assert!(!status.success(), "{err}");
    assert!(err.contains("shorter folder"), "{err}");
}

/// Regression: a restart the daemon refused still exited 0, so a script
/// waiting on it took the refusal for a restart.
#[test]
fn a_refused_restart_fails() {
    let d = Daemon::start();
    let out = termada(
        d.path(),
        &["pane", "restart", "pane_01AAAAAAAAAAAAAAAAAAAAAAAA"],
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");
}

/// A git repository with one commit, made without any global git config.
fn git_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let out = Process::new("git")
            .arg("-C")
            .arg(dir.path())
            .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(dir.path().join("README"), "hello\n").unwrap();
    git(&["add", "README"]);
    git(&["commit", "-q", "-m", "first"]);
    dir
}

#[test]
fn worktree_new_opens_a_workspace() {
    let place = tempfile::tempdir().unwrap();
    let place_text = place.path().to_str().unwrap().to_owned();
    let d = Daemon::start_with(|home| {
        std::fs::write(
            home.join("config.toml"),
            format!("[worktrees]\ndirectory = {place_text:?}\n"),
        )
        .unwrap();
    });
    let home = d.path();
    let repo = git_repo();
    let repo_name = repo.path().file_name().unwrap().to_str().unwrap();
    let made = json(
        home,
        &[
            "worktree",
            "new",
            "--cwd",
            repo.path().to_str().unwrap(),
            "--branch",
            "feat/login",
            "--json",
        ],
    );
    let path = place
        .path()
        .canonicalize()
        .unwrap()
        .join(repo_name)
        .join("feat-login");
    assert_eq!(made["path"], path.to_str().unwrap());
    assert_eq!(made["branch"], "feat/login");
    assert!(path.join("README").is_file());

    let workspace = made["workspace"].as_str().unwrap().to_owned();
    let list = json(home, &["workspace", "list", "--json"]);
    let ws = list
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["id"] == workspace.as_str())
        .unwrap();
    assert_eq!(ws["label"], "feat-login");
    assert_eq!(ws["cwd"], path.to_str().unwrap());

    let trees = json(
        home,
        &["worktree", "list", "--workspace", &workspace, "--json"],
    );
    assert_eq!(trees.as_array().unwrap().len(), 2);

    ok(termada(home, &["worktree", "remove", &workspace]));
    assert!(!path.exists());
    let list = json(home, &["workspace", "list", "--json"]);
    assert!(
        !list
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["id"] == workspace.as_str())
    );
}

#[test]
fn worktree_path_is_taken_from_the_current_folder() {
    let d = Daemon::start();
    let repo = git_repo();
    let here = tempfile::tempdir().unwrap();
    let out = Process::new(BIN)
        .args(["worktree", "new", "--cwd"])
        .arg(repo.path())
        .args(["--branch", "rel", "--path", "checkout", "--json"])
        .current_dir(here.path())
        .env("TERMADA_HOME", d.path())
        // Never the real Herdr: its socket, and the folder a pane looks in
        // once the keeper drops HERDR_*, stay in the test home.
        .env("HERDR_SOCKET_PATH", d.path().join("no-herdr.sock"))
        .env("XDG_CONFIG_HOME", d.path().join("xdg"))
        .output()
        .unwrap();
    let made: Value = serde_json::from_str(&ok(out)).unwrap();
    let want = here.path().canonicalize().unwrap().join("checkout");
    assert_eq!(made["path"], want.to_str().unwrap());
    assert!(want.join("README").is_file());
    assert!(!repo.path().join("checkout").exists());
}

#[test]
fn fork_and_fresh_from_the_cli() {
    // A fake `claude` on the daemon's PATH writes its arguments down.
    let bin = tempfile::tempdir().unwrap();
    let said = bin.path().join("said");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> {}\nexec cat\n",
        said.display()
    );
    std::fs::write(bin.path().join("claude"), script).unwrap();
    std::fs::set_permissions(
        bin.path().join("claude"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let d = Daemon::start_with_path(bin.path());
    let home = d.path();
    let made = json(home, &["workspace", "new", "--json"]);
    let pane = made["pane"].as_str().unwrap();

    let refused = termada(home, &["pane", "fork", pane]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("runs no agent"));

    let mut hook = pane_cmd(
        &home.join("run/pane.sock"),
        pane,
        &["pane", "hook", "claude"],
    );
    let mut child = hook.stdin(std::process::Stdio::piped()).spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"hook_event_name":"SessionStart","session_id":"abc-1"}"#)
        .unwrap();
    assert!(child.wait().unwrap().success());

    let forked = ok(termada(home, &["pane", "fork", pane]));
    let fresh = ok(termada(home, &["pane", "fresh", pane]));
    assert!(forked.trim().starts_with("pane_") && fresh.trim().starts_with("pane_"));
    let start = Instant::now();
    loop {
        let text = std::fs::read_to_string(&said).unwrap_or_default();
        if text.lines().count() == 2 {
            let mut lines: Vec<&str> = text.lines().collect();
            lines.sort_unstable();
            assert_eq!(lines, vec!["", "--resume abc-1 --fork-session"]);
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "said: {text:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn search_finds_lines_in_every_pane() {
    let d = Daemon::start();
    let home = d.path();
    let first = json(home, &["workspace", "new", "--json"]);
    let second = json(home, &["workspace", "new", "--label", "second", "--json"]);
    let (one, two) = (
        first["pane"].as_str().unwrap().to_owned(),
        second["pane"].as_str().unwrap().to_owned(),
    );
    for (pane, word) in [(&one, "needle-one"), (&two, "NEEDLE-two")] {
        // Built by the shell, so the typed command line holds no match.
        let (head, tail) = word.split_at(3);
        let typed = format!("printf '%s%s\\n' {head} {tail}\n");
        ok(termada(home, &["pane", "send-text", pane, &typed, "--now"]));
        read_until(home, &["pane", "read", pane], |t| {
            t.lines().any(|l| l.trim() == word)
        });
    }

    let found = json(home, &["pane", "search", "needle", "--json"]);
    let panes: Vec<&str> = found["matches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["pane"].as_str().unwrap())
        .collect();
    assert!(
        panes.contains(&one.as_str()) && panes.contains(&two.as_str()),
        "{found}"
    );
    let plain = ok(termada(home, &["pane", "search", "needle"]));
    assert!(
        plain.contains("needle-one") && plain.contains("NEEDLE-two"),
        "{plain}"
    );

    let workspace = first["workspace"].as_str().unwrap();
    let only = ok(termada(
        home,
        &["pane", "search", "needle", "--workspace", workspace],
    ));
    assert!(
        only.contains("needle-one") && !only.contains("NEEDLE-two"),
        "{only}"
    );

    let exact = ok(termada(home, &["pane", "search", "Needle"]));
    assert!(
        !exact.contains("needle-one") && !exact.contains("NEEDLE-two"),
        "{exact}"
    );
    let empty = termada(home, &["pane", "search", ""]);
    assert!(!empty.status.success());
}

/// Regression: a key elsewhere in the config that this build cannot use
/// stopped `termada update`, the command that may bring a build that can.
#[test]
fn a_bad_key_elsewhere_does_not_stop_update() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let feed = home.join("feed/release.toml");
    std::fs::write(
        home.join("config.toml"),
        format!(
            "[ui]\ntab_bar_position = \"left\"\n\n[update]\nfeed = \"file://{}\"\n",
            feed.display()
        ),
    )
    .unwrap();
    let out = termada(home, &["update"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(!err.contains("tab_bar_position"), "{err}");
    assert!(err.contains("release.toml"), "{err}");
}

#[test]
fn api_output_into_a_closed_pipe_ends_quietly() {
    let home = common::home();
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let out = common::termada_process(home.path(), &["api", "schema", "--json"])
        .stdout(writer)
        .stderr(std::process::Stdio::piped())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("panicked"), "stderr:\n{stderr}");
}
