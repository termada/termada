//! The Processes query through a real daemon: the commands running in a
//! pane and the ports they listen on.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::time::{Duration, Instant};

use common::{Client, Daemon, open};
use termada_proto::{PaneId, PaneStatus, ProcessesReply, Query, QueryReply};

fn processes(c: &mut Client, pane: PaneId) -> ProcessesReply {
    match c.query(Query::Processes { pane }).unwrap() {
        QueryReply::Processes(reply) => reply,
        other => panic!("{other:?}"),
    }
}

/// A Python server on a free loopback port that prints the port.
const SERVER: &str = "import socket, time
s = socket.socket(); s.bind(('127.0.0.1', 0)); s.listen()
print('port', s.getsockname()[1], flush=True); time.sleep(60)";

#[test]
fn processes_lists_a_server_in_the_pane() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let dir = tempfile::tempdir().unwrap();
    let pane = open(
        &mut c,
        dir.path(),
        &["sh", "-c", &format!("python3 -c \"{SERVER}\"")],
    );
    let start = Instant::now();
    let port: u16 = loop {
        let text = c.pane_text(pane, 0);
        if let Some(port) = text
            .lines()
            .find_map(|l| l.trim().strip_prefix("port "))
            .and_then(|p| p.trim().parse().ok())
        {
            break port;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "{text}");
        std::thread::sleep(Duration::from_millis(50));
    };
    // A command shows once it has run a few seconds.
    let reply = loop {
        let reply = processes(&mut c, pane);
        if !reply.processes.is_empty() {
            break reply;
        }
        assert!(start.elapsed() < Duration::from_secs(15), "{reply:?}");
        std::thread::sleep(Duration::from_millis(200));
    };
    assert_eq!(reply.problem, None);
    let found = reply
        .processes
        .iter()
        .flat_map(|p| &p.ports)
        .find(|p| p.port == port);
    // macOS names the program by the file it runs (`Python`).
    assert!(
        found.is_some_and(|p| {
            p.program.to_ascii_lowercase().starts_with("python") && p.address == "127.0.0.1"
        }),
        "{reply:?}"
    );
    // A bare socket answers no HTTP: no page.
    assert!(found.is_some_and(|p| p.page.is_none()), "{reply:?}");
}

#[test]
fn processes_of_an_exited_pane_is_a_problem() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let dir = tempfile::tempdir().unwrap();
    // A failing program: one that quits cleanly leaves the shell instead.
    let pane = open(&mut c, dir.path(), &["false"]);
    c.wait_model(Duration::from_secs(5), |m| {
        m.panes
            .get(&pane)
            .is_some_and(|p| matches!(p.status, PaneStatus::Exited { .. }))
    });
    assert_eq!(
        processes(&mut c, pane).problem.as_deref(),
        Some("the pane's program is not running")
    );
}
