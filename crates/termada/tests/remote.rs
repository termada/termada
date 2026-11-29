//! Reaching a machine's daemon from another machine: `termada gate` joins
//! its stdin and stdout to the daemon, which `termada --remote` runs over ssh.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::process::Stdio;
use std::time::Duration;

use common::{BIN, Daemon, termada_process};
use termada_proto::{ClientMsg, Hello, ServerMsg, read_frame, write_frame};

#[test]
fn the_gate_carries_the_protocol() {
    let d = Daemon::start();
    let mut gate = termada_process(d.path(), &["gate"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut to = gate.stdin.take().unwrap();
    let mut from = gate.stdout.take().unwrap();

    write_frame(&mut to, &ClientMsg::Hello(Hello::tui("remote test"))).unwrap();
    let ServerMsg::Hello(server) = read_frame(&mut from).unwrap() else {
        panic!("no hello through the gate");
    };
    let machine = server.machine.expect("the daemon names its machine");
    assert_eq!(machine.id.len(), 16, "{machine:?}");

    write_frame(&mut to, &ClientMsg::Subscribe { from_seq: None }).unwrap();
    assert!(matches!(
        read_frame(&mut from).unwrap(),
        ServerMsg::Snapshot { .. }
    ));

    // The client going away ends the gate; the daemon keeps running.
    drop(to);
    assert!(gate.wait().unwrap().success());
    common::Client::ready(&d.sock());
}

/// Stands in for ssh: answers `-G` as ssh does, with no keepalive of its
/// own, and otherwise runs the gate of the daemon under `$MACHINE_HOME`,
/// noting each gate's process ID in `$GATE_LOG`, after `$SSH_DELAY`
/// seconds when set.
const FAKE_SSH: &str = "#!/bin/sh\ncase \" $* \" in *\" -G \"*) echo 'serveraliveinterval 0'; exit 0;; esac\necho $$ >> \"$GATE_LOG\"\nsleep \"${SSH_DELAY:-0}\"\nexec env TERMADA_HOME=\"$MACHINE_HOME\" \"$TERMADA_BIN\" gate\n";

/// A device running `termada --remote worker` in a pane of another daemon,
/// reaching its own machine through the stand-in ssh. Fields drop in order:
/// the client's pane ends before the machine, or it would reach the machine
/// again and start a daemon that outlives the test.
struct Device {
    client: common::Client,
    pane: termada_proto::PaneId,
    _outer: Daemon,
    _machine: Daemon,
    bin: tempfile::TempDir,
    home: tempfile::TempDir,
}

impl Device {
    fn start() -> Self {
        let mut d = Self::launch(&[]);
        // The screen opens before the machine answers, saying it is
        // connecting until it does.
        d.client.wait_screen(d.pane, Duration::from_secs(10), |s| {
            s.shows("Search agents") && !s.shows("onnecting")
        });
        d
    }

    /// Starts the device's client with `extra` variables, without waiting
    /// for the machine.
    fn launch(extra: &[&str]) -> Self {
        // A device that never ran its own daemon has no runtime folder yet.
        let home = common::home();
        let machine = Daemon::start_for_pairing(|_| {});
        let outer = Daemon::start();
        let bin = tempfile::tempdir().unwrap();
        let ssh = bin.path().join("ssh");
        std::fs::write(&ssh, FAKE_SSH).unwrap();
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut client = common::Client::ready(&outer.sock());
        let vars = [
            format!("TERMADA_HOME={}", home.path().display()),
            format!("TERMADA_SSH={}", ssh.display()),
            format!("MACHINE_HOME={}", machine.path().display()),
            format!("GATE_LOG={}", bin.path().join("gates").display()),
            format!("TERMADA_BIN={BIN}"),
            "SHELL=/bin/sh".to_owned(),
        ];
        let mut argv = vec!["env".to_owned()];
        argv.extend(vars);
        argv.extend(extra.iter().map(|&v| v.to_owned()));
        argv.extend([BIN, "--remote", "worker"].map(str::to_owned));
        let pane = window(&mut client, &outer, &argv);
        Self {
            client,
            pane,
            _outer: outer,
            _machine: machine,
            bin,
            home,
        }
    }

    /// The process IDs of the gates ssh started, oldest first.
    fn gates(&self) -> Vec<String> {
        std::fs::read_to_string(self.bin.path().join("gates"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

/// A pane of `outer` running `argv`, attached.
fn window(client: &mut common::Client, outer: &Daemon, argv: &[String]) -> termada_proto::PaneId {
    let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
    let pane = common::open(client, outer.path(), &argv);
    client.attach(pane, common::BIG);
    pane
}

#[test]
fn a_machine_still_connecting_is_not_an_error() {
    let mut d = Device::launch(&["SSH_DELAY=4"]);
    let screen = d.client.wait_screen(d.pane, Duration::from_secs(10), |s| {
        s.shows("onnecting to worker")
    });
    assert!(!screen.shows("ERROR"), "{}", screen.dump());
}

#[test]
fn a_client_of_another_machine_claims_notifications_on_a_fresh_home() {
    let mut d = Device::start();
    d.client.drain(Duration::from_millis(500));
    let screen = d
        .client
        .wait_screen(d.pane, Duration::from_secs(5), |s| s.shows("Search agents"));
    assert!(!screen.shows("cannot write"), "{}", screen.dump());
    let active = std::fs::read_to_string(d.home.path().join("run/active-client")).unwrap();
    assert!(!active.trim().is_empty());
}

#[test]
fn a_machine_gone_silent_is_reached_again() {
    let mut d = Device::start();
    let first = d.gates().first().cloned().expect("ssh ran a gate");

    // A laptop waking from sleep can find its link dead without ssh
    // noticing: nothing arrives, nothing fails. Freezing the gate does that.
    let stop = std::process::Command::new("kill")
        .args(["-STOP", &first])
        .status()
        .unwrap();
    assert!(stop.success());

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while d.gates().len() < 2 && std::time::Instant::now() < deadline {
        d.client.drain(Duration::from_millis(250));
    }
    let _ = std::process::Command::new("kill")
        .args(["-KILL", &first])
        .status();
    assert!(
        d.gates().len() >= 2,
        "the client never reached the machine again: gates {:?}",
        d.gates()
    );
    let screen = d.client.wait_screen(d.pane, Duration::from_secs(10), |s| {
        s.shows("Search agents") && !s.shows("last contact") && !s.shows("reconnecting")
    });
    assert!(screen.shows("Search agents"), "{}", screen.dump());
}
