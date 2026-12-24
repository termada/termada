//! Termada Link between two homes on this machine: pairing with a code,
//! scope, revoking, a daemon restart, and the ssh fallback. Pairing uses
//! `--host 127.0.0.1`; nothing reaches the tailnet or the real `~/.ssh`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use common::{Daemon, ok, termada, termada_process};
use termada_proto::{ClientMsg, Command, CommandId, Hello, Query, ServerMsg, read_frame};
use termada_tui::{Conn, LinkMachine, Reader};

/// A free UDP port on loopback, for a machine's `[link] port`. Taken
/// below the ports the system gives outgoing sockets (from 32768 on
/// Linux, 49152 on macOS): a port the system picked could go to another
/// test's client before this machine's daemon binds it.
fn free_port() -> u16 {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    // nextest runs each test in its own process, at the same time as others;
    // its slot number is unique among them, where a process ID is not.
    let start = std::env::var("NEXTEST_TEST_GLOBAL_SLOT")
        .ok()
        .and_then(|slot| slot.parse::<u32>().ok())
        .unwrap_or_else(std::process::id)
        % 1_000
        * 10;
    loop {
        let n = start + u32::from(NEXT.fetch_add(1, Ordering::Relaxed));
        let port = 20_000 + u16::try_from(n % 10_000).unwrap();
        if std::net::UdpSocket::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

/// A machine whose daemon listens for Termada Link on `port`.
fn machine(port: u16) -> Daemon {
    Daemon::start_for_pairing(|home| {
        std::fs::write(home.join("config.toml"), format!("[link]\nport = {port}\n")).unwrap();
    })
}

/// `termada machine invite`, running until it pairs or the code runs out,
/// with the code it printed.
fn invite(machine: &Daemon, view: bool) -> (Child, String) {
    let args: &[&str] = if view {
        &["machine", "invite", "--view"]
    } else {
        &["machine", "invite"]
    };
    let mut child = termada_process(machine.path(), args)
        .env("USER", "u")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let Some(first) = lines.next() else {
        let mut err = String::new();
        std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut err).ok();
        panic!("invite printed nothing: {err}");
    };
    let first = first.unwrap();
    let code = first
        .split_whitespace()
        .nth(2)
        .expect("a code on the first line")
        .to_owned();
    // The rest is read when the invitation ends.
    std::thread::spawn(move || lines.for_each(drop));
    (child, code)
}

fn pair(device: &Path, code: &str, port: u16) -> std::process::Output {
    let name = device.file_name().unwrap().to_str().unwrap();
    pair_as(device, code, port, name)
}

fn pair_as(device: &Path, code: &str, port: u16, name: &str) -> std::process::Output {
    termada(
        device,
        &[
            "machine",
            "pair",
            code,
            "--host",
            &format!("127.0.0.1:{port}"),
            "--name",
            name,
        ],
    )
}

/// The machine `device` paired with, as the client reaches it.
fn reached(device: &Path) -> LinkMachine {
    let list: serde_json::Value =
        serde_json::from_str(&ok(termada(device, &["machine", "list", "--json"]))).unwrap();
    let m = &list[0];
    LinkMachine {
        name: m["name"].as_str().unwrap().to_owned(),
        fingerprint: m["fingerprint"].as_str().unwrap().to_owned(),
        addresses: vec![m["addresses"][0].as_str().unwrap().parse().unwrap()],
        identity: device.join("data/link"),
        ssh: None,
    }
}

/// The devices paired with `machine`, as `(name, fingerprint, scope)`.
fn inbound(machine: &Daemon) -> Vec<(String, String, String)> {
    let peers: serde_json::Value = serde_json::from_str(&ok(termada(
        machine.path(),
        &["machine", "inbound", "--json"],
    )))
    .unwrap();
    peers
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            (
                p["name"].as_str().unwrap().to_owned(),
                p["fingerprint"].as_str().unwrap().to_owned(),
                p["scope"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

fn authorized_keys(machine: &Daemon) -> String {
    std::fs::read_to_string(machine.path().join(".ssh/authorized_keys")).unwrap_or_default()
}

/// Pairs a new device home with `machine` and returns it.
fn paired_device(machine: &Daemon, port: u16, view: bool) -> tempfile::TempDir {
    let device = common::home();
    let (mut inviting, code) = invite(machine, view);
    let out = ok(pair(device.path(), &code, port));
    assert!(out.contains("paired with"), "{out}");
    assert!(inviting.wait().unwrap().success());
    device
}

/// The next message on `reader`, or `None` once it closes or stays quiet
/// for `wait`.
fn next(reader: Reader, wait: Duration) -> (Option<ServerMsg>, Option<Reader>) {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = reader;
        let msg = read_frame::<_, ServerMsg>(&mut reader).ok();
        let _ = tx.send((msg, reader));
    });
    match rx.recv_timeout(wait) {
        Ok((msg, reader)) => (msg, Some(reader)),
        Err(_) => (None, None),
    }
}

/// Sends `msg` and returns the first answer `pick` takes.
fn ask<T>(
    conn: &mut Conn,
    mut reader: Reader,
    msg: &ClientMsg,
    pick: impl Fn(ServerMsg) -> Option<T>,
) -> (T, Reader) {
    conn.send(msg).unwrap();
    loop {
        let (got, back) = next(reader, Duration::from_secs(10));
        reader = back.expect("the machine went quiet");
        if let Some(value) = pick(got.expect("the connection closed")) {
            return (value, reader);
        }
    }
}

#[test]
fn a_paired_device_attaches_until_its_pairing_is_taken_back() {
    let port = free_port();
    let mut machine = machine(port);
    let device = paired_device(&machine, port, false);
    let peers = inbound(&machine);
    assert_eq!(peers.len(), 1, "{peers:?}");
    let (name, fingerprint, scope) = peers[0].clone();
    // A second device, under another name, stays paired throughout.
    let other = common::home();
    let (mut inviting, code) = invite(&machine, false);
    let host = format!("127.0.0.1:{port}");
    ok(termada(
        other.path(),
        &["machine", "pair", &code, "--host", &host, "--name", "phone"],
    ));
    assert!(inviting.wait().unwrap().success());
    assert_eq!(inbound(&machine).len(), 2, "{:?}", inbound(&machine));
    assert_eq!(scope, "Full");
    assert!(
        authorized_keys(&machine).contains(&format!("gate --link {fingerprint}\"")),
        "{}",
        authorized_keys(&machine)
    );

    // The machine's daemon restarts: the device reaches it with the same keys.
    machine.kill9();
    machine.restart();
    let target = reached(device.path());
    let (mut conn, reader) = Conn::open_link(&target, &Hello::cli("test")).unwrap();
    assert!(!conn.server.view_only);
    let (_, reader) = ask(
        &mut conn,
        reader,
        &ClientMsg::Subscribe { from_seq: None },
        |m| matches!(m, ServerMsg::Snapshot { .. }).then_some(()),
    );

    // Taking the pairing back ends the open connection at once, saying why,
    // so the client stops trying.
    let out = ok(termada(machine.path(), &["machine", "revoke", &name]));
    assert!(out.contains("took back"), "{out}");
    let mut reader = reader;
    let reason = loop {
        match next(reader, Duration::from_secs(5)) {
            (Some(ServerMsg::Refused { reason }), _) => break reason,
            (Some(_), Some(back)) => reader = back,
            (None, Some(_)) => panic!("the connection ended without saying why"),
            (_, None) => panic!("the revoked connection stayed open"),
        }
    };
    assert!(reason.contains("took the pairing back"), "{reason}");
    let again = Conn::open_link(&target, &Hello::cli("test"));
    assert!(
        matches!(&again, Err(e) if e.to_string().contains("does not know this device")),
        "{again:?}"
    );
    assert_eq!(inbound(&machine).len(), 1);
    let keys = authorized_keys(&machine);
    assert!(
        !keys.contains(&format!("gate --link {fingerprint}\"")),
        "{keys}"
    );
    assert_eq!(keys.matches("gate --link").count(), 1, "{keys}");
    assert!(Conn::open_link(&reached(other.path()), &Hello::cli("test")).is_ok());
}

#[test]
fn the_last_device_revoked_is_told_why() {
    let port = free_port();
    let machine = machine(port);
    let device = paired_device(&machine, port, false);
    let name = inbound(&machine)[0].0.clone();
    let (mut conn, reader) = Conn::open_link(&reached(device.path()), &Hello::cli("test")).unwrap();
    let (_, mut reader) = ask(
        &mut conn,
        reader,
        &ClientMsg::Subscribe { from_seq: None },
        |m| matches!(m, ServerMsg::Snapshot { .. }).then_some(()),
    );
    // With nothing left paired the listener stops, after the device hears
    // why.
    ok(termada(machine.path(), &["machine", "revoke", &name]));
    let reason = loop {
        match next(reader, Duration::from_secs(5)) {
            (Some(ServerMsg::Refused { reason }), _) => break reason,
            (Some(_), Some(back)) => reader = back,
            (None, Some(_)) => panic!("the connection ended without saying why"),
            (_, None) => panic!("the revoked connection stayed open"),
        }
    };
    assert!(reason.contains("took the pairing back"), "{reason}");
}

#[test]
fn a_device_hears_its_machine_stop() {
    let port = free_port();
    let mut machine = machine(port);
    let device = paired_device(&machine, port, false);
    let (mut conn, reader) = Conn::open_link(&reached(device.path()), &Hello::cli("test")).unwrap();
    let (_, mut reader) = ask(
        &mut conn,
        reader,
        &ClientMsg::Subscribe { from_seq: None },
        |m| matches!(m, ServerMsg::Snapshot { .. }).then_some(()),
    );
    // Without a close from the machine, QUIC would wait out its 60 s idle
    // timeout before the device noticed.
    machine.stop();
    loop {
        match next(reader, Duration::from_secs(3)) {
            (Some(_), Some(back)) => reader = back,
            (None, Some(_)) => break,
            (_, None) => panic!("the link stayed open after its machine stopped"),
        }
    }
}

#[test]
fn an_invite_right_after_the_last_revoke_listens() {
    let port = free_port();
    let machine = machine(port);
    let device = paired_device(&machine, port, false);
    let (mut conn, reader) = Conn::open_link(&reached(device.path()), &Hello::cli("test")).unwrap();
    let _ = ask(
        &mut conn,
        reader,
        &ClientMsg::Subscribe { from_seq: None },
        |m| matches!(m, ServerMsg::Snapshot { .. }).then_some(()),
    );
    let name = inbound(&machine)[0].0.clone();
    ok(termada(machine.path(), &["machine", "revoke", &name]));
    let (mut inviting, code) = invite(&machine, false);
    let again = common::home();
    let out = ok(pair(again.path(), &code, port));
    assert!(out.contains("paired with"), "{out}");
    let _ = inviting.wait();
}

#[test]
fn a_view_only_device_looks_but_cannot_change_anything() {
    let port = free_port();
    let machine = machine(port);
    let device = paired_device(&machine, port, true);
    assert_eq!(inbound(&machine)[0].2, "View");

    let (mut conn, reader) = Conn::open_link(&reached(device.path()), &Hello::cli("test")).unwrap();
    assert!(conn.server.view_only);
    let id = CommandId::new();
    let (model, reader) = ask(
        &mut conn,
        reader,
        &ClientMsg::Query {
            id,
            query: Query::Model,
        },
        |m| match m {
            ServerMsg::QueryResult { result, .. } => Some(result),
            _ => None,
        },
    );
    assert!(model.is_ok(), "{model:?}");
    let command = ClientMsg::Command {
        id: CommandId::new(),
        command: Command::WorkspaceNew {
            label: None,
            cwd: machine.path().to_path_buf(),
            argv: vec![],
        },
    };
    let (reply, _) = ask(&mut conn, reader, &command, |m| match m {
        ServerMsg::Reply { result, .. } => Some(result),
        _ => None,
    });
    let refused = reply.expect_err("a view-only device made a workspace");
    assert!(refused.to_string().contains("view-only"), "{refused}");
}

#[test]
fn a_view_only_device_neither_resizes_nor_scrolls_a_pane() {
    let port = free_port();
    let machine = machine(port);
    let device = paired_device(&machine, port, true);
    let mut local = common::Client::ready(&machine.sock());
    let pane = common::open(
        &mut local,
        machine.path(),
        &["sh", "-c", "seq 200; sleep 60"],
    );
    // Sized by the machine's own client, which then lets go of it.
    local.attach(pane, common::SMALL);
    while !matches!(local.recv(), ServerMsg::Frame(f) if f.size == common::SMALL) {}
    local.send(&ClientMsg::Detach { pane });

    let (conn, mut reader) = Conn::open_link(&reached(device.path()), &Hello::cli("test")).unwrap();
    let view = common::BIG;
    for msg in [
        ClientMsg::Attach { pane, view },
        ClientMsg::ViewSize { pane, view },
        ClientMsg::Scroll { pane, lines: 5 },
    ] {
        conn.send(&msg).unwrap();
    }
    let mut last = None;
    while let (Some(msg), Some(back)) = next(reader, Duration::from_secs(1)) {
        if let ServerMsg::Frame(f) = msg {
            last = Some(f);
        }
        reader = back;
    }
    let frame = last.expect("no frames reached the device");
    assert_eq!(
        frame.size,
        common::SMALL,
        "a view-only device resized the pane"
    );
    assert_eq!(
        frame.scroll_offset, 0,
        "a view-only device scrolled the pane"
    );
}

#[test]
fn screens_reach_a_device_as_numbered_frames_newest_last() {
    use termada_proto::{InputEvent, KeyCode, KeyInput, to_cbor};

    let port = free_port();
    let machine = machine(port);
    let device = paired_device(&machine, port, false);
    let mut local = common::Client::ready(&machine.sock());
    let pane = common::open(
        &mut local,
        machine.path(),
        &["sh", "-c", "seq 50; exec cat"],
    );

    let (conn, mut reader) = Conn::open_link(&reached(device.path()), &Hello::cli("test")).unwrap();
    let view = common::BIG;
    conn.send(&ClientMsg::Attach { pane, view }).unwrap();
    let mut rows: std::collections::BTreeMap<u16, String> = Default::default();
    let (mut newest, mut largest) = (0, 0);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut typed = false;
    while !rows.values().any(|r| r.contains("typed-over-link")) {
        // Typed once the first screen shows, so its echo cannot come
        // before the output of a shell that is slow to start.
        if !typed && rows.values().any(|r| r.trim() == "50") {
            for c in "typed-over-link".chars() {
                let input = InputEvent::Key(KeyInput::press(KeyCode::Char(c)));
                conn.send(&ClientMsg::Input { pane, view, input }).unwrap();
            }
            typed = true;
        }
        assert!(std::time::Instant::now() < deadline, "no echo: {rows:?}");
        let (got, back) = next(reader, Duration::from_secs(5));
        reader = back.expect("the machine went quiet");
        let Some(ServerMsg::Frame(frame)) = got else {
            continue;
        };
        assert!(
            frame.number > newest,
            "frame {} after {newest}",
            frame.number
        );
        newest = frame.number;
        largest = largest.max(to_cbor(&frame).unwrap().len());
        if frame.full {
            rows.clear();
        }
        for (y, row) in &frame.rows {
            let text = row
                .iter()
                .map(|c| if c.text.is_empty() { " " } else { &c.text })
                .collect();
            rows.insert(*y, text);
        }
    }
    // The whole first screen is larger than one datagram, so it came on a
    // stream; the echo after it came as small frames.
    assert!(largest > 1500, "largest frame {largest} bytes");
    assert!(rows.values().any(|r| r.trim() == "50"), "{rows:?}");
}

#[test]
fn a_pane_image_reaches_a_device_over_link() {
    use termada_proto::{CommandId, Query, QueryReply};

    let port = free_port();
    let machine = machine(port);
    let device = paired_device(&machine, port, false);
    let mut local = common::Client::ready(&machine.sock());
    // A one-pixel image shown two columns wide.
    let draw = r"printf '\033_Ga=T,f=24,s=1,v=1,c=2,r=1,q=2;AAAA\033\\'; exec cat";
    let pane = common::open(&mut local, machine.path(), &["sh", "-c", draw]);

    let (mut conn, mut reader) =
        Conn::open_link(&reached(device.path()), &Hello::cli("test")).unwrap();
    let view = common::BIG;
    conn.send(&ClientMsg::Attach { pane, view }).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let placed = loop {
        assert!(std::time::Instant::now() < deadline, "no image placed");
        let (got, back) = next(reader, Duration::from_secs(5));
        reader = back.expect("the machine went quiet");
        if let Some(ServerMsg::Frame(frame)) = got
            && let Some(placed) = frame.images.first()
        {
            break *placed;
        }
    };
    assert_eq!((placed.cols, placed.rows), (2, 1));
    let id = CommandId::new();
    let query = Query::Image {
        pane,
        image: placed.image,
    };
    let (reply, _) = ask(
        &mut conn,
        reader,
        &ClientMsg::Query { id, query },
        |msg| match msg {
            ServerMsg::QueryResult { id: got, result } if got == id => Some(result),
            _ => None,
        },
    );
    let Ok(QueryReply::Image(Some(data))) = reply else {
        panic!("no pixels: {reply:?}");
    };
    assert_eq!((data.width, data.height, data.data.len()), (1, 1, 3));
}

#[test]
fn a_second_device_cannot_take_a_paired_name() {
    let port = free_port();
    let machine = machine(port);
    let first = common::home();
    let (mut inviting, code) = invite(&machine, false);
    ok(pair_as(first.path(), &code, port, "same"));
    assert!(inviting.wait().unwrap().success());
    let (devices, keys) = (inbound(&machine), authorized_keys(&machine));

    let second = common::home();
    let (mut inviting, code) = invite(&machine, false);
    let out = pair_as(second.path(), &code, port, "same");
    inviting.kill().ok();
    inviting.wait().ok();

    assert!(!out.status.success());
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("another device is already paired"), "{said}");
    assert_eq!(inbound(&machine), devices);
    assert_eq!(authorized_keys(&machine), keys);
}

#[test]
fn a_machine_that_cannot_answer_records_nothing() {
    let port = free_port();
    let mut machine = machine(port);
    machine.restart_with_env(&[("USER", "")]);
    let keys = authorized_keys(&machine);

    let device = common::home();
    let (mut inviting, code) = invite(&machine, false);
    let out = pair(device.path(), &code, port);
    inviting.kill().ok();
    inviting.wait().ok();

    assert!(!out.status.success());
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("cannot pair"), "{said}");
    assert!(inbound(&machine).is_empty());
    assert_eq!(authorized_keys(&machine), keys);
}

#[test]
fn a_folder_on_another_machine_is_found_there() {
    let port = free_port();
    let machine = machine(port);
    let device = paired_device(&machine, port, false);
    let name = reached(device.path()).name;
    let far = machine.path().join("far");
    std::fs::create_dir(&far).unwrap();
    let open = |dir: &str| {
        termada(
            device.path(),
            &["--machine", &name, "workspace", "new", "--cwd", dir],
        )
    };

    ok(open("~/far"));
    let listed = ok(termada(machine.path(), &["workspace", "list", "--json"]));
    assert!(listed.contains(far.to_str().unwrap()), "{listed}");

    let missing = open("~/nowhere");
    assert!(!missing.status.success());
    let said = String::from_utf8_lossy(&missing.stderr);
    assert!(said.contains("no folder ~/nowhere"), "{said}");
}

#[test]
fn five_wrong_codes_withdraw_the_invitation() {
    let port = free_port();
    let machine = machine(port);
    let device = common::home();
    let (mut inviting, code) = invite(&machine, false);
    // Same shape, different symbols.
    let wrong = format!(
        "{}{}",
        if code.starts_with('2') { "3" } else { "2" },
        &code[1..]
    );
    for _ in 0..5 {
        let out = pair(device.path(), &wrong, port);
        assert!(!out.status.success());
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(said.contains("wrong code"), "{said}");
    }
    let out = pair(device.path(), &code, port);
    assert!(
        !out.status.success(),
        "the right code worked after five wrong ones"
    );
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(said.contains("no invitation is open"), "{said}");
    assert!(inbound(&machine).is_empty());
    let _ = inviting.kill();
    let _ = inviting.wait();
}

#[test]
fn an_invite_listens_once_its_port_is_free_again() {
    // Dual-stack, so it holds the port for IPv4 too; picked by binding, so
    // no other test takes it first.
    let blocker = std::net::UdpSocket::bind(("::", 0)).unwrap();
    let port = blocker.local_addr().unwrap().port();
    let machine = machine(port);
    let out = termada(machine.path(), &["machine", "invite"]);
    assert!(!out.status.success(), "invited on a port in use");
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(said.contains("cannot listen"), "{said}");
    drop(blocker);
    let (mut inviting, code) = invite(&machine, false);
    assert!(!code.is_empty());
    let _ = inviting.kill();
    let _ = inviting.wait();
}

/// A stand-in for ssh: runs the command the machine's `authorized_keys`
/// forces for the key given with `-i`, as sshd would, in the machine's home.
const FAKE_SSH: &str = r#"#!/bin/sh
key=""
while [ $# -gt 0 ]; do
  case "$1" in
    -i) key="$2"; shift 2 ;;
    -o) shift 2 ;;
    -T) shift ;;
    *) break ;;
  esac
done
pub=$(cut -d' ' -f1,2 "$key.pub")
line=$(grep -F "$pub" "$MACHINE_HOME/.ssh/authorized_keys") || {
  echo "Permission denied (publickey)." >&2
  exit 255
}
cmd=$(printf '%s\n' "$line" | sed 's/^restrict,command="\([^"]*\)".*/\1/')
exec env -i PATH="$PATH" HOME="$MACHINE_HOME" TERMADA_HOME="$MACHINE_HOME" \
  HERDR_SOCKET_PATH="$MACHINE_HOME/no-herdr.sock" sh -c "$cmd"
"#;

fn fake_ssh(dir: &Path) -> PathBuf {
    let path = dir.join("fake-ssh");
    std::fs::write(&path, FAKE_SSH).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[test]
fn with_udp_blocked_the_device_reaches_the_machine_over_ssh() {
    if std::process::Command::new("ssh-keygen")
        .arg("-?")
        .output()
        .is_err()
    {
        eprintln!("ssh-keygen is missing; the ssh fallback is not made");
        return;
    }
    let port = free_port();
    let machine = machine(port);
    let device = paired_device(&machine, port, true);
    let list = ok(termada(device.path(), &["machine", "list"]));
    assert!(list.contains("ssh fallback"), "{list}");

    // Nothing answers UDP at the machine's address any more.
    let silent = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let file = device.path().join("state/link/machines.json");
    let text = std::fs::read_to_string(&file).unwrap();
    let moved = text.replace(
        &format!("127.0.0.1:{port}"),
        &silent.local_addr().unwrap().to_string(),
    );
    std::fs::write(&file, moved).unwrap();

    // Removing the machine asks it, over ssh, to drop this device; the
    // gate gives the connection the device's own (view-only) access, which
    // may remove itself.
    let bin = tempfile::tempdir().unwrap();
    let name = inbound(&machine)[0].0.clone();
    let machine_name = reached(device.path()).name;
    let out = termada_process(device.path(), &["machine", "remove", &machine_name])
        .env("TERMADA_SSH", fake_ssh(bin.path()))
        .env("MACHINE_HOME", machine.path())
        .output()
        .unwrap();
    let said = ok(out);
    assert!(said.contains("it dropped this device"), "{said}");
    assert!(inbound(&machine).is_empty(), "{name} is still paired");
    assert!(!authorized_keys(&machine).contains("gate --link"));
    let list = ok(termada(device.path(), &["machine", "list"]));
    assert!(list.contains("no paired machines"), "{list}");
}

#[test]
fn a_revoked_device_on_the_ssh_path_is_cut_off() {
    let machine = Daemon::start_for_pairing(|_| {});
    let fingerprint = "ab".repeat(32);
    let mut c = common::Client::ready(&machine.sock());
    c.command(Command::PeerPair {
        peer: termada_proto::Peer {
            fingerprint: fingerprint.clone(),
            name: "laptop".into(),
            scope: termada_proto::Scope::Full,
            ssh_key: None,
            paired_ms: 0,
        },
    })
    .unwrap();
    // What the device's ssh key runs.
    let mut gate = termada_process(machine.path(), &["gate", "--link", &fingerprint])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut to = gate.stdin.take().unwrap();
    let from = gate.stdout.take().unwrap();
    termada_proto::write_frame(&mut to, &ClientMsg::Hello(Hello::tui("laptop"))).unwrap();
    termada_proto::write_frame(&mut to, &ClientMsg::Subscribe { from_seq: None }).unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut from = from;
        while let Ok(msg) = read_frame::<_, ServerMsg>(&mut from) {
            let _ = tx.send(msg);
        }
    });
    let hello = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(matches!(hello, ServerMsg::Hello(_)), "{hello:?}");

    c.command(Command::PeerRevoke {
        peer: "laptop".into(),
    })
    .unwrap();
    // Told why, then nothing more: the gate ends though the device keeps
    // its side open.
    let refused = rx
        .iter()
        .find(|m| matches!(m, ServerMsg::Refused { .. }))
        .expect("the gate ended without saying why");
    assert!(
        matches!(&refused, ServerMsg::Refused { reason } if reason.contains("took the pairing back"))
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while gate.try_wait().unwrap().is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "the revoked gate stayed open"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(to);
    // A new connection with that key is refused.
    let again = termada_process(machine.path(), &["gate", "--link", &fingerprint])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut again = again;
    termada_proto::write_frame(
        again.stdin.as_mut().unwrap(),
        &ClientMsg::Hello(Hello::tui("laptop")),
    )
    .unwrap();
    let answer = read_frame::<_, ServerMsg>(again.stdout.as_mut().unwrap()).unwrap();
    assert!(
        matches!(&answer, ServerMsg::Refused { reason } if reason.contains("does not know this device")),
        "{answer:?}"
    );
    let _ = again.kill();
    let _ = again.wait();
}

#[test]
fn closing_a_linked_terminal_gives_the_remaining_window_its_size() {
    let port = free_port();
    let machine = machine(port);
    let device = common::InnerHome(paired_device(&machine, port, false));
    let mut phone = common::Client::ready(&machine.sock());
    let program = "printf '\\033[?1049hREADY\\n'; exec sleep 60";
    let pane = common::open(&mut phone, machine.path(), &["sh", "-c", program]);
    phone.attach(pane, common::SMALL);
    phone.wait_screen(pane, Duration::from_secs(5), |s| {
        s.size == common::SMALL && s.alt_screen && s.has_line("READY")
    });

    let outer = Daemon::start();
    let mut desktop = common::Client::ready(&outer.sock());
    let home = format!("TERMADA_HOME={}", device.path().display());
    let terminal = common::open(&mut desktop, outer.path(), &["env", &home, common::BIN]);
    desktop.attach(terminal, common::BIG);
    desktop.wait_screen(terminal, Duration::from_secs(15), |s| s.shows("READY"));
    phone.wait_screen(pane, Duration::from_secs(5), |s| {
        s.size.cols > common::SMALL.cols
    });

    // The host terminal hangs up without a quit key. The phone sends no input.
    desktop
        .command(Command::PaneClose { pane: terminal })
        .unwrap();
    phone.wait_screen(pane, Duration::from_secs(5), |s| {
        s.size == common::SMALL && s.alt_screen && s.has_line("READY")
    });
}

#[test]
fn a_paired_machine_joins_the_sidebar_and_takes_typing() {
    // Declared first so it drops last: the client must be gone before its
    // daemon is killed, or it starts another.
    let device = common::InnerHome(common::home());
    let port = free_port();
    let mut machine = machine(port);
    let far_cwd = machine.path().join("farcwd");
    std::fs::create_dir_all(&far_cwd).unwrap();
    let mut far = common::Client::ready(&machine.sock());
    let far_pane = common::open(&mut far, &far_cwd, &[]);

    let (mut inviting, code) = invite(&machine, false);
    ok(pair(device.path(), &code, port));
    assert!(inviting.wait().unwrap().success());

    let outer = Daemon::start();
    let cwd = outer.path().join("clientcwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let mut c = common::Client::ready(&outer.sock());
    let home = format!("TERMADA_HOME={}", device.path().display());
    let pane = common::open(&mut c, &cwd, &["env", &home, "SHELL=/bin/sh", common::BIN]);
    c.attach(pane, common::BIG);
    // The far workspace is the one `open` labels "t". The device's own
    // daemon is empty, but with a machine paired the window opens no
    // workspace where it started.
    c.wait_screen(pane, Duration::from_secs(15), |s| s.shows(" t   "));
    c.drain(Duration::from_secs(1));
    let screen = c.wait_screen(pane, Duration::from_secs(1), |_| true);
    assert!(
        !screen.shows("clientcwd"),
        "a workspace opened where the window started:\n{}",
        screen.dump()
    );

    // The machine steers its clients to its pane; typing then runs there.
    ok(termada(
        machine.path(),
        &["pane", "focus", &far_pane.to_string()],
    ));
    c.wait_screen(pane, Duration::from_secs(10), |s| {
        s.current_workspace().as_deref() == Some("t")
    });
    c.type_text(pane, common::BIG, "echo far-$((6*7))\n");
    wait_text(&mut far, far_pane, "far-42");

    // The machine's daemon restarts: the client hears it stop, reconnects
    // within seconds, and typing reaches the same pane again.
    drop(far);
    machine.stop();
    c.wait_screen(pane, Duration::from_secs(5), |s| {
        s.shows("reconnecting") || s.shows("offline")
    });
    machine.restart();
    c.wait_screen(pane, Duration::from_secs(10), |s| {
        s.shows("farcwd") && !s.shows("reconnecting") && !s.shows("offline")
    });
    c.type_text(pane, common::BIG, "echo again-$((6*7))\n");
    let mut far = common::Client::ready(&machine.sock());
    wait_text(&mut far, far_pane, "again-42");
}

/// Waits up to 5 s for `pane`'s text to contain `text`.
fn wait_text(client: &mut common::Client, pane: termada_proto::PaneId, text: &str) {
    let mut said = String::new();
    for _ in 0..50 {
        said = client.pane_text(pane, 0);
        if said.contains(text) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("{text} never showed; the pane says:\n{said}");
}

#[test]
fn a_paired_machine_that_is_down_leaves_the_sidebar_working() {
    let device = common::InnerHome(common::home());
    let port = free_port();
    let machine = machine(port);
    let (mut inviting, code) = invite(&machine, false);
    ok(pair(device.path(), &code, port));
    assert!(inviting.wait().unwrap().success());
    let name = reached(device.path()).name;
    drop(machine);

    let outer = Daemon::start();
    let cwd = outer.path().join("clientcwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let mut c = common::Client::ready(&outer.sock());
    let home = format!("TERMADA_HOME={}", device.path().display());
    // The ssh fallback is tried too; a stand-in fails it at once.
    let pane = common::open(
        &mut c,
        &cwd,
        &[
            "env",
            &home,
            "SHELL=/bin/sh",
            "TERMADA_SSH=/bin/false",
            common::BIN,
        ],
    );
    c.attach(pane, common::BIG);
    // With no machine holding work, the window opens one where it
    // started, and its shell answers.
    c.wait_screen(pane, Duration::from_secs(15), |s| {
        s.shows("clientcwd") && s.shows("$")
    });
    // The machine that is down asks nothing of the user: once its first
    // try has failed, the bar neither says it is unreachable nor that it
    // is still connecting.
    c.drain(Duration::from_secs(4));
    let screen = c.wait_screen(pane, Duration::from_secs(1), |_| true);
    assert!(
        !screen.shows(&format!("{name} unreachable")) && !screen.shows("Connecting to"),
        "the bar still speaks of the machine that is down:\n{}",
        screen.dump()
    );
}

#[test]
fn a_far_pane_shows_its_last_screen_while_its_machine_is_down() {
    let device = common::InnerHome(common::home());
    let port = free_port();
    let mut machine = machine(port);
    let far_cwd = machine.path().join("farcwd");
    std::fs::create_dir_all(&far_cwd).unwrap();
    let mut far = common::Client::ready(&machine.sock());
    let far_pane = common::open(&mut far, &far_cwd, &[]);
    let (mut inviting, code) = invite(&machine, false);
    ok(pair(device.path(), &code, port));
    assert!(inviting.wait().unwrap().success());
    let name = reached(device.path()).name;

    let outer = Daemon::start();
    let cwd = outer.path().join("clientcwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let mut c = common::Client::ready(&outer.sock());
    let home = format!("TERMADA_HOME={}", device.path().display());
    let argv = [
        "env",
        home.as_str(),
        "SHELL=/bin/sh",
        "TERMADA_SSH=/bin/false",
        common::BIN,
    ];
    let first = common::open(&mut c, &cwd, &argv);
    c.attach(first, common::BIG);
    // The far workspace, which `open` labels "t", joins the projects.
    c.wait_screen(first, Duration::from_secs(15), |s| s.shows(" t   "));
    ok(termada(
        machine.path(),
        &["pane", "focus", &far_pane.to_string()],
    ));
    c.wait_screen(first, Duration::from_secs(10), |s| {
        s.current_workspace().as_deref() == Some("t")
    });
    c.type_text(first, common::BIG, "echo far-$((6*7))\n");
    c.wait_screen(first, Duration::from_secs(10), |s| s.shows("far-42"));
    // The window closes on purpose, then the machine goes down.
    ok(termada(device.path(), &["detach"]));
    let views = device.path().join("state/views");
    let dir = std::fs::read_dir(&views)
        .unwrap()
        .flatten()
        .next()
        .expect("the window kept a view")
        .path();
    let id = dir.file_name().unwrap().to_str().unwrap().to_owned();
    drop(far);
    machine.stop();

    // Back without the machine, the window shows the pane's last text.
    let mut again = argv.to_vec();
    // The last screen must stay dim even in a monochrome terminal.
    again.insert(1, "NO_COLOR=1");
    again.extend(["attach", "--view", &id]);
    let second = common::open(&mut c, &cwd, &again);
    c.attach(second, common::BIG);
    let unreachable = format!("{name} unreachable");
    let screen = c.wait_screen(second, Duration::from_secs(15), |s| {
        s.shows("far-42") && s.shows("○ offline") && !s.shows(&unreachable)
    });
    // Drawn faint: it is the last screen seen, not the pane now.
    let (y, line) = screen
        .lines()
        .into_iter()
        .enumerate()
        .find(|(_, l)| l.contains("far-42"))
        .unwrap();
    let x = line[..line.find("far-42").unwrap()].chars().count();
    let cell = screen.rows[y]
        .iter()
        .filter(|c| c.width > 0)
        .nth(x)
        .unwrap();
    assert_ne!(
        cell.style.attrs & termada_proto::attr::FAINT,
        0,
        "{}",
        screen.dump()
    );
}

// Linux only: it stands in Wayland's clipboard tool, and macOS reads its
// clipboard's image through AppleScript.
#[cfg(target_os = "linux")]
#[test]
fn ctrl_v_with_an_image_types_its_path_on_the_far_machine() {
    let device = common::InnerHome(common::home());
    let port = free_port();
    let machine = machine(port);
    let far_cwd = machine.path().join("farcwd");
    std::fs::create_dir_all(&far_cwd).unwrap();
    let mut far = common::Client::ready(&machine.sock());
    let far_pane = common::open(&mut far, &far_cwd, &[]);
    let (mut inviting, code) = invite(&machine, false);
    ok(pair(device.path(), &code, port));
    assert!(inviting.wait().unwrap().success());

    // A stand-in wl-paste hands out a PNG while `mode` says image.
    let tools = device.path().join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend((0..=255u8).cycle().take(5000));
    std::fs::write(tools.join("shot.png"), &png).unwrap();
    std::fs::write(tools.join("mode"), "image").unwrap();
    let script = format!(
        "#!/bin/sh\n[ \"$(cat {dir}/mode)\" = image ] || exit 1\ncase \"$*\" in *image/png*) cat {dir}/shot.png ;; *) exit 1 ;; esac\n",
        dir = tools.display()
    );
    let wl_paste = tools.join("wl-paste");
    std::fs::write(&wl_paste, script).unwrap();
    std::fs::set_permissions(&wl_paste, std::fs::Permissions::from_mode(0o755)).unwrap();

    let outer = Daemon::start();
    let cwd = outer.path().join("clientcwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let mut c = common::Client::ready(&outer.sock());
    let home = format!("TERMADA_HOME={}", device.path().display());
    let path = format!("PATH={}:/usr/bin:/bin", tools.display());
    let argv = [
        "env",
        home.as_str(),
        path.as_str(),
        "WAYLAND_DISPLAY=stand-in",
        "SHELL=/bin/sh",
        "TERMADA_SSH=/bin/false",
        common::BIN,
    ];
    let pane = common::open(&mut c, &cwd, &argv);
    c.attach(pane, common::BIG);
    // The far workspace, which `open` labels "t", joins the projects.
    c.wait_screen(pane, Duration::from_secs(15), |s| s.shows(" t   "));
    ok(termada(
        machine.path(),
        &["pane", "focus", &far_pane.to_string()],
    ));
    c.wait_screen(pane, Duration::from_secs(10), |s| {
        s.current_workspace().as_deref() == Some("t")
    });
    let ctrl_v =
        termada_proto::KeyInput::new(termada_proto::KeyCode::Char('v'), termada_proto::Mods::CTRL);

    // The image goes to the far machine and its path is typed there.
    c.type_text(pane, common::BIG, "wc -c ");
    c.key(pane, common::BIG, ctrl_v.clone());
    wait_text(&mut far, far_pane, "attachments/");
    c.type_text(pane, common::BIG, "\n");
    wait_text(&mut far, far_pane, &format!("{} ", png.len()));
    let text = far.pane_text(far_pane, 0);
    let path = text
        .split_whitespace()
        .find(|w| w.contains("/attachments/") && !w.starts_with("wc"))
        .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), png);

    // With no image on the clipboard, ctrl+v reaches the program.
    std::fs::write(tools.join("mode"), "text").unwrap();
    c.type_text(
        pane,
        common::BIG,
        "stty raw -echo; head -c1 | od -An -c; stty sane\n",
    );
    std::thread::sleep(Duration::from_millis(500));
    c.key(pane, common::BIG, ctrl_v);
    wait_text(&mut far, far_pane, "026");
}

#[test]
fn a_copy_on_the_machine_reaches_the_device_typing_there() {
    // A stand-in for the tool that reads the clipboard's text prints what
    // `clip` holds.
    let tools = tempfile::tempdir().unwrap();
    let clip = tools.path().join("clip");
    std::fs::write(&clip, "there before").unwrap();
    let paste = if cfg!(target_os = "macos") {
        "pbpaste"
    } else {
        "wl-paste"
    };
    let paste = tools.path().join(paste);
    std::fs::write(&paste, format!("#!/bin/sh\ncat {}\n", clip.display())).unwrap();
    std::fs::set_permissions(&paste, std::fs::Permissions::from_mode(0o755)).unwrap();
    let port = free_port();
    let mut machine = machine(port);
    let path = format!(
        "{}:{}",
        tools.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    machine.restart_with_env(&[("WAYLAND_DISPLAY", "stand-in"), ("PATH", &path)]);
    let device = paired_device(&machine, port, false);
    let mut far = common::Client::ready(&machine.sock());
    let pane = common::open(&mut far, machine.path(), &[]);

    // The device types into a pane there, then a program there copies.
    let (conn, reader) = Conn::open_link(&reached(device.path()), &Hello::tui("test")).unwrap();
    let key = termada_proto::KeyInput::press(termada_proto::KeyCode::Char('x'));
    conn.send(&ClientMsg::Input {
        pane,
        view: common::BIG,
        input: termada_proto::InputEvent::Key(key),
    })
    .unwrap();
    std::thread::sleep(Duration::from_secs(1));
    std::fs::write(&clip, "copied there").unwrap();

    let mut reader = reader;
    let copied = loop {
        match next(reader, Duration::from_secs(10)) {
            (Some(ServerMsg::Clipboard { text, .. }), _) => break text,
            (Some(_), Some(back)) => reader = back,
            _ => panic!("no copy reached the device"),
        }
    };
    assert_eq!(copied, "copied there");
}

/// A Python server on a free loopback port that prints the port and
/// answers every request with `hello-from-far`.
const WEB: &str = "import socket
s = socket.socket(); s.bind(('127.0.0.1', 0)); s.listen()
print('port', s.getsockname()[1], flush=True)
while True:
    c, _ = s.accept(); c.recv(65536); c.sendall(b'HTTP/1.0 200 OK\\r\\nContent-Type: text/html\\r\\n\\r\\nhello-from-far'); c.close()";

/// Opens a pane on `far` running [`WEB`], with the port it listens on.
fn far_web(far: &mut common::Client, dir: &Path) -> (termada_proto::PaneId, u16) {
    let pane = common::open(far, dir, &["sh", "-c", &format!("python3 -c \"{WEB}\"")]);
    for _ in 0..100 {
        let text = far.pane_text(pane, 0);
        if let Some(port) = text
            .lines()
            .find_map(|l| l.trim().strip_prefix("port "))
            .and_then(|p| p.trim().parse().ok())
        {
            return (pane, port);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("the server never said its port");
}

/// What a plain HTTP request to `address` gets back.
fn http_get(address: std::net::SocketAddr) -> String {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(address).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(b"GET / HTTP/1.0\r\n\r\n").unwrap();
    let mut said = String::new();
    s.read_to_string(&mut said).unwrap();
    said
}

#[test]
fn a_far_server_answers_through_a_forwarded_port() {
    let port = free_port();
    let machine = machine(port);
    let device = paired_device(&machine, port, false);
    let mut far = common::Client::ready(&machine.sock());
    let dir = tempfile::tempdir().unwrap();
    let (pane, web) = far_web(&mut far, dir.path());

    let (conn, _reader) = Conn::open_link(&reached(device.path()), &Hello::cli("test")).unwrap();
    let tunnels = conn.tunnels().expect("a link connection forwards ports");
    let local = tunnels.forward(pane, web).unwrap();
    assert!(local.ip().is_loopback(), "{local}");
    // Two at once, then once more: each connection is its own stream.
    let both: Vec<_> = (0..2)
        .map(|_| std::thread::spawn(move || http_get(local)))
        .collect();
    for said in both {
        assert!(said.join().unwrap().contains("hello-from-far"));
    }
    assert!(http_get(local).contains("hello-from-far"));
    // Asking again gives the same local port.
    assert_eq!(tunnels.forward(pane, web).unwrap(), local);

    // A port the pane's programs do not listen on is refused.
    let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let other = other.local_addr().unwrap().port();
    let refused = tunnels.forward(pane, other).unwrap_err();
    assert!(refused.contains("does not listen"), "{refused}");

    // A device that may only look cannot open one.
    let viewer = paired_device(&machine, port, true);
    let (conn, _reader) = Conn::open_link(&reached(viewer.path()), &Hello::cli("test")).unwrap();
    let refused = conn.tunnels().unwrap().forward(pane, web).unwrap_err();
    assert!(refused.contains("look only"), "{refused}");
}

#[test]
fn the_preview_tab_opens_a_far_server_here() {
    let device = common::InnerHome(common::home());
    let port = free_port();
    let machine = machine(port);
    let mut far = common::Client::ready(&machine.sock());
    let far_dir = machine.path().join("farweb");
    std::fs::create_dir_all(&far_dir).unwrap();
    let (far_pane, web) = far_web(&mut far, &far_dir);
    let (mut inviting, code) = invite(&machine, false);
    ok(pair(device.path(), &code, port));
    assert!(inviting.wait().unwrap().success());

    // A stand-in for the system's opener records what it is asked to open.
    let tools = device.path().join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    let opened = tools.join("opened");
    let opener = tools.join(if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    });
    std::fs::write(
        &opener,
        format!("#!/bin/sh\necho \"$1\" >> {}\n", opened.display()),
    )
    .unwrap();
    std::fs::set_permissions(&opener, std::fs::Permissions::from_mode(0o755)).unwrap();

    let outer = Daemon::start();
    let cwd = outer.path().join("clientcwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let mut c = common::Client::ready(&outer.sock());
    let home = format!("TERMADA_HOME={}", device.path().display());
    let path = format!("PATH={}:/usr/bin:/bin", tools.display());
    let argv = [
        "env",
        "-u",
        "SSH_CONNECTION",
        "-u",
        "SSH_TTY",
        "-u",
        "MOSH",
        "-u",
        "TERM_PROGRAM",
        home.as_str(),
        path.as_str(),
        "SHELL=/bin/sh",
        "TERMADA_SSH=/bin/false",
        common::BIN,
    ];
    let pane = common::open(&mut c, &cwd, &argv);
    c.attach(pane, common::BIG);
    // The far workspace, which `open` labels "t", joins the projects.
    c.wait_screen(pane, Duration::from_secs(15), |s| s.shows(" t   "));
    ok(termada(
        machine.path(),
        &["pane", "focus", &far_pane.to_string()],
    ));
    c.wait_screen(pane, Duration::from_secs(10), |s| {
        s.current_workspace().as_deref() == Some("t")
    });
    // prefix d opens the panel; 3 is Processes; Enter opens its page.
    let key = |c: &mut common::Client, code, mods| {
        c.key(pane, common::BIG, termada_proto::KeyInput::new(code, mods));
    };
    use termada_proto::{KeyCode, Mods};
    key(&mut c, KeyCode::Char('b'), Mods::CTRL);
    key(&mut c, KeyCode::Char('d'), Mods::NONE);
    key(&mut c, KeyCode::Char('3'), Mods::NONE);
    let listed = format!(":{web}");
    c.wait_screen(pane, Duration::from_secs(10), |s| s.shows(&listed));
    key(&mut c, KeyCode::Enter, Mods::NONE);
    let mut url = String::new();
    for _ in 0..100 {
        url = std::fs::read_to_string(&opened).unwrap_or_default();
        if !url.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let local: u16 = url
        .trim()
        .strip_prefix("http://localhost:")
        .and_then(|p| p.trim_end_matches('/').parse().ok())
        .unwrap_or_else(|| panic!("opened {url:?}"));
    // Both run on this host, so the far port is taken here: a forwarded
    // one is another.
    assert_ne!(
        local, web,
        "opened the far port itself, not through the link"
    );
    let said = http_get(std::net::SocketAddr::from(([127, 0, 0, 1], local)));
    assert!(said.contains("hello-from-far"), "{said}");
}

/// How `device` reaches its machine as an archive store.
fn store_reach(device: &Path) -> termada_link::store::Reach {
    let m = reached(device);
    termada_link::store::Reach {
        name: m.name,
        fingerprint: m.fingerprint,
        addresses: m.addresses,
        identity: m.identity,
    }
}

fn block_on<T>(work: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(work)
}

#[test]
fn a_paired_machine_keeps_what_a_device_stores() {
    use termada_link::store::MachineStore;

    let port = free_port();
    let machine = machine(port);
    let device = paired_device(&machine, port, false);
    let (_, fingerprint, _) = inbound(&machine).remove(0);
    let kept = machine
        .path()
        .join("data/archive/devices")
        .join(&fingerprint);
    let bytes: Vec<u8> = (0..3 * 1024 * 1024_u32).map(|i| (i % 253) as u8).collect();
    let file = device.path().join("s1.termada");
    std::fs::write(&file, &bytes).unwrap();
    let (sha, _) = termada_archive::bundle::sha256_file(&file).unwrap();

    block_on(async {
        let store = MachineStore::connect(&store_reach(device.path()))
            .await
            .unwrap();
        store.put(&file, "s1.termada").await.unwrap();
        assert_eq!(
            store.check("s1.termada").await.unwrap(),
            (sha.clone(), bytes.len() as u64)
        );
        assert_eq!(std::fs::read(kept.join("s1.termada")).unwrap(), bytes);
        assert_eq!(store.list().await.unwrap(), vec!["s1.termada".to_owned()]);
        let mut back = Vec::new();
        assert_eq!(store.get_into("s1.termada", &mut back).await.unwrap(), sha);
        assert_eq!(back, bytes);

        // A put cut off after 1 MB goes on from there: the bytes already
        // on the machine stay as they are.
        let mb = 1024 * 1024;
        std::fs::write(kept.join(".s2.termada.partial"), vec![0_u8; mb]).unwrap();
        store.put(&file, "s2.termada").await.unwrap();
        let stored = std::fs::read(kept.join("s2.termada")).unwrap();
        assert_eq!(stored.len(), bytes.len());
        assert!(stored[..mb].iter().all(|&b| b == 0));
        assert_eq!(stored[mb..], bytes[mb..]);
        assert!(!kept.join(".s2.termada.partial").exists());

        store.delete("s1.termada").await.unwrap();
        assert_eq!(store.list().await.unwrap(), vec!["s2.termada".to_owned()]);
        let refused = store.put(&file, "../x").await.unwrap_err();
        assert!(refused.contains("not a plain file name"), "{refused}");
    });

    let viewer = paired_device(&machine, port, true);
    block_on(async {
        let store = MachineStore::connect(&store_reach(viewer.path()))
            .await
            .unwrap();
        let refused = store.list().await.unwrap_err();
        assert!(refused.contains("look only"), "{refused}");
    });
}

#[test]
fn an_archive_goes_to_a_paired_machine_and_comes_back() {
    use common::archive::{WAIT, save_key, shell};
    use termada_proto::{ReplyBody, SessionId};

    let port = free_port();
    let machine = machine(port);
    let (mut inviting, code) = invite(&machine, false);
    let d = Daemon::start_with(|home| {
        let out = ok(pair(home, &code, port));
        assert!(out.contains("paired with"), "{out}");
        let name = reached(home).name;
        std::fs::write(
            home.join("config.toml"),
            format!(
                "[[archive.store]]\nname = \"far\"\nkind = \"machine\"\nmachine = \"{name}\"\n\n\
                 [archive]\nsend_to = [\"far\"]\n"
            ),
        )
        .unwrap();
    });
    assert!(inviting.wait().unwrap().success());
    let (_, fingerprint, _) = inbound(&machine).remove(0);
    let mut c = common::Client::ready(&d.sock());
    let (_dir, _pane, session) = shell(&d, &mut c);
    save_key(&mut c);
    c.command(Command::SessionArchive { session }).unwrap();

    let far =
        |m: &termada_proto::Model, s: SessionId| m.archived.get(&s)?.uploads.get("far").cloned();
    let model = c.wait_model(WAIT, |m| {
        far(m, session).is_some_and(|u| u.verified_ms.is_some())
    });
    let entry = model.archived[&session].entry.clone();
    let upload = far(&model, session).unwrap();
    assert_eq!(upload.key, format!("{session}.termada"));
    let kept = machine
        .path()
        .join("data/archive/devices")
        .join(&fingerprint)
        .join(&upload.key);
    assert_eq!(
        std::fs::read(&kept).unwrap(),
        std::fs::read(&entry.bundle).unwrap()
    );

    std::fs::remove_file(&entry.bundle).unwrap();
    let reply = c.command(Command::SessionUnarchive { session }).unwrap();
    let ReplyBody::Unarchived { notes, .. } = reply else {
        panic!("an unarchive reply expected, got {reply:?}");
    };
    assert!(notes.iter().any(|n| n.contains("far")), "{notes:?}");
    assert_eq!(
        termada_archive::bundle::sha256_file(&entry.bundle)
            .unwrap()
            .0,
        entry.sha256
    );
}

#[test]
fn storage_add_takes_a_paired_machine() {
    let port = free_port();
    let machine = machine(port);
    let device = paired_device(&machine, port, false);
    let name = reached(device.path()).name;
    let add = |home: &Path, store: &str, machine: &str| {
        termada(
            home,
            &[
                "storage",
                "add",
                store,
                "--kind",
                "machine",
                "--machine",
                machine,
            ],
        )
    };

    let out = ok(add(device.path(), "far", &name));
    assert!(out.contains("the probe passed"), "{out}");
    let config = std::fs::read_to_string(device.path().join("config.toml")).unwrap();
    assert!(config.contains("kind = \"machine\""), "{config}");
    assert!(
        config.contains(&format!("machine = \"{name}\"")),
        "{config}"
    );
    assert!(!config.contains("bucket"), "{config}");
    let listed = ok(termada(device.path(), &["storage", "list"]));
    assert!(
        listed.contains(&format!("far  machine  {name}  paired over Termada Link")),
        "{listed}"
    );
    ok(termada(device.path(), &["storage", "probe", "far"]));

    let refused = add(device.path(), "other", "nowhere");
    assert!(!refused.status.success());
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(said.contains("termada machine list"), "{said}");

    let viewer = paired_device(&machine, port, true);
    let refused = add(viewer.path(), "far", &name);
    assert!(!refused.status.success());
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(said.contains("look only"), "{said}");
    assert!(!viewer.path().join("config.toml").exists());
}

#[test]
fn the_briefing_covers_a_paired_machine() {
    use termada_proto::{KeyCode, KeyInput, QueryReply};

    // Declared first so it drops last: the client must be gone before its
    // daemon is killed, or it starts another.
    let device = common::InnerHome(common::home());
    let port = free_port();
    let machine = machine(port);
    let mut far = common::Client::ready(&machine.sock());
    let agent = common::archive::Agent::start(&machine, &mut far);
    agent.finish_turn(&machine, &mut far);

    let (mut inviting, code) = invite(&machine, false);
    ok(pair(device.path(), &code, port));
    assert!(inviting.wait().unwrap().success());
    let name = reached(device.path()).name;
    std::fs::write(
        device.path().join("config.toml"),
        "[keys]\nbriefing = \"f5\"\n",
    )
    .unwrap();

    let outer = Daemon::start();
    let cwd = outer.path().join("clientcwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let mut c = common::Client::ready(&outer.sock());
    let home = format!("TERMADA_HOME={}", device.path().display());
    let pane = common::open(&mut c, &cwd, &["env", &home, "SHELL=/bin/sh", common::BIN]);
    c.attach(pane, common::BIG);
    c.wait_screen(pane, Duration::from_secs(15), |s| s.shows("Fix the parser"));

    c.key(pane, common::BIG, KeyInput::press(KeyCode::F(5)));
    let far_line = format!("{name} › ");
    c.wait_screen(pane, Duration::from_secs(10), |s| {
        s.shows("While you were away") && s.shows(&far_line) && s.shows("Fix the parser")
    });

    // Closing it marks the far machine seen: its next briefing starts
    // after the turn.
    c.key(pane, common::BIG, KeyInput::press(KeyCode::Esc));
    let mut moved = false;
    for _ in 0..50 {
        let QueryReply::Briefing(b) = far.query(Query::Briefing { since_ms: None }).unwrap() else {
            panic!("a briefing expected");
        };
        if b.items.iter().all(|i| i.session != agent.session) {
            moved = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(moved, "the far machine's briefing was not marked seen");
}

#[test]
fn search_all_finds_a_line_on_a_paired_machine() {
    use termada_proto::{KeyCode, KeyInput};

    // Declared first so it drops last: the client must be gone before its
    // daemon is killed, or it starts another.
    let device = common::InnerHome(common::home());
    let port = free_port();
    let machine = machine(port);
    let mut far = common::Client::ready(&machine.sock());
    let farcwd = machine.path().join("farcwd");
    std::fs::create_dir_all(&farcwd).unwrap();
    // The line scrolls into history under 300 more.
    let script = "printf 'needle-%s\\n' far; seq 1 300; exec sleep 600";
    let far_pane = common::open(&mut far, &farcwd, &["sh", "-c", script]);
    for _ in 0..50 {
        if far.pane_text(far_pane, u32::MAX).contains("300") {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    let (mut inviting, code) = invite(&machine, false);
    ok(pair(device.path(), &code, port));
    assert!(inviting.wait().unwrap().success());
    let name = reached(device.path()).name;
    std::fs::write(
        device.path().join("config.toml"),
        "[keys]\nsearch_all = \"f6\"\n",
    )
    .unwrap();

    let outer = Daemon::start();
    let cwd = outer.path().join("clientcwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let mut c = common::Client::ready(&outer.sock());
    let home = format!("TERMADA_HOME={}", device.path().display());
    let pane = common::open(&mut c, &cwd, &["env", &home, "SHELL=/bin/sh", common::BIN]);
    c.attach(pane, common::BIG);
    c.wait_screen(pane, Duration::from_secs(15), |s| s.shows(" t   "));

    c.key(pane, common::BIG, KeyInput::press(KeyCode::F(6)));
    c.wait_screen(pane, Duration::from_secs(5), |s| {
        s.shows("Search every pane")
    });
    c.type_text(pane, common::BIG, "needle");
    c.key(pane, common::BIG, KeyInput::press(KeyCode::Enter));
    let far_line = format!("{name} › ");
    c.wait_screen(pane, Duration::from_secs(10), |s| {
        s.shows("Search: needle") && s.shows(&far_line) && s.shows("needle-far")
    });

    // Enter opens copy mode on the far pane at the line: history's first row.
    c.key(pane, common::BIG, KeyInput::press(KeyCode::Enter));
    c.wait_screen(pane, Duration::from_secs(10), |s| {
        s.shows(" COPY ") && s.shows("repeat 1/1") && s.line(0).contains("needle-far")
    });
}

#[test]
fn termada_briefing_asks_paired_machines() {
    let port = free_port();
    let mut machine = machine(port);
    let mut far = common::Client::ready(&machine.sock());
    let agent = common::archive::Agent::start(&machine, &mut far);
    agent.finish_turn(&machine, &mut far);
    let (mut inviting, code) = invite(&machine, false);
    let d = Daemon::start_with(|home| {
        ok(pair(home, &code, port));
    });
    assert!(inviting.wait().unwrap().success());
    let name = reached(d.path()).name;

    let out = ok(termada(d.path(), &["briefing", "--since", "1d"]));
    assert!(out.contains(&format!("{name} › ")), "{out}");
    assert!(out.contains("Fix the parser"), "{out}");

    drop(far);
    machine.stop();
    let out = ok(termada(d.path(), &["briefing", "--since", "1d"]));
    assert!(out.contains("Not reached"), "{out}");
    assert!(out.contains(&name), "{out}");
    assert!(!out.contains("Fix the parser"), "{out}");
}

/// Regression: a pairing the machine refused to record (here, a blank
/// device name) still left the device's ssh key in `authorized_keys`.
#[test]
fn a_refused_pairing_leaves_no_ssh_key() {
    let port = free_port();
    let machine = machine(port);
    let device = common::home();
    let (mut inviting, code) = invite(&machine, false);
    let host = format!("127.0.0.1:{port}");
    let out = termada(
        device.path(),
        &["machine", "pair", &code, "--host", &host, "--name", " "],
    );
    assert!(!out.status.success(), "{out:?}");
    let _ = inviting.kill();
    let _ = inviting.wait();
    assert!(inbound(&machine).is_empty());
    assert!(
        !authorized_keys(&machine).contains("gate --link"),
        "{}",
        authorized_keys(&machine)
    );
}

/// Regression: `termada detach` run on a paired machine detached every
/// window showing that machine, even one focused on a pane elsewhere. It
/// detaches a window only while its focused pane is on that machine.
#[test]
fn a_far_detach_leaves_a_window_focused_elsewhere() {
    // Declared first so it drops last: the client must be gone before its
    // daemon is killed, or it starts another.
    let device = common::InnerHome(common::home());
    let port = free_port();
    let machine = machine(port);
    let far_cwd = machine.path().join("farcwd");
    std::fs::create_dir_all(&far_cwd).unwrap();
    let mut far = common::Client::ready(&machine.sock());
    let far_pane = common::open(&mut far, &far_cwd, &[]);
    let (mut inviting, code) = invite(&machine, false);
    ok(pair(device.path(), &code, port));
    assert!(inviting.wait().unwrap().success());

    let outer = Daemon::start();
    let cwd = outer.path().join("clientcwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let mut c = common::Client::ready(&outer.sock());
    let home = format!("TERMADA_HOME={}", device.path().display());
    let pane = common::open(&mut c, &cwd, &["env", &home, "SHELL=/bin/sh", common::BIN]);
    c.attach(pane, common::BIG);
    c.wait_screen(pane, Duration::from_secs(15), |s| s.shows(" t   "));
    // The window's own machine holds no work, so the window opens none:
    // one is made there and shown.
    let new = ["workspace", "new", "--json", "--label", "mine", "--cwd"];
    let cwd_text = cwd.to_str().unwrap();
    let args: Vec<&str> = new.into_iter().chain([cwd_text]).collect();
    let mine: serde_json::Value = serde_json::from_str(&ok(termada(device.path(), &args))).unwrap();
    ok(termada(
        device.path(),
        &["pane", "focus", mine["pane"].as_str().unwrap()],
    ));
    c.wait_screen(pane, Duration::from_secs(10), |s| {
        s.current_workspace().as_deref() == Some("mine")
    });
    // The window, not the shell its pane opens once the window quits.
    let running = || {
        let model = common::Client::ready(&outer.sock()).snapshot().1;
        let p = &model.panes[&pane];
        !p.argv.is_empty() && matches!(p.status, termada_proto::PaneStatus::Running { .. })
    };

    ok(termada(machine.path(), &["detach"]));
    std::thread::sleep(Duration::from_secs(2));
    assert!(running(), "the window focused on its own pane stays");

    ok(termada(
        machine.path(),
        &["pane", "focus", &far_pane.to_string()],
    ));
    c.wait_screen(pane, Duration::from_secs(10), |s| {
        s.current_workspace().as_deref() == Some("t")
    });
    ok(termada(machine.path(), &["detach"]));
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while running() {
        assert!(
            std::time::Instant::now() < deadline,
            "a window focused on the machine's pane detaches"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Regression: an agent on a paired machine was missing from
/// `list_agents`' search, and `send_message` could not find it by name
/// unless the caller named its machine.
#[test]
fn a_paired_machines_agent_is_found_and_messaged_by_name() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let port = free_port();
    let machine = machine(port);
    let cwd = machine.path().join("farcwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let mut far = common::Client::ready(&machine.sock());
    // A running program, since a shell still starting up replaces an agent
    // that only a hook has named.
    let agent = cwd.join("claude");
    std::fs::write(
        &agent,
        "#!/bin/sh\nwhile IFS= read -r line; do printf '%s\\n' \"$line\"; done\n",
    )
    .unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let far_pane = common::open(&mut far, &cwd, &[agent.to_str().unwrap()]);
    far.command(Command::PaneRename {
        pane: far_pane,
        label: Some("bloom".into()),
    })
    .unwrap();
    let start = serde_json::json!({
        "hook_event_name": "SessionStart",
        "session_id": "s-bloom",
        "transcript_path": cwd.join("t.jsonl"),
        "cwd": cwd,
    });
    let mut hook = common::pane_cmd(
        &machine.path().join("run/pane.sock"),
        &far_pane.to_string(),
        &["pane", "hook", "claude"],
    )
    .stdin(Stdio::piped())
    .spawn()
    .unwrap();
    hook.stdin
        .take()
        .unwrap()
        .write_all(start.to_string().as_bytes())
        .unwrap();
    assert!(hook.wait().unwrap().success());
    far.wait_model(common::archive::WAIT, |m| {
        m.session_in(far_pane)
            .is_some_and(|s| s.agent.as_deref() == Some("claude"))
    });

    let device = Daemon::start();
    let (mut inviting, code) = invite(&machine, false);
    ok(pair(device.path(), &code, port));
    assert!(inviting.wait().unwrap().success());

    let call = |id: u32, name: &str, arguments: serde_json::Value| {
        serde_json::json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}})
        .to_string()
    };
    let mut mcp = termada_process(device.path(), &["mcp"])
        .env_remove("TERMADA_PANE_ID")
        .env_remove("TERMADA_SOCKET_PATH")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = mcp.stdin.take().unwrap();
    writeln!(
        input,
        "{}",
        call(1, "list_agents", serde_json::json!({"query": "bloom"}))
    )
    .unwrap();
    writeln!(
        input,
        "{}",
        call(
            2,
            "send_message",
            serde_json::json!({"agent": "bloom", "message": "echo far-hello"})
        )
    )
    .unwrap();
    drop(input);
    let replies: Vec<serde_json::Value> = BufReader::new(mcp.stdout.take().unwrap())
        .lines()
        .map(|l| serde_json::from_str(&l.unwrap()).unwrap())
        .collect();
    mcp.wait().unwrap();
    let text = |r: &serde_json::Value| {
        r["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };
    let listed = text(&replies[0]);
    assert!(
        listed.contains("\nOn ") && listed.contains("bloom  claude"),
        "{listed}"
    );
    assert_eq!(replies[1]["result"]["isError"], false, "{}", replies[1]);
    assert!(
        text(&replies[1]).contains("Typed into bloom"),
        "{}",
        replies[1]
    );
    wait_text(&mut far, far_pane, "far-hello");
}

/// Regression: pairing went one way only, so a machine never reached the
/// device that paired with it, and that device's agents and workspaces
/// stayed out of its reach until someone paired the other way too.
#[test]
fn one_pairing_lets_each_side_reach_the_other() {
    let port = free_port();
    let machine = machine(port);
    let device = self::machine(free_port());
    let (mut inviting, code) = invite(&machine, false);
    let out = ok(pair(device.path(), &code, port));
    assert!(out.contains("reaches this machine too"), "{out}");
    assert!(inviting.wait().unwrap().success());

    let kept: serde_json::Value =
        serde_json::from_str(&ok(termada(machine.path(), &["machine", "list", "--json"]))).unwrap();
    let name = kept[0]["name"]
        .as_str()
        .expect("the device kept as a machine");
    let (device_name, _, scope) = inbound(&device)
        .into_iter()
        .next()
        .expect("the machine let in on the device");
    assert_eq!(scope, "Full");
    assert_eq!(device_name, reached(device.path()).name);
    let listed = ok(termada(
        machine.path(),
        &["--machine", name, "pane", "list", "--json"],
    ));
    assert!(listed.trim_start().starts_with('['), "{listed}");
}

/// An idle agent called `name` in a new pane of `home`; its pane.
fn idle_agent(home: &Daemon, name: &str) -> String {
    let mut c = common::Client::ready(&home.sock());
    let pane = common::open(&mut c, home.path(), common::STAND_IN);
    c.command(Command::PaneRename {
        pane,
        label: Some(name.into()),
    })
    .unwrap();
    let args = [
        "pane",
        "report-agent",
        "--agent=codex",
        "--state=idle",
        "--source=t",
    ];
    let socket = home.path().join("run/pane.sock");
    ok(common::pane_cmd(&socket, &pane.to_string(), &args)
        .output()
        .unwrap());
    pane.to_string()
}

#[test]
fn a_name_two_agents_here_share_is_not_looked_up_on_another_machine() {
    let port = free_port();
    let far = machine(port);
    let here = Daemon::start();
    let (mut inviting, code) = invite(&far, false);
    ok(pair(here.path(), &code, port));
    assert!(inviting.wait().unwrap().success());
    idle_agent(&far, "reviewer");
    let (a, b) = (idle_agent(&here, "reviewer"), idle_agent(&here, "reviewer"));

    let message = serde_json::json!({"agent": "reviewer", "message": "Review the login fix"});
    let (said, failed) = common::mcp_tool(here.path(), "send_message", message);
    assert!(failed && said.contains(&a) && said.contains(&b), "{said}");
}

#[test]
fn a_group_is_one_across_paired_machines_and_changes_on_both() {
    use serde_json::json;

    let port = free_port();
    let far = machine(port);
    let desk = Daemon::start();
    let (mut inviting, code) = invite(&far, false);
    ok(pair(desk.path(), &code, port));
    assert!(inviting.wait().unwrap().success());
    let here = idle_agent(&desk, "builder");
    let there = idle_agent(&far, "reviewer");
    let tool = |name: &str, arguments| {
        let (text, error) = common::mcp_tool(desk.path(), name, arguments);
        assert!(!error, "{text}");
        text
    };
    let session = |home: &Daemon, pane: &str| {
        let model = common::Client::ready(&home.sock()).snapshot().1;
        model.session_in(pane.parse().unwrap()).unwrap().clone()
    };

    for agent in [&here, &there] {
        let args = json!({"action": "group", "agent": agent, "group": "Checkout"});
        tool("organize_session", args);
    }
    let group = session(&desk, &here).group.unwrap();
    assert_eq!(session(&far, &there).group.as_ref(), Some(&group));

    let listed = tool(
        "manage_group",
        json!({"action": "list", "group": "checkout"}),
    );
    assert!(
        listed.contains(&here) && listed.contains(&there),
        "{listed}"
    );
    let rename = json!({"action": "rename", "group": "Checkout", "name": "Payments"});
    tool("manage_group", rename);
    tool(
        "manage_group",
        json!({"action": "settle", "group": "Payments"}),
    );
    for s in [session(&desk, &here), session(&far, &there)] {
        assert_eq!(s.group.unwrap().name, "Payments");
        assert!(s.settled);
    }
}
