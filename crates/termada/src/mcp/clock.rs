//! The daemon's clock for agents: it runs each schedule when it is due, as
//! the agent that set it, and tells each agent watching its pull request
//! what changed there.

use termada_proto::{PrCheckState, PullRequest, Query, QueryReply, Schedule, Scheduled};

use super::*;

/// How often the clock looks for due schedules.
const TICK: Duration = Duration::from_secs(15);

/// How often a watched pull request is read again.
const PR_EVERY: Duration = Duration::from_secs(60);

/// Starts the clock on a thread of its own.
pub(crate) fn start(paths: Paths) {
    let spawned = std::thread::Builder::new()
        .name("termada-clock".into())
        .spawn(move || run(&paths));
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "schedules and pull request watches cannot run: no thread");
    }
}

fn run(paths: &Paths) {
    let mut seen: HashMap<PaneId, Seen> = HashMap::new();
    let mut read_prs: Option<Instant> = None;
    loop {
        std::thread::sleep(TICK);
        let Some(mut client) = crate::client::running_daemon(paths, "termada-clock") else {
            continue;
        };
        let Ok(model) = client.model() else {
            continue;
        };
        let now = now_ms();
        for schedule in model.schedules.values().filter(|s| s.next_ms <= now) {
            due(paths, &mut client, &model, schedule, now);
        }
        if read_prs.is_none_or(|at| at.elapsed() >= PR_EVERY) {
            watch_prs(&mut client, &model, &mut seen);
            read_prs = Some(Instant::now());
        }
    }
}

/// Runs `schedule`, after recording its next run, so a run that fails or
/// never returns is not run again at once.
fn due(paths: &Paths, client: &mut Client, model: &Model, schedule: &Schedule, now: i64) {
    let name = schedule.name.clone();
    let by = schedule.by.filter(|pane| model.panes.contains_key(pane));
    if by.is_none() && schedule.does == (Scheduled::Message { to: None }) {
        tracing::warn!(schedule = %name, "schedule dropped: the agent it reminds is gone");
        if let Err(e) = client.command(Command::ScheduleDelete { name }) {
            tracing::warn!(error = %e, "schedule not dropped");
        }
        return;
    }
    let next_ms = schedule
        .every
        .as_deref()
        .and_then(|e| next(schedule.next_ms, e, now));
    if let Err(e) = client.command(Command::ScheduleRan {
        name: name.clone(),
        next_ms,
    }) {
        tracing::warn!(error = %e, schedule = %name, "schedule not run: its run was not recorded");
        return;
    }
    if let Err(e) = run_one(paths, client, model, schedule, by) {
        tracing::warn!(error = %format!("{e:#}"), schedule = %name, "schedule failed");
        if let Some(by) = by {
            tell(
                client,
                by,
                format!("[Termada: your schedule \"{name}\" failed.] {e:#}"),
            );
        }
    }
}

/// When a schedule that ran at `last_ms` and repeats `every` runs next:
/// its first time after `now`, so runs missed while the daemon was down
/// run once, not once each.
fn next(last_ms: i64, every: &str, now: i64) -> Option<i64> {
    let span: jiff::Span = every.parse().ok()?;
    let mut at = jiff::Timestamp::from_millisecond(last_ms)
        .ok()?
        .to_zoned(jiff::tz::TimeZone::system());
    loop {
        at = at.checked_add(span).ok()?;
        if at.timestamp().as_millisecond() > now {
            return Some(at.timestamp().as_millisecond());
        }
    }
}

/// Does what `schedule` does, as the agent in `by` when it is still there.
fn run_one(
    paths: &Paths,
    client: &mut Client,
    model: &Model,
    schedule: &Schedule,
    by: Option<PaneId>,
) -> anyhow::Result<()> {
    let mut arguments = serde_json::Map::new();
    if let Some(m) = &schedule.machine {
        arguments.insert("machine".into(), json!(m));
    }
    let tool = match &schedule.does {
        Scheduled::Message { to: None } => {
            let by = by.ok_or_else(|| anyhow!("the agent it reminds is gone"))?;
            tell(
                client,
                by,
                format!(
                    "[Termada: your schedule \"{}\" is due.] {}",
                    schedule.name, schedule.prompt
                ),
            );
            return Ok(());
        }
        Scheduled::Message { to: Some(to) } => {
            arguments.insert("agent".into(), json!(to));
            arguments.insert("message".into(), json!(schedule.prompt));
            "send_message"
        }
        Scheduled::Start {
            agent,
            folder,
            worktree,
        } => {
            arguments.insert("agent".into(), json!(agent));
            arguments.insert("name".into(), json!(free_name(model, &schedule.name)));
            arguments.insert("prompt".into(), json!(schedule.prompt));
            arguments.insert("worktree".into(), json!(worktree));
            if let Some(folder) = folder {
                arguments.insert("folder".into(), json!(folder));
            }
            "start_agent"
        }
    };
    let call = Call {
        name: tool.to_owned(),
        arguments,
        meta: None,
    };
    let said = call_tool(&call, &(paths.daemon_sock(), by), &mut Kept::default())?;
    tracing::info!(schedule = %schedule.name, said = %said, "schedule ran");
    Ok(())
}

/// `name`, or the first of `name 2` to `name 9` no pane has, so a
/// schedule that starts an agent again does not collide with the last one.
fn free_name(model: &Model, name: &str) -> String {
    let taken = |n: &str| model.panes.values().any(|p| p.label.as_deref() == Some(n));
    std::iter::once(name.to_owned())
        .chain((2..10).map(|i| format!("{name} {i}")))
        .find(|n| !taken(n) && n.chars().count() <= 40)
        .unwrap_or_else(|| name.to_owned())
}

fn tell(client: &mut Client, pane: PaneId, text: String) {
    if let Err(e) = agent::leads::send(client, pane, text) {
        tracing::warn!(error = %format!("{e:#}"), %pane, "agent not told");
    }
}

/// What a watching agent was last told of its pull request.
#[derive(Clone, PartialEq)]
struct Seen {
    state: String,
    /// How its finished checks came out, once none is still running.
    checks: Option<String>,
    review: Option<String>,
    /// When its newest comment was written.
    newest_ms: i64,
}

impl Seen {
    fn of(pr: &PullRequest) -> Self {
        Self {
            state: pr.state.clone(),
            checks: checks(pr),
            review: pr.review.clone(),
            newest_ms: pr.comments.iter().map(|c| c.at_ms).max().unwrap_or(0),
        }
    }
}

/// How `pr`'s checks came out, once none is still running: "passed", or
/// the ones that failed.
fn checks(pr: &PullRequest) -> Option<String> {
    if pr.checks.is_empty() || pr.checks.iter().any(|c| c.state == PrCheckState::Pending) {
        return None;
    }
    let failed: Vec<&str> = pr
        .checks
        .iter()
        .filter(|c| c.state == PrCheckState::Failed)
        .map(|c| c.name.as_str())
        .collect();
    Some(match failed.as_slice() {
        [] => "passed".to_owned(),
        _ => format!("failed: {}", failed.join(", ")),
    })
}

/// Reads the pull request of each watching pane and tells its agent what
/// changed since the last read; the first read only notes where it stands.
fn watch_prs(client: &mut Client, model: &Model, seen: &mut HashMap<PaneId, Seen>) {
    let watching: Vec<PaneId> = model
        .panes
        .values()
        .filter(|p| p.watches_pr && model.session_in(p.id).is_some())
        .map(|p| p.id)
        .collect();
    seen.retain(|pane, _| watching.contains(pane));
    for pane in watching {
        let pr = match client.query(Query::PullRequest { pane }) {
            Ok(QueryReply::PullRequest(reply)) => reply.pr,
            Ok(_) => None,
            Err(e) => {
                tracing::warn!(error = %e, %pane, "pull request not read");
                None
            }
        };
        let Some(pr) = pr else {
            continue;
        };
        let now = Seen::of(&pr);
        let Some(before) = seen.insert(pane, now.clone()) else {
            continue;
        };
        if let Some(text) = news(&pr, &before, &now) {
            tell(client, pane, text);
        }
        if pr.state != "OPEN" {
            seen.remove(&pane);
            if let Err(e) = client.command(Command::PaneWatchPr { pane, watch: false }) {
                tracing::warn!(error = %e, %pane, "pull request watch not ended");
            }
        }
    }
}

/// What changed on `pr` between `before` and `now`, as a message.
fn news(pr: &PullRequest, before: &Seen, now: &Seen) -> Option<String> {
    let mut said = Vec::new();
    let mut then = Vec::new();
    if now.state != before.state {
        said.push(match now.state.as_str() {
            "MERGED" => "it was merged".to_owned(),
            "CLOSED" => "it was closed".to_owned(),
            other => format!("it is {}", other.to_lowercase()),
        });
    }
    if now.checks != before.checks
        && let Some(checks) = &now.checks
    {
        said.push(format!("its checks {checks}"));
        if checks != "passed" {
            then.push(format!("gh pr checks {} shows the checks", pr.number));
        }
    }
    if now.review != before.review
        && let Some(review) = &now.review
    {
        said.push(format!(
            "its review is {}",
            review.to_lowercase().replace('_', " ")
        ));
    }
    let new: Vec<_> = pr
        .comments
        .iter()
        .filter(|c| c.at_ms > before.newest_ms)
        .collect();
    if let Some(last) = new.last() {
        let first = last
            .body
            .lines()
            .next()
            .unwrap_or_default()
            .trim_end_matches('.');
        said.push(match new.len() {
            1 => format!("{} commented: {first}", last.author),
            n => format!("{n} new comments, the newest from {}: {first}", last.author),
        });
        then.push(format!(
            "gh pr view {} --comments shows the comments",
            pr.number
        ));
    }
    if said.is_empty() {
        return None;
    }
    if now.state != "OPEN" {
        then.push("Termada stopped watching it".to_owned());
    }
    let then = match then.is_empty() {
        true => String::new(),
        false => format!(" {}.", then.join("; ")),
    };
    Some(format!(
        "[Termada: pull request #{} \"{}\": {}.]{then}",
        pr.number,
        pr.title,
        said.join("; ")
    ))
}
