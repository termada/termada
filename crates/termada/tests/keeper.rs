//! The keeper, driven through the real `termada keeper` binary.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Read;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use termada_keeper::{Adopted, KeeperLink, KeeperSpec, adopt, spawn_detached};

fn exe() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_termada"))
}

fn spec(dir: &Path, script: &str) -> KeeperSpec {
    KeeperSpec {
        pane: "pane_test".into(),
        socket: dir.join("k.sock"),
        cwd: dir.to_path_buf(),
        argv: vec!["sh".into(), "-c".into(), script.into()],
        base_env: None,
        env: vec![("TERM".into(), "xterm-256color".into())],
        cols: 80,
        rows: 24,
    }
}

fn alive(pid: u32) -> bool {
    // `kill -0` checks existence without sending anything; a zombie counts as gone.
    let status = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    let zombie = status
        .split(") ")
        .nth(1)
        .is_some_and(|rest| rest.starts_with('Z'));
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .status()
        .unwrap()
        .success()
        && !zombie
}

/// Read from the master until `needle` appears or the deadline passes.
fn read_until(master: &OwnedFd, needle: &str, within: Duration) -> String {
    let mut file = std::fs::File::from(master.try_clone().unwrap());
    set_nonblocking(master);
    let deadline = Instant::now() + within;
    let mut seen = String::new();
    let mut buf = [0u8; 4096];
    while Instant::now() < deadline && !seen.contains(needle) {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => seen.push_str(&String::from_utf8_lossy(&buf[..n])),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    seen
}

fn set_nonblocking(fd: &OwnedFd) {
    termada_keeper::set_nonblocking(fd.as_raw_fd()).unwrap();
}

/// End the program and let the keeper exit, so no test leaves processes behind.
/// The pane's output is read meanwhile, as a daemon reads it: macOS lets no
/// program finish exiting while output it wrote waits to be read.
fn finish(adopted: Adopted, mut link: KeeperLink) {
    let mut master = std::fs::File::from(adopted.master);
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match master.read(&mut buf) {
                Ok(0) => return,
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => return,
            }
        }
    });
    let _ = std::process::Command::new("kill")
        .args(["-9", &adopted.child_pid.to_string()])
        .status();
    link.wait_exit().unwrap();
    link.ack_exit().unwrap();
}

fn temp() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    (dir, path)
}

#[test]
fn program_survives_adopter_death() {
    let (_guard, dir) = temp();
    let spec = spec(&dir, "while true; do date +%s%N; sleep 0.1; done");
    spawn_detached(exe(), &spec).unwrap();
    let (adopted, link) = adopt(&spec.socket).unwrap();
    let child = adopted.child_pid;
    assert!(read_until(&adopted.master, "\n", Duration::from_secs(2)).contains('\n'));
    // The adopter going away closes its copy of the master and its link, as a crash would.
    drop(link);
    drop(adopted);
    std::thread::sleep(Duration::from_secs(1));
    assert!(alive(child), "program died with its adopter");
    let (again, link) = adopt(&spec.socket).unwrap();
    finish(again, link);
}

#[test]
fn output_while_unadopted_is_buffered() {
    let (_guard, dir) = temp();
    let spec = spec(
        &dir,
        "i=0; while true; do i=$((i+1)); echo tick-$i; sleep 0.05; done",
    );
    spawn_detached(exe(), &spec).unwrap();
    let (first, link) = adopt(&spec.socket).unwrap();
    read_until(&first.master, "tick-2", Duration::from_secs(2));
    drop(link);
    drop(first);
    std::thread::sleep(Duration::from_millis(500));
    let (second, link) = adopt(&spec.socket).unwrap();
    let buffered = String::from_utf8_lossy(&second.buffered).to_string();
    assert!(buffered.contains("tick-"), "nothing buffered: {buffered:?}");
    assert_eq!(second.dropped_bytes, 0);
    finish(second, link);
}

#[test]
fn keeper_holds_exit_until_collected() {
    let (_guard, dir) = temp();
    let spec = spec(&dir, "echo bye; exit 7");
    spawn_detached(exe(), &spec).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let (adopted, link) = adopt(&spec.socket).unwrap();
    assert_eq!(adopted.exited, Some(7));
    assert!(String::from_utf8_lossy(&adopted.buffered).contains("bye"));
    link.ack_exit().unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while spec.socket.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !spec.socket.exists(),
        "keeper should exit and remove its socket after the ack"
    );
}

#[test]
fn exit_while_adopted_is_reported_on_the_link() {
    let (_guard, dir) = temp();
    let spec = spec(&dir, "sleep 0.3; exit 3");
    spawn_detached(exe(), &spec).unwrap();
    let (adopted, mut link) = adopt(&spec.socket).unwrap();
    assert_eq!(adopted.exited, None);
    assert_eq!(link.wait_exit().unwrap(), 3);
    link.ack_exit().unwrap();
}

#[test]
fn a_folder_that_cannot_be_entered_runs_nothing() {
    let (_guard, dir) = temp();
    let mut spec = spec(&dir, "echo ran");
    spec.cwd = dir.join("gone");
    spawn_detached(exe(), &spec).unwrap();
    let (adopted, mut link) = adopt(&spec.socket).unwrap();
    let mut seen = String::from_utf8_lossy(&adopted.buffered).into_owned();
    seen.push_str(&read_until(
        &adopted.master,
        "cannot enter",
        Duration::from_secs(2),
    ));
    assert!(
        seen.contains("cannot enter") && !seen.contains("ran"),
        "{seen:?}"
    );
    let code = match adopted.exited {
        Some(code) => code,
        None => link.wait_exit().unwrap(),
    };
    assert_eq!(code, 126);
    link.ack_exit().unwrap();
}

#[test]
fn a_keeper_that_cannot_start_says_why() {
    let (_guard, dir) = temp();
    let mut spec = spec(&dir, "sleep 30");
    spec.socket = dir.join("missing/k.sock");
    let start = Instant::now();
    let err = spawn_detached(exe(), &spec).unwrap_err().to_string();
    assert!(err.contains("could not start"), "{err}");
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn keeper_runs_in_its_own_session() {
    let (_guard, dir) = temp();
    let spec = spec(&dir, "sleep 30");
    spawn_detached(exe(), &spec).unwrap();
    let (adopted, link) = adopt(&spec.socket).unwrap();
    let keeper = rustix::process::Pid::from_raw(adopted.keeper_pid.try_into().unwrap());
    let sid = rustix::process::getsid(keeper).unwrap();
    let pgid = rustix::process::getpgid(keeper).unwrap();
    assert_eq!(Some(sid), keeper, "keeper must lead its own session");
    assert_ne!(
        pgid,
        rustix::process::getpgrp(),
        "keeper must not share the spawner's process group"
    );
    finish(adopted, link);
}

#[test]
fn close_ends_the_program_and_the_keeper() {
    let (_guard, dir) = temp();
    let spec = spec(&dir, "sleep 30");
    spawn_detached(exe(), &spec).unwrap();
    let (adopted, link) = adopt(&spec.socket).unwrap();
    let child = adopted.child_pid;
    link.close_pane().unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while (alive(child) || spec.socket.exists()) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!alive(child), "program still running after close");
    assert!(!spec.socket.exists(), "keeper still running after close");
}

/// Numbered lines from `text`, without a partial first or last line. A
/// line may end in more than one carriage return, which shows the same:
/// macOS writes one again when its output queue fills mid-line.
fn numbers(text: &str) -> Vec<u64> {
    let lines: Vec<&str> = text.split('\n').collect();
    let whole = lines.len().saturating_sub(1);
    lines[..whole]
        .iter()
        .skip(1)
        .filter_map(|l| l.trim_end_matches('\r').parse().ok())
        .collect()
}

#[test]
fn no_output_is_lost_when_adopted_mid_stream() {
    let (_guard, dir) = temp();
    // Ends with the test's folder, so a failed run leaves no loop behind.
    let script = format!(
        "i=0; while [ -d '{}' ]; do i=$((i+1)); echo $i; done",
        dir.display()
    );
    let spec = spec(&dir, &script);
    spawn_detached(exe(), &spec).unwrap();
    for round in 0..10 {
        std::thread::sleep(Duration::from_millis(50));
        let (adopted, link) = adopt(&spec.socket).unwrap();
        let mut text = String::from_utf8_lossy(&adopted.buffered).into_owned();
        text.push_str(&read_until(
            &adopted.master,
            "never",
            Duration::from_millis(200),
        ));
        let got = numbers(&text);
        assert!(got.len() > 10, "round {round}: too little output");
        if let Some(gap) = got.windows(2).find(|w| w[1] != w[0] + 1) {
            panic!("round {round}: output jumps from {} to {}", gap[0], gap[1]);
        }
        if round == 9 {
            finish(adopted, link);
        } else {
            drop(link);
            drop(adopted);
        }
    }
}

#[test]
fn a_connection_that_never_adopts_loses_no_output() {
    let (_guard, dir) = temp();
    let spec = spec(&dir, "echo first-line; sleep 30");
    spawn_detached(exe(), &spec).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    // Connects and goes away without adopting, as a liveness check does;
    // the keeper answers before it goes.
    let check = std::os::unix::net::UnixStream::connect(&spec.socket).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    drop(check);
    std::thread::sleep(Duration::from_millis(100));
    let (adopted, link) = adopt(&spec.socket).unwrap();
    let mut seen = String::from_utf8_lossy(&adopted.buffered).to_string();
    seen += &read_until(&adopted.master, "first-line", Duration::from_millis(500));
    assert!(seen.contains("first-line"), "output lost: {seen:?}");
    finish(adopted, link);
}
