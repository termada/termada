//! Panes end to end: keepers, the Ghostty screen, frames, keys, and sizes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::Path;
use std::process::Command as Process;
use std::time::{Duration, Instant};

use common::{BIG, Client, Daemon, SMALL, open};
use termada_proto::{ClientMsg, Color, KeyCode, KeyInput, Mods};

const SECOND: Duration = Duration::from_secs(1);

/// A shell with a fixed prompt and no user rc files.
fn quiet_shell(c: &mut Client) -> termada_proto::PaneId {
    open(
        c,
        std::path::Path::new("/tmp"),
        &["env", "PS1=$ ", "ENV=/dev/null", "sh"],
    )
}

#[test]
fn echo_round_trip() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = quiet_shell(&mut c);
    c.attach(pane, SMALL);
    c.wait_screen(pane, 5 * SECOND, |s| s.line(0).starts_with('$'));
    c.type_text(pane, SMALL, "echo hi\n");
    c.wait_screen(pane, SECOND, |s| s.has_line("hi"));
}

/// A daemon started from inside a Herdr pane must not hand that pane's
/// identity to its own panes, or Herdr's hooks report there.
#[test]
fn panes_do_not_inherit_herdrs_pane_identity() {
    let d = Daemon::start_with_env(&[("HERDR_PANE_ID", "w9:p9"), ("HERDR_ENV", "1")]);
    let mut c = Client::ready(&d.sock());
    let pane = open(
        &mut c,
        d.path(),
        &[
            "sh",
            "-c",
            "echo \"herdr=${HERDR_PANE_ID:-none}${HERDR_ENV:-}\"; sleep 60",
        ],
    );
    c.attach(pane, SMALL);
    c.wait_screen(pane, 5 * SECOND, |s| s.shows("herdr="));
    let s = c.wait_screen(pane, SECOND, |s| s.shows("herdr="));
    assert!(s.has_line("herdr=none"), "{}", s.dump());
}

/// A daemon started by an agent's shell command, as `termada upgrade` run
/// from inside Claude Code, must not hand that agent's session markers to
/// its panes: a Claude Code started in one would take itself for a child
/// session and stop saving its transcript.
#[test]
fn panes_do_not_inherit_an_agents_session_markers() {
    let d = Daemon::start_with_env(&[
        ("CLAUDECODE", "1"),
        ("CLAUDE_CODE_CHILD_SESSION", "1"),
        ("CLAUDE_CODE_SESSION_ID", "s"),
        ("TMUX", "/tmp/t,1,0"),
    ]);
    let mut c = Client::ready(&d.sock());
    let pane = open(
        &mut c,
        d.path(),
        &[
            "sh",
            "-c",
            "echo \"marks=${CLAUDECODE:-}${CLAUDE_CODE_CHILD_SESSION:-}${CLAUDE_CODE_SESSION_ID:-}${TMUX:-}none\"; sleep 60",
        ],
    );
    c.attach(pane, SMALL);
    let s = c.wait_screen(pane, 5 * SECOND, |s| s.shows("marks="));
    assert!(s.has_line("marks=none"), "{}", s.dump());
}

/// Regression: restarting a pane whose shell ignores TERM, as an
/// interactive shell does, waited five seconds before forcing it.
#[test]
fn restarting_an_interactive_shell_does_not_wait() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let shell = ["env", "PS1=ready$ ", "bash", "--norc", "--noprofile", "-i"];
    let pane = open(&mut c, d.path(), &shell);
    c.attach(pane, SMALL);
    c.wait_screen(pane, 5 * SECOND, |s| s.shows("ready$"));
    let child = |m: &termada_proto::Model| match m.panes.get(&pane).map(|p| &p.status) {
        Some(termada_proto::PaneStatus::Running { child_pid }) => Some(*child_pid),
        _ => None,
    };
    let before = child(&c.wait_model(5 * SECOND, |m| child(m).is_some()));
    let asked = Instant::now();
    c.command(termada_proto::Command::PaneRestart { pane })
        .unwrap();
    c.wait_model(15 * SECOND, |m| {
        child(m).is_some_and(|pid| Some(pid) != before)
    });
    assert!(asked.elapsed() < 3 * SECOND, "took {:?}", asked.elapsed());
}

/// Regression: an agent started from a pane's shell after a `cd` came back
/// from a restart in the folder the pane opened in, so it worked in the
/// wrong project.
#[test]
fn a_restarted_agent_starts_in_the_folder_it_ran_in() {
    use std::os::unix::fs::PermissionsExt;
    let tools = tempfile::tempdir().unwrap();
    let starts = tools.path().join("starts");
    // Named like the agent, so detection takes it for one; it notes the
    // folder it starts in each time.
    let agent = tools.path().join("claude");
    std::fs::write(
        &agent,
        format!(
            "#!/bin/sh\npwd -P >> '{}'\nwhile :; do sleep 1; done\n",
            starts.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        tools.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let d = Daemon::start_with_env(&[("PATH", &path)]);
    let project = d.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let mut c = Client::ready(&d.sock());
    let script = format!("cd '{}' && exec claude", project.display());
    let pane = open(&mut c, d.path(), &["sh", "-c", &script]);
    let started = |n: usize| {
        let start = Instant::now();
        loop {
            let lines: Vec<String> = std::fs::read_to_string(&starts)
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect();
            if lines.len() >= n {
                return lines;
            }
            assert!(start.elapsed() < 10 * SECOND, "started {lines:?}");
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    started(1);
    c.wait_model(10 * SECOND, |m| {
        m.session_in(pane)
            .is_some_and(|s| s.agent.as_deref() == Some("claude"))
    });

    c.command(termada_proto::Command::PaneRestart { pane })
        .unwrap();
    let lines = started(2);
    let project = project.canonicalize().unwrap();
    assert_eq!(Path::new(&lines[1]), project, "started in {lines:?}");
}

#[test]
fn a_restarted_pane_uses_the_windows_current_size() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(
        &mut c,
        d.path(),
        &[
            "sh",
            "-c",
            "echo instance-$$; read -r line; stty size; exec sleep 60",
        ],
    );
    c.attach(pane, SMALL);
    let first = c
        .wait_screen(pane, 5 * SECOND, |s| s.line(0).starts_with("instance-"))
        .line(0);
    c.send(&ClientMsg::ViewSize { pane, view: BIG });
    c.wait_screen(pane, SECOND, |s| s.size == BIG);
    c.command(termada_proto::Command::PaneRestart { pane })
        .unwrap();
    c.wait_screen(pane, 5 * SECOND, |s| {
        s.lines()
            .iter()
            .any(|line| line.starts_with("instance-") && line != &first)
    });
    // Ask the new program what size it sees without offering a new window size.
    c.command(termada_proto::Command::PaneSendText {
        pane,
        text: "\r".into(),
        expect_session: None,
        now: true,
    })
    .unwrap();
    let expected = format!("{} {}", BIG.rows, BIG.cols);
    c.wait_screen(pane, 5 * SECOND, |s| s.size == BIG && s.has_line(&expected));
}

/// Regression: a restarted agent took the daemon's environment instead of
/// its own, so one started with its own `CLAUDE_CONFIG_DIR` came back under
/// another account's folder, where its conversation is not.
// Linux only: macOS keeps a process's environment private.
#[cfg(target_os = "linux")]
#[test]
fn a_restarted_agent_keeps_its_own_environment() {
    use std::os::unix::fs::PermissionsExt;
    let tools = tempfile::tempdir().unwrap();
    let starts = tools.path().join("starts");
    let agent = tools.path().join("claude");
    std::fs::write(
        &agent,
        format!(
            "#!/bin/sh\necho \"$CLAUDE_CONFIG_DIR\" >> '{}'\nwhile :; do sleep 1; done\n",
            starts.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        tools.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let d = Daemon::start_with_env(&[("PATH", &path)]);
    let own = tools.path().join("own-account");
    let mut c = Client::ready(&d.sock());
    let script = format!("CLAUDE_CONFIG_DIR='{}' exec claude", own.display());
    let pane = open(&mut c, d.path(), &["sh", "-c", &script]);
    let started = |n: usize| {
        let start = Instant::now();
        loop {
            let lines: Vec<String> = std::fs::read_to_string(&starts)
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect();
            if lines.len() >= n {
                return lines;
            }
            assert!(start.elapsed() < 10 * SECOND, "started {lines:?}");
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    started(1);
    c.wait_model(10 * SECOND, |m| {
        m.session_in(pane)
            .is_some_and(|s| s.agent.as_deref() == Some("claude"))
    });

    c.command(termada_proto::Command::PaneRestart { pane })
        .unwrap();
    let lines = started(2);
    assert_eq!(Path::new(&lines[1]), own, "started with {lines:?}");
}

/// Regression: an agent whose environment Termada could not read, as on
/// macOS, started again under the daemon's `CLAUDE_CONFIG_DIR`, so one
/// with an account of its own came back where its conversation is not.
/// It now starts again in the home its reported transcript lies in.
#[test]
fn a_restarted_agent_whose_environment_is_unread_keeps_its_home() {
    use std::os::unix::fs::PermissionsExt;
    let tools = tempfile::tempdir().unwrap();
    let starts = tools.path().join("starts");
    let agent = tools.path().join("claude");
    std::fs::write(
        &agent,
        format!(
            "#!/bin/sh\necho \"$CLAUDE_CONFIG_DIR $*\" >> '{}'\nwhile :; do sleep 1; done\n",
            starts.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        tools.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let d = Daemon::start_with_env(&[("PATH", &path)]);
    // Another account's home, holding the conversation.
    let own = tools.path().join("own-account");
    let transcript = own.join("projects/-project/s1.jsonl");
    std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    std::fs::write(&transcript, "{}\n").unwrap();
    let mut c = Client::ready(&d.sock());
    // A program Termada does not take for an agent, so it reads no
    // environment; its integration says it is one.
    let pane = open(&mut c, d.path(), &["sh", "-c", "while :; do sleep 1; done"]);
    common::claude_hook(
        &d,
        pane,
        &serde_json::json!({
            "hook_event_name": "SessionStart",
            "session_id": "s1",
            "transcript_path": transcript,
            "cwd": d.path(),
            "source": "startup",
        }),
    );
    c.wait_model(10 * SECOND, |m| {
        let running = m
            .panes
            .get(&pane)
            .is_some_and(|p| matches!(p.status, termada_proto::PaneStatus::Running { .. }));
        running
            && m.session_in(pane)
                .is_some_and(|s| s.agent_session_path.is_some())
    });

    c.command(termada_proto::Command::PaneRestart { pane })
        .unwrap();
    let start = Instant::now();
    let line = loop {
        if let Some(line) = std::fs::read_to_string(&starts)
            .ok()
            .and_then(|s| s.lines().next().map(str::to_owned))
        {
            break line;
        }
        assert!(start.elapsed() < 10 * SECOND, "the agent did not start");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(line, format!("{} --resume s1", own.display()));
}

/// Regression: restarting an agent that was not saving its conversation
/// ended it, and it came back without the conversation. Termada now
/// refuses, says why, and leaves the agent running.
#[test]
fn an_agent_not_saving_its_conversation_is_not_restarted() {
    use std::os::unix::fs::PermissionsExt;
    let tools = tempfile::tempdir().unwrap();
    let starts = tools.path().join("starts");
    let agent = tools.path().join("claude");
    // Claude Code's input box, with its footer saying it saves nothing.
    let rule = "─".repeat(40);
    std::fs::write(
        &agent,
        format!(
            "#!/bin/sh\necho started >> '{}'\nprintf '\\033[2J\\033[H● Done.\\r\\n{rule}\\r\\n❯\\r\\n{rule}\\r\\n  Transcript saving is off\\r\\n'\nwhile :; do sleep 1; done\n",
            starts.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        tools.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let d = Daemon::start_with_env(&[("PATH", &path)]);
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), &["claude"]);
    c.wait_model(10 * SECOND, |m| {
        m.session_in(pane)
            .is_some_and(|s| s.agent.as_deref() == Some("claude") && s.not_saving)
    });

    let refused = c.command(termada_proto::Command::PaneRestart { pane });
    assert!(
        matches!(&refused, Err(termada_proto::CommandError::Invalid { reason }) if reason.contains("not saving")),
        "{refused:?}"
    );
    std::thread::sleep(2 * SECOND);
    let starts = std::fs::read_to_string(&starts).unwrap_or_default();
    assert_eq!(starts.lines().count(), 1, "the agent kept running");
}

/// Regression: an agent suspended with Ctrl+Z left the foreground to its
/// shell, which read as the agent quitting: its session forgot the agent
/// and its conversation, so `fg` brought back an agent Termada no longer
/// knew. A stopped agent now keeps both; one killed while stopped drops
/// them.
#[test]
fn a_suspended_agent_keeps_its_conversation() {
    use std::os::unix::fs::PermissionsExt;
    let tools = tempfile::tempdir().unwrap();
    let agent = tools.path().join("claude");
    std::fs::write(&agent, "#!/bin/sh\nwhile :; do sleep 1; done\n").unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        tools.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let d = Daemon::start_with_env(&[("PATH", &path)]);
    let mut c = Client::ready(&d.sock());
    let shell = ["env", "PS1=ready$ ", "bash", "--norc", "--noprofile", "-i"];
    let pane = open(&mut c, d.path(), &shell);
    c.attach(pane, SMALL);
    c.wait_screen(pane, 5 * SECOND, |s| s.shows("ready$"));
    c.type_text(pane, SMALL, "claude\n");
    c.wait_model(10 * SECOND, |m| {
        m.session_in(pane)
            .is_some_and(|s| s.agent.as_deref() == Some("claude"))
    });
    common::claude_hook(
        &d,
        pane,
        &serde_json::json!({
            "hook_event_name": "SessionStart",
            "session_id": "s1",
            "cwd": d.path(),
            "source": "startup",
        }),
    );
    let held = |m: &termada_proto::Model| {
        m.session_in(pane).is_some_and(|s| {
            s.agent.as_deref() == Some("claude") && s.agent_session_id.as_deref() == Some("s1")
        })
    };
    c.wait_model(10 * SECOND, held);

    c.key(pane, SMALL, "C-z".parse().unwrap());
    c.wait_screen(pane, 5 * SECOND, |s| s.shows("Stopped"));
    // Detection looks every quarter second and again every two.
    c.drain(3 * SECOND);
    let m = c.wait_model(SECOND, |_| true);
    assert!(held(&m), "{:?}", m.session_in(pane));

    c.type_text(pane, SMALL, "kill -9 %1\n");
    c.wait_model(10 * SECOND, |m| {
        m.session_in(pane).is_some_and(|s| s.agent.is_none())
    });
}

/// A Termada started inside a test daemon's pane looks for Herdr, its
/// socket and its settings, inside the test's home, never the user's: the
/// keeper drops `HERDR_SOCKET_PATH` from panes, so the folder decides.
#[test]
fn test_panes_look_for_herdr_inside_the_test_home() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(
        &mut c,
        d.path(),
        &[
            "sh",
            "-c",
            "echo \"xdg=${XDG_CONFIG_HOME:-unset}\"; sleep 60",
        ],
    );
    c.attach(pane, SMALL);
    let s = c.wait_screen(pane, 5 * SECOND, |s| s.shows("xdg="));
    let home = d.path().display().to_string();
    assert!(
        s.dump().contains(&format!("xdg={home}")),
        "{}\nexpected inside {home}",
        s.dump()
    );
}

#[test]
fn true_colour_and_wide_chars_reach_frames() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(
        &mut c,
        d.path(),
        &[
            "sh",
            "-c",
            "printf '\\033[38;2;255;0;0mR 漢字\\033[0m\\n'; sleep 60",
        ],
    );
    c.attach(pane, SMALL);
    let s = c.wait_screen(pane, 5 * SECOND, |s| s.line(0).starts_with("R 漢"));
    let row = &s.rows[0];
    assert_eq!(row[0].text, "R");
    assert_eq!(row[0].style.fg, Color::Rgb(255, 0, 0));
    let wide = row.iter().position(|c| c.text == "漢").unwrap();
    assert_eq!(row[wide].width, 2);
    assert_eq!(
        row[wide + 1].width,
        0,
        "a wide cell is followed by a spacer"
    );
}

#[test]
fn widest_attached_window_sets_pty_size_while_narrower_windows_type_and_resize() {
    let d = Daemon::start();
    let mut phone = Client::ready(&d.sock());
    let pane = quiet_shell(&mut phone);
    phone.attach(pane, SMALL);
    phone.wait_screen(pane, 5 * SECOND, |s| s.line(0).starts_with('$'));
    phone.type_text(pane, SMALL, "echo solo\n");
    phone.wait_screen(pane, SECOND, |s| s.size == SMALL && s.has_line("solo"));

    // Attaching a wider desktop window grows the PTY to desktop width even
    // while the smaller window was active.
    let mut desktop = Client::ready(&d.sock());
    desktop.attach(pane, BIG);
    desktop.wait_screen(pane, 2 * SECOND, |s| s.size == BIG);

    // Focusing, resizing (e.g. mobile keyboard opening), or typing on the
    // narrower window never shrinks the desktop PTY.
    let keyboard_up = termada_proto::Size { cols: 46, rows: 16 };
    phone.send(&ClientMsg::ViewSize {
        pane,
        view: keyboard_up,
    });
    phone.send(&ClientMsg::Input {
        pane,
        view: keyboard_up,
        input: termada_proto::InputEvent::Focus(true),
    });
    phone.type_text(pane, keyboard_up, "echo from-phone\n");
    let after_phone = desktop.wait_screen(pane, 2 * SECOND, |s| s.has_line("from-phone"));
    assert_eq!(
        after_phone.size, BIG,
        "narrower window typing or resizing shrunk the wider window's PTY"
    );
    let big = format!("{} {}", BIG.rows, BIG.cols);
    desktop.type_text(pane, BIG, "stty size\n");
    desktop.wait_screen(pane, SECOND, |s| s.has_line(&big));

    // Once the wider window detaches, the PTY resizes naturally to the
    // remaining narrower window.
    desktop.send(&ClientMsg::Detach { pane });
    phone.wait_screen(pane, 2 * SECOND, |s| s.size == keyboard_up);
}

#[test]
fn the_first_key_after_attaching_uses_the_new_windows_size() {
    let d = Daemon::start();
    let mut desktop = Client::ready(&d.sock());
    let program = "printf '\\033[?1049hREADY\\n'; read -r line; stty size; exec sleep 60";
    let pane = open(&mut desktop, d.path(), &["sh", "-c", program]);
    desktop.attach(pane, BIG);
    desktop.wait_screen(pane, 5 * SECOND, |s| {
        s.alt_screen && s.size == BIG && s.has_line("READY")
    });
    let mut phone = Client::ready(&d.sock());
    phone.attach(pane, SMALL);
    phone.key(pane, SMALL, KeyInput::press(KeyCode::Enter));
    let expected = format!("{} {}", SMALL.rows, SMALL.cols);
    phone.wait_screen(pane, 2 * SECOND, |s| {
        s.size == SMALL && s.has_line(&expected)
    });
}

#[test]
fn a_program_that_clears_and_reprints_after_a_resize_is_shown_once_done() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    // The reprint starts no commands: on a slow machine, starting one leaves a
    // pause long enough to count as the end of the redraw.
    let program = "seq -f 'line %g' 1 900; \
        trap 'printf \"\\033[2J\\033[3J\\033[H\"; sleep 0.3; \
              for ((n = 1; n <= 30000; n++)); do echo \"line $n\"; done; \
              echo done' WINCH; \
        echo ready; while true; do sleep 0.05; done";
    let pane = open(&mut c, d.path(), &["bash", "-c", program]);
    c.attach(pane, SMALL);
    c.wait_screen(pane, 5 * SECOND, |s| s.has_line("ready"));

    c.send(&ClientMsg::ViewSize { pane, view: BIG });
    let partial = std::cell::RefCell::new(Vec::new());
    c.wait_screen(pane, 5 * SECOND, |s| {
        let done = s.has_line("done");
        if !done && !s.has_line("ready") {
            partial.borrow_mut().push(s.lines().join("|"));
        }
        done
    });
    assert_eq!(partial.take(), Vec::<String>::new());
}

#[test]
fn typing_in_a_full_screen_chat_keeps_the_desktop_wide() {
    use std::os::unix::fs::PermissionsExt;

    let d = Daemon::start();
    let agent = d.path().join("claude");
    let program =
        "#!/bin/sh\nprintf '\\033[?1049hREADY\\n'\nwhile read -r line; do stty size; done\n";
    std::fs::write(&agent, program).unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut desktop = Client::ready(&d.sock());
    let pane = open(&mut desktop, d.path(), &[agent.to_str().unwrap()]);
    desktop.attach(pane, BIG);
    desktop.wait_model(5 * SECOND, |m| {
        m.session_in(pane).is_some_and(|s| s.agent.is_some())
    });
    desktop.wait_screen(pane, 5 * SECOND, |s| s.alt_screen && s.has_line("READY"));

    let mut phone = Client::ready(&d.sock());
    let narrow = termada_proto::Size { cols: 46, rows: 20 };
    phone.attach(pane, narrow);
    phone.type_text(pane, narrow, "hello\n");
    let wide = format!("{} {}", BIG.rows, BIG.cols);
    let seen = desktop.wait_screen(pane, 2 * SECOND, |s| s.has_line(&wide));
    assert_eq!(seen.size, BIG);

    // The desktop leaving changes nothing until the phone is typed in.
    desktop.send(&ClientMsg::Detach { pane });
    phone.drain(Duration::from_millis(500));
    assert_eq!(phone.screens[&pane].size, BIG);
    phone.type_text(pane, narrow, "alone\n");
    phone.wait_screen(pane, 2 * SECOND, |s| {
        s.size == narrow && s.has_line("20 46")
    });
    desktop.attach(pane, BIG);
    phone.wait_screen(pane, 2 * SECOND, |s| s.size == BIG);
}

#[test]
fn alt_screen_pane_sizes_to_the_active_attached_window() {
    let d = Daemon::start();
    let mut desktop = Client::ready(&d.sock());
    // The program owns the alternate screen before anyone has typed.
    let program = "printf '\\033[?1049hALT\\n'; exec env 'PS1=$ ' ENV=/dev/null sh";
    let pane = open(&mut desktop, d.path(), &["sh", "-c", program]);
    desktop.attach(pane, BIG);
    desktop.wait_screen(pane, 5 * SECOND, |s| {
        s.alt_screen && s.size == BIG && s.has_line("ALT")
    });

    desktop.send(&ClientMsg::Input {
        pane,
        view: BIG,
        input: termada_proto::InputEvent::Focus(true),
    });
    // A landscape viewer can be wider than a split while losing half its rows.
    let short = termada_proto::Size {
        cols: BIG.cols + 1,
        rows: SMALL.rows,
    };
    let mut viewer = Client::ready(&d.sock());
    viewer.attach(pane, short);
    viewer.send(&ClientMsg::Input {
        pane,
        view: short,
        input: termada_proto::InputEvent::Focus(true),
    });
    viewer.drain(Duration::from_millis(250));
    assert_eq!(viewer.screens[&pane].size, BIG);
    drop(viewer);

    // Attaching a second focused window must leave the active program alone.
    let mut phone = Client::ready(&d.sock());
    phone.attach(pane, SMALL);
    // A client can announce focus again when recovery identifies the program.
    for _ in 0..2 {
        phone.send(&ClientMsg::Input {
            pane,
            view: SMALL,
            input: termada_proto::InputEvent::Focus(true),
        });
    }
    phone.drain(Duration::from_millis(200));
    assert_eq!(phone.screens[&pane].size, BIG);

    // Passive mouse hover from the phone does not steal desktop's size, while
    // typing on the phone reclaims the alt-screen PTY size.
    phone.send(&ClientMsg::Input {
        pane,
        view: SMALL,
        input: termada_proto::InputEvent::Mouse(termada_proto::MouseInput {
            kind: termada_proto::MouseKind::Moved,
            col: 1,
            row: 1,
            mods: termada_proto::Mods::NONE,
        }),
    });
    desktop.drain(Duration::from_millis(150));
    assert_eq!(desktop.screens[&pane].size, BIG);
    phone.type_text(pane, SMALL, "printf 'PHONE\\n'\n");
    phone.wait_screen(pane, 2 * SECOND, |s| {
        s.alt_screen && s.size == SMALL && s.has_line("PHONE")
    });

    // The phone stays connected after typing. The returning desktop sends
    // just its initial focus, with no key or preceding blur on this connection.
    drop(desktop);
    let mut desktop = Client::ready(&d.sock());
    desktop.attach(pane, BIG);
    desktop.wait_screen(pane, 2 * SECOND, |s| s.alt_screen && s.has_line("PHONE"));
    desktop.send(&ClientMsg::Input {
        pane,
        view: BIG,
        input: termada_proto::InputEvent::Focus(true),
    });
    desktop.wait_screen(pane, 2 * SECOND, |s| s.alt_screen && s.size == BIG);
    phone.type_text(pane, SMALL, "printf 'ACTIVE\\n'\n");
    phone.wait_screen(pane, 2 * SECOND, |s| {
        s.size == SMALL && s.has_line("ACTIVE")
    });

    // Returning to the desktop restores its size without typing into the pane.
    for focused in [false, true] {
        desktop.send(&ClientMsg::Input {
            pane,
            view: BIG,
            input: termada_proto::InputEvent::Focus(focused),
        });
    }
    desktop.wait_screen(pane, 2 * SECOND, |s| s.size == BIG && s.has_line("PHONE"));

    // A phone connecting just ahead of the desktop must not crop the
    // program's existing screen while both windows reconnect.
    desktop.type_text(pane, BIG, "printf '\\033[10;120HEDGE\\033[H'\n");
    desktop.wait_screen(pane, 2 * SECOND, |s| s.line(9).contains("EDGE"));
    // The desktop may disconnect first, leaving the phone briefly alone.
    desktop.send(&ClientMsg::Detach { pane });
    let screen = desktop.pane_text(pane, 0);
    let edge = screen.lines().nth(9).unwrap_or_default();
    assert!(edge.contains("EDGE"), "{screen}");
    drop(phone);
    drop(desktop);
    let mut phone = Client::ready(&d.sock());
    let mut desktop = Client::ready(&d.sock());
    phone.attach(pane, SMALL);
    phone.wait_screen(pane, 2 * SECOND, |s| s.alt_screen);
    desktop.attach(pane, BIG);
    desktop.wait_screen(pane, 2 * SECOND, |s| s.alt_screen && s.size == BIG);
    desktop.drain(Duration::from_millis(200));
    assert!(desktop.screens[&pane].line(9).contains("EDGE"));

    // The passive phone keeps watching while just the desktop reconnects.
    desktop.type_text(pane, BIG, "printf '\\033[KDESKTOP\\n'\n");
    desktop.wait_screen(pane, 2 * SECOND, |s| s.has_line("DESKTOP"));
    drop(desktop);
    phone.wait_screen(pane, 2 * SECOND, |s| {
        s.size == SMALL && s.has_line("DESKTOP")
    });
    let mut desktop = Client::ready(&d.sock());
    desktop.attach(pane, BIG);
    desktop.wait_screen(pane, 2 * SECOND, |s| s.alt_screen && s.size == BIG);

    // Leaving alt-screen hands the PTY back to the widest attached window.
    phone.type_text(pane, SMALL, "printf '\\033[?1049l'\n");
    desktop.wait_screen(pane, 2 * SECOND, |s| !s.alt_screen && s.size == BIG);
}

/// Regression: a window that shrank and grew back within the resize
/// debounce, as a phone does when its keyboard opens and closes, left the
/// pane at the smaller size: the size it came back to matched the pane's
/// and was dropped, while the smaller one stayed queued.
#[test]
fn a_size_undone_within_the_debounce_is_not_applied() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = quiet_shell(&mut c);
    c.attach(pane, SMALL);
    c.wait_screen(pane, 5 * SECOND, |s| s.line(0).starts_with('$'));
    // Resized just now, so the next size waits out the debounce.
    c.send(&ClientMsg::ViewSize { pane, view: BIG });
    c.wait_screen(pane, SECOND, |s| s.size == BIG);
    c.send(&ClientMsg::ViewSize { pane, view: SMALL });
    c.send(&ClientMsg::ViewSize { pane, view: BIG });
    c.drain(Duration::from_millis(500));
    let s = c.wait_screen(pane, SECOND, |_| true);
    assert_eq!(s.size, BIG, "the pane kept a size the window had left");
}

#[test]
fn growing_height_at_the_same_width_updates_pty_size_and_triggers_sigwinch() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let keyboard_up = termada_proto::Size { cols: 46, rows: 16 };
    let keyboard_down = termada_proto::Size { cols: 46, rows: 36 };
    let pane = open(
        &mut c,
        d.path(),
        &[
            "sh",
            "-c",
            "n=0; trap 'n=$((n+1)); printf \"winch:%d:%s\\n\" \"$n\" \"$(stty size)\"' WINCH; printf 'ready\\n'; while true; do sleep 1; done",
        ],
    );
    c.attach(pane, keyboard_up);
    c.wait_screen(pane, 5 * SECOND, |s| s.has_line("ready"));

    c.send(&ClientMsg::ViewSize {
        pane,
        view: keyboard_down,
    });
    // Height-only growth at unchanged width triggers a redraw nudge so
    // full-screen TUIs receive a follow-up SIGWINCH and settle at 36x46.
    c.wait_screen(pane, 3 * SECOND, |s| {
        s.size == keyboard_down && s.lines().iter().any(|l| l.contains("36 46"))
    });
}

#[test]
fn a_program_that_listens_late_hears_it_has_focus() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(
        &mut c,
        d.path(),
        &[
            "sh",
            "-c",
            "stty raw -echo; sleep 1; printf '\\033[?1004h'; dd bs=3 count=1 2>/dev/null | od -An -c; sleep 60",
        ],
    );
    c.attach(pane, SMALL);
    c.send(&ClientMsg::Input {
        pane,
        view: SMALL,
        input: termada_proto::InputEvent::Focus(true),
    });
    c.wait_screen(pane, 5 * SECOND, |s| {
        s.lines().iter().any(|l| l.contains("033   [   I"))
    });
}

/// Regression: a second window losing focus told the program it had lost
/// focus, while the window that types into it still had it.
#[test]
fn another_window_losing_focus_leaves_the_program_focused() {
    let d = Daemon::start();
    let mut a = Client::ready(&d.sock());
    let pane = open(
        &mut a,
        d.path(),
        &[
            "sh",
            "-c",
            "stty raw -echo; printf '\\033[?1004hready'; dd bs=1 count=4 2>/dev/null | od -An -c; sleep 60",
        ],
    );
    a.attach(pane, SMALL);
    a.wait_screen(pane, 5 * SECOND, |s| s.line(0).contains("ready"));
    a.send(&ClientMsg::Input {
        pane,
        view: SMALL,
        input: termada_proto::InputEvent::Focus(true),
    });
    let mut b = Client::ready(&d.sock());
    b.attach(pane, BIG);
    b.send(&ClientMsg::Input {
        pane,
        view: BIG,
        input: termada_proto::InputEvent::Focus(false),
    });
    b.drain(Duration::from_millis(500));
    a.type_text(pane, SMALL, "x");
    let s = a.wait_screen(pane, 5 * SECOND, |s| {
        s.lines().iter().any(|l| l.contains("033"))
    });
    assert!(
        s.lines().iter().any(|l| l.contains("033   [   I   x")),
        "{:?}",
        s.lines()
    );
}

#[test]
fn pinned_pane_keeps_its_size() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = quiet_shell(&mut c);
    c.command(termada_proto::Command::PaneSize {
        pane,
        pinned: Some(SMALL),
    })
    .unwrap();
    c.attach(pane, BIG);
    c.wait_screen(pane, 5 * SECOND, |s| s.line(0).starts_with('$'));
    c.type_text(pane, BIG, "stty size\n");
    let pinned = c.wait_screen(pane, SECOND, |s| s.has_line("24 80"));
    assert_eq!(pinned.size, SMALL);
    let model = c.wait_model(SECOND, |m| m.panes[&pane].pinned_size == Some(SMALL));
    assert_eq!(model.panes[&pane].pinned_size, Some(SMALL));

    c.command(termada_proto::Command::PaneSize { pane, pinned: None })
        .unwrap();
    c.type_text(pane, BIG, "clear; stty size\n");
    let big = format!("{} {}", BIG.rows, BIG.cols);
    let free = c.wait_screen(pane, SECOND, |s| s.has_line(&big));
    assert_eq!(free.size, BIG);
}

#[test]
fn flood_output_stays_bounded() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = quiet_shell(&mut c);
    c.attach(pane, SMALL);
    c.wait_screen(pane, 5 * SECOND, |s| s.line(0).starts_with('$'));
    let before = rss_kb(d.pid());
    c.type_text(pane, SMALL, "yes\n");
    c.drain(5 * SECOND);
    let flooding = c.screens[&pane]
        .lines()
        .iter()
        .filter(|l| *l == "y")
        .count();
    assert!(
        flooding > 10,
        "expected a screen full of y, got {flooding} lines"
    );
    let after = rss_kb(d.pid());
    assert!(
        after.saturating_sub(before) < 20 * 1024,
        "daemon grew from {before} kB to {after} kB"
    );

    let start = Instant::now();
    c.key(pane, SMALL, KeyInput::new(KeyCode::Char('c'), Mods::CTRL));
    c.type_text(pane, SMALL, "echo done\n");
    c.wait_screen(pane, 2 * SECOND, |s| s.has_line("done"));
    let took = start.elapsed();
    assert!(
        took < SECOND,
        "input took {took:?} to come back after a flood"
    );
}

#[test]
fn kitty_keyboard_is_encoded_from_live_modes() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let script = "stty raw -echo; printf '\\033[>1u'; printf 'ready\\r\\n'; \
                  head -c 7 | od -An -tx1; sleep 60";
    let pane = open(&mut c, d.path(), &["sh", "-c", script]);
    c.attach(pane, SMALL);
    c.wait_screen(pane, 5 * SECOND, |s| s.has_line("ready"));
    c.key(pane, SMALL, KeyInput::new(KeyCode::Enter, Mods::CTRL));
    // `od` spaces the bytes its own way on each system.
    let bytes = ["1b", "5b", "31", "33", "3b", "35", "75"];
    c.wait_screen(pane, 2 * SECOND, |s| {
        s.lines()
            .iter()
            .any(|l| l.split_whitespace().eq(bytes.iter().copied()))
    });
}

#[test]
fn a_prompt_does_not_answer_a_question_asked_as_it_is_typed() {
    use common::{ok, termada};

    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    // An agent that asks for permission once it is given text.
    let script = r#"
        stty raw -echo
        "$TERMADA_BIN_PATH" pane report-agent --agent codex --state working --source test
        head -c 4 >/dev/null
        "$TERMADA_BIN_PATH" pane request --kind permission --title "Delete the backups?"
        head -c 2 | od -An -tx1
        sleep 60
    "#;
    let pane = open(&mut c, d.path(), &["sh", "-c", script]);
    let id = pane.to_string();
    c.attach(pane, SMALL);
    c.wait_model(5 * SECOND, |m| {
        m.session_in(pane).is_some_and(|s| s.agent.is_some())
    });

    let out = termada(d.path(), &["agent", "prompt", &id, "task"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{out:?}");
    assert!(err.contains("typed but not sent"), "{err}");

    // The user's own Tab and Enter are the first keys it gets.
    ok(termada(
        d.path(),
        &["agent", "send-keys", &id, "Tab", "Enter"],
    ));
    c.wait_screen(pane, 5 * SECOND, |s| {
        s.lines()
            .iter()
            .any(|l| l.split_whitespace().eq(["09", "0d"]))
    });
}

#[test]
fn legacy_pane_gets_plain_enter_for_ctrl_enter() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let script = "stty raw -echo; printf 'ready\\r\\n'; head -c 1 | od -An -tx1; sleep 60";
    let pane = open(&mut c, d.path(), &["sh", "-c", script]);
    c.attach(pane, SMALL);
    c.wait_screen(pane, 5 * SECOND, |s| s.has_line("ready"));
    c.key(pane, SMALL, KeyInput::new(KeyCode::Enter, Mods::CTRL));
    c.wait_screen(pane, 2 * SECOND, |s| {
        s.lines().iter().any(|l| l.trim() == "0d")
    });
}

fn rss_kb(pid: u32) -> u64 {
    let out = Process::new("ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

#[test]
fn scroll_shows_history_and_typing_returns_to_bottom() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), &["sh", "-c", "seq 1 200; sleep 60"]);
    c.attach(pane, SMALL);
    c.wait_screen(pane, 5 * SECOND, |s| s.has_line("200"));
    c.send(&ClientMsg::Scroll { pane, lines: 100 });
    let s = c.wait_screen(pane, SECOND, |s| !s.has_line("200"));
    assert!(s.has_line("100"), "{}", s.dump());
    c.key(pane, SMALL, KeyInput::press(KeyCode::Char('x')));
    c.wait_screen(pane, SECOND, |s| s.has_line("200"));
}

#[test]
fn send_text_waits_until_typing_pauses() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), &["cat"]);
    c.wait_model(5 * SECOND, |m| {
        m.panes
            .get(&pane)
            .is_some_and(|p| matches!(p.status, termada_proto::PaneStatus::Running { .. }))
    });
    c.attach(pane, SMALL);
    let typed = Instant::now();
    c.type_text(pane, SMALL, "a");
    c.wait_screen(pane, 2 * SECOND, |s| s.shows("a"));
    let send = |c: &mut Client, text: &str, now: bool| {
        c.command(termada_proto::Command::PaneSendText {
            pane,
            text: text.into(),
            expect_session: None,
            now,
        })
        .unwrap();
    };
    send(&mut c, "queued", false);
    let screen = c.wait_screen(pane, SECOND, |s| s.shows("a"));
    assert!(!screen.shows("queued"), "{}", screen.dump());
    c.wait_screen(pane, 4 * SECOND, |s| s.shows("queued"));
    let waited = typed.elapsed();
    assert!(waited >= 2 * SECOND, "typed after {waited:?}");
}

#[test]
fn send_text_now_keeps_the_order_of_waiting_text() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), &["cat"]);
    c.wait_model(5 * SECOND, |m| {
        m.panes
            .get(&pane)
            .is_some_and(|p| matches!(p.status, termada_proto::PaneStatus::Running { .. }))
    });
    c.attach(pane, SMALL);
    c.type_text(pane, SMALL, "a");
    c.wait_screen(pane, 2 * SECOND, |s| s.shows("a"));
    for (text, now) in [("queued", false), ("urgent", true)] {
        c.command(termada_proto::Command::PaneSendText {
            pane,
            text: text.into(),
            expect_session: None,
            now,
        })
        .unwrap();
    }
    // `now` skips the wait, and types the text already waiting first.
    let screen = c.wait_screen(pane, SECOND, |s| s.shows("urgent"));
    assert!(screen.shows("aqueuedurgent"), "{}", screen.dump());
}

#[test]
fn long_history_is_kept() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), &["sh", "-c", "seq 1 10000; sleep 60"]);
    c.attach(pane, SMALL);
    c.wait_screen(pane, 5 * SECOND, |s| s.has_line("10000"));
    let text = c.pane_text(pane, 30_000);
    assert_eq!(
        text.lines().next(),
        Some("1"),
        "history starts at {:?}",
        text.lines().next()
    );
}

#[test]
fn default_shell_from_config_is_used() {
    let d = Daemon::start();
    std::fs::write(
        d.path().join("config.toml"),
        "[terminal]\ndefault_shell = \"/bin/sh\"\nshell_mode = \"non_login\"\n",
    )
    .unwrap();
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), &[]);
    c.attach(pane, SMALL);
    c.wait_screen(pane, 5 * SECOND, |s| s.shows("$"));
    c.type_text(pane, SMALL, "echo \"[$0]\"\n");
    c.wait_screen(pane, 5 * SECOND, |s| s.shows("[/bin/sh]"));
}

#[test]
fn moved_pane_keeps_its_program() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), &["cat"]);
    let running = |m: &termada_proto::Model| match m.panes.get(&pane).map(|p| &p.status) {
        Some(termada_proto::PaneStatus::Running { child_pid }) => Some(*child_pid),
        _ => None,
    };
    let before = c.wait_model(5 * SECOND, |m| running(m).is_some());
    let child = running(&before).unwrap();
    c.command(termada_proto::Command::PaneMove {
        pane,
        to: termada_proto::MoveTarget::NewWorkspace,
    })
    .unwrap();
    let after = c.wait_model(SECOND, |m| {
        m.workspace_of(pane) != before.workspace_of(pane)
    });
    assert_eq!(running(&after), Some(child), "same program, still running");
    c.attach(pane, SMALL);
    c.type_text(pane, SMALL, "still here\n");
    c.wait_screen(pane, 2 * SECOND, |s| s.has_line("still here"));
}

#[test]
fn temporary_pane_closes_when_its_program_exits() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = quiet_shell(&mut c);
    let reply = c
        .command(termada_proto::Command::PaneSplit {
            pane,
            direction: termada_proto::SplitDirection::SideBySide,
            cwd: None,
            argv: vec!["sh".into(), "-c".into(), "sleep 0.3".into()],
            temporary: true,
        })
        .unwrap();
    let termada_proto::ReplyBody::Pane { pane: temp } = reply else {
        panic!("pane reply expected, got {reply:?}");
    };
    let m = c.wait_model(5 * SECOND, |m| !m.panes.contains_key(&temp));
    let tab = m.panes[&pane].tab;
    assert_eq!(
        m.tabs[&tab].layout.panes(),
        vec![pane],
        "the layout returns"
    );
}

#[test]
fn clear_pane_empties_history_without_typing() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(
        &mut c,
        std::path::Path::new("/tmp"),
        &["sh", "-c", "echo ready; exec cat"],
    );
    c.attach(pane, SMALL);
    c.wait_screen(pane, 5 * SECOND, |s| s.has_line("ready"));
    c.type_text(pane, SMALL, "old line\n");
    // The terminal echoes the line and cat prints it again; clearing
    // before cat's copy arrives would leave that copy on the screen.
    c.wait_screen(pane, 5 * SECOND, |s| {
        s.lines()
            .iter()
            .filter(|l| l.trim_end() == "old line")
            .count()
            == 2
    });
    c.command(termada_proto::Command::PaneClear { pane })
        .unwrap();
    c.wait_screen(pane, SECOND, |s| !s.shows("old line"));
    assert!(!c.pane_text(pane, 1000).contains("old line"));
    // cat echoes what it reads; nothing new reached it.
    c.type_text(pane, SMALL, "new\n");
    let s = c.wait_screen(pane, SECOND, |s| s.has_line("new"));
    assert!(!s.shows("old line"), "{}", s.dump());
}

#[test]
fn panes_know_the_machine_id() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = quiet_shell(&mut c);
    c.attach(pane, SMALL);
    c.wait_screen(pane, 5 * SECOND, |s| s.line(0).starts_with('$'));
    c.type_text(pane, SMALL, "echo id=$TERMADA_MACHINE_ID\n");
    let id = std::fs::read_to_string(d.path().join("data/machine-id")).unwrap();
    let id = id.trim();
    assert_eq!(id.len(), 16, "{id:?}");
    c.wait_screen(pane, SECOND, |s| s.has_line(&format!("id={id}")));
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(d.path().join("data/machine-id"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn hyperlink_query_returns_the_uri() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(
        &mut c,
        d.path(),
        &[
            "sh",
            "-c",
            "printf '\\033]8;;https://example.com\\033\\\\link\\033]8;;\\033\\\\ plain\\n'; sleep 30",
        ],
    );
    c.attach(pane, SMALL);
    c.wait_screen(pane, 5 * SECOND, |s| s.has_line("link plain"));
    let uri = |c: &mut Client, x| match c.query(termada_proto::Query::HyperlinkAt { pane, x, y: 0 })
    {
        Ok(termada_proto::QueryReply::Text(t)) => t,
        other => panic!("text expected, got {other:?}"),
    };
    assert_eq!(uri(&mut c, 1), "https://example.com");
    assert_eq!(uri(&mut c, 6), "");
}

/// A program that asks for the background colour gets the colours of the
/// terminal the window runs in, and one that turned on mode 2031 hears
/// when it turns light, as an agent following the system's appearance
/// needs.
#[test]
fn a_program_in_a_pane_gets_the_windows_colours_and_hears_light() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(
        &mut c,
        d.path(),
        &[
            "sh",
            "-c",
            "stty raw -echo; printf '\\033[?2031hready\\r\\n'; sleep 2; \
             printf '\\033]11;?\\033\\\\'; sleep 1; dd bs=64 count=1 2>/dev/null | od -An -c; \
             sleep 60",
        ],
    );
    c.attach(pane, BIG);
    c.wait_screen(pane, 5 * SECOND, |s| s.has_line("ready"));
    c.send(&ClientMsg::HostColors {
        text: Some([76, 79, 105]),
        background: Some([239, 241, 245]),
    });
    let heard = "033[?997;2n033]11;rgb:efef/f1f1/f5f5";
    c.wait_screen(pane, 5 * SECOND, |s| {
        s.lines()
            .concat()
            .split_whitespace()
            .collect::<String>()
            .contains(heard)
    });
}

/// Regression: an agent started again ran directly instead of in the
/// shell the pane opens, so one found only through the shell's start-up
/// files (a `PATH` set in `.profile`, a version manager) could not start,
/// and quitting it ended the pane. It is now typed into the pane's login
/// shell, and its session holds while the start-up files run
/// their programs.
#[test]
fn a_restarted_agent_runs_through_the_shell() {
    use std::os::unix::fs::PermissionsExt;
    let d = Daemon::start();
    let tools = d.path().join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    let starts = d.path().join("starts");
    let agent = tools.join("claude");
    std::fs::write(
        &agent,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\nsleep 4\n",
            starts.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    // Only the login shell's start-up file finds the agent, and it first
    // runs a program in the foreground, as a prompt hook does.
    std::fs::write(
        d.path().join(".profile"),
        format!(
            "PATH='{}':$PATH\nexport PATH\nset -m\nsleep 1\n",
            tools.display()
        ),
    )
    .unwrap();
    let transcript = d.path().join("claude/projects/-t/s1.jsonl");
    std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    std::fs::write(&transcript, "{}\n").unwrap();
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), &["sh", "-c", "while :; do sleep 1; done"]);
    common::claude_hook(
        &d,
        pane,
        &serde_json::json!({
            "hook_event_name": "SessionStart",
            "session_id": "s1",
            "transcript_path": transcript,
            "cwd": d.path(),
            "source": "startup",
        }),
    );
    let running = |m: &termada_proto::Model| {
        m.panes
            .get(&pane)
            .is_some_and(|p| matches!(p.status, termada_proto::PaneStatus::Running { .. }))
    };
    c.wait_model(10 * SECOND, |m| {
        running(m)
            && m.session_in(pane)
                .is_some_and(|s| s.agent_session_path.is_some())
    });

    c.command(termada_proto::Command::PaneRestart { pane })
        .unwrap();
    let start = Instant::now();
    let line = loop {
        if let Some(line) = std::fs::read_to_string(&starts)
            .ok()
            .and_then(|s| s.lines().next().map(str::to_owned))
        {
            break line;
        }
        assert!(start.elapsed() < 15 * SECOND, "the agent did not start");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(line, "--resume s1");
    c.drain(2 * SECOND);
    let m = c.wait_model(SECOND, |_| true);
    let s = m.session_in(pane);
    assert!(
        s.is_some_and(
            |s| s.agent.as_deref() == Some("claude") && s.agent_session_id.as_deref() == Some("s1")
        ),
        "{s:?}"
    );
    // The agent quits; the pane stays at its shell.
    c.wait_model(10 * SECOND, |m| {
        m.session_in(pane).is_some_and(|s| s.agent.is_none())
    });
    c.drain(SECOND);
    assert!(running(&c.wait_model(SECOND, |_| true)), "the pane ended");
}

/// Regression: the message strip looked for an agent's conversation in the
/// daemon's agent folder, so an agent run with a folder of its own
/// (another account's `CLAUDE_CONFIG_DIR`) whose integration named no
/// transcript showed no messages. It now looks where the agent does.
// Linux only: macOS keeps a process's environment private.
#[cfg(target_os = "linux")]
#[test]
fn the_strip_finds_a_conversation_in_the_agents_own_folder() {
    use std::os::unix::fs::PermissionsExt;
    let tools = tempfile::tempdir().unwrap();
    let agent = tools.path().join("claude");
    std::fs::write(&agent, "#!/bin/sh\nwhile :; do sleep 1; done\n").unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        tools.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let d = Daemon::start_with_env(&[("PATH", &path)]);
    let own = tools.path().join("own-account");
    let transcript = own.join("projects/-project/s1.jsonl");
    std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    let line = serde_json::json!({"type": "user", "message": {"role": "user", "content": "fix the build"}});
    std::fs::write(&transcript, format!("{line}\n")).unwrap();
    let mut c = Client::ready(&d.sock());
    let script = format!("CLAUDE_CONFIG_DIR='{}' exec claude", own.display());
    let pane = open(&mut c, d.path(), &["sh", "-c", &script]);
    c.wait_model(10 * SECOND, |m| {
        m.session_in(pane)
            .is_some_and(|s| s.agent.as_deref() == Some("claude"))
    });
    common::claude_hook(
        &d,
        pane,
        &serde_json::json!({
            "hook_event_name": "SessionStart",
            "session_id": "s1",
            "cwd": d.path(),
            "source": "startup",
        }),
    );
    c.wait_model(10 * SECOND, |m| {
        m.session_in(pane)
            .is_some_and(|s| s.agent_session_id.as_deref() == Some("s1"))
    });
    let chat = c.query(termada_proto::Query::Chat { pane }).unwrap();
    let termada_proto::QueryReply::Chat(messages) = chat else {
        panic!("chat reply expected, got {chat:?}")
    };
    let prompts: Vec<&str> = messages.iter().map(|m| m.prompt.as_str()).collect();
    assert_eq!(prompts, ["fix the build"]);
}

/// Regression: a pane whose own program was an agent, with no shell under
/// it (as panes moved from Herdr before agents were typed into the
/// shell), went dead when the agent quit: `exited (code 0)`, and no keys
/// did anything. A program that quits now leaves the pane at the login
/// shell, as a terminal would; one that crashes stays shown as ended until
/// Enter is pressed in the pane.
#[test]
fn a_pane_whose_program_ends_opens_the_shell() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let shell_runs = |pane| {
        move |m: &termada_proto::Model| {
            m.panes.get(&pane).is_some_and(|p| {
                p.argv.is_empty() && matches!(p.status, termada_proto::PaneStatus::Running { .. })
            })
        }
    };
    let quits = open(&mut c, d.path(), &["sh", "-c", "sleep 1; exit 0"]);
    c.wait_model(10 * SECOND, shell_runs(quits));

    let crashes = open(&mut c, d.path(), &["sh", "-c", "sleep 1; exit 3"]);
    c.attach(crashes, BIG);
    c.wait_model(10 * SECOND, |m| {
        m.panes
            .get(&crashes)
            .is_some_and(|p| p.status.ended_unexpectedly())
    });
    std::thread::sleep(SECOND);
    assert!(
        c.snapshot().1.panes[&crashes].status.ended_unexpectedly(),
        "a crash stays shown"
    );
    c.key(crashes, BIG, KeyInput::press(KeyCode::Enter));
    c.wait_model(10 * SECOND, shell_runs(crashes));
}

/// Regression: two panes' agents had resumed one conversation, each
/// writing its own thread into it. Restarting one started its agent on a
/// new, empty conversation without a word, as the conversation went to the
/// other pane, and its thread was out of reach. Such a restart is refused,
/// naming the command that gives the pane its own copy.
#[test]
fn restarting_an_agent_that_shares_its_conversation_is_refused() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let dir = tempfile::tempdir().unwrap();
    let transcript = dir.path().join("shared-1.jsonl");
    // A stand-in named as the agent, so the hook below comes once
    // detection has seen it start, as a real agent's hook would. Sent
    // earlier, detection seeing the program start counted as a new one
    // and cleared what the hook said.
    let fake = dir.path().join("claude");
    std::os::unix::fs::symlink("/bin/sleep", &fake).unwrap();
    let agent = |c: &mut Client| {
        let pane = open(c, dir.path(), &[fake.to_str().unwrap(), "1000"]);
        c.wait_model(10 * SECOND, |m| {
            m.session_in(pane)
                .is_some_and(|s| s.agent.as_deref() == Some("claude"))
        });
        common::claude_hook(
            &d,
            pane,
            &serde_json::json!({
                "session_id": "shared-1",
                "transcript_path": transcript,
                "hook_event_name": "SessionStart",
                "cwd": dir.path(),
            }),
        );
        pane
    };
    let first = agent(&mut c);
    let second = agent(&mut c);
    c.wait_model(10 * SECOND, |m| m.sharing(second) == vec![first]);
    for pane in [first, second] {
        let refused = c
            .command(termada_proto::Command::PaneRestart { pane })
            .expect_err("a restart that would lose a thread is refused");
        assert!(
            refused
                .to_string()
                .contains(&format!("termada agent split {pane}")),
            "{refused}"
        );
    }
}

/// Regression: a restart someone asked for was logged as if Termada had
/// done it on its own, so `agent history` never marked it.
#[test]
fn a_restart_asked_for_shows_in_history_as_asked() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), &["sleep", "1000"]);
    let child = |m: &termada_proto::Model| match m.panes.get(&pane).map(|p| &p.status) {
        Some(termada_proto::PaneStatus::Running { child_pid }) => Some(*child_pid),
        _ => None,
    };
    let before = child(&c.wait_model(5 * SECOND, |m| child(m).is_some()));
    c.command(termada_proto::Command::PaneRestart { pane })
        .unwrap();
    c.wait_model(15 * SECOND, |m| {
        child(m).is_some_and(|pid| Some(pid) != before)
    });
    let Ok(termada_proto::QueryReply::AgentHistory(lines)) =
        c.query(termada_proto::Query::AgentHistory { pane })
    else {
        panic!("no history");
    };
    let restart = lines
        .iter()
        .find(|l| l.what.starts_with("started again"))
        .expect("a restart line");
    assert!(restart.asked, "{lines:?}");
}

#[test]
fn test_processes_cannot_find_the_developers_agents() {
    let home = common::home();
    let process = common::termada_process(home.path(), &[]);
    let path = process
        .get_envs()
        .find(|(name, _)| *name == "PATH")
        .and_then(|(_, value)| value)
        .unwrap();
    for folder in std::env::split_paths(path) {
        assert!(
            folder.starts_with(home.path())
                || common::SYSTEM_PATH.iter().any(|f| folder == Path::new(f)),
            "a test process would search {}",
            folder.display()
        );
    }
}
