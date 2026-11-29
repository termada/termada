//! Which agent a foreground job is, ported from Herdr's `src/detect/mod.rs`
//! tests (Copyright Herdr contributors, Apache-2.0; see NOTICE). Windows
//! paths are rewritten as POSIX paths; Windows-only cases are left out with
//! the code they cover. The Hermes installer captures are Herdr's
//! `tests/fixtures/hermes-installer-process-info-{4910,5068}.json` with a
//! neutral install root.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use termada_agents::{
    ForegroundJob, ForegroundProcess, agent_for, agent_named, caller_agent, foreground_job,
};

fn process(pid: u32, name: &str, argv: &[&str]) -> ForegroundProcess {
    ForegroundProcess {
        pid,
        name: name.into(),
        argv0: None,
        argv: Some(argv.iter().map(|a| (*a).to_owned()).collect()),
    }
}

fn job(processes: Vec<ForegroundProcess>) -> ForegroundJob {
    ForegroundJob {
        process_group_id: 123,
        processes,
    }
}

fn agent_of(name: &str, argv: &[&str]) -> Option<&'static str> {
    agent_for(&job(vec![process(123, name, argv)])).map(|a| a.as_str())
}

fn named(name: &str) -> Option<&'static str> {
    agent_named(name).map(|a| a.as_str())
}

#[test]
fn identify_known_agents() {
    for (name, label) in [
        ("pi", "pi"),
        ("claude", "claude"),
        ("claude-code", "claude"),
        ("codex", "codex"),
        ("gemini", "gemini"),
        ("cursor", "cursor"),
        ("cursor-agent", "cursor"),
        ("devin", "devin"),
        ("devin-cli", "devin"),
        ("agy", "agy"),
        ("antigravity-cli", "agy"),
        ("cline", "cline"),
        ("omp", "omp"),
        ("mastracode", "mastracode"),
        ("mastra-code", "mastracode"),
        ("opencode", "opencode"),
        ("opencode.exe", "opencode"),
        ("opencode2", "opencode"),
        ("kimi", "kimi"),
        ("Kimi Code", "kimi"),
        ("kiro", "kiro"),
        ("kiro-cli", "kiro"),
        ("copilot", "copilot"),
        ("ghcs", "copilot"),
        ("grok", "grok"),
        ("grok-build", "grok"),
        ("hermes", "hermes"),
        ("hermes-agent", "hermes"),
        ("kilo", "kilo"),
        ("kilo-code", "kilo"),
        ("qwen", "qwen"),
        ("Qwen Code", "qwen"),
        ("letta", "letta"),
        ("Letta Code", "letta"),
        ("maki", "maki"),
        ("muse", "muse"),
        ("muse-code", "muse"),
        ("muse-cli", "muse"),
        ("muse-bin-0.1.0-R708.1", "muse"),
        ("muse-bin-1.2.3", "muse"),
        ("/home/user/.local/bin/muse-bin-0.2.1-R1215.1", "muse"),
        ("amp-local", "amp"),
        ("github-copilot", "copilot"),
    ] {
        assert_eq!(named(name), Some(label), "{name}");
    }
}

#[test]
fn identify_unknown_processes() {
    for name in [
        "bash",
        "zsh",
        "vim",
        "node",
        "museum",
        "muse-helper",
        "muser",
        "musescore",
        "muse-bin",
        "muse-bin-",
        "muse-binary",
        "MainThread",
    ] {
        assert_eq!(named(name), None, "{name}");
    }
}

#[test]
fn identify_case_insensitive() {
    assert_eq!(named("Pi"), Some("pi"));
    assert_eq!(named("CLAUDE"), Some("claude"));
    assert_eq!(named("Codex"), Some("codex"));
    assert_eq!(named("Devin"), Some("devin"));
}

#[test]
fn prefers_wrapped_codex() {
    let j = job(vec![
        process(1, "node", &["node", "/path/to/bin/codex"]),
        process(2, "bash", &["bash"]),
    ]);
    assert_eq!(agent_for(&j).map(|a| a.as_str()), Some("codex"));
}

#[test]
fn detects_node_wrapped_qwen() {
    for argv in [
        vec!["node", "/home/user/.fnm/bin/qwen"],
        vec![
            "node",
            "/usr/lib/node_modules/@qwen-code/qwen-code/dist/index.js",
        ],
    ] {
        assert_eq!(agent_of("MainThread", &argv), Some("qwen"), "{argv:?}");
    }
}

/// Node 24 names its main thread `MainThread`, which Linux reports as the
/// process name, so every agent Node runs goes by it.
#[test]
fn detects_agents_node_runs_under_its_thread_name() {
    for argv in [
        vec![
            "node",
            "/opt/agents/gemini/node_modules/.bin/gemini",
            "-m",
            "fake",
        ],
        vec![
            "/opt/node/bin/node",
            "--max-old-space-size=30968",
            "/opt/agents/gemini/node_modules/.bin/gemini",
            "--yolo",
        ],
    ] {
        assert_eq!(agent_of("MainThread", &argv), Some("gemini"), "{argv:?}");
    }
}

#[test]
fn detects_cline_native_binaries_and_node_wrapper() {
    assert_eq!(
        agent_of(
            ".cline",
            &["/home/user/.npm/lib/node_modules/cline/bin/.cline", "--tui"]
        ),
        Some("cline")
    );
    assert_eq!(
        agent_of(
            "cline",
            &[
                "/usr/local/lib/node_modules/@cline/cli-darwin-arm64/bin/cline",
                "--tui"
            ]
        ),
        Some("cline")
    );
    for (name, argv) in [
        (
            "MainThread",
            vec!["node", "/home/user/.fnm/bin/cline", "--tui"],
        ),
        (
            "node",
            vec!["node", "/usr/local/lib/node_modules/cline/bin/cline"],
        ),
    ] {
        assert_eq!(agent_of(name, &argv), Some("cline"), "{argv:?}");
    }
}

#[test]
fn rejects_unrelated_cline_mentions() {
    for argv in [
        vec!["node"],
        vec!["node", "/path/to/other.js", "cline"],
        vec!["node", "-e", "cline"],
        vec!["node", "/path/to/cline-helper"],
        vec!["/path/to/.cline-helper"],
        vec!["/path/to/other", "/path/to/cline"],
    ] {
        assert_eq!(agent_of("MainThread", &argv), None, "{argv:?}");
    }
}

#[test]
fn detects_interactive_letta_and_ignores_one_shot_runs() {
    for argv in [
        vec!["letta", "--backend", "local"],
        vec![
            "node",
            "/home/user/project/node_modules/.bin/letta",
            "--conversation",
            "conversation-id",
        ],
    ] {
        assert_eq!(agent_of("MainThread", &argv), Some("letta"), "{argv:?}");
    }
    for args in [
        vec!["--prompt", "hello"],
        vec!["--output-format", "json"],
        vec!["--input-format=stream-json"],
        vec!["--ephemeral"],
        vec!["--max-turns=1"],
        vec!["server"],
        vec!["--backend", "local", "server"],
        vec!["fix this bug"],
        vec!["agents", "list"],
        vec!["version"],
    ] {
        let mut argv = vec!["node", "/home/user/project/node_modules/.bin/letta"];
        argv.extend(args);
        assert_eq!(agent_of("MainThread", &argv), None, "{argv:?}");
    }
    assert_eq!(agent_of("node", &["node", "/tmp/server.js", "letta"]), None);
    assert_eq!(
        agent_of(
            "node",
            &["node", "/home/user/src/letta-code/letta/build.js"]
        ),
        None
    );
}

#[test]
fn group_leader_wins_when_recognized_and_members_otherwise() {
    let leader_claude = ForegroundJob {
        process_group_id: 42,
        processes: vec![
            process(42, "claude", &["claude"]),
            process(43, "node", &["node", "/tmp/mcp/bin/codex"]),
        ],
    };
    assert_eq!(
        agent_for(&leader_claude).map(|a| a.as_str()),
        Some("claude")
    );
    let leader_bash = ForegroundJob {
        process_group_id: 42,
        processes: vec![
            process(42, "bash", &["bash"]),
            process(43, "node", &["node", "/tmp/mcp/bin/codex"]),
        ],
    };
    assert_eq!(agent_for(&leader_bash).map(|a| a.as_str()), Some("codex"));
}

#[test]
fn detects_runtime_and_wrapper_launches() {
    for (name, argv, label) in [
        (
            "python3.12",
            vec![
                "/nix/store/example/bin/python3.12",
                "/nix/store/example/bin/hermes",
                "--resume",
                "session-id",
            ],
            "hermes",
        ),
        (
            ".codex-wrapped",
            vec!["/etc/profiles/per-user/user/bin/codex", "--model", "gpt-5"],
            "codex",
        ),
        (
            ".claude-code-wrapped",
            vec!["/nix/store/example/bin/claude-code"],
            "claude",
        ),
        ("sh", vec!["/bin/sh", "/tmp/test-bin/pi"], "pi"),
        ("bun", vec!["bun", "/home/user/.bun/bin/omp"], "omp"),
        (
            "bun",
            vec![
                "bun",
                "/usr/lib/node_modules/@oh-my-pi/pi-coding-agent/dist/cli.js",
            ],
            "omp",
        ),
        (
            "node",
            vec![
                "node",
                "/usr/lib/node_modules/@earendil-works/pi-coding-agent/dist/cli.js",
            ],
            "pi",
        ),
        (
            "node",
            vec![
                "/opt/pi-node/current/node",
                "/opt/pi-node/current/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js",
            ],
            "pi",
        ),
        (
            "node",
            vec!["node", "/usr/lib/node_modules/mastracode/dist/cli.js"],
            "mastracode",
        ),
        (
            "node",
            vec![
                "node",
                "/srv/repro/node_modules/@moonshot-ai/kimi-code/dist/main.mjs",
            ],
            "kimi",
        ),
        ("opencode2", vec!["opencode2", "--standalone"], "opencode"),
        (
            "opencode.exe",
            vec!["/home/user/.local/share/pnpm/global/node_modules/opencode-ai/bin/opencode.exe"],
            "opencode",
        ),
        (
            "MainThread",
            vec!["/home/user/.local/share/pnpm/global/node_modules/opencode-ai/bin/opencode.exe"],
            "opencode",
        ),
        (
            "python3",
            vec!["python3", "/tmp/codex", "--model", "gpt-5"],
            "codex",
        ),
        ("MainThread", vec!["/nix/store/example/bin/ghcs"], "copilot"),
        (
            "node",
            vec![
                "/home/user/.local/share/cursor-agent/versions/2026.08.11-e8db854/node",
                "/home/user/.local/share/cursor-agent/versions/2026.08.11-e8db854/index.js",
            ],
            "cursor",
        ),
    ] {
        assert_eq!(agent_of(name, &argv), Some(label), "{argv:?}");
    }
}

#[test]
fn ignores_code_and_scripts_that_only_mention_an_agent() {
    for (name, argv) in [
        (
            "bun",
            vec![
                "bun",
                "/usr/lib/node_modules/@oh-my-pi/pi-coding-agent/dist/setup.js",
            ],
        ),
        (
            "node",
            vec![
                "node",
                "/usr/lib/node_modules/@earendil-works/pi-coding-agent/scripts/build.js",
            ],
        ),
        ("node", vec!["node", "/workspace/dist/bundle/cli.js"]),
        (
            "node",
            vec![
                "node",
                "/workspace/node_modules/other-package/dist/bundle/cli.js",
            ],
        ),
        (
            "node",
            vec![
                "node",
                "/workspace/node_modules/@earendil-works/pi-coding-agent/dist/cli.js/other.js",
            ],
        ),
        ("bash", vec!["bash", "-lc"]),
        (
            "python3",
            vec!["python3", "-c", "import time; time.sleep(60)", "/tmp/codex"],
        ),
        (
            "node",
            vec!["node", "-e", "setTimeout(() => {}, 60000)", "/tmp/codex"],
        ),
        ("bash", vec!["bash", "-c", "sleep 60", "/tmp/codex"]),
        ("MainThread", vec!["/tmp/my-codex-helper"]),
        (
            "node",
            vec![
                "/usr/bin/node",
                "/workspace/cursor-agent/versions/test/index.js",
            ],
        ),
    ] {
        assert_eq!(agent_of(name, &argv), None, "{argv:?}");
    }
}

#[test]
fn resolves_cursor_agent_symlink_argv0() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("cursor-agent");
    let link = dir.path().join("agent");
    std::fs::write(&target, b"#!/bin/sh\n").unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let argv0 = link.to_string_lossy().into_owned();
    let j = ForegroundJob {
        process_group_id: 42,
        processes: vec![process(
            42,
            "MainThread",
            &[&argv0, "--use-system-ca", "/tmp/index.js"],
        )],
    };
    assert_eq!(agent_for(&j).map(|a| a.as_str()), Some("cursor"));
}

#[test]
fn foreground_job_reads_a_live_process_group() {
    // A process group of its own, led by a program named like an agent.
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("codex");
    std::os::unix::fs::symlink("/bin/sleep", &fake).unwrap();
    let mut child = {
        use std::os::unix::process::CommandExt;
        Command::new(&fake)
            .arg("30")
            .process_group(0)
            .stdout(Stdio::null())
            .spawn()
            .unwrap()
    };
    let pid = child.id();
    let deadline = Instant::now() + Duration::from_secs(5);
    // macOS names a linked program by the file it runs, and keeps the
    // link's name in `argv[0]`.
    let found = loop {
        if let Some(j) = foreground_job(pid, pid)
            && j.leader()
                .is_some_and(|l| l.name == "codex" || l.argv0.as_deref() == Some("codex"))
        {
            break j;
        }
        assert!(Instant::now() < deadline, "no job found for pid {pid}");
        std::thread::sleep(Duration::from_millis(20));
    };
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(found.process_group_id, pid);
    assert_eq!(agent_for(&found).map(|a| a.as_str()), Some("codex"));
    assert!(foreground_job(pid, 0).is_none());
}

/// A job read from one of Herdr's captures of Hermes run by its installer.
fn capture(json: &str) -> ForegroundJob {
    let capture: serde_json::Value = serde_json::from_str(json).unwrap();
    let info = &capture["result"]["process_info"];
    ForegroundJob {
        process_group_id: u32::try_from(info["foreground_process_group_id"].as_u64().unwrap())
            .unwrap(),
        processes: info["foreground_processes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| ForegroundProcess {
                pid: u32::try_from(p["pid"].as_u64().unwrap()).unwrap(),
                name: p["name"].as_str().unwrap().to_owned(),
                argv0: Some(p["argv0"].as_str().unwrap().to_owned()),
                argv: Some(serde_json::from_value(p["argv"].clone()).unwrap()),
            })
            .collect(),
    }
}

/// Regression: Hermes started by its Python installer, `python3 -I -c
/// <bootstrap>`, was not recognized, so its pane showed a shell.
#[test]
fn detects_hermes_started_by_its_installer() {
    let short = capture(include_str!("fixtures/hermes-installer-4910.json"));
    let long = capture(include_str!("fixtures/hermes-installer-5068.json"));
    for job in [&short, &long] {
        assert_eq!(agent_for(job).map(|a| a.as_str()), Some("hermes"));
        // The group leader alone, as a pane's first look sees it.
        let mut leader = job.clone();
        leader
            .processes
            .retain(|p| p.pid == leader.process_group_id);
        assert_eq!(agent_for(&leader).map(|a| a.as_str()), Some("hermes"));
    }

    // Another install root is still Hermes, with arguments after the code.
    let mut moved = long.clone();
    let argv = moved.processes.last_mut().unwrap().argv.as_mut().unwrap();
    argv[3] = argv[3].replace(
        "/opt/hermes-user/.hermes/hermes-agent",
        "/srv/another install/hermes-agent",
    );
    argv.extend(["--resume".into(), "session-id".into()]);
    assert_eq!(agent_for(&moved).map(|a| a.as_str()), Some("hermes"));

    // Its helper modes, code that only mentions Hermes, and the same code
    // run any other way are not the agent.
    let leader_argv = |job: &ForegroundJob| {
        job.processes
            .iter()
            .find(|p| p.pid == job.process_group_id)
            .unwrap()
            .argv
            .clone()
            .unwrap()
    };
    let not_hermes = |argv: Vec<String>| {
        let j = job(vec![ForegroundProcess {
            pid: 123,
            name: "python3".into(),
            argv0: Some("python3".into()),
            argv: Some(argv),
        }]);
        agent_for(&j).map(|a| a.as_str()) != Some("hermes")
    };
    for source in [&short, &long] {
        let original = leader_argv(source);
        for mode in ["--run-module", "--print-runtime-command"] {
            let mut argv = original[..4].to_vec();
            argv.extend([mode.into(), "tui_gateway.entry".into()]);
            assert!(not_hermes(argv), "{mode}");
        }
        let code = &original[3];
        for changed in [
            "print('hermes_cli.main')".to_owned(),
            format!("'''{code}'''"),
            code.lines().map(|l| format!("# {l}\n")).collect(),
            code.replace("/opt/hermes-user", "/opt/has'quote"),
            code.replace("/opt/hermes-user", r"/opt/has\escape"),
            code.replace("sys.exit(main())", "sys.exit(0)"),
        ] {
            let mut argv = original.clone();
            argv[3] = changed;
            assert!(not_hermes(argv));
        }
        for prefix in [
            vec!["python3", "-m", "module"],
            vec!["python3", "--", "script.py"],
            vec!["python3", "script.py"],
        ] {
            let mut argv: Vec<String> = prefix.iter().map(|a| (*a).to_owned()).collect();
            argv.extend(["-c".into(), code.clone()]);
            assert!(not_hermes(argv), "{prefix:?}");
        }
    }
}

/// The keeper process of `pane`, which every process in the pane runs under.
fn keeper(pid: u32, pane: &str) -> ForegroundProcess {
    process(
        pid,
        "termada",
        &[
            "/usr/local/bin/termada",
            "keeper",
            "--pane",
            pane,
            "--socket",
            "/run/keepers/k.sock",
            "--",
            "bash",
        ],
    )
}

#[test]
fn a_hook_another_agent_runs_belongs_to_that_agent() {
    // Grok runs the hooks in Claude Code's settings: the hook script's shell,
    // then Grok, then the pane's shell and its keeper.
    let grok_running_claude_hooks = [
        process(30, "sh", &["sh", "/hooks/termada-agent-state.sh", "prompt"]),
        process(20, "grok", &["grok"]),
        process(10, "bash", &["-bash"]),
        keeper(5, "pane_1"),
    ];
    assert_eq!(
        caller_agent(&grok_running_claude_hooks, "pane_1").map(|a| a.as_str()),
        Some("grok")
    );
    let claude_running_its_own = [
        process(
            30,
            "sh",
            &["sh", "-c", "sh /hooks/termada-agent-state.sh stop"],
        ),
        process(20, "claude", &["claude", "--resume", "abc"]),
        process(10, "bash", &["-bash"]),
        keeper(5, "pane_1"),
    ];
    assert_eq!(
        caller_agent(&claude_running_its_own, "pane_1").map(|a| a.as_str()),
        Some("claude")
    );
    assert_eq!(
        caller_agent(
            &[process(10, "bash", &["-bash"]), keeper(5, "pane_1")],
            "pane_1"
        ),
        None
    );
}

#[test]
fn a_hook_run_outside_its_pane_has_no_caller() {
    // A test run from an agent's shell in another pane runs a hook for a
    // pane it is not in: the agent above it did not run the hook.
    let elsewhere = [
        process(40, "agents-1a2b", &["/target/debug/deps/agents-1a2b"]),
        process(30, "cargo", &["cargo", "test"]),
        process(20, "claude", &["claude"]),
        keeper(10, "pane_2"),
    ];
    assert_eq!(caller_agent(&elsewhere, "pane_1"), None);
}
