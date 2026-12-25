//! Archive test helpers: the recovery key, shell panes, and a Claude
//! session with a transcript and a git repository.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::json;
use termada_archive::secrets::{FileStore, SecretStore};
use termada_archive::store::{Credentials, secret_name};
use termada_fake_s3::FakeS3;
use termada_proto::{ArchivedSession, Command, PaneId, Query, QueryReply, ReplyBody, SessionId};

use super::{Client, Daemon, claude_hook, git, ok, open, pane_cmd, termada};

pub const WAIT: Duration = Duration::from_secs(5);

/// Makes the archive key and confirms it was saved.
pub fn save_key(c: &mut Client) {
    assert!(matches!(
        c.command(Command::ArchiveKeyCreate).unwrap(),
        ReplyBody::RecoveryKey(_)
    ));
    assert_eq!(
        c.command(Command::ArchiveKeySaved).unwrap(),
        ReplyBody::Done
    );
}

pub fn archived(c: &mut Client) -> Vec<ArchivedSession> {
    match c.query(Query::Archived).unwrap() {
        QueryReply::Archived(list) => list,
        other => panic!("archived sessions expected, got {other:?}"),
    }
}

/// Unpacks `bundle` with the daemon's key into a new folder.
pub fn export(d: &Daemon, bundle: &Path) -> tempfile::TempDir {
    let out = tempfile::tempdir().unwrap();
    let dest = out.path().join("files");
    ok(termada(
        d.path(),
        &[
            "archive",
            "export",
            bundle.to_str().unwrap(),
            dest.to_str().unwrap(),
        ],
    ));
    out
}

/// A shell pane in a new folder.
pub fn shell(d: &Daemon, c: &mut Client) -> (tempfile::TempDir, PaneId, SessionId) {
    let _ = d;
    let dir = tempfile::tempdir().unwrap();
    let pane = open(c, dir.path(), super::STAND_IN);
    let session = c.snapshot().1.session_in(pane).unwrap().id;
    (dir, pane, session)
}

/// Writes a config with each named store, all of which the default rule
/// sends to, with `extra` lines in `[archive]`, and keeps their keys.
pub fn rule_config(home: &Path, stores: &[(&str, &FakeS3)], extra: &str) {
    let mut text = String::new();
    for (name, s3) in stores {
        text.push_str(&format!(
            "[[archive.store]]\nname = \"{name}\"\nkind = \"other\"\nbucket = \"archive\"\n\
             endpoint = \"{}\"\n\n",
            s3.endpoint()
        ));
    }
    let names: Vec<String> = stores.iter().map(|(n, _)| format!("{n:?}")).collect();
    text.push_str(&format!(
        "[archive]\nsend_to = [{}]\n{extra}",
        names.join(", ")
    ));
    std::fs::write(home.join("config.toml"), text).unwrap();
    let key = Credentials {
        access_key_id: "K".into(),
        secret_access_key: "S".into(),
        session_token: None,
    };
    let secrets = FileStore::new(home.join("secrets.toml"));
    for (name, _) in stores {
        secrets.set(&secret_name(name), &key.to_secret()).unwrap();
    }
}

/// A shell pane reported as a Codex conversation whose rollout file holds
/// `first_line`.
pub fn codex_session(
    d: &Daemon,
    c: &mut Client,
    dir: &Path,
    thread: &str,
    first_line: &str,
) -> (PaneId, SessionId, PathBuf) {
    let rollout = d
        .path()
        .join(format!("codex/sessions/2026/10/19/rollout-{thread}.jsonl"));
    std::fs::create_dir_all(rollout.parent().unwrap()).unwrap();
    std::fs::write(&rollout, format!("{first_line}\n{{\"turn\":1}}\n")).unwrap();
    let pane = open(c, dir, super::STAND_IN);
    let session = c.snapshot().1.session_in(pane).unwrap().id;
    let status = pane_cmd(
        &d.path().join("run/pane.sock"),
        &pane.to_string(),
        &[
            "pane",
            "report-agent-session",
            "--agent",
            "codex",
            "--agent-session-id",
            thread,
            "--agent-session-path",
            rollout.to_str().unwrap(),
            "--source",
            "codex",
        ],
    )
    .status()
    .unwrap();
    assert!(status.success());
    c.wait_model(WAIT, |m| {
        m.sessions
            .get(&session)
            .is_some_and(|s| s.agent_session_path.is_some())
    });
    (pane, session, rollout)
}

/// Replaces `rollout` with its compressed file, as Codex does with a
/// conversation left alone; returns that file.
pub fn compress(rollout: &Path) -> PathBuf {
    let packed = rollout.with_extension("jsonl.zst");
    let text = std::fs::read(rollout).unwrap();
    std::fs::write(&packed, zstd::encode_all(text.as_slice(), 3).unwrap()).unwrap();
    std::fs::remove_file(rollout).unwrap();
    packed
}

/// A Claude session in a git repository, its transcript and companion
/// folder under the temporary folder.
pub struct Agent {
    pub dir: tempfile::TempDir,
    pub pane: PaneId,
    pub session: SessionId,
    pub transcript: PathBuf,
}

impl Agent {
    pub fn start(d: &Daemon, c: &mut Client) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("project");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        git(&repo, &["add", "a.txt"]);
        git(&repo, &["commit", "-q", "-m", "first"]);
        let projects = dir.path().join("claude/projects/-project");
        std::fs::create_dir_all(projects.join("s1/subagents")).unwrap();
        let transcript = projects.join("s1.jsonl");
        std::fs::write(
            &transcript,
            "{\"type\":\"user\"}\n{\"type\":\"assistant\"}\n",
        )
        .unwrap();
        std::fs::write(projects.join("s1/subagents/a.jsonl"), "{\"sub\":1}\n").unwrap();
        // Run directly, not through `sh -c`: the shell's exec would change
        // the foreground program after the hook, which ends the agent.
        let pane = open(c, &repo, &["sleep", "60"]);
        let session = c.snapshot().1.session_in(pane).unwrap().id;
        let agent = Self {
            dir,
            pane,
            session,
            transcript,
        };
        agent.hook(d, "SessionStart", json!({"source": "startup"}));
        c.wait_model(WAIT, |m| {
            m.sessions
                .get(&session)
                .is_some_and(|s| s.agent_session_path.is_some())
        });
        agent
    }

    pub fn repo(&self) -> PathBuf {
        self.dir.path().join("project")
    }

    pub fn hook(&self, d: &Daemon, event: &str, extra: serde_json::Value) {
        let mut payload = json!({
            "session_id": "s1",
            "transcript_path": self.transcript,
            "hook_event_name": event,
            "cwd": self.repo(),
        });
        for (k, v) in extra.as_object().unwrap() {
            payload[k] = v.clone();
        }
        claude_hook(d, self.pane, &payload);
    }

    /// Starts a turn and waits until the agent shows as working.
    pub fn prompt(&self, d: &Daemon, c: &mut Client) {
        self.hook(d, "UserPromptSubmit", json!({"prompt": "add a line"}));
        let session = self.session;
        c.wait_model(WAIT, |m| {
            m.open_turn(session)
                .is_some_and(|t| t.places.iter().any(|p| p.start.is_some()))
        });
    }

    /// One whole turn with a title, then idle.
    pub fn finish_turn(&self, d: &Daemon, c: &mut Client) {
        self.prompt(d, c);
        std::fs::write(self.repo().join("a.txt"), "one\ntwo\n").unwrap();
        self.hook(d, "Stop", json!({"last_assistant_message": "added"}));
        let status = pane_cmd(
            &d.path().join("run/pane.sock"),
            &self.pane.to_string(),
            &[
                "pane",
                "report-metadata",
                "--title",
                "Fix the parser",
                "--source",
                "claude",
            ],
        )
        .status()
        .unwrap();
        assert!(status.success());
        let session = self.session;
        c.wait_model(WAIT, |m| {
            m.sessions.get(&session).is_some_and(|s| s.title.is_some())
                && m.turns_of(session)
                    .first()
                    .is_some_and(|t| t.changed().is_some())
        });
    }
}
