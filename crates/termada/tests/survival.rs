//! Crash survival: killing the daemon ends no pane, and a restarted daemon
//! adopts every keeper that is still alive.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::process::Command as Process;
use std::time::Duration;

use common::{Client, Daemon, SMALL, open};
use termada_proto::{ExitReason, Model, PaneId, PaneStatus};

const COUNTER: &[&str] = &[
    "sh",
    "-c",
    "i=0; while true; do i=$((i+1)); echo tick $i; sleep 0.1; done",
];

fn child_pid(model: &Model, pane: PaneId) -> Option<u32> {
    match model.panes.get(&pane)?.status {
        PaneStatus::Running { child_pid } => Some(child_pid),
        _ => None,
    }
}

fn alive(pid: u32) -> bool {
    Process::new("kill")
        .args(["-0", &pid.to_string()])
        .status()
        .unwrap()
        .success()
}

/// The highest `tick N` on the screen.
fn last_tick(lines: &[String]) -> u32 {
    lines
        .iter()
        .filter_map(|l| l.strip_prefix("tick ")?.parse().ok())
        .max()
        .unwrap_or(0)
}

#[test]
fn kill_9_daemon_ends_no_pane() {
    let mut d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let panes: Vec<PaneId> = (0..3).map(|_| open(&mut c, d.path(), COUNTER)).collect();
    let model = c.wait_model(Duration::from_secs(5), |m| {
        panes.iter().all(|p| child_pid(m, *p).is_some())
    });
    let pids: Vec<u32> = panes
        .iter()
        .map(|p| child_pid(&model, *p).unwrap())
        .collect();
    let mut before = Vec::new();
    for &pane in &panes {
        c.attach(pane, SMALL);
        let s = c.wait_screen(pane, Duration::from_secs(5), |s| last_tick(&s.lines()) > 0);
        before.push(last_tick(&s.lines()));
    }
    drop(c);

    d.kill9();
    std::thread::sleep(Duration::from_millis(700));
    for pid in &pids {
        assert!(alive(*pid), "program {pid} died with the daemon");
    }

    d.restart();
    let mut c = Client::ready(&d.sock());
    for (pane, seen) in panes.iter().zip(before) {
        c.attach(*pane, SMALL);
        // Ticks written while no daemon ran come from the keeper's buffer.
        c.wait_screen(*pane, Duration::from_secs(5), |s| {
            last_tick(&s.lines()) >= seen + 5
        });
    }
    let model = c.wait_model(Duration::from_secs(2), |_| true);
    for (pane, pid) in panes.iter().zip(pids) {
        assert_eq!(child_pid(&model, *pane), Some(pid));
    }
}

/// Regression: a program that outlived its daemon lost everything it had
/// printed, though the output was saved on disk.
#[test]
fn output_from_before_a_crash_stays_in_the_scrollback() {
    let mut d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(
        &mut c,
        d.path(),
        &["sh", "-c", "echo before-crash; exec sleep 30"],
    );
    let log = d.path().join("data/panes").join(format!("{pane}.log"));
    let saved = std::time::Instant::now();
    while !std::fs::read_to_string(&log).is_ok_and(|t| t.contains("before-crash")) {
        assert!(saved.elapsed() < Duration::from_secs(10), "never saved");
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(c);

    d.kill9();
    d.restart();
    let mut c = Client::ready(&d.sock());
    c.attach(pane, SMALL);
    let back = std::time::Instant::now();
    while !c.pane_text(pane, 100).contains("before-crash") {
        assert!(
            back.elapsed() < Duration::from_secs(5),
            "{}",
            c.pane_text(pane, 100)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    // Detection reads the view, where an old prompt would look current.
    assert!(!c.pane_text(pane, 0).contains("before-crash"));
}

#[test]
fn daemon_restart_marks_dead_keeper_panes_exited() {
    let mut d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let doomed = open(&mut c, d.path(), COUNTER);
    let kept = open(&mut c, d.path(), COUNTER);
    c.wait_model(Duration::from_secs(5), |m| {
        child_pid(m, doomed).is_some() && child_pid(m, kept).is_some()
    });
    drop(c);

    d.kill9();
    let pattern = format!("--pane {doomed}");
    assert!(
        Process::new("pkill")
            .args(["-9", "-f", "--", &pattern])
            .status()
            .unwrap()
            .success(),
        "no keeper for {doomed}"
    );
    std::thread::sleep(Duration::from_millis(300));

    d.restart();
    let mut c = Client::ready(&d.sock());
    let model = c.wait_model(Duration::from_secs(5), |m| {
        matches!(
            m.panes[&doomed].status,
            PaneStatus::Exited {
                reason: ExitReason::KeeperGone,
                ..
            }
        )
    });
    assert!(
        child_pid(&model, kept).is_some(),
        "{:?}",
        model.panes[&kept]
    );
    c.attach(kept, SMALL);
    let s = c.wait_screen(kept, Duration::from_secs(5), |s| last_tick(&s.lines()) > 0);
    let now = last_tick(&s.lines());
    c.wait_screen(kept, Duration::from_secs(3), |s| {
        last_tick(&s.lines()) > now
    });
}

#[test]
fn a_pane_opened_while_the_daemon_recovers_keeps_running() {
    let mut d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let stuck = open(&mut c, d.path(), &["sh", "-c", "exec sleep 20"]);
    c.wait_model(Duration::from_secs(5), |m| child_pid(m, stuck).is_some());
    drop(c);
    d.kill9();
    // A keeper that never answers holds recovery for its 2 s wait, as a
    // slow start does (macOS asks sysctl for the boot time first).
    let socket = d.keepers().join(format!("{stuck}.sock"));
    std::fs::remove_file(&socket).unwrap();
    let _silent = std::os::unix::net::UnixListener::bind(&socket).unwrap();

    d.restart();
    let mut c = Client::ready(&d.sock());
    let new = open(&mut c, d.path(), COUNTER);
    c.wait_model(Duration::from_secs(5), |m| child_pid(m, new).is_some());
    // Recovery is over once the silent keeper's pane is marked exited.
    c.wait_model(Duration::from_secs(10), |m| {
        matches!(m.panes[&stuck].status, PaneStatus::Exited { .. })
    });
    std::thread::sleep(Duration::from_millis(500));
    let model = c.wait_model(Duration::from_secs(2), |_| true);
    assert!(
        child_pid(&model, new).is_some(),
        "recovery took the new pane for a dead one: {:?}",
        model.panes[&new].status
    );
    c.attach(new, SMALL);
    let s = c.wait_screen(new, Duration::from_secs(5), |s| last_tick(&s.lines()) > 0);
    let now = last_tick(&s.lines());
    c.wait_screen(new, Duration::from_secs(3), |s| last_tick(&s.lines()) > now);
}

/// Regression: a restarted daemon started each adopted pane's terminal
/// with default modes, so a program that had turned on bracketed paste
/// before the restart got pastes without the markers.
#[test]
fn a_recovered_pane_keeps_its_input_modes() {
    let mut d = Daemon::start();
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::ready(&d.sock());
    let pane = open(
        &mut c,
        dir.path(),
        &[
            "sh",
            "-c",
            r#"printf '\033[?2004h'; : > ready; cat > typed"#,
        ],
    );
    let ready = dir.path().join("ready");
    let start = std::time::Instant::now();
    while !ready.exists() {
        assert!(start.elapsed() < Duration::from_secs(5), "never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    // Let the daemon read the mode switch before it goes.
    std::thread::sleep(Duration::from_millis(500));
    drop(c);

    d.kill9();
    std::thread::sleep(Duration::from_millis(300));
    d.restart();
    let mut c = Client::ready(&d.sock());
    c.attach(pane, SMALL);
    c.send(&termada_proto::ClientMsg::Input {
        pane,
        view: SMALL,
        input: termada_proto::InputEvent::Paste("hello\n".into()),
    });
    let typed = dir.path().join("typed");
    let start = std::time::Instant::now();
    loop {
        let got = std::fs::read(&typed).unwrap_or_default();
        if got.windows(5).any(|w| w == b"hello") {
            assert!(
                got.starts_with(b"\x1b[200~"),
                "paste arrived without its markers: {:?}",
                String::from_utf8_lossy(&got)
            );
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "paste never arrived"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Regression: mode 2031 was not among the modes a restarted daemon puts
/// back, so an agent following the terminal's theme stopped hearing light
/// and dark flip after every upgrade.
#[test]
fn a_recovered_pane_still_hears_light_and_dark() {
    let mut d = Daemon::start();
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::ready(&d.sock());
    open(
        &mut c,
        dir.path(),
        &[
            "sh",
            "-c",
            r#"stty raw -echo; printf '\033[?2031h'; : > ready; cat > heard"#,
        ],
    );
    let ready = dir.path().join("ready");
    let start = std::time::Instant::now();
    while !ready.exists() {
        assert!(start.elapsed() < Duration::from_secs(5), "never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    // Let the daemon read the mode switch before it goes.
    std::thread::sleep(Duration::from_millis(500));
    drop(c);

    d.kill9();
    std::thread::sleep(Duration::from_millis(300));
    d.restart();
    let mut c = Client::ready(&d.sock());
    c.send(&termada_proto::ClientMsg::HostColors {
        text: Some([76, 79, 105]),
        background: Some([239, 241, 245]),
    });
    let heard = dir.path().join("heard");
    let start = std::time::Instant::now();
    while !std::fs::read(&heard)
        .unwrap_or_default()
        .windows(9)
        .any(|w| w == b"\x1b[?997;2n")
    {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "never heard it turned light"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
