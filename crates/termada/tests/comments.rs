//! Comments reach the agent as one prompt, through the real binary and a
//! real daemon.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use common::{Client, Daemon, claude_hook, open};
use serde_json::json;
use termada_proto::{
    AgentState, Command, CommentStatus, DiffScope, DiffSide, LineRange, Model, PaneId, ReplyBody,
    SessionId, comment_prompt,
};

/// A daemon with one Claude session, idle at its prompt, in a pane whose
/// program writes what it is typed to `typed` in `dir`.
struct Agent {
    d: Daemon,
    c: Client,
    dir: tempfile::TempDir,
    pane: PaneId,
    session: SessionId,
}

impl Agent {
    fn start() -> Self {
        let d = Daemon::start();
        let dir = tempfile::tempdir().unwrap();
        let mut c = Client::ready(&d.sock());
        // No `exec`: the foreground program stays `sh` for the pane's life.
        // A program that renames itself after the agent's first hook looks
        // like a new occupant to detection, which clears the session's
        // agent, and its comments with it.
        let pane = open(
            &mut c,
            dir.path(),
            &[
                "sh",
                "-c",
                r#"printf '\033[?2004h'; : > ready; cat > typed"#,
            ],
        );
        let start = Instant::now();
        while !dir.path().join("ready").exists() {
            assert!(start.elapsed() < Duration::from_secs(5), "never started");
            std::thread::sleep(Duration::from_millis(20));
        }
        // Detection looks every 250 ms; let it see the program first.
        std::thread::sleep(Duration::from_millis(750));
        let session = c.snapshot().1.session_in(pane).unwrap().id;
        let mut agent = Self {
            d,
            c,
            dir,
            pane,
            session,
        };
        agent.hook("SessionStart", json!({}));
        agent.hook("Stop", json!({"last_assistant_message": "ready"}));
        agent.wait("idle", |m| {
            m.sessions[&session].activity == AgentState::Idle
        });
        agent
    }

    fn hook(&self, event: &str, extra: serde_json::Value) {
        let mut payload = json!({
            "session_id": "s1",
            "hook_event_name": event,
            "cwd": self.dir.path(),
        });
        for (k, v) in extra.as_object().unwrap() {
            payload[k] = v.clone();
        }
        claude_hook(&self.d, self.pane, &payload);
    }

    fn wait(&mut self, what: &str, pred: impl Fn(&Model) -> bool) -> Model {
        let start = Instant::now();
        loop {
            let (_, model) = self.c.snapshot();
            if pred(&model) {
                return model;
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{what}: {:?}",
                model.comments
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn comment(&mut self, line: u32, text: &str) {
        let reply = self.c.command(Command::CommentAdd {
            session: self.session,
            scope: DiffScope::Uncommitted,
            top: self.dir.path().into(),
            path: PathBuf::from("src/lib.rs"),
            lines: Some(LineRange {
                side: DiffSide::New,
                start: line,
                end: line,
            }),
            excerpt: vec![format!("+ line {line}")],
            text: text.into(),
        });
        assert!(matches!(reply, Ok(ReplyBody::Comment { .. })), "{reply:?}");
    }

    fn send(&mut self) {
        let reply = self.c.command(Command::CommentSend {
            session: self.session,
        });
        assert_eq!(reply, Ok(ReplyBody::Done));
    }

    fn statuses(&mut self) -> Vec<CommentStatus> {
        let (_, model) = self.c.snapshot();
        model
            .comments_of(self.session)
            .iter()
            .map(|c| c.status)
            .collect()
    }

    fn typed(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("typed")).unwrap_or_default()
    }

    /// Waits until the pane's program has written `text`.
    fn wait_typed(&self, text: &str) -> String {
        let start = Instant::now();
        loop {
            let typed = self.typed();
            if typed.contains(text) {
                return typed;
            }
            assert!(start.elapsed() < Duration::from_secs(5), "{typed:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn prompt_of(model: &Model, session: SessionId) -> String {
    comment_prompt(&model.comments_of(session))
}

fn count(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}

#[test]
fn comments_are_typed_and_confirmed() {
    let mut a = Agent::start();
    a.comment(3, "Use a smaller limit.");
    a.comment(9, "Name this better.");
    a.send();
    let model = a.wait("sent", |m| {
        m.comments.values().all(|c| c.status == CommentStatus::Sent)
    });
    let prompt = prompt_of(&model, a.session);
    let typed = a.wait_typed("\x1b[201~");
    assert!(
        typed.starts_with("\x1b[200~Comments on your changes in "),
        "{typed:?}"
    );
    assert!(
        typed.contains("```diff\n+ line 9\n```\nName this better."),
        "{typed:?}"
    );
    // Enter, after the paste: the terminal turns it into a newline.
    let typed = a.wait_typed("\x1b[201~\n");
    assert_eq!(count(&typed, "\x1b[200~"), 1);
    // Claude Code reports a pasted prompt inside its wrapper.
    a.hook(
        "UserPromptSubmit",
        json!({"prompt": format!("<pasted_content>\n{prompt}\n</pasted_content>")}),
    );
    a.wait("delivered", |m| {
        m.comments
            .values()
            .all(|c| c.status == CommentStatus::Delivered)
    });
}

#[test]
fn sent_while_working_waits() {
    let mut a = Agent::start();
    a.hook("UserPromptSubmit", json!({"prompt": "keep going"}));
    a.wait("working", |m| {
        m.sessions
            .values()
            .any(|s| s.activity == AgentState::Working)
    });
    a.comment(3, "Later.");
    a.send();
    assert_eq!(a.statuses(), [CommentStatus::Sending]);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(a.typed(), "");
    assert_eq!(a.statuses(), [CommentStatus::Sending]);
    a.hook("Stop", json!({"last_assistant_message": "done"}));
    let typed = a.wait_typed("\x1b[201~\n");
    assert_eq!(count(&typed, "Later."), 1, "{typed:?}");
}

#[test]
fn unconfirmed_returns_to_queue() {
    let mut a = Agent::start();
    a.comment(3, "Nobody reads this.");
    a.send();
    a.wait_typed("\x1b[201~\n");
    let started = Instant::now();
    let model = a.wait("returned", |m| {
        m.comments
            .values()
            .all(|c| c.status == CommentStatus::Queued && c.reason.is_some())
    });
    assert!(started.elapsed() >= Duration::from_secs(3));
    let reason = model.comments_of(a.session)[0].reason.clone().unwrap();
    assert!(reason.contains("did not confirm"), "{reason}");
    // Never retyped.
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(count(&a.typed(), "Nobody reads this."), 1);
}

/// Regression: a parcel ready in the moment between a paste and its Enter
/// was pasted too, so two prompts went in as one.
#[test]
fn a_message_waits_for_the_comments_enter() {
    let mut a = Agent::start();
    a.comment(3, "First this.");
    a.send();
    let reply = a.c.command(Command::MessageSend {
        to: a.pane,
        from: None,
        far: None,
        text: "Then this.".into(),
        mode: termada_proto::MessageMode::Auto,
        result_schema: None,
    });
    assert!(reply.is_ok(), "{reply:?}");
    let typed = a.wait_typed("\x1b[201~\n");
    let first = &typed[..typed.find("\x1b[201~\n").unwrap()];
    assert_eq!(count(first, "\x1b[200~"), 1, "{typed:?}");
    assert!(!first.contains("Then this."), "{typed:?}");
}
