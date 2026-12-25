//! Agent detection through a real daemon and real processes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::Path;
use std::process::Output;
use std::time::{Duration, Instant, SystemTime};

use common::archive::{codex_session, compress};
use common::{BIN, Client, Daemon, ok, open, pane_cmd, termada};
use termada_proto::{
    AgentState, PaneId, Query, QueryReply, RequestStatus, SessionFilter, SessionHit, StateSource,
};

fn agent_of(c: &mut Client, pane: PaneId) -> Option<String> {
    let model = c.wait_model(Duration::from_secs(1), |_| true);
    model.session_in(pane).and_then(|s| s.agent.clone())
}

#[test]
fn new_occupant_clears_agent_identity() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let bin = d.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    // A program whose name is an agent's: detection takes it for one.
    let fake = bin.join("claude");
    std::os::unix::fs::symlink("/bin/sleep", &fake).unwrap();
    // `sh -c` leaves the fake agent behind its own group leader, where
    // detection looks every 2 s; living 3 s, it is seen even when the
    // first look comes before `sh` starts it.
    // The shell marks the moment the fake agent exits, so the clock below
    // starts there and not when the pane opened.
    let gone_mark = d.path().join("gone");
    let script = format!(
        "{} 3; : > {}; exec sleep 30",
        fake.display(),
        gone_mark.display()
    );
    let pane = open(&mut c, d.path(), &["sh", "-c", &script]);

    let model = c.wait_model(Duration::from_secs(5), |m| {
        m.session_in(pane)
            .is_some_and(|s| s.agent.as_deref() == Some("claude"))
    });
    let session = model.session_in(pane).unwrap();
    // No integration reports, so the state is a best guess from the screen.
    assert_eq!(session.state_source, StateSource::ScreenGuess);
    assert_eq!(session.activity, AgentState::Idle);

    // The fake agent exits and `sleep` takes its place.
    let model = c.wait_model(Duration::from_secs(5), |m| {
        m.session_in(pane).is_some_and(|s| s.agent.is_none())
    });
    let cleared = SystemTime::now();
    let gone = std::fs::metadata(&gone_mark).unwrap().modified().unwrap();
    let after = cleared.duration_since(gone).unwrap_or_default();
    assert!(
        after < Duration::from_millis(600),
        "identity cleared {after:?} after the agent left"
    );
    let session = model.session_in(pane).unwrap();
    assert_eq!(session.activity, AgentState::Unknown);
    assert_eq!(session.state_source, StateSource::None);
    assert_eq!(agent_of(&mut c, pane), None);
}

#[test]
fn reported_agent_clears_when_another_program_takes_over() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let bin = d.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let fake = bin.join("claude");
    std::os::unix::fs::symlink("/bin/sleep", &fake).unwrap();
    // The integration reports first; then the agent takes the foreground
    // from the shell; then a different program replaces it.
    let script = format!(
        "\"$TERMADA_BIN_PATH\" pane report-agent --agent claude --state working --source t; \
         {} 1.5; exec sleep 30",
        fake.display()
    );
    let pane = open(&mut c, d.path(), &["sh", "-c", &script]);

    c.wait_model(Duration::from_secs(3), |m| {
        m.session_in(pane)
            .is_some_and(|s| s.state_source == StateSource::Report)
    });
    // Detection sees the same agent take over and keeps the report.
    std::thread::sleep(Duration::from_millis(900));
    let (_, model) = c.snapshot();
    let session = model.session_in(pane).unwrap();
    assert_eq!(session.agent.as_deref(), Some("claude"));
    assert_eq!(session.state_source, StateSource::Report);
    assert_eq!(session.activity, AgentState::Working);

    let model = c.wait_model(Duration::from_secs(4), |m| {
        m.session_in(pane).is_some_and(|s| s.agent.is_none())
    });
    let session = model.session_in(pane).unwrap();
    assert_eq!(session.report_source, None);
    assert_eq!(session.activity, AgentState::Unknown);
}

/// The built-in Codex manifest plus a prompt Termada may type into.
fn codex_manifest() -> String {
    let built_in = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../termada-agents/manifests/codex.toml"
    ))
    .unwrap();
    format!(
        r#"{built_in}
[[prompts]]
kind = "permission"
anchor = ["Allow command?"]

[[prompts.options]]
answer = "allow"
label = "Yes, proceed"
keys = ["y"]

[[prompts.options]]
answer = "deny"
label = "No, tell Codex what to do"
keys = ["Escape"]
"#
    )
}

/// A fake `codex` that asks to run `command`, then runs `then`. It stays
/// the pane's foreground program throughout, as the agent would.
fn fake_codex(home: &Path, command: &str, then: &str) -> String {
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let path = bin.join("codex");
    let script = format!(
        "#!/bin/sh\n\
         printf 'Allow command?\\n$ {command}\\n> Yes, proceed\\n  No, tell Codex what to do\\n'\n\
         {then}\n\
         sleep 60\n"
    );
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    path.display().to_string()
}

/// Reads one key, clears the screen as an agent redraws, and says which.
const READ_KEY: &str = "stty raw -echo; key=$(dd bs=1 count=1 2>/dev/null); stty sane; \
                        printf '\\033[2J\\033[Hchose %s\\n' \"$key\"";

/// A daemon whose Codex manifest has a prompt, a pane running the fake, and
/// a request answered by keys, opened once detection names the agent.
fn asked(command: &str, then: &str) -> (Daemon, Client, PaneId) {
    let d = Daemon::start_with(|home| {
        std::fs::create_dir_all(home.join("manifests")).unwrap();
        std::fs::write(home.join("manifests/codex.toml"), codex_manifest()).unwrap();
    });
    let mut c = Client::ready(&d.sock());
    let fake = fake_codex(d.path(), command, then);
    let pane = open(&mut c, d.path(), &[&fake]);
    c.attach(
        pane,
        termada_proto::Size {
            cols: 100,
            rows: 30,
        },
    );
    c.wait_model(Duration::from_secs(5), |m| {
        m.session_in(pane)
            .is_some_and(|s| s.agent.as_deref() == Some("codex"))
    });
    c.wait_screen(pane, Duration::from_secs(3), |s| s.shows("Allow command?"));
    let out = pane_cmd(
        &d.path().join("run/pane.sock"),
        &pane.to_string(),
        &[
            "pane",
            "request",
            "--kind",
            "permission",
            "--title",
            "Bash: date",
            "--tool",
            "Bash",
            "--tool-input",
            r#"{"command":"date"}"#,
            "--answer-by",
            "keys",
        ],
    )
    .output()
    .unwrap();
    assert!(out.status.success(), "{out:?}");
    c.wait_model(Duration::from_secs(3), |m| !m.requests.is_empty());
    (d, c, pane)
}

/// `termada request answer <the one request> --allow`.
fn answer_allow(d: &Daemon, c: &mut Client) -> (Duration, Output) {
    let model = c.wait_model(Duration::from_secs(1), |_| true);
    let id = model.requests.keys().next().unwrap().to_string();
    let start = Instant::now();
    let out = std::process::Command::new(BIN)
        .args(["request", "answer", &id, "--allow"])
        .env("TERMADA_HOME", d.path())
        // Never the real Herdr: its socket, and the folder a pane looks in
        // once the keeper drops HERDR_*, stay in the test home.
        .env("HERDR_SOCKET_PATH", d.path().join("no-herdr.sock"))
        .env("XDG_CONFIG_HOME", d.path().join("xdg"))
        .output()
        .unwrap();
    (start.elapsed(), out)
}

fn status(c: &mut Client) -> RequestStatus {
    let model = c.wait_model(Duration::from_secs(1), |_| true);
    model.requests.values().next().unwrap().status
}

#[test]
fn a_command_dialog_needs_attention_even_with_a_working_title() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let fake = fake_codex(
        d.path(),
        "date",
        r#"printf '\033[2J\033[H\033]2;⠸ project\007'
           "$TERMADA_BIN_PATH" pane report-agent --agent codex --state working --source test
           read -r _
           printf 'Would you like to run the following command?\n$ date\n› 1. Yes, proceed (y)\nPress enter to confirm or esc to cancel\n'
           read -r _
           printf '%s\n' '{"hook_event_name":"PermissionRequest","tool_name":"Bash","tool_input":{"command":"date"}}' |
             "$TERMADA_BIN_PATH" pane hook codex
           read -r _
           printf '\033[2J\033[H• Working (3s • esc to interrupt)\n› Ask anything\n'"#,
    );
    let pane = open(&mut c, d.path(), &[&fake]);
    let size = termada_proto::Size { cols: 46, rows: 30 };
    c.attach(pane, size);
    let wait = Duration::from_secs(5);
    c.wait_model(wait, |m| {
        m.session_in(pane)
            .is_some_and(|s| s.report_source.as_deref() == Some("test"))
    });
    let enter = termada_proto::KeyInput::press(termada_proto::KeyCode::Enter);
    c.key(pane, size, enter.clone());
    c.wait_screen(pane, wait, |s| s.shows("Press enter to confirm"));
    let model = c.wait_model(wait, |m| {
        m.session_in(pane).is_some_and(|s| s.pending.is_some())
    });
    assert!(
        model.requests.is_empty(),
        "a screen hint cannot accept answers"
    );
    // The request can arrive after the dialog. A denial can close it
    // without a tool ever running.
    c.key(pane, size, enter.clone());
    c.wait_model(wait, |m| {
        m.session_in(pane)
            .is_some_and(|s| m.open_requests(s.id).count() == 1)
    });
    c.key(pane, size, enter);
    c.wait_screen(pane, wait, |s| s.shows("Ask anything"));
    c.wait_model(wait, |m| {
        m.session_in(pane)
            .is_some_and(|s| s.pending.is_none() && s.activity == AgentState::Working)
    });
    assert_eq!(status(&mut c), RequestStatus::AnsweredInAgent);
}

#[test]
fn typed_answer_reaches_the_program() {
    let (d, mut c, pane) = asked("date", READ_KEY);
    let (_, out) = answer_allow(&d, &mut c);
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("answered"), "{stdout}");
    c.wait_screen(pane, Duration::from_secs(2), |s| s.shows("chose y"));
    assert_eq!(status(&mut c), RequestStatus::Answered);
    let model = c.wait_model(Duration::from_secs(1), |_| true);
    let r = model.requests.values().next().unwrap();
    assert_eq!(r.resolution.as_ref().unwrap().surface, "cli");
}

#[test]
fn mismatch_types_nothing() {
    let (d, mut c, pane) = asked("cat notes.txt", READ_KEY);
    let (_, out) = answer_allow(&d, &mut c);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("answer in the terminal"), "{stderr}");
    assert_eq!(status(&mut c), RequestStatus::Pending);
    std::thread::sleep(Duration::from_millis(500));
    let text = c.pane_text(pane, 0);
    assert!(!text.contains("chose"), "the pane got input:\n{text}");
}

#[test]
fn unconfirmed_after_five_seconds() {
    // The fake never reads the key, so the prompt stays on screen.
    let (d, mut c, _pane) = asked("date", ":");
    let (took, out) = answer_allow(&d, &mut c);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("typed but not confirmed"), "{stderr}");
    assert!(
        took > Duration::from_secs(4) && took < Duration::from_secs(7),
        "{took:?}"
    );
    assert_eq!(status(&mut c), RequestStatus::Unconfirmed);
}

#[test]
fn permission_is_never_held() {
    use std::io::Write;
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), common::STAND_IN);
    let payload = serde_json::json!({
        "session_id": "0a0b0c0d-1111-2222-3333-444455556666",
        "turn_id": "0a0b0c0d-aaaa-bbbb-cccc-ddddeeeeffff",
        "transcript_path": "/home/dev/.codex/sessions/rollout.jsonl",
        "cwd": "/home/dev/project",
        "hook_event_name": "PermissionRequest",
        "model": "model-x",
        "permission_mode": "default",
        "tool_name": "Bash",
        "tool_input": {"command": "date > stamp.txt", "description": "Allow writing stamp.txt?"},
    });
    let start = Instant::now();
    let mut child = pane_cmd(
        &d.path().join("run/pane.sock"),
        &pane.to_string(),
        &["pane", "hook", "codex"],
    )
    .stdin(std::process::Stdio::piped())
    .stdout(std::process::Stdio::piped())
    .spawn()
    .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
    assert!(out.stdout.is_empty(), "{:?}", out.stdout);
    let model = c.wait_model(Duration::from_secs(3), |m| !m.requests.is_empty());
    let r = model.requests.values().next().unwrap();
    assert_eq!(r.title, "Allow writing stamp.txt?");
    assert_eq!(r.answer_by, termada_proto::AnswerBy::Keys);
    assert_eq!(r.hold_until_ms, None);
    let s = model.session_in(pane).unwrap();
    assert_eq!(s.agent.as_deref(), Some("codex"));
    assert_eq!(s.activity, AgentState::Blocked);
}

#[test]
fn esc_interrupt_marks_idle() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let bin = d.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    // A fake `claude` whose integration reports it working; Esc stops it
    // and it draws its idle prompt, as Claude Code does, with no hook.
    let fake = bin.join("claude");
    let script = "#!/bin/sh\n\
         \"$TERMADA_BIN_PATH\" pane report-agent --agent claude --state working --source t\n\
         printf '✻ Working… (3s · esc to interrupt)\\n'\n\
         stty raw -echo; dd bs=1 count=1 >/dev/null 2>&1; stty sane\n\
         printf '\\033[2J\\033[H  ⎿  Interrupted\\n─────\\n❯ \\n─────\\n'\n\
         sleep 60\n";
    std::fs::write(&fake, script).unwrap();
    std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let pane = open(&mut c, d.path(), &[&fake.display().to_string()]);
    let size = termada_proto::Size {
        cols: 100,
        rows: 30,
    };
    c.attach(pane, size);
    c.wait_model(Duration::from_secs(5), |m| {
        m.session_in(pane).is_some_and(|s| {
            s.agent.as_deref() == Some("claude") && s.activity == AgentState::Working
        })
    });
    c.wait_screen(pane, Duration::from_secs(3), |s| {
        s.shows("esc to interrupt")
    });

    let pressed = Instant::now();
    c.key(
        pane,
        size,
        termada_proto::KeyInput::press(termada_proto::KeyCode::Esc),
    );
    let model = c.wait_model(Duration::from_secs(3), |m| {
        m.session_in(pane)
            .is_some_and(|s| s.activity == AgentState::Idle)
    });
    assert!(
        pressed.elapsed() < Duration::from_secs(2),
        "idle {:?} after Esc",
        pressed.elapsed()
    );
    let s = model.session_in(pane).unwrap();
    assert_eq!(s.state_source, StateSource::ScreenGuess);
    assert_eq!(s.report_source.as_deref(), Some("t"));
}

/// Runs the CLI with only `home` as the home folder, so no real agent
/// settings are read.
fn cli_in(home: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new(BIN)
        .args(args)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("TERMADA_HOME", home.join("th"))
        // Never the real Herdr: its socket, and the folder a pane looks in
        // once the keeper drops HERDR_*, stay in the test home.
        .env("HERDR_SOCKET_PATH", home.join("th").join("no-herdr.sock"))
        .env("XDG_CONFIG_HOME", home.join("th").join("xdg"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn connect_lists_the_agents_here() {
    let home = common::home();
    let home = home.path();
    std::fs::create_dir(home.join(".factory")).unwrap();
    std::fs::create_dir(home.join(".qwen")).unwrap();
    cli_in(home, &["connect", "droid"]);
    let out = cli_in(home, &["connect", "--dry-run"]);
    let line = |name: &str| out.lines().find(|l| l.starts_with(name));
    assert!(
        line("Droid").is_some_and(|l| l.contains("already connected")),
        "{out}"
    );
    assert!(
        line("Qwen Code").is_some_and(|l| l.contains("would connect")),
        "{out}"
    );
    assert!(line("Claude Code").is_none(), "{out}");
    let doctor: serde_json::Value =
        serde_json::from_str(&cli_in(home, &["doctor", "--json"])).unwrap();
    let agents: Vec<&str> = doctor["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["agent"].as_str().unwrap())
        .collect();
    assert_eq!(agents, ["droid", "qwen"], "{doctor}");
    let text = cli_in(home, &["doctor"]);
    assert!(
        text.lines()
            .any(|l| l.starts_with("droid") && l.contains("connected")),
        "{text}"
    );
    assert!(
        text.lines()
            .any(|l| l.starts_with("qwen")
                && l.contains("not connected; run `termada connect qwen`")),
        "{text}"
    );
}

#[test]
fn subagents_list_under_their_session() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let project = d.path().join("project");
    let worktree = project.join(".claude/worktrees/feature-x");
    std::fs::create_dir_all(worktree.join("src")).unwrap();
    std::fs::write(worktree.join(".git"), "gitdir: /elsewhere\n").unwrap();
    let pane = open(&mut c, &project, common::STAND_IN);
    let fire = |event: &str, id: &str, kind: &str, cwd: &Path| {
        common::claude_hook(
            &d,
            pane,
            &serde_json::json!({
                "hook_event_name": event,
                "session_id": "5f0c2d4e-8a1b-4c3d-9e7f-1a2b3c4d5e6f",
                "agent_id": id,
                "agent_type": kind,
                "cwd": cwd,
                "tool_name": "Bash",
                "tool_input": {"command": "ls"},
            }),
        );
    };
    let subagents = |c: &mut Client, n: usize| {
        let model = c.wait_model(Duration::from_secs(3), |m| {
            m.session_in(pane).is_some_and(|s| s.subagents.len() == n)
        });
        model.session_in(pane).unwrap().subagents.clone()
    };

    // The conversation starts first, as it does in Claude Code.
    common::claude_hook(
        &d,
        pane,
        &serde_json::json!({
            "hook_event_name": "SessionStart",
            "session_id": "5f0c2d4e-8a1b-4c3d-9e7f-1a2b3c4d5e6f",
            "cwd": project,
            "source": "startup",
        }),
    );
    c.wait_model(Duration::from_secs(3), |m| {
        m.session_in(pane).is_some_and(|s| s.agent.is_some())
    });
    fire("SubagentStart", "a1", "Explore", &project);
    let list = subagents(&mut c, 1);
    assert_eq!(
        (list[0].id.as_str(), list[0].kind.as_deref()),
        ("a1", Some("Explore"))
    );
    assert_eq!(list[0].worktree, None);

    // A second subagent, working in its own worktree.
    fire("PostToolUse", "a2", "Plan", &worktree.join("src"));
    let list = subagents(&mut c, 2);
    let a2 = list.iter().find(|s| s.id == "a2").unwrap();
    assert_eq!(a2.worktree.as_deref(), Some(worktree.as_path()));

    fire("SubagentStop", "a1", "Explore", &project);
    let list = subagents(&mut c, 1);
    assert_eq!(list[0].id, "a2");
}

/// Regression: when the tools step failed, the hooks already added were
/// never recorded, so `disconnect` could not take exactly them.
#[test]
fn a_failed_tools_step_still_records_the_hooks() {
    let home = common::home();
    let home = home.path();
    std::fs::create_dir(home.join(".factory")).unwrap();
    std::fs::write(home.join(".factory/mcp.json"), "not json").unwrap();
    let out = std::process::Command::new(BIN)
        .args(["connect", "droid"])
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("TERMADA_HOME", home.join("th"))
        .env("HERDR_SOCKET_PATH", home.join("th").join("no-herdr.sock"))
        .env("XDG_CONFIG_HOME", home.join("th").join("xdg"))
        .output()
        .unwrap();
    assert!(!out.status.success());
    let hooks = std::fs::read_to_string(home.join(".factory/settings.json")).unwrap();
    assert!(hooks.contains("termada-agent-state.sh"), "{hooks}");
    let record = home.join("th/data/integrations/droid.json");
    assert!(record.is_file(), "{}", String::from_utf8_lossy(&out.stdout));
}

/// A login shell for the daemon whose `PATH` holds only `bin`, so an
/// install can reach no real installer, and an `npm` there that counts its
/// installs in `installs`, takes `seconds`, and leaves a `qwen` behind.
fn stand_in_installers(dir: &Path, seconds: u32) {
    use std::os::unix::fs::PermissionsExt;
    let bin = dir.join("bin");
    std::fs::create_dir_all(dir.join("npm-global")).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    for tool in ["sleep", "chmod", "head", "tr"] {
        let real = ["/usr/bin", "/bin"]
            .iter()
            .map(|d| Path::new(d).join(tool))
            .find(|p| p.exists())
            .unwrap();
        std::os::unix::fs::symlink(real, bin.join(tool)).unwrap();
    }
    let write = |path: &Path, text: String| {
        std::fs::write(path, text).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    write(
        &dir.join("shell"),
        format!(
            "#!/bin/sh\nPATH='{}'\nexport PATH\nexec /bin/sh -s\n",
            bin.display()
        ),
    );
    write(
        &bin.join("npm"),
        format!(
            "#!/bin/sh\ncase \"$1\" in\n\
             prefix) echo '{global}' ;;\n\
             install) echo \"$*\" >> '{installs}'; sleep {seconds}\n\
             printf '#!/bin/sh\\necho 1.2.3\\n' > '{qwen}'; chmod 755 '{qwen}' ;;\n\
             esac\n",
            global = dir.join("npm-global").display(),
            installs = dir.join("installs").display(),
            qwen = bin.join("qwen").display(),
        ),
    );
}

#[test]
fn two_installs_of_one_agent_run_its_installer_once() {
    let tools = tempfile::tempdir().unwrap();
    stand_in_installers(tools.path(), 3);
    let shell = tools.path().join("shell");
    let d = Daemon::start_with_env(&[("SHELL", shell.to_str().unwrap())]);
    let home = d.path().to_path_buf();
    let versions = |home: &Path| -> serde_json::Value {
        let out = ok(termada(home, &["agent", "versions", "--json"]));
        let all: serde_json::Value = serde_json::from_str(&out).unwrap();
        all.as_array()
            .unwrap()
            .iter()
            .find(|t| t["agent"] == "qwen")
            .cloned()
            .unwrap()
    };
    let before = versions(&home);
    assert_eq!(before["how"], "npm", "{before}");
    let install = |home: std::path::PathBuf| {
        std::thread::spawn(move || termada(&home, &["agent", "install", "qwen"]))
    };
    let first = install(home.clone());
    std::thread::sleep(Duration::from_millis(500));
    let second = install(home.clone());
    std::thread::sleep(Duration::from_millis(500));
    let during = versions(&home);
    assert_eq!(during["installing"], true, "{during}");
    let first = ok(first.join().unwrap());
    let second = ok(second.join().unwrap());
    assert!(first.contains("Installed"), "{first}");
    assert!(second.contains("installed already"), "{second}");
    let installs = std::fs::read_to_string(tools.path().join("installs")).unwrap();
    assert_eq!(installs.lines().count(), 1, "{installs}");
    assert_eq!(versions(&home)["installing"], false);
}

#[test]
fn a_chat_codex_compressed_is_found_and_reads_on_once_resumed() {
    const ID: &str = "0a1b2c3d-0000-4000-8000-000000000001";
    let said = |role: &str, text: &str| {
        serde_json::json!({"type": "response_item", "payload": {
            "type": "message", "role": role, "content": [{"type": "input_text", "text": text}],
        }})
        .to_string()
    };
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let dir = tempfile::tempdir().unwrap();
    let asked = said("user", "Why does the login page time out?");
    let (_, _, rollout) = codex_session(&d, &mut c, dir.path(), ID, &asked);
    let mut found = |term: &str| -> Vec<SessionHit> {
        let filter = SessionFilter {
            terms: vec![term.to_owned()],
            agent: None,
            folder: None,
            before_ms: None,
            limit: 10,
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let QueryReply::Sessions { hits, indexing, .. } =
                c.query(Query::Sessions(filter.clone())).unwrap()
            else {
                panic!("sessions expected");
            };
            if !indexing || Instant::now() > deadline {
                return hits;
            }
        }
    };
    assert_eq!(found("login")[0].transcript, rollout);

    let packed = compress(&rollout);
    let hits = found("login");
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!((hits[0].turns, &hits[0].transcript), (1, &packed));

    let text = zstd::decode_all(std::fs::File::open(&packed).unwrap()).unwrap();
    let more = format!("{}\n", said("user", "And the invoice page?"));
    std::fs::write(&rollout, [text, more.into_bytes()].concat()).unwrap();
    std::fs::remove_file(&packed).unwrap();
    let hits = found("invoice");
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!((hits[0].turns, &hits[0].transcript), (2, &rollout));
}
