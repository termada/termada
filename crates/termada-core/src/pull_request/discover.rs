//! Pure pull-request discovery rules over the daemon's [`Model`].
//!
//! Decides which pull-request checks should run in response to durable events,
//! daemon startup, and periodic ticks — with no I/O or async runtime state.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use termada_proto::{
    AgentState, Event, EventEnvelope, Model, Pane, PaneId, PaneStatus, Session, SessionId,
    TurnEdge, parse_github_pr_urls, parse_pr_numbers,
};

use super::{PrInspection, ViewerPr};

/// Symmetric grace window around a turn's start and end when verifying that a
/// PR URL mentioned in the turn's summary was created or merged for that turn.
const TURN_GRACE_MS: i64 = 10 * 60 * 1000;

/// How far back daemon startup catches up turns on live panes (48 hours).
const STARTUP_LOOKBACK_MS: i64 = 48 * 60 * 60 * 1000;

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
    /// Discover any pull request for the checked-out branch in `dirs` for
    /// `pane` (skipping default branches and repositories without a remote).
    Branch { pane: PaneId, dirs: Vec<PathBuf> },
    /// Discover pull requests containing commits landed between `start_sha`
    /// and `sha` during a turn in `dir` for `pane`, via
    /// `GET /repos/{owner}/{repo}/commits/{sha}/pulls`. Non-tip commits in the
    /// range are verified against the signed-in GitHub author and the turn's
    /// time window.
    Commit {
        pane: PaneId,
        dir: PathBuf,
        start_sha: String,
        sha: String,
        window_start_ms: i64,
        window_end_ms: i64,
    },
    /// Verify a PR URL appearing in a turn's `summary` and attach it to `pane`
    /// only if authored by the signed-in GitHub user and created or merged
    /// within the turn's time window.
    TurnUrl {
        pane: PaneId,
        url: String,
        window_start_ms: i64,
        window_end_ms: i64,
    },
    /// Resolve PR numbers (`#156`, `PR 156`) appearing in a turn's `summary`
    /// against the signed-in GitHub viewer's recent PRs, attaching only
    /// unambiguous matches created or merged within the turn's time window.
    TurnPrNumbers {
        pane: PaneId,
        numbers: Vec<u64>,
        window_start_ms: i64,
        window_end_ms: i64,
    },
}

/// Panes and folders that should be checked for branch PRs on the background
/// tick: actively working panes (or open turns) and any pane that is the sole
/// running pane in its folder. Idle neighbours sharing a workspace folder are
/// skipped so a branch PR never attaches to unrelated sessions.
pub(crate) fn active_branch_candidates(model: &Model) -> Vec<(PaneId, Vec<PathBuf>)> {
    let cwd_counts = running_cwd_counts(model);
    let open_places = open_turn_places(model);
    let mut out = Vec::new();
    for pane in model.panes.values() {
        if !matches!(pane.status, PaneStatus::Running { .. }) {
            continue;
        }
        let Some(session) = model.sessions.get(&pane.session) else {
            continue;
        };
        if !pane_can_poll_branch(pane, session, &cwd_counts, &open_places) {
            continue;
        }
        let mut dirs = Vec::new();
        if !pane.cwd.as_os_str().is_empty() {
            dirs.push(pane.cwd.clone());
        }
        if let Some(places) = open_places.get(&session.id) {
            for dir in places {
                if !dir.as_os_str().is_empty() && !dirs.contains(dir) {
                    dirs.push(dir.clone());
                }
            }
        }
        if dirs.is_empty() {
            continue;
        }
        if dirs.len() == 1 && known_branch_needs_no_discovery(model, pane, session) {
            continue;
        }
        out.push((pane.id, dirs));
    }
    out
}

/// Discovery work triggered by durable events:
/// - `TurnEnded`: checks the turn's worktrees, the pane's folder, any moved
///   `HEAD` commits, and PR URLs mentioned in that turn's `summary` (verified
///   against author + turn time window).
/// - `TurnCheckpointed (End)`: checks any place whose `HEAD` commit moved
///   during the turn via GitHub's `commits/{sha}/pulls` API.
/// - `PaneGit` / `WorkspaceGit`: checks qualifying (active or sole-in-folder)
///   panes when no open PR is already tracked for that branch.
pub(crate) fn branch_discovery_for_events(
    model: &Model,
    written: &[EventEnvelope],
) -> Vec<PrVerify> {
    let mut per_pane: HashMap<PaneId, Vec<PathBuf>> = HashMap::new();
    let mut extra: Vec<PrVerify> = Vec::new();
    let push_dir = |dirs: &mut Vec<PathBuf>, dir: PathBuf| {
        if !dir.as_os_str().is_empty() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    };
    let cwd_counts = running_cwd_counts(model);
    let open_places = open_turn_places(model);
    for env in written {
        match &env.event {
            Event::TurnEnded {
                turn,
                summary,
                at_ms,
                ..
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
                let window_end_ms = turn.ended_ms.unwrap_or(*at_ms);
                let dirs = per_pane.entry(pane.id).or_default();
                for place in &turn.places {
                    push_dir(dirs, place.top.clone());
                    if let Some((start_sha, sha)) = moved_head(place) {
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
                let text = summary
                    .as_deref()
                    .or(turn.summary.as_deref())
                    .unwrap_or_default();
                let mut url_numbers: HashSet<u64> = HashSet::new();
                for pr in parse_github_pr_urls(text, 0) {
                    url_numbers.insert(pr.number);
                    if session
                        .prs
                        .iter()
                        .any(|known| known.url == pr.url && known.state.is_some())
                    {
                        continue;
                    }
                    let work = PrVerify::TurnUrl {
                        pane: pane.id,
                        url: pr.url,
                        window_start_ms: turn.started_ms,
                        window_end_ms,
                    };
                    if !extra.contains(&work) {
                        extra.push(work);
                    }
                }
                let numbers: Vec<u64> = parse_pr_numbers(text)
                    .into_iter()
                    .filter(|n| !url_numbers.contains(n))
                    .filter(|n| {
                        !session
                            .prs
                            .iter()
                            .any(|known| known.state.is_some() && known.number == *n)
                    })
                    .collect();
                if !numbers.is_empty() {
                    let work = PrVerify::TurnPrNumbers {
                        pane: pane.id,
                        numbers,
                        window_start_ms: turn.started_ms,
                        window_end_ms,
                    };
                    if !extra.contains(&work) {
                        extra.push(work);
                    }
                }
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
                    && let Some((start_sha, sha)) = moved_head(place)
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
                branch: Some(branch),
            } => {
                let Some(pane) = model.panes.get(pane_id) else {
                    continue;
                };
                if !matches!(pane.status, PaneStatus::Running { .. }) {
                    continue;
                }
                let Some(session) = model.sessions.get(&pane.session) else {
                    continue;
                };
                if pane_can_poll_branch(pane, session, &cwd_counts, &open_places)
                    && !has_open_pr_for_branch(session, branch)
                {
                    push_dir(per_pane.entry(pane.id).or_default(), pane.cwd.clone());
                }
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
                    let Some(session) = model.sessions.get(&pane.session) else {
                        continue;
                    };
                    if pane_can_poll_branch(pane, session, &cwd_counts, &open_places)
                        && !has_open_pr_for_branch(session, &git.branch)
                    {
                        push_dir(per_pane.entry(pane.id).or_default(), pane.cwd.clone());
                    }
                }
            }
            _ => {}
        }
    }
    let mut out: Vec<PrVerify> = per_pane
        .into_iter()
        .filter(|(_, dirs)| !dirs.is_empty())
        .map(|(pane, dirs)| PrVerify::Branch { pane, dirs })
        .collect();
    out.extend(extra);
    out
}

/// One-shot startup backfill for live running panes: inspects every turn from
/// the last [`STARTUP_LOOKBACK_MS`] (48 hours) for moved `HEAD` commits
/// (`commits/{sha}/pulls`) and untracked turn-summary PR URLs (verified by
/// author + turn time window).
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
        let mut seen_urls: HashSet<String> = session
            .prs
            .iter()
            .filter(|pr| pr.state.is_some())
            .map(|pr| pr.url.clone())
            .collect();
        for turn in turns {
            let window_end_ms = turn.ended_ms.unwrap_or(turn.started_ms);
            for place in &turn.places {
                if let Some((start_sha, sha)) = moved_head(place)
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
            if let Some(summary) = turn.summary.as_deref() {
                let mut url_numbers: HashSet<u64> = HashSet::new();
                for pr in parse_github_pr_urls(summary, 0) {
                    url_numbers.insert(pr.number);
                    if seen_urls.insert(pr.url.clone()) {
                        out.push(PrVerify::TurnUrl {
                            pane: pane.id,
                            url: pr.url,
                            window_start_ms: turn.started_ms,
                            window_end_ms,
                        });
                    }
                }
                let numbers: Vec<u64> = parse_pr_numbers(summary)
                    .into_iter()
                    .filter(|n| !url_numbers.contains(n))
                    .filter(|n| {
                        !session
                            .prs
                            .iter()
                            .any(|known| known.state.is_some() && known.number == *n)
                    })
                    .collect();
                if !numbers.is_empty() {
                    out.push(PrVerify::TurnPrNumbers {
                        pane: pane.id,
                        numbers,
                        window_start_ms: turn.started_ms,
                        window_end_ms,
                    });
                }
            }
        }
    }
    out
}

/// True when `inspection` proves a turn-summary PR URL was authored by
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

/// Resolves PR numbers from a turn summary against `candidates` (the signed-in
/// GitHub viewer's recent PRs), returning each unambiguous PR URL created or
/// merged within [`TURN_GRACE_MS`] of the turn.
pub(crate) fn match_viewer_prs(
    numbers: &[u64],
    candidates: &[ViewerPr],
    window_start_ms: i64,
    window_end_ms: i64,
) -> Vec<String> {
    let lo = window_start_ms.saturating_sub(TURN_GRACE_MS);
    let hi = window_end_ms.saturating_add(TURN_GRACE_MS);
    let in_window = |ts: Option<i64>| ts.is_some_and(|t| t >= lo && t <= hi);
    let mut urls: Vec<String> = Vec::new();
    for &number in numbers {
        let hits: Vec<&ViewerPr> = candidates
            .iter()
            .filter(|c| c.number == number && (in_window(c.created_ms) || in_window(c.merged_ms)))
            .collect();
        if hits.len() == 1 && !urls.contains(&hits[0].url) {
            urls.push(hits[0].url.clone());
        }
    }
    urls
}

/// True when a running pane is eligible for folder branch polling: either
/// actively working (with an active state or open turn) or the sole running
/// pane in its working directory.
fn pane_can_poll_branch(
    pane: &Pane,
    session: &Session,
    cwd_counts: &HashMap<&Path, usize>,
    open_places: &HashMap<SessionId, Vec<PathBuf>>,
) -> bool {
    let active = session.activity == AgentState::Working || open_places.contains_key(&session.id);
    let sole = cwd_counts.get(pane.cwd.as_path()).copied().unwrap_or(0) == 1;
    active || sole
}

/// Returns `(start.head, end.head)` when `place` has a non-empty folder and
/// its `HEAD` commit moved during the turn (`start.head != end.head`).
fn moved_head(place: &termada_proto::TurnPlace) -> Option<(String, String)> {
    if place.top.as_os_str().is_empty() {
        return None;
    }
    let start = place.start.as_ref().and_then(|c| c.head.as_deref())?;
    let end = place.end.as_ref().and_then(|c| c.head.as_deref())?;
    (!end.is_empty() && start != end).then(|| (start.to_owned(), end.to_owned()))
}

fn running_cwd_counts(model: &Model) -> HashMap<&Path, usize> {
    let mut counts = HashMap::new();
    for pane in model.panes.values() {
        if matches!(pane.status, PaneStatus::Running { .. }) {
            *counts.entry(pane.cwd.as_path()).or_insert(0) += 1;
        }
    }
    counts
}

fn open_turn_places(model: &Model) -> HashMap<SessionId, Vec<PathBuf>> {
    let mut places: HashMap<SessionId, Vec<PathBuf>> = HashMap::new();
    for turn in model.turns.values() {
        if turn.ended_ms.is_none() {
            let entry = places.entry(turn.session).or_default();
            for place in &turn.places {
                if !place.top.as_os_str().is_empty() && !entry.contains(&place.top) {
                    entry.push(place.top.clone());
                }
            }
        }
    }
    places
}

fn has_open_pr_for_branch(session: &Session, branch: &str) -> bool {
    session
        .prs
        .iter()
        .any(|pr| pr.state.as_deref() == Some("OPEN") && pr.head.as_deref() == Some(branch))
}

/// True when `git_watch` already knows the pane is on its default branch, or
/// the session already tracks an `OPEN` PR for that branch (which the URL
/// refresh loop keeps up to date).
fn known_branch_needs_no_discovery(model: &Model, pane: &Pane, session: &Session) -> bool {
    if let Some(branch) = model.pane_git.get(&pane.id) {
        return has_open_pr_for_branch(session, branch);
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
    matches!(git.branch.as_str(), "main" | "master") || has_open_pr_for_branch(session, &git.branch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use termada_proto::{
        Layout, Tab, TabId, Turn, TurnId, TurnOutcome, TurnPlace, Workspace, WorkspaceGit,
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
            main: Some(shared_dir.clone()),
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
        let panes: HashSet<_> = work
            .iter()
            .filter_map(|w| match w {
                PrVerify::Branch { pane, .. } => Some(*pane),
                PrVerify::Created { .. }
                | PrVerify::Url { .. }
                | PrVerify::Commit { .. }
                | PrVerify::TurnUrl { .. }
                | PrVerify::TurnPrNumbers { .. } => None,
            })
            .collect();
        // Active pane and sole-in-folder pane are checked; idle neighbour in shared folder is not.
        assert!(panes.contains(&active_pane));
        assert!(panes.contains(&sole_pane));
        assert!(!panes.contains(&idle_pane));

        // TurnEnded always checks the turn's worktrees and the pane's folder.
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
                summary: None,
                places: vec![TurnPlace {
                    top: extra_repo.clone(),
                    start: None,
                    end: None,
                    files: None,
                }],
                authored: Vec::new(),
                checks: Vec::new(),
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
        let work = branch_discovery_for_events(&model, &[turn_event]);
        assert_eq!(
            work,
            vec![PrVerify::Branch {
                pane: idle_pane,
                dirs: vec![extra_repo, shared_dir],
            }]
        );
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
    fn startup_backfill_targets_each_sessions_own_commits_and_turn_urls_without_cross_leak() {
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
                }],
                authored: Vec::new(),
                checks: Vec::new(),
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
                }],
                authored: Vec::new(),
                checks: Vec::new(),
                restored: None,
                source: Default::default(),
            },
        );

        let work = startup_backfill(&model, now);
        assert!(work.contains(&PrVerify::Commit {
            pane: pane_a,
            dir: worktree,
            start_sha: "1111111".into(),
            sha: "2222222".into(),
            window_start_ms: now - 2_000,
            window_end_ms: now - 1_000,
        }));
        assert!(work.contains(&PrVerify::TurnUrl {
            pane: pane_a,
            url: "https://github.com/acme/app/pull/42".into(),
            window_start_ms: now - 2_000,
            window_end_ms: now - 1_000,
        }));
        // Turns older than 48 hours are skipped on startup.
        assert!(!work.iter().any(|w| matches!(
            w,
            PrVerify::Commit { sha, .. } if sha == "0000001"
        )));
        assert!(!work.iter().any(|w| matches!(
            w,
            PrVerify::TurnUrl { url, .. } if url.ends_with("/pull/1")
        )));
        // Pane B in the exact same folder receives none of Pane A's discovery work.
        assert!(work.iter().all(|w| match w {
            PrVerify::Created { pane, .. }
            | PrVerify::Url { pane, .. }
            | PrVerify::Branch { pane, .. }
            | PrVerify::Commit { pane, .. }
            | PrVerify::TurnUrl { pane, .. }
            | PrVerify::TurnPrNumbers { pane, .. } => *pane == pane_a,
        }));
    }

    #[test]
    fn turn_ended_queues_pr_numbers_and_skips_tracked_ones() {
        let mut model = Model::default();
        let ws = WorkspaceId::new();
        let tab = TabId::new();
        let pane = PaneId::new();
        let session = SessionId::new();
        let dir = PathBuf::from("/home/me/app");
        model.workspaces.insert(
            ws,
            Workspace {
                id: ws,
                label: "app".into(),
                cwd: dir.clone(),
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
                layout: Layout::Pane(pane),
            },
        );
        model.panes.insert(
            pane,
            Pane {
                id: pane,
                tab,
                label: None,
                cwd: dir,
                argv: Vec::new(),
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
        let mut sess = Session::new(session, pane, 1);
        let mut tracked =
            termada_proto::TrackedPr::from_url("https://github.com/acme/services/pull/159", 100)
                .unwrap();
        tracked.state = Some("MERGED".into());
        sess.prs.push(tracked);
        model.sessions.insert(session, sess);

        let turn_id = TurnId::new();
        model.turns.insert(
            turn_id,
            Turn {
                id: turn_id,
                session,
                number: 1,
                agent_turn_id: None,
                prompt: None,
                started_ms: 10_000,
                ended_ms: Some(20_000),
                outcome: Some(TurnOutcome::Finished),
                summary: Some(
                    "Both PRs are merged (#159 as `abc`, #161 as `def`) and PR 156 is open.".into(),
                ),
                places: Vec::new(),
                authored: Vec::new(),
                checks: Vec::new(),
                restored: None,
                source: Default::default(),
            },
        );
        let env = EventEnvelope {
            seq: 1,
            at_ms: 20_000,
            command_id: None,
            event: Event::TurnEnded {
                turn: turn_id,
                outcome: TurnOutcome::Finished,
                summary: None,
                at_ms: 20_000,
            },
        };

        let work = branch_discovery_for_events(&model, &[env]);
        assert!(
            work.contains(&PrVerify::TurnPrNumbers {
                pane,
                numbers: vec![161, 156],
                window_start_ms: 10_000,
                window_end_ms: 20_000,
            }),
            "expected TurnPrNumbers for 161 and 156 (skipping tracked 159), got {work:?}"
        );
    }

    #[test]
    fn match_viewer_prs_resolves_unambiguous_in_window_numbers_only() {
        let base = 1_700_000_000_000i64;
        let candidates = vec![
            ViewerPr {
                number: 156,
                url: "https://github.com/acme/web-services/pull/156".into(),
                created_ms: Some(base + 5_000),
                merged_ms: None,
            },
            ViewerPr {
                number: 161,
                url: "https://github.com/acme/web-services/pull/161".into(),
                created_ms: Some(base - 86_400_000),
                merged_ms: Some(base + 8_000),
            },
            ViewerPr {
                number: 99,
                url: "https://github.com/acme/repo-a/pull/99".into(),
                created_ms: Some(base + 1_000),
                merged_ms: None,
            },
            ViewerPr {
                number: 99,
                url: "https://github.com/acme/repo-b/pull/99".into(),
                created_ms: Some(base + 2_000),
                merged_ms: None,
            },
            ViewerPr {
                number: 12,
                url: "https://github.com/acme/old/pull/12".into(),
                created_ms: Some(base - TURN_GRACE_MS - 60_000),
                merged_ms: None,
            },
        ];

        // Created in window (156) and merged in window (161) match; colliding
        // number (99) and out-of-window PR (12) are skipped.
        let matched = match_viewer_prs(&[156, 161, 99, 12], &candidates, base, base + 10_000);
        assert_eq!(
            matched,
            vec![
                "https://github.com/acme/web-services/pull/156",
                "https://github.com/acme/web-services/pull/161",
            ]
        );
    }
}
