//! Pure pull-request discovery rules over the daemon's [`Model`].
//!
//! Decides which pull-request checks should run in response to durable events,
//! daemon startup, and periodic ticks — with no I/O or async runtime state.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use termada_proto::{
    AgentState, Event, EventEnvelope, Model, Pane, PaneId, PaneStatus, SessionId, TurnEdge,
};

use super::PrInspection;

/// Allow for clock skew when checking PRs tied to non-tip commits.
const TURN_GRACE_MS: i64 = 10 * 60 * 1000;

/// How far back daemon startup catches up turns on live panes (48 hours).
const STARTUP_LOOKBACK_MS: i64 = 48 * 60 * 60 * 1000;

pub(crate) type BranchDirs = HashMap<PaneId, Vec<PathBuf>>;

/// Work queued for the background pull-request refresher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PrVerify {
    /// A completed create command names a branch even if its output was filtered.
    Created {
        pane: PaneId,
        candidate: termada_proto::PrCandidate,
        reported_ms: i64,
    },
    /// An explicit PR URL (from the `gh` shim or `report_pr`) waiting for
    /// GitHub verification before persistence.
    Url { pane: PaneId, url: String },
    /// Resolve ownership for the whole batch together, off the core.
    Branches(BranchDirs),
    /// Discover pull requests containing commits landed between `start_sha`
    /// and `sha` during a turn in `dir` for `pane`, via
    /// `GET /repos/{owner}/{repo}/commits/{sha}/pulls`. Non-tip commits in the
    /// range are verified against the signed-in GitHub author and the turn's
    /// time window. An empty `start_sha` limits the lookup to the tip.
    Commit {
        pane: PaneId,
        dir: PathBuf,
        start_sha: String,
        sha: String,
        window_start_ms: i64,
        window_end_ms: i64,
    },
}

/// Discovery work triggered by durable events:
/// - `TurnEnded`: checks the turn’s folders and moved HEAD commits.
/// - `TurnCheckpointed (End)`: checks any place whose `HEAD` commit moved
///   during the turn via GitHub's `commits/{sha}/pulls` API.
/// - `PaneGit` / `WorkspaceGit`: identifies folders whose branch changed.
pub(crate) fn branch_discovery_for_events(
    model: &Model,
    written: &[EventEnvelope],
) -> Vec<PrVerify> {
    let mut per_pane = BranchDirs::new();
    let mut extra: Vec<PrVerify> = Vec::new();
    let push_dir = |dirs: &mut Vec<PathBuf>, dir: PathBuf| {
        if !dir.as_os_str().is_empty() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    };
    for env in written {
        match &env.event {
            Event::TurnEnded { turn, at_ms, .. } => {
                let Some(turn) = model.turns.get(turn) else {
                    continue;
                };
                let Some(session) = model.sessions.get(&turn.session) else {
                    continue;
                };
                let Some(pane) = model.panes.get(&session.pane) else {
                    continue;
                };
                let window_end_ms = turn.ended_ms.unwrap_or(*at_ms);
                let dirs = per_pane.entry(pane.id).or_default();
                for place in &turn.places {
                    // Review also checkpoints earlier checkouts. Only this
                    // turn's own work can claim another checkout by branch.
                    if place.top != pane.cwd
                        && turn.work_in(place) > 0
                        && !peers(model, turn, place, window_end_ms)
                            .any(|(other, peer)| other.work_in(peer) > 0)
                    {
                        push_dir(dirs, place.top.clone());
                    }
                    if let Some((start_sha, sha)) = moved_head(model, turn, place) {
                        let work = PrVerify::Commit {
                            pane: pane.id,
                            dir: place.top.clone(),
                            start_sha,
                            sha,
                            window_start_ms: turn.started_ms,
                            window_end_ms,
                        };
                        if !extra.contains(&work) {
                            extra.push(work);
                        }
                    }
                }
                push_dir(dirs, pane.cwd.clone());
            }
            Event::TurnCheckpointed {
                turn,
                edge: TurnEdge::End,
                checkpoint,
            } => {
                let Some(turn) = model.turns.get(turn) else {
                    continue;
                };
                let Some(session) = model.sessions.get(&turn.session) else {
                    continue;
                };
                let Some(pane) = model.panes.get(&session.pane) else {
                    continue;
                };
                if let Some(place) = turn.places.iter().find(|p| p.top == checkpoint.top)
                    && let Some((start_sha, sha)) = moved_head(model, turn, place)
                {
                    let work = PrVerify::Commit {
                        pane: pane.id,
                        dir: place.top.clone(),
                        start_sha,
                        sha,
                        window_start_ms: turn.started_ms,
                        window_end_ms: turn.ended_ms.unwrap_or(checkpoint.captured_ms),
                    };
                    if !extra.contains(&work) {
                        extra.push(work);
                    }
                }
            }
            Event::PaneGit {
                pane: pane_id,
                branch: Some(_),
            } => {
                let Some(pane) = model.panes.get(pane_id) else {
                    continue;
                };
                if !matches!(pane.status, PaneStatus::Running { .. }) {
                    continue;
                }
                push_dir(per_pane.entry(pane.id).or_default(), pane.cwd.clone());
            }
            Event::WorkspaceGit {
                id: workspace,
                git: Some(git),
            } if !matches!(git.branch.as_str(), "main" | "master") => {
                for pane in model.panes.values() {
                    if !matches!(pane.status, PaneStatus::Running { .. })
                        || model.workspace_of(pane.id) != Some(*workspace)
                        || model.pane_git.contains_key(&pane.id)
                    {
                        continue;
                    }
                    push_dir(per_pane.entry(pane.id).or_default(), pane.cwd.clone());
                }
            }
            _ => {}
        }
    }
    if !per_pane.is_empty() {
        extra.push(PrVerify::Branches(per_pane));
    }
    extra
}

/// One-shot startup backfill for live running panes: inspects every turn from
/// the last [`STARTUP_LOOKBACK_MS`] (48 hours) for moved `HEAD` commits
pub(crate) fn startup_backfill(model: &Model, now_ms: i64) -> Vec<PrVerify> {
    let cutoff = now_ms.saturating_sub(STARTUP_LOOKBACK_MS);
    let mut out = Vec::new();
    for pane in model.panes.values() {
        if !matches!(pane.status, PaneStatus::Running { .. }) {
            continue;
        }
        let Some(session) = model.sessions.get(&pane.session) else {
            continue;
        };
        let mut turns: Vec<&termada_proto::Turn> = model
            .turns
            .values()
            .filter(|t| t.session == session.id)
            .filter(|t| t.ended_ms.unwrap_or(t.started_ms) >= cutoff)
            .collect();
        turns.sort_unstable_by_key(|b| std::cmp::Reverse(b.number));
        let mut seen_commits: HashSet<(PathBuf, String, String)> = HashSet::new();
        for turn in turns {
            let window_end_ms = turn.ended_ms.unwrap_or(turn.started_ms);
            for place in &turn.places {
                if let Some((start_sha, sha)) = moved_head(model, turn, place)
                    && seen_commits.insert((place.top.clone(), start_sha.clone(), sha.clone()))
                {
                    out.push(PrVerify::Commit {
                        pane: pane.id,
                        dir: place.top.clone(),
                        start_sha,
                        sha,
                        window_start_ms: turn.started_ms,
                        window_end_ms,
                    });
                }
            }
        }
    }
    out
}

/// True when a PR containing a commit from the turn was authored by
/// `gh_user` and created or merged within [`TURN_GRACE_MS`] of the turn.
pub(crate) fn turn_pr_matches(
    inspection: &PrInspection,
    gh_user: Option<&str>,
    window_start_ms: i64,
    window_end_ms: i64,
) -> bool {
    let Some(me) = gh_user.filter(|s| !s.is_empty()) else {
        return false;
    };
    if !inspection
        .author
        .as_deref()
        .is_some_and(|a| a.eq_ignore_ascii_case(me))
    {
        return false;
    }
    let lo = window_start_ms.saturating_sub(TURN_GRACE_MS);
    let hi = window_end_ms.saturating_add(TURN_GRACE_MS);
    let in_window = |ts: Option<i64>| ts.is_some_and(|t| t >= lo && t <= hi);
    in_window(inspection.created_ms) || in_window(inspection.merged_ms)
}

/// Other sessions using this checkout during the turn.
fn peers<'a>(
    model: &'a Model,
    turn: &'a termada_proto::Turn,
    place: &'a termada_proto::TurnPlace,
    ended: i64,
) -> impl Iterator<Item = (&'a termada_proto::Turn, &'a termada_proto::TurnPlace)> {
    model.turns.values().filter_map(move |other| {
        if other.session == turn.session
            || other.ended_ms.is_some_and(|ms| ms < turn.started_ms)
            || other.started_ms > ended
        {
            return None;
        }
        Some((other, other.place(&place.top)?))
    })
}

/// A moved HEAD identifies a turn only if another session in this checkout
/// could not have made the same move. An idle neighbour poses no ambiguity.
fn moved_head(
    model: &Model,
    turn: &termada_proto::Turn,
    place: &termada_proto::TurnPlace,
) -> Option<(String, String)> {
    if place.top.as_os_str().is_empty() {
        return None;
    }
    let start = place.start.as_ref()?.head.as_deref()?;
    let checkpoint = place.end.as_ref()?;
    let end = checkpoint.head.as_deref()?;
    if end.is_empty() || start == end {
        return None;
    }
    let ended = turn.ended_ms.unwrap_or(checkpoint.captured_ms);
    let mut from = start;
    for (other, peer) in peers(model, turn, place, ended) {
        let peer_start = peer.start.as_ref().and_then(|c| c.head.as_deref());
        if peer_start == Some(end) {
            continue;
        }
        // A peer still working at this turn's end may own the move,
        // even if its final checkout differs when startup replays both.
        let peer_end = peer.end.as_ref()?.head.as_deref()?;
        if other.ended_ms? > ended || peer_end == end {
            return None;
        }
        if peer_end != start && Some(peer_end) != peer_start {
            // The tip is unique, but earlier commits are shared.
            from = "";
        }
    }
    Some((from.to_owned(), end.to_owned()))
}

/// A branch belongs to the one active pane in its checkout, or to the
/// only pane there. A tie needs evidence from a command or a commit.
/// Without a batch of changed folders, check all current folders.
pub(super) fn branch_targets(
    model: &Model,
    changed: Option<&BranchDirs>,
    checkout: impl Fn(&Path) -> Option<PathBuf>,
) -> HashSet<(PaneId, PathBuf)> {
    let places = open_turn_places(model);
    let mut roots = HashMap::new();
    let mut root = |dir: &PathBuf| {
        roots
            .entry(dir.clone())
            .or_insert_with(|| checkout(dir))
            .clone()
    };
    let mut running = HashMap::new();
    let mut working = HashMap::new();
    let mut targets = HashSet::new();
    for pane in model.panes.values() {
        if !matches!(pane.status, PaneStatus::Running { .. }) {
            continue;
        }
        let Some(session) = model.session_in(pane.id) else {
            continue;
        };
        let open = places.get(&pane.session);
        let owners = if open.is_some() || session.activity == AgentState::Working {
            &mut working
        } else {
            &mut running
        };
        for dir in std::iter::once(&pane.cwd).chain(open.into_iter().flatten()) {
            let Some(top) = root(dir) else { continue };
            let owner = owners.entry(top.clone()).or_insert(Some(pane.id));
            if *owner != Some(pane.id) {
                *owner = None;
            }
            if changed.is_none() && (dir != &pane.cwd || !known_default_branch(model, pane)) {
                targets.insert((pane.id, top));
            }
        }
        if let Some(dirs) = changed.and_then(|batch| batch.get(&pane.id)) {
            for top in dirs.iter().filter_map(&mut root) {
                targets.insert((pane.id, top));
            }
        }
    }
    running.extend(working);
    // A turn can finish in a linked checkout no pane currently occupies.
    targets.retain(|(pane, top)| running.get(top).is_none_or(|owner| *owner == Some(*pane)));
    targets
}

fn open_turn_places(model: &Model) -> HashMap<SessionId, Vec<PathBuf>> {
    let mut places: HashMap<SessionId, Vec<PathBuf>> = HashMap::new();
    for turn in model.turns.values() {
        if turn.ended_ms.is_none() {
            let entry = places.entry(turn.session).or_default();
            for place in &turn.places {
                if !place.top.as_os_str().is_empty()
                    && turn.work_in(place) > 0
                    && !entry.contains(&place.top)
                {
                    entry.push(place.top.clone());
                }
            }
        }
    }
    places
}

fn known_default_branch(model: &Model, pane: &Pane) -> bool {
    if model.pane_git.contains_key(&pane.id) {
        return false;
    }
    let Some(ws_id) = model.workspace_of(pane.id) else {
        return false;
    };
    let Some(ws) = model.workspaces.get(&ws_id) else {
        return false;
    };
    if ws.cwd != pane.cwd {
        return false;
    }
    let Some(git) = model.git.get(&ws_id) else {
        return false;
    };
    matches!(git.branch.as_str(), "main" | "master")
}

#[cfg(test)]
mod tests {
    use super::*;
    use termada_proto::{
        Layout, Session, Tab, TabId, Turn, TurnId, TurnOutcome, TurnPlace, Workspace, WorkspaceGit,
        WorkspaceId,
    };

    #[test]
    fn branch_discovery_targets_active_or_sole_panes_without_polluting_idle_neighbours() {
        let mut model = Model::default();
        let ws = WorkspaceId::new();
        let tab = TabId::new();
        let active_pane = PaneId::new();
        let idle_pane = PaneId::new();
        let sole_pane = PaneId::new();
        let active_session = SessionId::new();
        let idle_session = SessionId::new();
        let sole_session = SessionId::new();

        let shared_dir = PathBuf::from("/home/me/app");
        let worktree_dir = PathBuf::from("/home/me/app-wt");
        let extra_repo = PathBuf::from("/home/me/other");

        model.workspaces.insert(
            ws,
            Workspace {
                id: ws,
                label: "app".into(),
                cwd: shared_dir.clone(),
                tabs: vec![tab],
                tokens: Default::default(),
            },
        );
        model.tabs.insert(
            tab,
            Tab {
                id: tab,
                workspace: ws,
                label: None,
                layout: Layout::Pane(active_pane),
            },
        );
        let mk_pane = |id: PaneId, session: SessionId, cwd: PathBuf| Pane {
            id,
            tab,
            label: None,
            cwd,
            argv: Vec::new(),
            status: PaneStatus::Running { child_pid: 1 },
            session,
            temporary: false,
            pinned_size: None,
            right_click_to_program: false,
            scopes: Vec::new(),
            lead: None,
            watches_pr: false,
        };
        let mk_session = |id: SessionId, pane: PaneId, activity: AgentState| {
            let mut s = Session::new(id, pane, 0);
            s.activity = activity;
            s
        };
        model.panes.insert(
            active_pane,
            mk_pane(active_pane, active_session, shared_dir.clone()),
        );
        model.panes.insert(
            idle_pane,
            mk_pane(idle_pane, idle_session, shared_dir.clone()),
        );
        model
            .panes
            .insert(sole_pane, mk_pane(sole_pane, sole_session, worktree_dir));
        model.sessions.insert(
            active_session,
            mk_session(active_session, active_pane, AgentState::Working),
        );
        model.sessions.insert(
            idle_session,
            mk_session(idle_session, idle_pane, AgentState::Idle),
        );
        model.sessions.insert(
            sole_session,
            mk_session(sole_session, sole_pane, AgentState::Idle),
        );

        let git = WorkspaceGit {
            branch: "fix/thing".into(),
            behind: 0,
            ahead: 1,
            remote: Some("https://github.com/acme/app.git".into()),
            main: Some(shared_dir),
            linked: false,
        };
        let ws_event = EventEnvelope {
            seq: 1,
            at_ms: 1,
            command_id: None,
            event: Event::WorkspaceGit {
                id: ws,
                git: Some(git),
            },
        };
        let work = branch_discovery_for_events(&model, &[ws_event]);
        let [PrVerify::Branches(dirs)] = work.as_slice() else {
            panic!("expected one batch")
        };
        let checkout = |dir: &Path| Some(dir.to_owned());
        let panes: HashSet<_> = branch_targets(&model, Some(dirs), checkout)
            .into_iter()
            .map(|(pane, _)| pane)
            .collect();
        // Active pane and sole-in-folder pane are checked; idle neighbour in shared folder is not.
        assert!(panes.contains(&active_pane));
        assert!(panes.contains(&sole_pane));
        assert!(!panes.contains(&idle_pane));

        // Two working sessions sharing a branch need stronger evidence.
        model.sessions.get_mut(&idle_session).unwrap().activity = AgentState::Working;
        assert_eq!(
            branch_targets(&model, None, checkout)
                .iter()
                .map(|(pane, _)| *pane)
                .collect::<Vec<_>>(),
            vec![sole_pane]
        );
        model.sessions.get_mut(&idle_session).unwrap().activity = AgentState::Idle;

        // The turn's own worktree is still useful. A mention is not ownership.
        let turn_id = TurnId::new();
        model.turns.insert(
            turn_id,
            Turn {
                id: turn_id,
                session: idle_session,
                number: 1,
                agent_turn_id: None,
                prompt: None,
                started_ms: 1,
                ended_ms: Some(2),
                outcome: Some(TurnOutcome::Finished),
                summary: Some("Reviewed #159 and https://github.com/acme/app/pull/161.".into()),
                places: vec![TurnPlace {
                    top: extra_repo.clone(),
                    start: None,
                    end: None,
                    files: None,
                    counts: None,
                }],
                authored: vec![extra_repo.join("src/lib.rs")],
                checks: Vec::new(),
                changes_unavailable: false,
                restored: None,
                source: Default::default(),
            },
        );
        let turn_event = EventEnvelope {
            seq: 2,
            at_ms: 2,
            command_id: None,
            event: Event::TurnEnded {
                turn: turn_id,
                at_ms: 2,
                outcome: TurnOutcome::Finished,
                summary: None,
            },
        };
        assert!(startup_backfill(&model, 3).is_empty());
        // The other chat only kept this checkout for review.
        let mut peer = model.turns[&turn_id].clone();
        peer.id = TurnId::new();
        peer.session = active_session;
        peer.authored.clear();
        let peer_id = peer.id;
        model.turns.insert(peer_id, peer);
        let work = branch_discovery_for_events(&model, std::slice::from_ref(&turn_event));
        let [PrVerify::Branches(dirs)] = work.as_slice() else {
            panic!("expected one batch")
        };
        assert_eq!(
            branch_targets(&model, Some(dirs), checkout),
            HashSet::from([(idle_pane, extra_repo.clone())])
        );

        // When both chats worked here, the branch alone cannot choose.
        model
            .turns
            .get_mut(&peer_id)
            .unwrap()
            .authored
            .push(extra_repo.join("src/other.rs"));
        let work = branch_discovery_for_events(&model, &[turn_event]);
        for check in work {
            if let PrVerify::Branches(dirs) = check {
                assert!(
                    !branch_targets(&model, Some(&dirs), checkout)
                        .contains(&(idle_pane, extra_repo.clone()))
                );
            }
        }
    }

    #[test]
    fn turn_pr_matches_requires_signed_in_author_and_turn_time_window() {
        let base =
            termada_proto::TrackedPr::from_url("https://github.com/acme/app/pull/12", 0).unwrap();
        let make =
            |author: Option<&str>, created_ms: Option<i64>, merged_ms: Option<i64>| PrInspection {
                pr: base.clone(),
                author: author.map(ToOwned::to_owned),
                created_ms,
                merged_ms,
            };
        let start = 1_700_000_000_000i64;
        let end = start + 120_000;

        // Created inside the turn by the signed-in user: accepted.
        assert!(turn_pr_matches(
            &make(Some("me"), Some(start + 30_000), None),
            Some("me"),
            start,
            end
        ));
        // Merged 5 minutes before a recap turn started by the signed-in user: accepted.
        assert!(turn_pr_matches(
            &make(Some("me"), Some(start - 3_600_000), Some(start - 300_000)),
            Some("me"),
            start,
            end
        ));
        // Merged 3 minutes after the turn finished by the signed-in user: accepted.
        assert!(turn_pr_matches(
            &make(Some("me"), Some(start - 3_600_000), Some(end + 180_000)),
            Some("me"),
            start,
            end
        ));
        // Teammate's PR created inside the same turn: rejected.
        assert!(!turn_pr_matches(
            &make(Some("teammate"), Some(start + 30_000), None),
            Some("me"),
            start,
            end
        ));
        // User's own older PR referenced hours later: rejected.
        assert!(!turn_pr_matches(
            &make(Some("me"), Some(start - 7_200_000), Some(start - 3_600_000),),
            Some("me"),
            start,
            end
        ));
        // Unknown signed-in user: rejected.
        assert!(!turn_pr_matches(
            &make(Some("me"), Some(start + 30_000), None),
            None,
            start,
            end
        ));
    }

    #[test]
    fn only_unambiguous_commit_moves_identify_a_turns_pull_requests() {
        let mut model = Model::default();
        let ws = WorkspaceId::new();
        let tab = TabId::new();
        let pane_a = PaneId::new();
        let pane_b = PaneId::new();
        let session_a = SessionId::new();
        let session_b = SessionId::new();
        let shared = PathBuf::from("/home/me/app");
        let worktree = PathBuf::from("/home/me/app-wt");

        model.workspaces.insert(
            ws,
            Workspace {
                id: ws,
                label: "app".into(),
                cwd: shared.clone(),
                tabs: vec![tab],
                tokens: Default::default(),
            },
        );
        model.tabs.insert(
            tab,
            Tab {
                id: tab,
                workspace: ws,
                label: None,
                layout: Layout::Pane(pane_a),
            },
        );
        let mk_pane = |id: PaneId, session: SessionId| Pane {
            id,
            tab,
            label: None,
            cwd: shared.clone(),
            argv: Vec::new(),
            status: PaneStatus::Running { child_pid: 1 },
            session,
            temporary: false,
            pinned_size: None,
            right_click_to_program: false,
            scopes: Vec::new(),
            lead: None,
            watches_pr: false,
        };
        model.panes.insert(pane_a, mk_pane(pane_a, session_a));
        model.panes.insert(pane_b, mk_pane(pane_b, session_b));
        model
            .sessions
            .insert(session_a, Session::new(session_a, pane_a, 0));
        model
            .sessions
            .insert(session_b, Session::new(session_b, pane_b, 0));

        let cp = |top: &Path, head: &str| termada_proto::Checkpoint {
            opened_from: None,
            top: top.to_path_buf(),
            commit: "cp".into(),
            head: Some(head.into()),
            captured_ms: 100,
            skipped: Vec::new(),
            repo: None,
        };
        let now = 200_000_000_000i64;
        let old_turn_id = TurnId::new();
        model.turns.insert(
            old_turn_id,
            Turn {
                id: old_turn_id,
                session: session_a,
                number: 1,
                agent_turn_id: None,
                prompt: None,
                started_ms: now - STARTUP_LOOKBACK_MS - 10_000,
                ended_ms: Some(now - STARTUP_LOOKBACK_MS - 5_000),
                outcome: Some(TurnOutcome::Finished),
                summary: Some("Old https://github.com/acme/app/pull/1".into()),
                places: vec![TurnPlace {
                    top: worktree.clone(),
                    start: Some(cp(&worktree, "0000000")),
                    end: Some(cp(&worktree, "0000001")),
                    files: None,
                    counts: None,
                }],
                authored: Vec::new(),
                checks: Vec::new(),
                changes_unavailable: false,
                restored: None,
                source: Default::default(),
            },
        );
        let turn_id = TurnId::new();
        model.turns.insert(
            turn_id,
            Turn {
                id: turn_id,
                session: session_a,
                number: 2,
                agent_turn_id: None,
                prompt: None,
                started_ms: now - 2_000,
                ended_ms: Some(now - 1_000),
                outcome: Some(TurnOutcome::Finished),
                summary: Some("Merged https://github.com/acme/app/pull/42".into()),
                places: vec![TurnPlace {
                    top: worktree.clone(),
                    start: Some(cp(&worktree, "1111111")),
                    end: Some(cp(&worktree, "2222222")),
                    files: None,
                    counts: None,
                }],
                authored: Vec::new(),
                checks: Vec::new(),
                changes_unavailable: false,
                restored: None,
                source: Default::default(),
            },
        );

        let work = startup_backfill(&model, now);
        assert!(work.contains(&PrVerify::Commit {
            pane: pane_a,
            dir: worktree.clone(),
            start_sha: "1111111".into(),
            sha: "2222222".into(),
            window_start_ms: now - 2_000,
            window_end_ms: now - 1_000,
        }));
        // Turns older than 48 hours are skipped on startup.
        assert!(!work.iter().any(|w| matches!(
            w,
            PrVerify::Commit { sha, .. } if sha == "0000001"
        )));
        // Pane B in the exact same folder receives none of Pane A's discovery work.
        assert!(work.iter().all(|w| match w {
            PrVerify::Created { pane, .. }
            | PrVerify::Url { pane, .. }
            | PrVerify::Commit { pane, .. } => *pane == pane_a,
            PrVerify::Branches(_) => false,
        }));

        let other_id = TurnId::new();
        let mut other = model.turns[&turn_id].clone();
        other.id = other_id;
        other.session = session_b;
        model.turns.insert(other_id, other);
        assert!(startup_backfill(&model, now).is_empty());

        // A later move by the remaining session identifies just the new tip.
        let other = model.turns.get_mut(&other_id).unwrap();
        other.ended_ms = Some(now - 500);
        other.places[0].end = Some(cp(&worktree, "3333333"));
        assert!(matches!(
            startup_backfill(&model, now).as_slice(),
            [PrVerify::Commit { pane, start_sha, sha, .. }]
                if *pane == pane_b && start_sha.is_empty() && sha == "3333333"
        ));

        let other = model.turns.get_mut(&other_id).unwrap();
        other.ended_ms = None;
        other.places[0].end = None;
        let event = EventEnvelope {
            seq: 1,
            at_ms: now,
            command_id: None,
            event: Event::TurnCheckpointed {
                turn: turn_id,
                edge: TurnEdge::End,
                checkpoint: cp(&worktree, "2222222"),
            },
        };
        assert!(branch_discovery_for_events(&model, &[event]).is_empty());

        // The neighbour that started at this tip did not move to it.
        model.turns.get_mut(&other_id).unwrap().places[0].start = Some(cp(&worktree, "2222222"));
        assert_eq!(startup_backfill(&model, now), work);
    }
}
