//! `termada upgrade`: a new daemon takes over and no pane's program
//! ends.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::{Path, PathBuf};
use std::process::Command as Process;
use std::time::Duration;

use common::{Client, Daemon, termada};
use termada_proto::{Model, PaneId, PaneStatus};

/// Stops the daemon `termada upgrade` started, which is no child of the
/// test, when the test ends.
struct Started(PathBuf);

impl Started {
    fn pid(&self) -> Option<String> {
        std::fs::read_to_string(self.0.join("run/daemon.lock"))
            .ok()
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty())
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        if let Some(pid) = self.pid() {
            let _ = Process::new("kill").args(["-9", &pid]).status();
        }
    }
}

fn child_pid(model: &Model, pane: PaneId) -> Option<u32> {
    match model.panes.get(&pane)?.status {
        PaneStatus::Running { child_pid } => Some(child_pid),
        _ => None,
    }
}

fn upgrade(home: &Path) -> String {
    let out = termada(home, &["upgrade"]);
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        out.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    stdout
}

#[test]
fn upgrade_keeps_panes_running() {
    let d = Daemon::start();
    let started = Started(d.path().to_path_buf());
    let old = started.pid().unwrap();
    let mut c = Client::ready(&d.sock());
    let pane = common::open(&mut c, d.path(), &["sh"]);
    let model = c.wait_model(Duration::from_secs(5), |m| child_pid(m, pane).is_some());
    let program = child_pid(&model, pane).unwrap();
    drop(c);

    let stdout = upgrade(d.path());
    let new = started.pid().unwrap();
    assert_ne!(new, old);
    assert!(
        stdout.contains(&format!("daemon restarted (pid {old} → {new})")),
        "{stdout}"
    );
    assert!(stdout.contains("1 of 1 panes kept running"), "{stdout}");

    let mut c = Client::ready(&d.sock());
    let model = c.wait_model(Duration::from_secs(5), |m| child_pid(m, pane).is_some());
    assert_eq!(child_pid(&model, pane), Some(program));

    // The same shell still answers.
    let pane = pane.to_string();
    let out = termada(d.path(), &["pane", "run", &pane, "echo", "still-here"]);
    assert!(out.status.success(), "{out:?}");
    let out = termada(
        d.path(),
        &[
            "pane",
            "wait-output",
            &pane,
            "--regex",
            "^still-here$",
            "--timeout",
            "5000",
        ],
    );
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn upgrade_keeps_the_prompt_when_a_full_screen_program_only_draws_changes() {
    let d = Daemon::start();
    let _started = Started(d.path().to_path_buf());
    let mut c = Client::ready(&d.sock());
    // Draw once, then write only at the cursor left inside the prompt.
    let program = r#"printf '\033[?1049h\033[2J\033[2;3H\033[34mPanel\033[0m\033[5;1H+-------+\033[6;1H| >     |\033[7;1H+-------+\033[6;5H\033[32m'
        while [ ! -f continue ]; do sleep 0.05; done
        printf 'ok'
        cat"#;
    let pane = common::open(&mut c, d.path(), &["sh", "-c", program]);
    c.attach(pane, common::SMALL);
    let timeout = Duration::from_secs(5);
    let before = c.wait_screen(pane, timeout, |s| s.alt_screen && s.line(6) == "+-------+");
    drop(c);

    upgrade(d.path());
    let mut c = Client::ready(&d.sock());
    c.attach(pane, common::SMALL);
    std::fs::write(d.path().join("continue"), "").unwrap();
    let after = c.wait_screen(pane, timeout, |s| {
        s.lines().iter().any(|line| line.contains("ok"))
    });
    assert!(after.alt_screen);
    assert_eq!(after.line(5), "| > ok  |");
    assert_ne!(after.rows[5][4].style, Default::default());
    for (y, row) in before.rows.iter().enumerate().filter(|(y, _)| *y != 5) {
        assert_eq!(before.line(y), after.line(y), "row {y}");
        for (x, cell) in row.iter().enumerate() {
            let restored = &after.rows[y][x];
            assert_eq!(
                (cell.width, cell.style),
                (restored.width, restored.style),
                "cell {x},{y}"
            );
        }
    }
}

#[test]
fn upgrade_without_a_daemon_starts_one() {
    let home = common::home();
    let started = Started(home.path().to_path_buf());
    let stdout = upgrade(home.path());
    let pid = started.pid().unwrap();
    assert!(
        stdout.contains(&format!("no daemon was running; started one (pid {pid})")),
        "{stdout}"
    );
}

/// Regression: `termada upgrade` run inside a Claude Code session started
/// a daemon carrying that session's markers, and the daemon passed them to
/// every command it ran. A Claude Code started by any of them took itself
/// for a child session and saved no transcript.
#[cfg(target_os = "linux")]
#[test]
fn a_daemon_started_from_an_agent_drops_its_session_markers() {
    let home = common::home();
    let started = Started(home.path().to_path_buf());
    let out = common::termada_process(home.path(), &["upgrade"])
        .env("CLAUDECODE", "1")
        .env("CLAUDE_CODE_CHILD_SESSION", "1")
        .env("CLAUDE_CODE_SESSION_ID", "s")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let pid = started.pid().unwrap();
    let environ = std::fs::read(format!("/proc/{pid}/environ")).unwrap();
    let names: Vec<String> = environ
        .split(|b| *b == 0)
        .filter_map(|v| v.split(|b| *b == b'=').next())
        .map(|n| String::from_utf8_lossy(n).into_owned())
        .collect();
    let marked: Vec<&String> = names
        .iter()
        .filter(|n| {
            [
                "CLAUDECODE",
                "CLAUDE_CODE_CHILD_SESSION",
                "CLAUDE_CODE_SESSION_ID",
            ]
            .contains(&n.as_str())
        })
        .collect();
    assert!(marked.is_empty(), "{marked:?}");
}

#[test]
fn a_pane_still_starting_counts() {
    let d = Daemon::start();
    let _started = Started(d.path().to_path_buf());
    let out = termada(d.path(), &["workspace", "new", "--json"]);
    assert!(out.status.success(), "{out:?}");
    // At once, while the pane's keeper may still be starting.
    let stdout = upgrade(d.path());
    assert!(stdout.contains("1 of 1 panes kept running"), "{stdout}");
}
