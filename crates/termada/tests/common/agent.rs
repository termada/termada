//! A Claude session in a real repository, driven through the hook binary,
//! for tests that need turns with checkpoints.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::json;
use termada_proto::{PaneId, SessionId, TurnId};

use super::{Client, Daemon, claude_hook, git, open};

/// A Claude session in a repository whose `a.txt` holds `one`.
pub struct Agent {
    pub d: Daemon,
    _dir: tempfile::TempDir,
    pub repo: PathBuf,
    pub c: Client,
    pub pane: PaneId,
    pub session: SessionId,
}

impl Agent {
    /// Starts with `config` as the daemon's config file.
    pub fn start(config: &str) -> Self {
        let d =
            Daemon::start_with(|home| std::fs::write(home.join("config.toml"), config).unwrap());
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        git(&repo, &["add", "a.txt"]);
        git(&repo, &["commit", "-q", "-m", "first"]);
        let mut c = Client::ready(&d.sock());
        let pane = open(&mut c, &repo, super::STAND_IN);
        let session = c.snapshot().1.session_in(pane).unwrap().id;
        Self {
            d,
            _dir: dir,
            repo,
            c,
            pane,
            session,
        }
    }

    /// Fires a Claude hook and returns what it printed.
    pub fn hook(&self, event: &str, extra: serde_json::Value) -> String {
        let mut payload = json!({
            "session_id": "s1",
            "hook_event_name": event,
            "cwd": self.repo,
        });
        for (k, v) in extra.as_object().unwrap() {
            payload[k] = v.clone();
        }
        claude_hook(&self.d, self.pane, &payload)
    }

    /// One turn in which `write` changes the worktree and the agent
    /// reports writing `authored`; returns the turn once summarized.
    pub fn turn(&mut self, write: impl FnOnce(&Path), authored: &[&str]) -> TurnId {
        self.hook("UserPromptSubmit", json!({"prompt": "change things"}));
        let session = self.session;
        self.c.wait_model(Duration::from_secs(5), |m| {
            m.open_turn(session)
                .is_some_and(|t| t.places.iter().any(|p| p.start.is_some()))
        });
        write(&self.repo);
        for path in authored {
            self.hook(
                "PostToolUse",
                json!({"tool_name": "Write", "tool_input": {"file_path": path}}),
            );
        }
        self.hook("Stop", json!({"last_assistant_message": "done"}));
        let model = self.c.wait_model(Duration::from_secs(5), |m| {
            m.open_turn(session).is_none()
                && m.turns_of(session)
                    .first()
                    .is_some_and(|t| t.changed().is_some())
        });
        model.turns_of(session)[0].id
    }

    pub fn read(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(self.repo.join(path)).ok()
    }
}
