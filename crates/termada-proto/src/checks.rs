//! A pull request's GitHub Actions run, as PR Preview shows it. Nothing
//! here is stored.
use crate::{PrCheckState, TrackedPr};
use serde::{Deserialize, Serialize};

/// A check of a pull request: one job of a GitHub Actions run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    /// The pull request's canonical URL.
    pub url: String,
    /// The run's ID.
    pub run: u64,
    /// The job's ID.
    pub job: u64,
}

/// The `owner/name` of `url`, when it is a pull request's canonical URL and
/// safe to pass to `gh`.
fn canonical_repo(url: &str) -> Option<String> {
    let pr = TrackedPr::from_url(url, 0)?;
    if pr.url != url
        || pr
            .repo
            .split('/')
            .any(|s| matches!(s, "." | "..") || s.starts_with('-'))
    {
        return None;
    }
    Some(pr.repo)
}

impl Target {
    /// The `owner/name` to ask `gh` about. `None` when the target, which may
    /// come from another machine, is not a valid one.
    pub fn repository(&self) -> Option<String> {
        if self.run == 0 || self.job == 0 {
            return None;
        }
        canonical_repo(&self.url)
    }

    /// The target a check's `link` names, when it is a GitHub Actions job in
    /// the repository of the pull request at `url`.
    pub fn from_link(url: &str, link: &str) -> Option<Self> {
        let repo = canonical_repo(url)?;
        let path = link.strip_prefix(&format!("https://github.com/{repo}/actions/runs/"))?;
        let (run, job) = path.split_once("/job/")?;
        let number = |s: &str| {
            s.parse::<u64>()
                .ok()
                .filter(|&n| n > 0 && n.to_string() == s)
        };
        Some(Self {
            url: url.into(),
            run: number(run)?,
            job: number(job)?,
        })
    }
}

/// Job ID and step number, stable as new jobs start.
pub type StepId = (u64, u32);

/// Which step's log to bring with a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LogRequest {
    /// The first step that failed.
    FirstFailure,
    /// This one.
    Step(StepId),
    /// None: the window has the log it shows.
    StatusOnly,
}

/// A run, its jobs and one step's log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    /// Whether it is still going.
    pub active: bool,
    /// The step the answer is about.
    pub focus: Option<StepId>,
    pub jobs: Vec<Job>,
    /// The end of that step's log, or why it cannot be read.
    pub log: Option<Result<String, String>>,
}

/// A job of a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub id: u64,
    pub name: String,
    pub state: PrCheckState,
    pub steps: Vec<Step>,
}

/// A step of a job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub number: u32,
    pub name: String,
    pub state: PrCheckState,
    pub start_ms: Option<i64>,
    pub end_ms: Option<i64>,
}
