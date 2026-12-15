//! Fallback for panes that report completed commands but bypass the gh shim.
//! Only literal arguments are evidence. Never run the reported command.
use std::ffi::OsStr;
use std::path::Path;
use std::time::Instant;

use termada_proto::TrackedPr;

use super::{BG_LIMIT, INSPECT_FIELDS, gh_login, inspection, origin_github_repo, run};

/// Verify a candidate off the daemon loop. A completed tool call can still
/// represent a failed creation, so require independent evidence from GitHub.
pub(super) fn verify(
    candidate: &termada_proto::PrCandidate,
    cwd: &Path,
    reported_ms: i64,
) -> Result<Option<TrackedPr>, &'static str> {
    let head = &candidate.head;
    if head.is_empty()
        || head.starts_with('-')
        || !head
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-/".contains(&b))
    {
        return Ok(None);
    }
    if !crate::panes::settings().terminal.track_cli_prs {
        return Ok(None);
    }
    // A failed cd can skip the create even with an explicit --repo.
    if candidate.cwd.as_ref().is_some_and(|dir| !dir.is_dir()) {
        return Ok(None);
    }
    let Some(repo) = candidate
        .repo
        .clone()
        .or_else(|| origin_github_repo(candidate.cwd.as_deref().unwrap_or(cwd)))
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
    let raw = super::lookup(|| {
        run(
            &std::env::temp_dir(),
            gh,
            &[
                "pr",
                "view",
                &candidate.head,
                "--repo",
                &repo,
                "--json",
                INSPECT_FIELDS,
            ],
            Instant::now() + BG_LIMIT,
            BG_LIMIT,
        )
    })?;
    let info = inspection(&raw).map_err(|_| "invalid pull request metadata")?;
    // Branch names can match an existing PR. Allow only clock skew and
    // brief hook latency, measured at report time, before the lookup queued.
    if !info.pr.repo.eq_ignore_ascii_case(&repo)
        || info.pr.head.as_deref() != Some(&candidate.head)
        || info
            .created_ms
            .is_none_or(|ms| ms.abs_diff(reported_ms) > 5_000)
    {
        return Ok(None);
    }
    let login = gh_login(gh, BG_LIMIT).ok_or("GitHub login unavailable")?;
    Ok(info
        .author
        .is_some_and(|a| a.eq_ignore_ascii_case(&login))
        .then_some(info.pr))
}
