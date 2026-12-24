//! Fallback for panes that report completed commands but bypass the gh shim.
//! Never run the reported command.
use std::ffi::OsStr;
use std::path::Path;
use std::time::Instant;

use termada_proto::{PrCandidate, TrackedPr};

use super::{BG_LIMIT, INSPECT_FIELDS, inspection, origin_github_repo, read_login, run};

/// Verify a candidate off the daemon loop. A completed tool call can still
/// represent a failed creation, so require independent evidence from GitHub.
pub(super) fn verify(
    candidate: &PrCandidate,
    cwd: &Path,
    reported_ms: i64,
) -> Result<Option<TrackedPr>, String> {
    if !crate::panes::settings().terminal.track_cli_prs {
        return Ok(None);
    }
    let gh = OsStr::new("gh");
    let (info, grace) = match candidate {
        PrCandidate::Url { url, head, title } => {
            if TrackedPr::from_url(url, 0).is_none_or(|pr| pr.url != *url) {
                return Ok(None);
            }
            let info = super::inspect_by_url(url, gh, BG_LIMIT)?;
            if !info.pr.url.eq_ignore_ascii_case(url)
                || title
                    .as_ref()
                    .is_some_and(|t| info.pr.title.as_ref() != Some(t))
                || head
                    .as_ref()
                    .is_some_and(|h| info.pr.head.as_ref() != Some(h))
            {
                return Ok(None);
            }
            // A title alone needs a recent creation. A bare URL, or one whose
            // branch matches too, can precede other work in the same command,
            // such as waiting for checks.
            (
                info,
                if title.is_some() && head.is_none() {
                    30_000
                } else {
                    10 * 60 * 1000
                },
            )
        }
        PrCandidate::Branch {
            cwd: dir,
            repo,
            head,
        } => {
            let Some(info) = by_branch(dir.as_deref(), repo.as_deref(), head, cwd)? else {
                return Ok(None);
            };
            // A reused branch allows only clock skew and brief hook latency.
            (info, 5_000)
        }
    };
    if info
        .created_ms
        .is_none_or(|ms| ms.abs_diff(reported_ms) > grace)
    {
        return Ok(None);
    }
    let login = read_login(gh, BG_LIMIT)?;
    Ok(info
        .author
        .is_some_and(|a| a.eq_ignore_ascii_case(&login))
        .then_some(info.pr))
}

fn by_branch(
    dir: Option<&Path>,
    repo: Option<&str>,
    head: &str,
    cwd: &Path,
) -> Result<Option<super::PrInspection>, String> {
    if head.is_empty()
        || head.starts_with('-')
        || !head
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-/".contains(&b))
    {
        return Ok(None);
    }
    // A failed cd can skip the create even with an explicit --repo.
    if dir.is_some_and(|dir| !dir.is_dir()) {
        return Ok(None);
    }
    let Some(repo) = repo
        .map(str::to_owned)
        .or_else(|| origin_github_repo(dir.unwrap_or(cwd)))
    else {
        return Ok(None);
    };
    let Some((owner, name)) = repo.split_once('/') else {
        return Ok(None);
    };
    let slug = |s: &str| {
        !s.is_empty()
            && !s.starts_with('-')
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    if !slug(owner) || !slug(name) {
        return Ok(None);
    }
    let gh = OsStr::new("gh");
    let raw = run(
        &std::env::temp_dir(),
        gh,
        &[
            "pr",
            "view",
            head,
            "--repo",
            &repo,
            "--json",
            INSPECT_FIELDS,
        ],
        Instant::now() + BG_LIMIT,
        BG_LIMIT,
    )?;
    let info = inspection(&raw)?;
    Ok(
        (info.pr.repo.eq_ignore_ascii_case(&repo) && info.pr.head.as_deref() == Some(head))
            .then_some(info),
    )
}

type Seen = std::collections::HashSet<(termada_proto::TurnId, i64, PrCandidate)>;

/// Read only active turns and a short tail for commands flushed at turn end.
/// Match the exact turn even when two panes share a transcript.
pub(super) fn recorded(
    model: &termada_proto::Model,
    chats: &crate::chat::Chats,
    seen: Seen,
) -> (Seen, Vec<super::PrVerify>) {
    use crate::chat::lock;
    let mut next = Seen::new();
    let mut work = Vec::new();
    let now = termada_proto::now_ms();
    for turn in model.turns.values() {
        if turn
            .ended_ms
            .is_some_and(|end| now.saturating_sub(end) > 15_000)
        {
            continue;
        }
        let (Some(id), Some(session)) = (
            turn.agent_turn_id.as_ref(),
            model.sessions.get(&turn.session),
        ) else {
            continue;
        };
        let (Some(path), Some(kind)) = (
            session.agent_session_path.as_ref(),
            session
                .agent
                .as_deref()
                .and_then(termada_agents::chat::Kind::of),
        ) else {
            continue;
        };
        if !model.panes.get(&session.pane).is_some_and(|pane| {
            pane.session == session.id
                && matches!(pane.status, termada_proto::PaneStatus::Running { .. })
        }) || !path.is_file()
        {
            continue;
        }
        let entry = lock(&chats.seen).entry(path, kind);
        let mut read = lock(&entry);
        read.catch_up(path);
        for result in read.reader.creates().iter().filter(|r| &r.turn_id == id) {
            let key = (turn.id, result.completed_at_ms, result.candidate.clone());
            let handled = seen.contains(&key);
            if !next.insert(key) || handled {
                continue;
            }
            work.push(super::PrVerify::Created {
                pane: session.pane,
                candidate: result.candidate.clone(),
                reported_ms: result.completed_at_ms,
            });
        }
    }
    (next, work)
}
