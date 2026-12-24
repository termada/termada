//! The briefing: what happened since a point in time. Pure: the model and
//! the times panes exited in, a briefing out. Every device shows the same
//! one.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::attention::{Attention, rank};
use crate::{
    CheckKind, ExitReason, Model, PaneId, PaneStatus, PendingKind, Session, SessionId, Turn,
    TurnId, TurnOutcome,
};

/// How far back a briefing reaches when the user has never closed one: a
/// day.
pub const BRIEFING_DEFAULT_MS: i64 = 86_400_000;

/// What happened between `since_ms` and `now_ms`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Briefing {
    /// The start (Unix milliseconds).
    pub since_ms: i64,
    /// When it was built.
    pub now_ms: i64,
    /// One line per session, by section, newest first in each.
    pub items: Vec<BriefItem>,
    /// Turn changes per project, busiest first.
    pub projects: Vec<ProjectChanges>,
    /// Machines whose part is missing: not connected, or no answer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unreached: Vec<String>,
}

/// One session's line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefItem {
    /// Where it is listed.
    pub section: BriefSection,
    pub session: SessionId,
    /// Its pane, while it has one.
    pub pane: Option<PaneId>,
    /// Workspace and title: `api › Fix the parser`.
    pub place: String,
    /// What happened.
    pub what: BriefWhat,
    /// When (Unix milliseconds).
    pub at_ms: i64,
}

/// The briefing's sections, in the order shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum BriefSection {
    /// Waiting on the user now.
    NeedsYou,
    /// A turn failed, or its checks did.
    Failed,
    /// A usage limit holds, or the agent's program ended unexpectedly.
    Stopped,
    /// A turn finished.
    Finished,
}

/// What a line reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BriefWhat {
    /// Waiting on the user.
    Waiting {
        /// For what.
        kind: PendingKind,
        /// The agent's words or the request's title.
        text: Option<String>,
    },
    /// The session's newest turn in the window.
    Turn(TurnBrief),
    /// A usage limit holds.
    Limit {
        /// When it lifts (Unix milliseconds).
        until_ms: i64,
    },
    /// The agent's program ended unexpectedly.
    Exited {
        /// Its exit code, when known.
        code: Option<i32>,
        /// Why it ended.
        reason: ExitReason,
    },
}

/// A session's newest turn in the window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnBrief {
    pub turn: TurnId,
    /// Its number in the session.
    pub number: u32,
    /// The session's turns in the window with this outcome.
    pub turns: u32,
    /// Its changes could not be counted, so the counts below may miss some.
    #[serde(default)]
    pub changes_unavailable: bool,
    /// Files it changed.
    pub files: u32,
    /// Lines added.
    pub added: u32,
    /// Lines removed.
    pub removed: u32,
    /// The latest run of each check kind, and whether it passed.
    pub checks: Vec<(CheckKind, bool)>,
    /// The agent reported an error.
    pub failed: bool,
    /// The agent's last message.
    pub summary: Option<String>,
}

/// One project's turn changes in the window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectChanges {
    /// The workspace's name, or the repository folder's for closed sessions.
    pub project: String,
    /// Distinct files changed.
    pub files: u32,
    /// Lines added.
    pub added: u64,
    /// Lines removed.
    pub removed: u64,
    /// Turns that ended.
    pub turns: u32,
}

/// The briefing of `model` from `since_ms` to `now_ms`; `exits` holds pane
/// exits with their times. Each session gets one line, in the first
/// section that fits: waiting on the user now, its newest turn in the
/// window failed (a usage limit is not a failure), a limit holds or its
/// agent ended unexpectedly in the window, or its newest turn finished.
pub fn briefing(model: &Model, exits: &[(PaneId, i64)], since_ms: i64, now_ms: i64) -> Briefing {
    let window = Window {
        since_ms,
        now_ms,
        exits,
    };
    let mut ids: BTreeSet<SessionId> = model.sessions.keys().copied().collect();
    ids.extend(
        model
            .turns
            .values()
            .filter(|t| window.holds(t))
            .map(|t| t.session),
    );
    let mut items: Vec<BriefItem> = ids
        .into_iter()
        .filter_map(|id| item(model, id, &window))
        .collect();
    items.sort_by_key(|i| (i.section, Reverse(i.at_ms)));
    Briefing {
        since_ms,
        now_ms,
        items,
        projects: projects(model, &window),
        unreached: Vec::new(),
    }
}

/// One briefing from each machine's own, named by machine: when more than
/// one machine is in it, each line and project starts with
/// `<machine> › `. Sections keep their order and the newest comes first in
/// each; the window spans every part. `unreached` names machines whose
/// part is missing.
pub fn merge_briefings(parts: Vec<(String, Briefing)>, unreached: Vec<String>) -> Briefing {
    let labeled = parts.len() + unreached.len() > 1;
    let mut out = Briefing {
        since_ms: parts.iter().map(|(_, b)| b.since_ms).min().unwrap_or(0),
        now_ms: parts.iter().map(|(_, b)| b.now_ms).max().unwrap_or(0),
        items: Vec::new(),
        projects: Vec::new(),
        unreached,
    };
    for (machine, part) in parts {
        let label = |text: String| {
            if labeled {
                format!("{machine} › {text}")
            } else {
                text
            }
        };
        out.items.extend(part.items.into_iter().map(|i| BriefItem {
            place: label(i.place),
            ..i
        }));
        out.projects
            .extend(part.projects.into_iter().map(|p| ProjectChanges {
                project: label(p.project),
                ..p
            }));
        out.unreached.extend(part.unreached);
    }
    out.items.sort_by_key(|i| (i.section, Reverse(i.at_ms)));
    out.projects.sort_by_key(|p| Reverse(p.turns));
    out
}

struct Window<'a> {
    since_ms: i64,
    now_ms: i64,
    exits: &'a [(PaneId, i64)],
}

impl Window<'_> {
    /// The turn ended in the window.
    fn holds(&self, turn: &Turn) -> bool {
        turn.ended_ms
            .is_some_and(|e| self.since_ms <= e && e <= self.now_ms)
    }

    /// The newest exit of `pane` in the window.
    fn exit(&self, pane: PaneId) -> Option<i64> {
        self.exits
            .iter()
            .filter(|(p, at)| *p == pane && self.since_ms <= *at && *at <= self.now_ms)
            .map(|(_, at)| *at)
            .max()
    }
}

fn item(model: &Model, id: SessionId, window: &Window<'_>) -> Option<BriefItem> {
    let session = model.sessions.get(&id);
    let pane = session
        .map(|s| s.pane)
        .filter(|p| model.panes.contains_key(p));
    let turns: Vec<&Turn> = model
        .turns_of(id)
        .into_iter()
        .filter(|t| window.holds(t))
        .collect();
    let newest = turns.first().copied();
    let limit = session.and_then(|s| s.usage.as_ref()?.limit_resets_at);
    let line = |section, what, at_ms| BriefItem {
        section,
        session: id,
        pane,
        place: place(model, id, session),
        what,
        at_ms,
    };

    if let Some(s) = session.filter(|s| rank(s, window.now_ms) == Attention::NeedsYou) {
        let request = model.open_requests(id).next();
        let pending = s.pending.as_ref();
        let kind = request
            .map(|r| r.kind.pending_kind())
            .or_else(|| pending.map(|p| p.kind))
            .unwrap_or(PendingKind::Other);
        let text = request
            .map(|r| r.title.clone())
            .or_else(|| pending.and_then(|p| p.message.clone()));
        let at = request
            .map(|r| r.opened_ms)
            .or_else(|| pending.map(|p| p.since_ms))
            .unwrap_or(s.last_change_ms);
        return Some(line(
            BriefSection::NeedsYou,
            BriefWhat::Waiting { kind, text },
            at,
        ));
    }

    let ended = |t: &Turn| t.ended_ms.unwrap_or(window.now_ms);
    let hit_limit =
        |t: &Turn| t.outcome == Some(TurnOutcome::Failed) && limit.is_some_and(|l| l > ended(t));
    if let Some(t) = newest.filter(|t| {
        !hit_limit(t)
            && (t.outcome == Some(TurnOutcome::Failed) || checks(t).iter().any(|(_, ok)| !ok))
    }) {
        return Some(line(
            BriefSection::Failed,
            BriefWhat::Turn(brief(t, 1)),
            ended(t),
        ));
    }

    if let Some(s) = session {
        // A limit that holds now, or one the newest turn hit, even if it
        // lifted while the user was away.
        let limited = limit
            .filter(|l| *l > window.now_ms)
            .or_else(|| newest.filter(|t| hit_limit(t)).and(limit));
        if let Some(until_ms) = limited {
            let at = newest.map_or(s.last_change_ms, ended);
            return Some(line(
                BriefSection::Stopped,
                BriefWhat::Limit { until_ms },
                at,
            ));
        }
        let exited = pane
            .and_then(|p| model.panes.get(&p))
            .filter(|p| s.agent.is_some() && p.status.ended_unexpectedly());
        if let Some((p, at)) = exited.and_then(|p| Some((p, window.exit(p.id)?)))
            && let PaneStatus::Exited { code, reason } = p.status
        {
            return Some(line(
                BriefSection::Stopped,
                BriefWhat::Exited { code, reason },
                at,
            ));
        }
    }

    let t = newest.filter(|t| t.outcome == Some(TurnOutcome::Finished))?;
    let count = turns
        .iter()
        .filter(|t| t.outcome == Some(TurnOutcome::Finished))
        .count();
    Some(line(
        BriefSection::Finished,
        BriefWhat::Turn(brief(t, u32::try_from(count).unwrap_or(u32::MAX))),
        ended(t),
    ))
}

/// The latest run of each check kind, and whether it passed.
fn checks(turn: &Turn) -> Vec<(CheckKind, bool)> {
    [CheckKind::Test, CheckKind::Lint]
        .into_iter()
        .filter_map(|kind| turn.latest_check(kind).map(|c| (kind, c.passed())))
        .collect()
}

fn brief(turn: &Turn, turns: u32) -> TurnBrief {
    let files: Vec<&crate::FileChange> = turn
        .places
        .iter()
        .flat_map(|p| p.files.iter().flatten())
        .collect();
    TurnBrief {
        turn: turn.id,
        number: turn.number,
        turns,
        changes_unavailable: turn.changes_unavailable,
        files: u32::try_from(files.len()).unwrap_or(u32::MAX),
        added: files.iter().map(|f| f.added).sum(),
        removed: files.iter().map(|f| f.removed).sum(),
        checks: checks(turn),
        failed: turn.outcome == Some(TurnOutcome::Failed),
        summary: turn.summary.clone(),
    }
}

/// `workspace › title` for a session with a pane; a closed session's
/// project and archived title.
fn place(model: &Model, id: SessionId, session: Option<&Session>) -> String {
    let workspace = session
        .and_then(|s| model.workspace_of(s.pane))
        .and_then(|w| model.workspaces.get(&w))
        .map(|w| w.label.clone());
    let title = match session {
        Some(s) => model.row_title(s, None),
        None => model
            .archived
            .get(&id)
            .and_then(|a| a.title.clone())
            .unwrap_or_else(|| "closed session".into()),
    };
    let project = workspace.or_else(|| model.turns_of(id).first().and_then(|t| top_name(t)));
    match project {
        Some(p) => format!("{p} › {title}"),
        None => title,
    }
}

/// The turn's repository folder name.
fn top_name(turn: &Turn) -> Option<String> {
    let top = turn.main_place().or(turn.places.first())?.top.file_name()?;
    Some(top.to_string_lossy().into_owned())
}

/// Turn changes per project: the workspace of the session's pane, else the
/// repository folder.
fn projects(model: &Model, window: &Window<'_>) -> Vec<ProjectChanges> {
    let mut by: BTreeMap<String, (BTreeSet<PathBuf>, u64, u64, u32)> = BTreeMap::new();
    for turn in model.turns.values().filter(|t| window.holds(t)) {
        let project = model
            .sessions
            .get(&turn.session)
            .and_then(|s| model.workspace_of(s.pane))
            .and_then(|w| model.workspaces.get(&w))
            .map(|w| w.label.clone())
            .or_else(|| top_name(turn))
            .unwrap_or_else(|| "other".into());
        let entry = by.entry(project).or_default();
        for place in &turn.places {
            for f in place.files.iter().flatten() {
                entry.0.insert(place.top.join(&f.path));
                entry.1 += u64::from(f.added);
                entry.2 += u64::from(f.removed);
            }
        }
        entry.3 += 1;
    }
    let mut out: Vec<ProjectChanges> = by
        .into_iter()
        .map(|(project, (files, added, removed, turns))| ProjectChanges {
            project,
            files: u32::try_from(files.len()).unwrap_or(u32::MAX),
            added,
            removed,
            turns,
        })
        .collect();
    out.sort_by_key(|p| Reverse(p.turns));
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use super::*;
    use crate::{
        AgentState, Check, Checkpoint, FileChange, Layout, Pane, PaneStatus, Pending, Session, Tab,
        TabId, Turn, TurnOutcome, Usage, Workspace, WorkspaceId,
    };

    const HOUR: i64 = 3_600_000;
    const NOW: i64 = 100 * HOUR;

    /// A model with one workspace `api` holding one agent pane per title.
    fn model(titles: &[&str]) -> (Model, Vec<SessionId>) {
        let mut m = Model::default();
        let ws = WorkspaceId::new();
        let tab = TabId::new();
        let mut sessions = Vec::new();
        let mut panes = Vec::new();
        for title in titles {
            let (pane, session) = (PaneId::new(), SessionId::new());
            let mut s = Session::new(session, pane, NOW - 10 * HOUR);
            s.agent = Some("claude".into());
            s.title = Some((*title).into());
            s.activity = AgentState::Idle;
            m.sessions.insert(session, s);
            m.panes.insert(
                pane,
                Pane {
                    id: pane,
                    tab,
                    label: None,
                    cwd: PathBuf::from("/work/api"),
                    argv: vec!["claude".into()],
                    status: PaneStatus::Running { child_pid: 1 },
                    session,
                    temporary: false,
                    pinned_size: None,
                    right_click_to_program: false,
                    scopes: Vec::new(),
                    lead: None,
                    watches_pr: false,
                },
            );
            sessions.push(session);
            panes.push(pane);
        }
        m.tabs.insert(
            tab,
            Tab {
                id: tab,
                workspace: ws,
                label: None,
                layout: Layout::Pane(panes[0]),
            },
        );
        m.workspaces.insert(
            ws,
            Workspace {
                id: ws,
                label: "api".into(),
                cwd: PathBuf::from("/work/api"),
                tabs: vec![tab],
                tokens: Default::default(),
            },
        );
        (m, sessions)
    }

    /// Adds a turn that ended at `ended_ms` with one changed file.
    fn turn(m: &mut Model, session: SessionId, number: u32, ended_ms: i64, outcome: TurnOutcome) {
        let top = PathBuf::from("/work/api");
        let point = |at| Checkpoint {
            opened_from: None,
            top: top.clone(),
            commit: "c".into(),
            head: None,
            captured_ms: at,
            skipped: Vec::new(),
            repo: None,
        };
        let id = TurnId::new();
        m.turns.insert(
            id,
            Turn {
                id,
                session,
                number,
                agent_turn_id: None,
                prompt: None,
                started_ms: ended_ms - 60_000,
                ended_ms: Some(ended_ms),
                outcome: Some(outcome),
                summary: Some("done".into()),
                places: vec![crate::TurnPlace {
                    top: point(ended_ms).top,
                    start: Some(point(ended_ms - 60_000)),
                    end: Some(point(ended_ms)),
                    files: Some(vec![FileChange {
                        path: format!("f{number}.rs").into(),
                        added: 3,
                        removed: 1,
                    }]),
                    counts: None,
                }],
                authored: Vec::new(),
                checks: Vec::new(),
                changes_unavailable: false,
                restored: None,
                source: crate::TurnSource::Report,
            },
        );
    }

    fn sections(b: &Briefing) -> Vec<(BriefSection, String)> {
        b.items
            .iter()
            .map(|i| (i.section, i.place.clone()))
            .collect()
    }

    #[test]
    fn a_waiting_session_is_listed_once() {
        let (mut m, s) = model(&["Fix the parser", "Docs"]);
        turn(&mut m, s[0], 1, NOW - HOUR, TurnOutcome::Finished);
        turn(&mut m, s[1], 1, NOW - HOUR, TurnOutcome::Finished);
        m.sessions.get_mut(&s[0]).unwrap().pending = Some(Pending {
            kind: PendingKind::Permission,
            message: Some("cargo bench".into()),
            since_ms: NOW - 60_000,
        });

        let b = briefing(&m, &[], NOW - 2 * HOUR, NOW);

        assert_eq!(
            sections(&b),
            vec![
                (BriefSection::NeedsYou, "api › Fix the parser".into()),
                (BriefSection::Finished, "api › Docs".into()),
            ]
        );
        assert_eq!(b.projects.len(), 1);
        assert_eq!(b.projects[0].turns, 2);
        assert_eq!(b.projects[0].files, 1, "both turns changed f1.rs");
    }

    #[test]
    fn a_usage_limit_is_stopped_not_failed() {
        let (mut m, s) = model(&["Fix the parser"]);
        turn(&mut m, s[0], 1, NOW - HOUR, TurnOutcome::Failed);
        let session = m.sessions.get_mut(&s[0]).unwrap();
        session.activity = AgentState::Failed;
        session.usage = Some(Usage {
            context_used: None,
            context_window: None,
            limit_resets_at: Some(NOW + HOUR),
        });

        let b = briefing(&m, &[], NOW - 2 * HOUR, NOW);

        assert_eq!(b.items.len(), 1);
        assert_eq!(b.items[0].section, BriefSection::Stopped);
        assert_eq!(
            b.items[0].what,
            BriefWhat::Limit {
                until_ms: NOW + HOUR
            }
        );
    }

    #[test]
    fn a_limit_that_lifted_while_away_is_still_listed() {
        let (mut m, s) = model(&["Fix the parser"]);
        turn(&mut m, s[0], 1, NOW - 2 * HOUR, TurnOutcome::Failed);
        m.sessions.get_mut(&s[0]).unwrap().usage = Some(Usage {
            context_used: None,
            context_window: None,
            limit_resets_at: Some(NOW - HOUR),
        });

        let b = briefing(&m, &[], NOW - 3 * HOUR, NOW);

        assert_eq!(b.items.len(), 1, "{:?}", b.items);
        assert_eq!(b.items[0].section, BriefSection::Stopped);
        assert_eq!(
            b.items[0].what,
            BriefWhat::Limit {
                until_ms: NOW - HOUR
            }
        );
    }

    #[test]
    fn a_failed_check_fails_the_turn() {
        let (mut m, s) = model(&["Fix the parser"]);
        turn(&mut m, s[0], 4, NOW - HOUR, TurnOutcome::Finished);
        let t = m.turns.values_mut().next().unwrap();
        t.checks = vec![
            Check {
                kind: CheckKind::Test,
                command: "cargo test".into(),
                exit_code: 101,
                at_ms: NOW - HOUR - 1000,
            },
            Check {
                kind: CheckKind::Lint,
                command: "cargo clippy".into(),
                exit_code: 0,
                at_ms: NOW - HOUR - 500,
            },
        ];

        let b = briefing(&m, &[], NOW - 2 * HOUR, NOW);

        assert_eq!(b.items.len(), 1);
        assert_eq!(b.items[0].section, BriefSection::Failed);
        let BriefWhat::Turn(t) = &b.items[0].what else {
            panic!("a turn expected, got {:?}", b.items[0].what);
        };
        assert_eq!(t.number, 4);
        assert_eq!(
            t.checks,
            vec![(CheckKind::Test, false), (CheckKind::Lint, true)]
        );
        assert!(!t.failed);
    }

    #[test]
    fn turns_before_since_are_left_out() {
        let (mut m, s) = model(&["Fix the parser"]);
        turn(&mut m, s[0], 1, NOW - 5 * HOUR, TurnOutcome::Finished);
        let exited = m.panes.keys().next().copied().unwrap();
        m.panes.get_mut(&exited).unwrap().status = PaneStatus::Exited {
            code: Some(3),
            reason: ExitReason::ProcessEnded,
        };

        let b = briefing(&m, &[(exited, NOW - 5 * HOUR)], NOW - 2 * HOUR, NOW);
        assert!(b.items.is_empty(), "{:?}", b.items);
        assert!(b.projects.is_empty());

        let b = briefing(&m, &[(exited, NOW - HOUR)], NOW - 2 * HOUR, NOW);
        assert_eq!(b.items.len(), 1);
        assert_eq!(
            b.items[0].what,
            BriefWhat::Exited {
                code: Some(3),
                reason: ExitReason::ProcessEnded
            }
        );
    }

    fn brief_item(section: BriefSection, place: &str, at_ms: i64) -> BriefItem {
        BriefItem {
            section,
            session: SessionId::new(),
            pane: None,
            place: place.into(),
            what: BriefWhat::Limit { until_ms: 0 },
            at_ms,
        }
    }

    fn changes(project: &str, turns: u32) -> ProjectChanges {
        ProjectChanges {
            project: project.into(),
            files: 1,
            added: 1,
            removed: 0,
            turns,
        }
    }

    #[test]
    fn merge_labels_lines_by_machine() {
        let here = Briefing {
            since_ms: 10,
            now_ms: 50,
            items: vec![brief_item(BriefSection::Finished, "api › a", 40)],
            projects: vec![changes("api", 1)],
            unreached: Vec::new(),
        };
        let far = Briefing {
            since_ms: 5,
            now_ms: 60,
            items: vec![
                brief_item(BriefSection::NeedsYou, "web › b", 20),
                brief_item(BriefSection::Finished, "web › c", 45),
            ],
            projects: vec![changes("web", 3)],
            unreached: Vec::new(),
        };

        let one = merge_briefings(vec![("mac".into(), here.clone())], Vec::new());
        assert_eq!(one, here);

        let both = merge_briefings(
            vec![("mac".into(), here), ("box".into(), far)],
            vec!["off".into()],
        );
        let places: Vec<&str> = both.items.iter().map(|i| i.place.as_str()).collect();
        assert_eq!(places, ["box › web › b", "box › web › c", "mac › api › a"]);
        let projects: Vec<&str> = both.projects.iter().map(|p| p.project.as_str()).collect();
        assert_eq!(projects, ["box › web", "mac › api"]);
        assert_eq!((both.since_ms, both.now_ms), (5, 60));
        assert_eq!(both.unreached, ["off"]);
    }
}
