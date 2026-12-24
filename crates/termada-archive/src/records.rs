//! A session's records as the bundle keeps them (`termada/records.cbor`)
//! and the readable transcript made from them (`transcript.md`), the same
//! for every agent because it comes from Termada's own records.

use std::fmt::Write as _;
use std::path::Path;

use serde::{Deserialize, Serialize};
use termada_proto::{CheckKind, Comment, Model, Request, Session, SessionId, Turn, TurnOutcome};

use crate::ArchiveError;

/// Everything Termada knows about one session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRecords {
    pub session: Session,
    /// Its turns, by number.
    pub turns: Vec<Turn>,
    /// Its requests, oldest first.
    pub requests: Vec<Request>,
    /// Its comments, oldest first.
    pub comments: Vec<Comment>,
}

/// The records of `session` in `model`, if it has that session.
pub fn records(model: &Model, session: SessionId) -> Option<SessionRecords> {
    let found = model.sessions.get(&session)?.clone();
    let mut turns: Vec<Turn> = model
        .turns
        .values()
        .filter(|t| t.session == session)
        .cloned()
        .collect();
    turns.sort_by_key(|t| t.number);
    let mut requests: Vec<Request> = model
        .requests
        .values()
        .filter(|r| r.session == session)
        .cloned()
        .collect();
    requests.sort_by_key(|r| r.opened_ms);
    let mut comments: Vec<Comment> = model
        .comments
        .values()
        .filter(|c| c.session == session)
        .cloned()
        .collect();
    comments.sort_by_key(|c| c.created_ms);
    Some(SessionRecords {
        session: found,
        turns,
        requests,
        comments,
    })
}

/// `records` as CBOR.
pub fn to_cbor(records: &SessionRecords) -> Vec<u8> {
    let mut out = Vec::new();
    // Writing plain data to a Vec cannot fail.
    let _ = ciborium::into_writer(records, &mut out);
    out
}

/// Records read back from CBOR.
pub fn from_cbor(bytes: &[u8]) -> Result<SessionRecords, ArchiveError> {
    ciborium::from_reader(bytes)
        .map_err(|e| ArchiveError::Refused(format!("the session records do not read: {e}")))
}

/// The readable transcript: the session's title, project, and dates, then
/// each turn's prompt, the agent's answer, the files it changed, and its
/// checks.
pub fn transcript(records: &SessionRecords, project: &Path) -> String {
    let s = &records.session;
    let title = s
        .title
        .clone()
        .or_else(|| s.agent.clone())
        .unwrap_or_else(|| "Session".to_owned());
    let mut out = format!("# {title}\n\nProject: {}", project.display());
    if let Some(agent) = &s.agent {
        let _ = write!(out, " · {agent}");
    }
    if let (Some(first), Some(last)) = (records.turns.first(), records.turns.last()) {
        let end = last.ended_ms.unwrap_or(last.started_ms);
        let _ = write!(out, " · {} to {}", date(first.started_ms), date(end));
    }
    out.push('\n');
    for turn in &records.turns {
        let _ = write!(out, "\n## Turn {} · {}", turn.number, date(turn.started_ms));
        if let Some(end) = turn.ended_ms {
            let _ = write!(out, " · {}", duration(end - turn.started_ms));
        }
        match turn.outcome {
            Some(TurnOutcome::Interrupted) => out.push_str(" · interrupted"),
            Some(TurnOutcome::Failed) => out.push_str(" · failed"),
            _ => {}
        }
        out.push_str("\n\n");
        if let Some(prompt) = &turn.prompt {
            for line in prompt.lines() {
                let _ = writeln!(out, "> {line}");
            }
            out.push('\n');
        }
        if let Some(summary) = &turn.summary {
            let _ = writeln!(out, "{}\n", summary.trim());
        }
        // Each worktree's files, under its folder name when there are several.
        let several = turn.places.len() > 1;
        for place in &turn.places {
            let Some(files) = place.files.as_ref().filter(|f| !f.is_empty()) else {
                continue;
            };
            let listed: Vec<String> = files
                .iter()
                .map(|f| format!("{} +{} −{}", f.path.display(), f.added, f.removed))
                .collect();
            match place.top.file_name().filter(|_| several) {
                Some(name) => {
                    let _ = writeln!(
                        out,
                        "Files in {}: {}\n",
                        name.to_string_lossy(),
                        listed.join(", ")
                    );
                }
                None => {
                    let _ = writeln!(out, "Files: {}\n", listed.join(", "));
                }
            }
        }
        if !turn.checks.is_empty() {
            let listed: Vec<String> = turn
                .checks
                .iter()
                .map(|c| {
                    let kind = match c.kind {
                        CheckKind::Test => "tests",
                        CheckKind::Lint => "lint",
                    };
                    let result = if c.passed() { "passed" } else { "failed" };
                    format!("{kind} {result} ({})", c.command)
                })
                .collect();
            let _ = writeln!(out, "Checks: {}\n", listed.join(", "));
        }
    }
    out
}

/// `2023-11-14 22:13 UTC`.
fn date(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms).map_or_else(
        |_| "an unknown time".to_owned(),
        |t| t.strftime("%Y-%m-%d %H:%M UTC").to_string(),
    )
}

/// `45 s`, `3 min`, `2 h 5 min`.
fn duration(ms: i64) -> String {
    let secs = ms.max(0) / 1000;
    match secs {
        0..60 => format!("{secs} s"),
        60..3600 => format!("{} min", secs / 60),
        _ => format!("{} h {} min", secs / 3600, secs / 60 % 60),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use termada_proto::{
        Check, CheckKind, Comment, CommentId, CommentStatus, DiffScope, FileChange, Model, PaneId,
        Session, SessionId, Turn, TurnId, TurnOutcome, TurnPlace,
    };

    use super::*;

    const START: i64 = 1_700_000_000_000;

    fn turn(session: SessionId, number: u32, prompt: &str) -> Turn {
        Turn {
            id: TurnId::new(),
            session,
            number,
            agent_turn_id: None,
            prompt: Some(prompt.into()),
            started_ms: START + i64::from(number) * 600_000,
            ended_ms: Some(START + i64::from(number) * 600_000 + 180_000),
            outcome: Some(TurnOutcome::Finished),
            summary: Some("Raised the store limit to 250.".into()),
            places: vec![TurnPlace {
                top: "/srv/demo".into(),
                start: None,
                end: None,
                files: Some(vec![FileChange {
                    path: "src/store.rs".into(),
                    added: 2,
                    removed: 1,
                }]),
                counts: None,
            }],
            authored: vec![],
            checks: vec![Check {
                kind: CheckKind::Test,
                command: "cargo test".into(),
                exit_code: 0,
                at_ms: START,
            }],
            changes_unavailable: false,
            restored: None,
            source: termada_proto::TurnSource::Report,
        }
    }

    fn comment(session: SessionId, text: &str, created_ms: i64) -> Comment {
        Comment {
            id: CommentId::new(),
            session,
            conversation: None,
            scope: DiffScope::Uncommitted,
            top: "/srv/demo".into(),
            path: "src/store.rs".into(),
            lines: None,
            excerpt: vec![],
            text: text.into(),
            status: CommentStatus::Delivered,
            reason: None,
            created_ms,
            changed_ms: created_ms,
        }
    }

    /// Two sessions, each with turns and comments.
    fn model() -> (Model, SessionId) {
        let mut m = Model::default();
        let (ours, other) = (SessionId::new(), SessionId::new());
        for id in [ours, other] {
            let mut s = Session::new(id, PaneId::new(), START);
            s.title = Some("Fix the store".into());
            s.agent = Some("claude".into());
            m.sessions.insert(id, s);
        }
        for t in [
            turn(ours, 2, "add a cache"),
            turn(ours, 1, "raise the limit"),
            turn(other, 1, "other"),
        ] {
            m.turns.insert(t.id, t);
        }
        for c in [
            comment(ours, "later", START + 2),
            comment(ours, "first", START + 1),
            comment(other, "x", START),
        ] {
            m.comments.insert(c.id, c);
        }
        (m, ours)
    }

    #[test]
    fn records_hold_only_the_session() {
        let (m, ours) = model();
        let r = records(&m, ours).unwrap();
        assert_eq!(r.session.id, ours);
        let prompts: Vec<_> = r.turns.iter().map(|t| t.prompt.clone().unwrap()).collect();
        assert_eq!(prompts, ["raise the limit", "add a cache"]);
        let texts: Vec<_> = r.comments.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, ["first", "later"]);
        assert!(r.requests.is_empty());
        assert!(records(&m, SessionId::new()).is_none());
    }

    #[test]
    fn records_round_trip_through_cbor() {
        let (m, ours) = model();
        let r = records(&m, ours).unwrap();
        assert_eq!(from_cbor(&to_cbor(&r)).unwrap(), r);
        assert!(from_cbor(b"not cbor").is_err());
    }

    #[test]
    fn transcript_reads_turn_by_turn() {
        let (m, ours) = model();
        let text = transcript(&records(&m, ours).unwrap(), Path::new("/srv/demo"));
        for want in [
            "# Fix the store",
            "/srv/demo",
            "## Turn 1 · 2023-11-14 22:23 UTC · 3 min",
            "> raise the limit",
            "Raised the store limit to 250.",
            "src/store.rs +2 −1",
            "tests passed (cargo test)",
            "## Turn 2",
        ] {
            assert!(text.contains(want), "{want}\n{text}");
        }
        assert!(text.find("## Turn 1").unwrap() < text.find("## Turn 2").unwrap());
    }
}
