//! The terminal client, driven inside a pane of a second daemon.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::time::Duration;

use common::{BIG, BIN, Client, Daemon, InnerHome, open};
use termada_proto::{KeyCode, KeyInput, Mods};

#[test]
fn client_survives_daemon_kill() {
    // Declared first so it drops last: the client in the outer daemon's pane
    // must be gone before its daemon is killed, or it starts another.
    let inner = InnerHome(common::home());
    let outer = Daemon::start();
    let cwd = outer.path().join("clientcwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let mut c = Client::ready(&outer.sock());
    let home = format!("TERMADA_HOME={}", inner.path().display());
    let pane = open(&mut c, &cwd, &["env", &home, "SHELL=/bin/sh", BIN]);
    c.attach(pane, BIG);

    // The client starts its own daemon and opens a workspace named for its
    // folder.
    c.wait_screen(pane, Duration::from_secs(10), |s| s.shows("clientcwd"));
    let first = inner.pid().expect("the client started a daemon");

    inner.kill_daemon();
    c.wait_screen(pane, Duration::from_secs(5), |s| s.shows("reconnecting"));

    // It starts a new daemon and shows the same workspace again.
    c.wait_screen(pane, Duration::from_secs(10), |s| {
        !s.shows("reconnecting") && s.shows("clientcwd")
    });
    let second = inner.pid().expect("the client restarted the daemon");
    assert_ne!(first, second);
}

/// The pid in the inner daemon's active-client file, once it names one
/// other than `not`.
fn active_client(inner: &InnerHome, not: Option<&str>) -> Option<String> {
    let file = inner.path().join("run/active-client");
    for _ in 0..50 {
        let pid = std::fs::read_to_string(&file)
            .ok()
            .map(|p| p.trim().to_owned());
        if let Some(pid) = pid.filter(|p| !p.is_empty() && Some(p.as_str()) != not) {
            return Some(pid);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

#[test]
fn newest_client_notifies_before_anyone_types() {
    // Two clients that nobody has typed in yet must not both notify: the
    // one that attached last owns notifications until a key says otherwise.
    let inner = InnerHome(common::home());
    let outer = Daemon::start();
    let cwd = outer.path().join("clientcwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let mut c = Client::ready(&outer.sock());
    let home = format!("TERMADA_HOME={}", inner.path().display());
    let argv = ["env", home.as_str(), "SHELL=/bin/sh", BIN];

    let first = open(&mut c, &cwd, &argv);
    c.attach(first, BIG);
    c.wait_screen(first, Duration::from_secs(10), |s| s.shows("clientcwd"));
    let a = active_client(&inner, None).expect("the first client claims notifications");

    let second = open(&mut c, &cwd, &argv);
    c.attach(second, BIG);
    c.wait_screen(second, Duration::from_secs(10), |s| s.shows("clientcwd"));
    let b = active_client(&inner, Some(&a)).expect("the second client takes them over");
    assert_ne!(a, b);
}

#[test]
fn undo_window_starts_when_the_user_answers() {
    // The user may read "archive?" for a while before saying yes; Undo's
    // five seconds start at the yes, not at the last thing drawn.
    let inner = InnerHome(common::home());
    let outer = Daemon::start();
    let cwd = outer.path().join("clientcwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let mut c = Client::ready(&outer.sock());
    let home = format!("TERMADA_HOME={}", inner.path().display());
    let pane = open(&mut c, &cwd, &["env", &home, "SHELL=/bin/sh", BIN]);
    c.attach(pane, BIG);
    c.wait_screen(pane, Duration::from_secs(10), |s| s.shows("clientcwd"));

    let press = |c: &mut Client, code| c.key(pane, BIG, KeyInput::press(code));
    c.key(pane, BIG, KeyInput::new(KeyCode::Char('b'), Mods::CTRL));
    press(&mut c, KeyCode::Char(':'));
    c.type_text(pane, BIG, "archive session\n");
    c.wait_screen(pane, Duration::from_secs(5), |s| s.shows("y saved it"));
    press(&mut c, KeyCode::Char('y'));
    c.wait_screen(pane, Duration::from_secs(5), |s| {
        s.shows("archive closes this pane")
    });
    std::thread::sleep(Duration::from_secs(6));
    press(&mut c, KeyCode::Char('y'));
    let s = c.wait_screen(pane, Duration::from_secs(3), |s| s.shows("u undo"));
    assert!(
        s.shows("u undo · 5 s") || s.shows("u undo · 4 s"),
        "{}",
        s.dump()
    );
}

/// The record and showing mark of the only view under `inner`, once
/// `ready` holds for the record.
fn view_file(inner: &InnerHome, ready: impl Fn(&str, bool) -> bool) -> (String, bool) {
    let views = inner.path().join("state/views");
    for _ in 0..100 {
        let found: Vec<_> = std::fs::read_dir(&views)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect();
        if let [dir] = found.as_slice() {
            let record = std::fs::read_to_string(dir.join("view.toml")).unwrap_or_default();
            let showing = dir.join("showing").exists();
            if ready(&record, showing) {
                return (record, showing);
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("no view under {} became ready", views.display());
}

#[test]
fn a_window_comes_back_showing_what_it_showed() {
    let inner = InnerHome::listing_workspaces();
    let outer = Daemon::start();
    let cwd = outer.path().join("clientcwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let opened = |label: &str| {
        let dir = inner.path().join(label);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.display().to_string();
        let out = common::ok(common::termada(
            inner.path(),
            &[
                "workspace",
                "new",
                "--cwd",
                &dir,
                "--label",
                label,
                "--json",
            ],
        ));
        let reply: serde_json::Value = serde_json::from_str(&out).unwrap();
        (
            reply["workspace"].as_str().unwrap().to_owned(),
            reply["pane"].as_str().unwrap().to_owned(),
        )
    };
    opened("alpha");
    let (beta, beta_pane) = opened("beta");

    let mut c = Client::ready(&outer.sock());
    let home = format!("TERMADA_HOME={}", inner.path().display());
    let argv = ["env", home.as_str(), "SHELL=/bin/sh", BIN];
    let first = open(&mut c, &cwd, &argv);
    c.attach(first, BIG);
    c.wait_screen(first, Duration::from_secs(10), |s| s.shows("alpha"));
    // Moved to beta, the view remembers it, and it is showing.
    common::ok(common::termada(
        inner.path(),
        &["pane", "focus", &beta_pane],
    ));
    let (record, showing) = view_file(&inner, |r, _| r.contains(&beta));
    assert!(record.contains("machine = \"local\""), "{record}");
    assert!(showing);
    // A detach on purpose clears the mark.
    common::ok(common::termada(inner.path(), &["detach"]));
    view_file(&inner, |_, showing| !showing);

    // A plain termada comes straight back to beta, without asking which
    // window.
    let second = open(&mut c, &cwd, &argv);
    c.attach(second, BIG);
    c.wait_screen(second, Duration::from_secs(10), |s| {
        assert!(!s.shows("Windows to return to"), "asked which window");
        s.current_workspace().as_deref() == Some("beta")
    });
    std::thread::sleep(Duration::from_millis(500));
    let (record, _) = view_file(&inner, |_, showing| showing);
    assert!(record.contains(&beta), "{record}");
}

#[test]
fn a_window_tells_its_terminal_the_view_folder() {
    let inner = InnerHome(common::home());
    let outer = Daemon::start();
    let cwd = outer.path().join("clientcwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let mut c = Client::ready(&outer.sock());
    let home = format!("TERMADA_HOME={}", inner.path().display());
    let pane = open(&mut c, &cwd, &["env", &home, "SHELL=/bin/sh", BIN]);
    c.attach(pane, BIG);
    c.wait_screen(pane, Duration::from_secs(10), |s| s.shows("clientcwd"));
    // The outer daemon reads OSC 7 as the pane's folder, as Ghostty does.
    let views = inner.path().join("state/views");
    let model = c.wait_model(Duration::from_secs(5), |m| {
        m.panes[&pane].cwd.starts_with(&views)
    });
    let folder = &model.panes[&pane].cwd;
    assert!(folder.join("view.toml").exists(), "{}", folder.display());
}

/// A window that reconnects tells its pane again that it has focus: the
/// new daemon never heard it, and a mirrored Herdr pane takes the window's
/// size only once it does.
#[test]
fn a_reconnected_window_tells_its_pane_it_has_focus() {
    let inner = InnerHome(common::home());
    let outer = Daemon::start();
    let cwd = outer.path().join("focuscwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let mut c = Client::ready(&outer.sock());
    let home = format!("TERMADA_HOME={}", inner.path().display());
    let pane = open(&mut c, &cwd, &["env", &home, "SHELL=/bin/sh", BIN]);
    c.attach(pane, BIG);
    // The prompt, on a row the card button may end.
    c.wait_screen(pane, Duration::from_secs(10), |s| {
        s.lines()
            .iter()
            .any(|l| l.contains("$ ") || l.trim_end().ends_with('$'))
    });
    // It asks for focus reports again and again: a
    // restarted daemon does not know the modes a program set before.
    c.type_text(
        pane,
        BIG,
        "stty raw -echo; (while :; do printf '\\033[?1004h'; sleep 1; done) & n=0; \
         while :; do dd bs=3 count=1 >/dev/null 2>&1; n=$((n+1)); printf 'heard%s\\r\\n' $n; done\n",
    );
    c.wait_screen(pane, Duration::from_secs(10), |s| s.shows("heard1"));

    inner.kill_daemon();
    c.wait_screen(pane, Duration::from_secs(5), |s| s.shows("reconnecting"));
    c.wait_screen(pane, Duration::from_secs(10), |s| s.shows("heard2"));
}
