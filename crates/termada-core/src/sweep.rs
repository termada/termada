//! The archive sweep: what the rules ask of the archive over time. It
//! runs at startup and every hour; after an upload is checked only the
//! local bundles are looked at. The core does the work it finds off the
//! core.

use std::path::{Path, PathBuf};
use std::time::Duration;

use termada_config::{ArchiveConfig, ArchiveRule};
use termada_proto::{Model, Session, SessionId};

/// How often the sweep runs.
pub const SWEEP_EVERY: Duration = Duration::from_secs(3600);

const DAY_MS: i64 = 24 * 3600 * 1000;

/// The archived sessions whose local bundle can go now, with the bundle:
/// their rule keeps local bundles for some days, every store the bundle
/// was sent to has a checked copy, and the newest check is that many days
/// old. A bundle sent nowhere is the only copy and always stays.
pub fn bundles_due(
    model: &Model,
    archive: &ArchiveConfig,
    home: &Path,
    now_ms: i64,
) -> Vec<(SessionId, PathBuf)> {
    model
        .archived
        .values()
        .filter(|a| a.bundle_removed_ms.is_none() && !a.uploads.is_empty())
        .filter_map(|a| {
            let days = archive.rule_for(&a.project, home).keep_local_days?;
            let newest = a
                .uploads
                .values()
                .map(|u| u.verified_ms)
                .collect::<Option<Vec<i64>>>()?
                .into_iter()
                .max()?;
            let due = newest.saturating_add(i64::from(days).saturating_mul(DAY_MS));
            (now_ms >= due).then(|| (a.session.id, a.entry.bundle.clone()))
        })
        .collect()
}

/// The agent sessions to archive now because they have been idle for
/// their rule's days: archivable (not in a turn, not waiting on the user)
/// and unchanged that long. Plain shells are never archived on their own.
pub fn idle_due(
    model: &Model,
    archive: &ArchiveConfig,
    home: &Path,
    now_ms: i64,
) -> Vec<SessionId> {
    candidates(model, archive, home)
        .filter_map(|(s, rule, _)| {
            let days = rule.auto_archive_days?;
            let due = s
                .last_change_ms
                .saturating_add(i64::from(days).saturating_mul(DAY_MS));
            (now_ms >= due).then_some(s.id)
        })
        .collect()
}

/// The agent sessions whose rule archives them when their pull request
/// merges, with the folder to ask `gh` in.
pub fn merge_candidates(
    model: &Model,
    archive: &ArchiveConfig,
    home: &Path,
) -> Vec<(SessionId, PathBuf)> {
    candidates(model, archive, home)
        .filter(|(_, rule, _)| rule.auto_archive_merged)
        .map(|(s, _, folder)| (s.id, folder))
        .collect()
}

/// Archivable agent sessions with their rule and pane folder. One whose
/// agent still runs work in the background is left alone: closing its
/// pane would stop that work.
fn candidates<'a>(
    model: &'a Model,
    archive: &'a ArchiveConfig,
    home: &'a Path,
) -> impl Iterator<Item = (&'a Session, &'a ArchiveRule, PathBuf)> {
    model.sessions.values().filter_map(move |s| {
        s.agent.as_ref()?;
        if s.busy_in_background() {
            return None;
        }
        crate::domain::archivable(model, s.id).ok()?;
        let folder = model.panes.get(&s.pane)?.cwd.clone();
        let rule = archive.rule_for(&folder, home);
        Some((s, rule, folder))
    })
}

/// Days in milliseconds, for tests.
#[cfg(test)]
fn days(n: i64) -> i64 {
    n * DAY_MS
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::collections::BTreeMap;

    use termada_proto::{ArchiveEntry, ArchivedSession, PaneId, Upload};

    use super::*;

    fn rule(keep: Option<u32>) -> ArchiveConfig {
        ArchiveConfig {
            default: ArchiveRule {
                keep_local_days: keep,
                ..ArchiveRule::default()
            },
            ..ArchiveConfig::default()
        }
    }

    fn entry(model: &mut Model, uploads: &[Option<i64>]) -> SessionId {
        let id = SessionId::new();
        let session = Session::new(id, PaneId::new(), 0);
        let uploads: BTreeMap<String, Upload> = uploads
            .iter()
            .enumerate()
            .map(|(i, verified)| {
                let mut u = Upload::waiting(format!("k{i}"));
                u.verified_ms = *verified;
                (format!("s{i}"), u)
            })
            .collect();
        model.archived.insert(
            id,
            ArchivedSession {
                session,
                project: PathBuf::from("/p"),
                title: None,
                first_ms: None,
                last_ms: None,
                summary: None,
                turns: 0,
                base: None,
                entry: ArchiveEntry {
                    bundle: PathBuf::from(format!("/a/{id}.termada")),
                    size: 1,
                    sha256: "x".into(),
                    created_ms: 0,
                },
                uploads,
                bundle_removed_ms: None,
                files: Vec::new(),
                freed_ms: None,
                worktree: None,
            },
        );
        id
    }

    #[test]
    fn a_bundle_goes_when_every_store_has_it_and_its_days_are_up() {
        let mut m = Model::default();
        let due = entry(&mut m, &[Some(days(1)), Some(days(2))]);
        let early = entry(&mut m, &[Some(days(3))]);
        let unchecked = entry(&mut m, &[Some(days(1)), None]);
        let nowhere = entry(&mut m, &[]);
        let gone = entry(&mut m, &[Some(0)]);
        m.archived.get_mut(&gone).unwrap().bundle_removed_ms = Some(1);
        let home = Path::new("/h");
        let now = days(32);
        let found = bundles_due(&m, &rule(Some(30)), home, now);
        assert_eq!(
            found,
            vec![(due, PathBuf::from(format!("/a/{due}.termada")))]
        );
        assert!(bundles_due(&m, &rule(Some(30)), home, days(32) - 1).is_empty());
        assert!(bundles_due(&m, &rule(None), home, now).is_empty());
        let _ = (early, unchecked, nowhere);
    }

    /// A new workspace in `cwd`; returns the session of its pane, made an
    /// idle Claude session last changed at `changed_ms`.
    fn agent_session(m: &mut Model, cwd: &str, changed_ms: i64) -> SessionId {
        let d = crate::domain::decide(
            m,
            &termada_proto::Command::WorkspaceNew {
                label: None,
                cwd: PathBuf::from(cwd),
                argv: vec![],
            },
            0,
        )
        .unwrap();
        for e in &d.events {
            m.apply(e);
        }
        let termada_proto::ReplyBody::Workspace { pane, .. } = d.reply else {
            panic!("a workspace reply expected");
        };
        let id = m.session_in(pane).unwrap().id;
        let s = m.sessions.get_mut(&id).unwrap();
        s.agent = Some("claude".into());
        s.activity = termada_proto::AgentState::Idle;
        s.last_change_ms = changed_ms;
        id
    }

    #[test]
    fn idle_agent_sessions_are_due_after_their_days() {
        let mut m = Model::default();
        let due = agent_session(&mut m, "/p", days(7));
        let short = agent_session(&mut m, "/p", days(7) + 1);
        let shell = agent_session(&mut m, "/p", 0);
        m.sessions.get_mut(&shell).unwrap().agent = None;
        let working = agent_session(&mut m, "/p", 0);
        m.sessions.get_mut(&working).unwrap().activity = termada_proto::AgentState::Working;
        let blocked = agent_session(&mut m, "/p", 0);
        m.sessions.get_mut(&blocked).unwrap().activity = termada_proto::AgentState::Blocked;
        let elsewhere = agent_session(&mut m, "/other/x", 0);
        let archive = ArchiveConfig {
            default: ArchiveRule {
                auto_archive_days: Some(3),
                ..ArchiveRule::default()
            },
            projects: [(PathBuf::from("/other"), ArchiveRule::default())].into(),
            ..ArchiveConfig::default()
        };
        assert_eq!(idle_due(&m, &archive, Path::new("/h"), days(10)), vec![due]);
        let _ = (short, elsewhere);
    }
}
