//! Restoring panes after the machine restarted. A reboot is simulated by
//! killing the daemon and every keeper and changing the stored boot ID.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::Path;
use std::process::Command as Process;
use std::time::{Duration, Instant};

use common::{BIN, Client, Daemon, kill_keepers, open};
use termada_proto::{Command, Model, PaneId, PaneStatus, ReplyBody, SplitDirection};

fn split(c: &mut Client, pane: PaneId, cwd: &Path, argv: &[&str]) -> PaneId {
    match c
        .command(Command::PaneSplit {
            pane,
            direction: SplitDirection::SideBySide,
            cwd: Some(cwd.to_path_buf()),
            argv: argv.iter().map(|a| (*a).to_owned()).collect(),
            temporary: false,
        })
        .unwrap()
    {
        ReplyBody::Pane { pane } => pane,
        other => panic!("pane reply expected, got {other:?}"),
    }
}

fn running(model: &Model, pane: PaneId) -> Option<u32> {
    match model.panes.get(&pane)?.status {
        PaneStatus::Running { child_pid } => Some(child_pid),
        _ => None,
    }
}

/// Kills the daemon and every keeper, then starts the daemon as if the
/// machine had restarted.
fn reboot(d: &mut Daemon) {
    d.kill9();
    kill_keepers(&d.keepers());
    let stored = d.path().join("state/boot-id");
    assert!(stored.exists(), "the daemon did not store the boot ID");
    std::fs::write(&stored, "simulated-earlier-boot\n").unwrap();
    d.restart();
}

/// The pane's text, or nothing while it has not started again.
fn read(home: &Path, pane: PaneId) -> String {
    let out = Process::new(BIN)
        .args(["pane", "read", &pane.to_string()])
        .env("TERMADA_HOME", home)
        // Never the real Herdr: its socket, and the folder a pane looks in
        // once the keeper drops HERDR_*, stay in the test home.
        .env("HERDR_SOCKET_PATH", home.join("no-herdr.sock"))
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap()
}

fn read_until(home: &Path, pane: PaneId, pred: impl Fn(&str) -> bool) -> String {
    let start = Instant::now();
    loop {
        let text = read(home, pane);
        if pred(&text) {
            return text;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "screen:\n{text}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn reboot_restores_layout_and_cwd() {
    let mut d = Daemon::start();
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let mut c = Client::ready(&d.sock());
    let first = open(&mut c, left.path(), common::STAND_IN);
    let second = split(&mut c, first, right.path(), common::STAND_IN);
    c.command(Command::PaneRename {
        pane: second,
        label: Some("server".into()),
    })
    .unwrap();
    let before = c.wait_model(Duration::from_secs(5), |m| {
        running(m, first).is_some() && running(m, second).is_some()
    });
    drop(c);

    reboot(&mut d);
    let mut c = Client::ready(&d.sock());
    let after = c.wait_model(Duration::from_secs(10), |m| {
        running(m, first).is_some_and(|pid| Some(pid) != running(&before, first))
            && running(m, second).is_some_and(|pid| Some(pid) != running(&before, second))
    });
    assert_eq!(after.workspace_order, before.workspace_order);
    for (id, tab) in &before.tabs {
        assert_eq!(after.tabs[id].layout, tab.layout);
    }
    for pane in [first, second] {
        assert_eq!(after.panes[&pane].cwd, before.panes[&pane].cwd);
        assert_eq!(after.panes[&pane].label, before.panes[&pane].label);
        // No resume command, so the login shell starts.
        assert!(
            after.panes[&pane].argv.is_empty(),
            "{:?}",
            after.panes[&pane]
        );
    }

    // The shell really runs in the pane's folder.
    let out = Process::new(BIN)
        .args(["pane", "send-text", &second.to_string(), "pwd\n", "--now"])
        .env("TERMADA_HOME", d.path())
        // Never the real Herdr: its socket, and the folder a pane looks in
        // once the keeper drops HERDR_*, stay in the test home.
        .env("HERDR_SOCKET_PATH", d.path().join("no-herdr.sock"))
        .env("XDG_CONFIG_HOME", d.path().join("xdg"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let right_path = right.path().canonicalize().unwrap();
    read_until(d.path(), second, |t| {
        t.lines()
            .any(|l| Path::new(l.trim()).canonicalize().ok().as_deref() == Some(&right_path))
    });
}

/// Two panes whose integration reported a resume command that prints when
/// it started, as Claude Code's does.
fn two_resumable(d: &Daemon) -> (PaneId, PaneId) {
    let mut c = Client::ready(&d.sock());
    let bin = d.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    // A program named like the agent stays in the foreground, so detection
    // keeps what the integration reported.
    let fake = bin.join("claude");
    std::os::unix::fs::symlink("/bin/sleep", &fake).unwrap();
    let script = format!(
        "echo ready; \"$TERMADA_BIN_PATH\" pane report-agent --agent claude --state idle \
         --source t --resume-arg sh --resume-arg -c \
         --resume-arg 'echo started-at $(date +%s.%N); sleep 30'; exec {} 60",
        fake.display()
    );
    let first = open(&mut c, d.path(), &["sh", "-c", &script]);
    let second = split(&mut c, first, d.path(), &["sh", "-c", &script]);
    c.wait_model(Duration::from_secs(5), |m| {
        [first, second]
            .iter()
            .all(|p| m.session_in(*p).is_some_and(|s| s.resume_argv.is_some()))
    });
    (first, second)
}

// The echoed command has no timestamp. A shell without line editing, such
// as dash, can leave its prompt on the same line as the actual output.
fn started_at(line: &str) -> Option<f64> {
    line.split_once("started-at ")?.1.trim().parse().ok()
}

#[test]
fn resume_argv_staggered() {
    let mut d = Daemon::start();
    let (first, second) = two_resumable(&d);

    reboot(&mut d);
    let started = |pane| {
        let output = |text: &str| text.lines().find_map(started_at);
        let text = read_until(d.path(), pane, |t| output(t).is_some());
        output(&text).unwrap()
    };
    let (a, b) = (started(first), started(second));
    assert!(
        (a - b).abs() >= 2.9,
        "resumes started {:.2} s apart",
        (a - b).abs()
    );
}

#[test]
fn agents_restored_on_demand_wait_until_they_are_restarted() {
    let mut d = Daemon::start();
    let (first, second) = two_resumable(&d);
    std::fs::write(
        d.path().join("config.toml"),
        "[session]\nresume_agents_on_restore = \"on_demand\"\nstartup_per_agent_delay_ms = 0\n",
    )
    .unwrap();
    reboot(&mut d);
    let waits = |m: &Model, pane: PaneId| {
        m.panes[&pane].waits_to_resume()
            && m.session_in(pane).unwrap().agent.as_deref() == Some("claude")
    };
    let mut c = Client::ready(&d.sock());
    c.wait_model(Duration::from_secs(5), |m| {
        waits(m, first) && waits(m, second)
    });
    drop(c);
    // A daemon that starts later leaves them waiting too.
    d.kill9();
    d.restart();

    let mut c = Client::ready(&d.sock());
    for _ in 0..2 {
        let _ = c.command(Command::PaneRestart { pane: second });
    }
    read_until(d.path(), second, |text| {
        text.lines().any(|line| started_at(line).is_some())
    });
    let m = c.wait_model(Duration::from_secs(5), |m| running(m, second).is_some());
    assert!(waits(&m, first));
    assert_eq!(std::fs::read_dir(d.keepers()).unwrap().count(), 1);
}

#[test]
fn a_sleeping_chat_stays_asleep_through_a_reboot_and_wakes_for_a_message() {
    use std::os::unix::fs::PermissionsExt;
    let bin = tempfile::tempdir().unwrap();
    // Each start is recorded; pasted text is taken only a moment later.
    let fake = bin.path().join("claude");
    std::fs::write(
        &fake,
        "#!/bin/sh\necho \"$*\" >> \"$TERMADA_HOME/starts\"\nsleep 1\nprintf '\\033[?2004h'\nwhile read -r line; do :; done\n",
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut d = Daemon::start_with_path(bin.path());
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), &["claude"]);
    // Starting a program can take a moment, and sleep would end it before it is recorded.
    let log = d.path().join("starts");
    let starts = || std::fs::read_to_string(&log).unwrap_or_default();
    wait_for("the first start", || starts().lines().count() == 1);
    let file = d.path().join("chat.jsonl");
    let hook = |d: &Daemon, event: &str, crons: serde_json::Value| {
        common::claude_hook(
            d,
            pane,
            &serde_json::json!({
                "hook_event_name": event,
                "session_id": "chat",
                "transcript_path": file,
                "cwd": d.path(),
                "session_crons": crons,
            }),
        );
    };
    hook(&d, "UserPromptSubmit", serde_json::json!([]));
    hook(&d, "Stop", serde_json::json!([{"id": "check the build"}]));
    let sleep = |d: &Daemon| {
        let out = common::termada(d.path(), &["pane", "sleep", &pane.to_string()]);
        String::from_utf8(out.stderr).unwrap()
    };
    assert!(sleep(&d).contains("set a timer"));
    hook(&d, "Stop", serde_json::json!([]));
    assert!(sleep(&d).contains("conversation is not saved"));
    std::fs::write(&file, "{}\n").unwrap();
    assert_eq!(sleep(&d), "");
    let asleep = |m: &Model| {
        m.panes[&pane].waits_to_resume() && m.session_in(pane).is_some_and(|s| s.asleep)
    };
    c.wait_model(Duration::from_secs(5), asleep);
    drop(c);
    reboot(&mut d);
    let mut c = Client::ready(&d.sock());
    c.drain(Duration::from_millis(500));
    assert!(asleep(&c.snapshot().1));

    let to = pane.to_string();
    common::ok(common::termada(
        d.path(),
        &["agent", "message", &to, "is the build green?"],
    ));
    c.wait_model(Duration::from_secs(5), |m| running(m, pane).is_some());
    wait_for("the second start", || starts().lines().count() == 2);
    assert_eq!(starts().lines().last(), Some("--resume chat"));
    hook(&d, "Stop", serde_json::json!([]));
    read_until(d.path(), pane, |text| text.contains("is the build green?"));
}

#[test]
fn a_window_opened_during_restore_shows_the_program_when_its_turn_comes() {
    let mut d = Daemon::start();
    let (a, b) = two_resumable(&d);
    std::fs::write(
        d.path().join("config.toml"),
        "[session]\nstartup_per_agent_delay_ms = 12000\n",
    )
    .unwrap();
    reboot(&mut d);
    let mut c = Client::ready(&d.sock());
    let model = c.wait_model(Duration::from_secs(5), |m| {
        running(m, a).is_some() != running(m, b).is_some()
    });
    let waiting = if running(&model, a).is_some() { b } else { a };
    c.attach(waiting, common::SMALL);
    c.send(&termada_proto::ClientMsg::ViewSize {
        pane: waiting,
        view: common::BIG,
    });
    c.wait_screen(waiting, Duration::from_secs(20), |s| {
        s.size == common::BIG && s.lines().iter().any(|line| started_at(line).is_some())
    });
}

#[test]
fn resumes_finish_after_a_crash_during_restore() {
    let mut d = Daemon::start();
    let (first, second) = two_resumable(&d);

    reboot(&mut d);
    let mut c = Client::ready(&d.sock());
    // The daemon dies after the first agent resumed and before the second.
    let resumed = |m: &Model| {
        [first, second]
            .iter()
            .filter(|p| running(m, **p).is_some())
            .count()
    };
    c.wait_model(Duration::from_secs(2), |m| resumed(m) == 1);
    drop(c);
    d.kill9();
    d.restart();

    let mut c = Client::ready(&d.sock());
    c.wait_model(Duration::from_secs(10), |m| resumed(m) == 2);
}

#[test]
fn saved_output_returns_after_a_reboot() {
    use std::os::unix::fs::PermissionsExt;
    let mut d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), &["sh", "-c", "seq 1 50; exec sleep 60"]);
    drop(c);
    let log = d.path().join(format!("data/panes/{pane}.log"));
    let start = Instant::now();
    while !std::fs::read_to_string(&log).is_ok_and(|t| t.lines().any(|l| l.trim() == "50")) {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{} not saved",
            log.display()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let mode = std::fs::metadata(&log).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    reboot(&mut d);
    let lines = |pane: PaneId| {
        let out = Process::new(BIN)
            .args(["pane", "read", &pane.to_string(), "--lines", "200"])
            .env("TERMADA_HOME", d.path())
            // Never the real Herdr: its socket, and the folder a pane looks in
            // once the keeper drops HERDR_*, stay in the test home.
            .env("HERDR_SOCKET_PATH", d.path().join("no-herdr.sock"))
            .env("XDG_CONFIG_HOME", d.path().join("xdg"))
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let start = Instant::now();
    let text = loop {
        let text = lines(pane);
        if text.contains("saved output from before the restart") {
            break text;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "screen:\n{text}");
        std::thread::sleep(Duration::from_millis(100));
    };
    for want in ["1", "50"] {
        assert!(text.lines().any(|l| l.trim() == want), "{want}:\n{text}");
    }

    let out = Process::new(BIN)
        .args(["pane", "close", &pane.to_string()])
        .env("TERMADA_HOME", d.path())
        // Never the real Herdr: its socket, and the folder a pane looks in
        // once the keeper drops HERDR_*, stay in the test home.
        .env("HERDR_SOCKET_PATH", d.path().join("no-herdr.sock"))
        .env("XDG_CONFIG_HOME", d.path().join("xdg"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let start = Instant::now();
    while log.exists() {
        assert!(start.elapsed() < Duration::from_secs(5), "log left behind");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn closing_a_waiting_pane_deletes_its_saved_output() {
    let mut d = Daemon::start();
    let (first, second) = two_resumable(&d);
    let home = d.path().to_path_buf();
    let log = |pane: PaneId| home.join(format!("data/panes/{pane}.log"));
    let start = Instant::now();
    while !log(first).exists() || !log(second).exists() {
        assert!(start.elapsed() < Duration::from_secs(10), "never saved");
        std::thread::sleep(Duration::from_millis(100));
    }

    reboot(&mut d);
    // One agent waits its turn to resume, with no pane thread yet. Which
    // one depends on the attention order, which ties between two idle
    // agents.
    let mut c = Client::ready(&d.sock());
    let waiting = |m: &termada_proto::Model| {
        [first, second].into_iter().find(|p| {
            matches!(
                m.panes.get(p).map(|p| &p.status),
                Some(PaneStatus::Exited { .. })
            )
        })
    };
    let model = c.wait_model(Duration::from_secs(5), |m| waiting(m).is_some());
    let pane = waiting(&model).unwrap();
    let log = log(pane);
    c.command(Command::PaneClose { pane }).unwrap();
    let start = Instant::now();
    while log.exists() {
        assert!(start.elapsed() < Duration::from_secs(2), "log left behind");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Regression: after a reboot, two panes whose Claude Code shared one
/// conversation both resumed it, and the second came back on the first's
/// thread. It now resumes a copy of its own thread.
#[test]
fn a_shared_conversation_resumes_each_thread_after_a_reboot() {
    let mut d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let dir = tempfile::tempdir().unwrap();
    let transcript = dir.path().join("shared-1.jsonl");
    let record = |uuid: &str, parent: Option<&str>, role: &str, text: &str| {
        serde_json::json!({
            "type": role, "uuid": uuid, "parentUuid": parent, "sessionId": "shared-1",
            "message": {"role": role, "content": [{"type": "text", "text": text}]},
        })
        .to_string()
    };
    let lines = [
        record("u1", None, "user", "start"),
        record("a1", Some("u1"), "assistant", "first pane's reply"),
        record("u2", Some("u1"), "user", "again"),
        record("b1", Some("u2"), "assistant", "second pane's reply"),
    ];
    std::fs::write(&transcript, lines.join("\n") + "\n").unwrap();
    let agent = |c: &mut Client, reply: &str| {
        let pane = open(c, dir.path(), &["sleep", "1000"]);
        let hook = |event: &str, extra: serde_json::Value| {
            let mut payload = serde_json::json!({
                "session_id": "shared-1",
                "transcript_path": transcript,
                "hook_event_name": event,
                "cwd": dir.path(),
            });
            payload
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            common::claude_hook(&d, pane, &payload);
        };
        hook("SessionStart", serde_json::json!({}));
        hook("UserPromptSubmit", serde_json::json!({"prompt": "go"}));
        hook("Stop", serde_json::json!({"last_assistant_message": reply}));
        pane
    };
    let first = agent(&mut c, "first pane's reply");
    let second = agent(&mut c, "second pane's reply");
    let before = c.wait_model(Duration::from_secs(10), |m| {
        m.sharing(second) == vec![first]
            && [first, second].iter().all(|p| {
                m.session_in(*p)
                    .is_some_and(|s| s.resume_argv.is_some() && s.last_summary.is_some())
            })
    });
    drop(c);

    reboot(&mut d);
    let mut c = Client::ready(&d.sock());
    // The kept model still shows the old programs until the daemon sees
    // their keepers gone, so wait for new ones.
    c.wait_model(Duration::from_secs(15), |m| {
        [first, second]
            .iter()
            .all(|p| running(m, *p).is_some_and(|pid| Some(pid) != running(&before, *p)))
    });
    let restarted = |c: &mut Client, pane: PaneId| {
        let Ok(termada_proto::QueryReply::AgentHistory(lines)) =
            c.query(termada_proto::Query::AgentHistory { pane })
        else {
            panic!("no history");
        };
        lines
            .iter()
            .rev()
            .find(|l| l.what.starts_with("started again"))
            .map(|l| l.what.clone())
            .expect("a restart line")
    };
    assert!(
        restarted(&mut c, first).contains("claude --resume shared-1`"),
        "{}",
        restarted(&mut c, first)
    );
    let second_line = restarted(&mut c, second);
    assert!(!second_line.contains("shared-1"), "{second_line}");
    let copies: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p != &transcript && p.extension().is_some_and(|x| x == "jsonl"))
        .collect();
    assert_eq!(copies.len(), 1, "{copies:?}");
    let copy = std::fs::read_to_string(&copies[0]).unwrap();
    assert!(copy.contains("second pane's reply") && !copy.contains("first pane's reply"));
    let id = copies[0].file_stem().unwrap().to_str().unwrap();
    assert!(
        second_line.contains(&format!("claude --resume {id}`")),
        "{second_line}"
    );
}

/// Reports, with the pane's token, that the command in its arguments
/// resumes this process (OSC 7577), as the protocol's own wrapper does;
/// `CWD` names a folder to resume in. With `KEEP` it then runs on as the
/// same process, else it ends a second later.
const REPORT: &str = r#"
args=$(for a in "$@"; do printf '%s' "$a" | base64 | tr -d '\n'; echo; done | paste -sd, -)
body=$(printf 'pid=%s:time=%s:argv=%s' "$$" "$(date +%s)" "$args")
if [ -n "$CWD" ]; then body="$body:cwd=$(printf '%s' "$CWD" | base64 | tr -d '\n')"; fi
mac=$(printf '%s:%s' "$body" "$OSC7577_TOKEN" | { sha256sum 2>/dev/null || shasum -a 256; } | cut -c1-64)
printf '\033]7577;%s:mac=%s\033\\' "$body" "$mac"
if [ -n "$KEEP" ]; then exec sleep 60; fi
sleep 1
"#;

/// The command `pane`'s program last reported to resume with.
fn reported(home: &Path, pane: PaneId) -> Option<Vec<String>> {
    let text = std::fs::read_to_string(home.join(format!("data/panes/{pane}.resume"))).ok()?;
    let kept: serde_json::Value = serde_json::from_str(&text).unwrap();
    serde_json::from_value(kept["record"]["argv"].clone()).ok()
}

fn wait_for(what: &str, ok: impl Fn() -> bool) {
    let start = Instant::now();
    while !ok() {
        assert!(start.elapsed() < Duration::from_secs(10), "{what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn a_program_that_reported_how_it_resumes_resumes_after_a_reboot() {
    let mut d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let script = d.path().join("report.sh");
    std::fs::write(&script, REPORT).unwrap();
    let folder = tempfile::tempdir().unwrap();
    let resumed = ["sh", "-c", "echo resumed-in $(pwd); sleep 30"];
    let cwd = format!("CWD={}", folder.path().display());
    let script_arg = script.display().to_string();
    let runs: Vec<&str> = ["env", "KEEP=1", &cwd, "sh", &script_arg]
        .into_iter()
        .chain(resumed)
        .collect();
    let kept = open(&mut c, d.path(), &runs);
    // This one's program reports, then ends on its own while its pane's
    // shell runs on, so it is not resumed.
    let ends = format!("sh {script_arg} sh -c 'echo ended-resumed'; exec sleep 60");
    let ended = split(&mut c, kept, d.path(), &["sh", "-c", &ends]);
    drop(c);
    wait_for("the program's report was not kept", || {
        reported(d.path(), kept).as_deref() == Some(&resumed.map(String::from)[..])
    });
    wait_for("the ended program's report was not kept", || {
        reported(d.path(), ended).is_some()
    });
    wait_for("the ended program's report outlived it", || {
        reported(d.path(), ended).is_none()
    });

    reboot(&mut d);
    let here = folder.path().canonicalize().unwrap();
    // After the prompt in a shell without line editing, such as dash.
    read_until(d.path(), kept, |t| {
        t.lines().any(|l| {
            l.split_once("resumed-in ").is_some_and(|(_, p)| {
                Path::new(p.trim()).canonicalize().ok().as_deref() == Some(&here)
            })
        })
    });
    // The program reported again through the new token, so a later
    // restart resumes it too; the command it ran from is gone.
    wait_for("the resumed program was not kept", || {
        reported(d.path(), kept).as_deref() == Some(&resumed.map(String::from)[..])
    });
    assert!(!d.path().join(format!("data/panes/{kept}.run")).exists());
    let text = read(d.path(), ended);
    assert!(!text.contains("ended-resumed"), "screen:\n{text}");
}
