//! A pull request's GitHub Actions run, read and rerun through `gh` when a
//! window asks.

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read};
use std::time::{Duration, Instant};

use serde::Deserialize;
use termada_proto::{
    PrCheckState as State,
    checks::{Job, LogRequest, Run, Step, Target},
};

const LIMIT: Duration = Duration::from_secs(20);
/// How much of a step's log a window is sent.
const LOG_TAIL: usize = 8 * 1024;
/// The longest log line kept; the rest of it is skipped.
const LINE_MOST: usize = 64 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Workflow {
    database_id: u64,
    status: String,
    jobs: Vec<JobView>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JobView {
    database_id: u64,
    name: String,
    status: String,
    conclusion: String,
    steps: Vec<StepView>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StepView {
    number: u32,
    name: String,
    status: String,
    conclusion: String,
    started_at: Option<String>,
    completed_at: Option<String>,
}

fn state(status: &str, conclusion: &str) -> State {
    if status != "completed" {
        return State::Pending;
    }
    match conclusion {
        "success" | "neutral" => State::Passed,
        "skipped" | "cancelled" => State::Skipped,
        _ => State::Failed,
    }
}

fn time(raw: &str) -> Option<i64> {
    raw.parse::<jiff::Timestamp>()
        .ok()
        .map(|t| t.as_millisecond())
        .filter(|&t| t > 0)
}

/// Reruns the failed jobs of `target`'s run, unless the pull request has
/// moved on from it.
pub(crate) fn rerun(target: &Target) -> Result<String, String> {
    let repo = target.repository().ok_or("invalid GitHub Actions check")?;
    let gh = OsStr::new("gh");
    let pr = super::refresh_by_url(&target.url, gh, LIMIT)?;
    if pr.url != target.url
        || !pr.checks.iter().any(|c| {
            c.state == State::Failed
                && c.url
                    .as_deref()
                    .and_then(|link| Target::from_link(&pr.url, link))
                    .is_some_and(|t| t.run == target.run)
        })
    {
        return Err("no failed check for this run on the PR anymore; refresh the PR".into());
    }
    super::run(
        &std::env::temp_dir(),
        gh,
        &[
            "run",
            "rerun",
            &target.run.to_string(),
            "--repo",
            &repo,
            "--failed",
        ],
        Instant::now() + LIMIT,
        LIMIT,
    )?;
    Ok("rerunning the failed jobs".into())
}

/// Reads `target`'s run, with the log `request` names.
pub(crate) fn read(target: &Target, request: LogRequest) -> Result<Run, String> {
    let repo = target.repository().ok_or("invalid GitHub Actions check")?;
    if matches!(request, LogRequest::Step((0, _) | (_, 0))) {
        return Err("invalid job or step number".into());
    }
    let deadline = Instant::now() + LIMIT;
    let raw = super::run(
        &std::env::temp_dir(),
        OsStr::new("gh"),
        &[
            "run",
            "view",
            &target.run.to_string(),
            "--repo",
            &repo,
            "--json",
            "databaseId,status,jobs",
        ],
        deadline,
        LIMIT,
    )?;
    let view: Workflow = super::parse(&raw)?;
    if view.database_id != target.run || !view.jobs.iter().any(|job| job.database_id == target.job)
    {
        return Err("this check has changed; go back and refresh the PR".into());
    }
    let jobs: Vec<_> = view
        .jobs
        .into_iter()
        .map(|job| Job {
            id: job.database_id,
            name: clean(&job.name),
            state: state(&job.status, &job.conclusion),
            steps: job
                .steps
                .into_iter()
                .map(|s| Step {
                    name: clean(&s.name),
                    number: s.number,
                    state: state(&s.status, &s.conclusion),
                    start_ms: s.started_at.as_deref().and_then(time),
                    end_ms: s.completed_at.as_deref().and_then(time),
                })
                .collect(),
        })
        .collect();
    let focus = match request {
        LogRequest::Step(id) => Some(id),
        LogRequest::StatusOnly => None,
        LogRequest::FirstFailure => jobs
            .iter()
            .flat_map(|j| j.steps.iter().map(move |s| (j, s)))
            .min_by_key(|(j, s)| {
                (
                    s.state != State::Failed,
                    j.id != target.job,
                    s.state != State::Pending,
                    s.start_ms.is_none(),
                )
            })
            .map(|(j, s)| (j.id, s.number)),
    };
    let log = focus
        .and_then(|(id, num)| {
            let job = jobs.iter().find(|j| j.id == id)?;
            let step = job.steps.iter().find(|s| s.number == num)?;
            if job.state == State::Pending
                || (request == LogRequest::FirstFailure && step.state != State::Failed)
            {
                return None;
            }
            Some((id, step))
        })
        .map(|(id, step)| {
            let start = step
                .start_ms
                .ok_or("GitHub gave no start time for this step")?;
            let end = step.end_ms.ok_or("GitHub gave no end time for this step")?;
            let path = format!("repos/{repo}/actions/jobs/{id}/logs");
            let log = super::run_with(
                &std::env::temp_dir(),
                OsStr::new("gh"),
                &["api", "--allow-escape-sequences", &path],
                deadline,
                LIMIT,
                |pipe| std::thread::spawn(move || tail(pipe, start, end)),
            )?;
            if log.is_empty() {
                return Err("this step has no log".into());
            }
            Ok(log)
        });
    Ok(Run {
        focus,
        active: view.status != "completed",
        jobs,
        log,
    })
}

/// The last [`LOG_TAIL`] bytes logged between `start` and `end`. A job has one
/// log for all its steps, and GitHub gives their times in whole seconds, so
/// the final second is included.
fn tail(pipe: impl Read, start: i64, end: i64) -> String {
    let mut reader = BufReader::new(pipe);
    let mut line = Vec::new();
    let mut out = String::new();
    loop {
        line.clear();
        let Ok(n) = reader
            .by_ref()
            .take(LINE_MOST as u64)
            .read_until(b'\n', &mut line)
        else {
            return String::new();
        };
        if n == 0 {
            break;
        }
        if !line.ends_with(b"\n") && n == LINE_MOST && reader.skip_until(b'\n').is_err() {
            return String::new();
        }
        let text = String::from_utf8_lossy(&line);
        if let Some((stamp, body)) = text.trim_start_matches('\u{feff}').split_once(' ')
            && let Some(ms) = time(stamp)
            && (start..end.saturating_add(1000)).contains(&ms)
        {
            out.push_str(&clean(body));
            out.push('\n');
            if out.len() > LOG_TAIL {
                out.drain(..out.ceil_char_boundary(out.len() - LOG_TAIL));
            }
        }
    }
    out
}

/// `text` without terminal sequences and control characters.
fn clean(text: &str) -> String {
    let mut chars = text.chars().peekable();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.next() {
                Some('[') => {
                    chars.find(|c| ('@'..='~').contains(c));
                }
                Some(']' | 'P' | '_' | '^') => {
                    while let Some(ch) = chars.next() {
                        if ch == '\x07' || (ch == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\t' => out.push(' '),
            c if !c.is_control() => out.push(c),
            _ => {}
        }
    }
    out
}
