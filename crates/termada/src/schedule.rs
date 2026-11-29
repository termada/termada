//! `termada schedule …` and the schedule tool: prompts the daemon gives
//! later, once or again and again, as the agent that set them.

use anyhow::anyhow;
use clap::{Args, Subcommand};
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp, Zoned, civil};
use serde::Deserialize;
use termada_core::Paths;
use termada_proto::{Command, Model, PaneId, Schedule, Scheduled};

use crate::client::{Client, print_json};

/// `termada schedule …`.
#[derive(Debug, Subcommand)]
pub enum ScheduleCmd {
    /// The schedules, the next to run first.
    List {
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Give a prompt later: to an agent, or to a new agent it starts.
    Add(Asked),
    /// Drop a schedule.
    Remove {
        /// Its name.
        name: String,
    },
}

/// A schedule as asked for, by the tool or the command line.
#[derive(Debug, Args, Deserialize)]
pub struct Asked {
    /// Its name: a letter, then up to 39 letters, digits, -, _ or single
    /// spaces. A schedule of the same name is replaced.
    pub name: String,
    /// The prompt.
    pub prompt: String,
    /// When it first runs: a time here, such as 09:00 or 2026-12-01 09:00,
    /// or one with its offset.
    #[arg(long)]
    #[serde(default)]
    pub at: Option<String>,
    /// How long from now it first runs, such as 20m or 2h.
    #[arg(long = "in", value_name = "SPAN")]
    #[serde(default, rename = "in")]
    pub after: Option<String>,
    /// Run again this long after each run, such as 1h or 1d.
    #[arg(long, value_name = "SPAN")]
    #[serde(default)]
    pub every: Option<String>,
    /// The agent the prompt goes to, by name; the agent that set it
    /// otherwise.
    #[arg(long)]
    #[serde(default)]
    pub agent: Option<String>,
    /// Start an agent of this kind, such as codex, with the prompt as its
    /// task, instead.
    #[arg(long, conflicts_with = "agent")]
    #[serde(default)]
    pub start: Option<String>,
    /// With start: the folder it works in.
    #[arg(long, requires = "start")]
    #[serde(default)]
    pub folder: Option<String>,
    /// With start: work in a new git worktree of the folder's repository.
    #[arg(long, requires = "start")]
    #[serde(default)]
    pub worktree: bool,
}

/// Runs a `schedule` command.
pub fn run(cmd: ScheduleCmd) -> anyhow::Result<()> {
    let paths = Paths::resolve()?;
    let mut client = Client::connect(&paths)?;
    match cmd {
        ScheduleCmd::List { json } => {
            let model = client.model()?;
            if json {
                return print_json(&next_first(&model));
            }
            let lines = listed(&model);
            if lines.is_empty() {
                println!("no schedules");
            }
            lines.iter().for_each(|l| println!("{l}"));
            Ok(())
        }
        ScheduleCmd::Add(asked) => {
            let by = crate::agent::own_pane(&paths);
            println!("{}", set(&mut client, by, None, asked)?);
            Ok(())
        }
        ScheduleCmd::Remove { name } => {
            println!("{}", remove(&mut client, name)?);
            Ok(())
        }
    }
}

/// Keeps the schedule `asked` describes, set by the agent in `by`, working
/// on `machine` when given; says what it does.
pub(crate) fn set(
    client: &mut Client,
    by: Option<PaneId>,
    machine: Option<String>,
    asked: Asked,
) -> anyhow::Result<String> {
    if client.server_minor() < termada_proto::LEAD_MINOR {
        return Err(anyhow!(
            "this Termada is too old to keep schedules; update it"
        ));
    }
    let now = Zoned::now();
    let next = match (&asked.at, &asked.after, &asked.every) {
        (Some(at), _, _) => at_time(at, &now)?,
        (None, Some(span), _) | (None, None, Some(span)) => now.checked_add(span_of(span)?)?,
        (None, None, None) => return Err(anyhow!("say when it runs: at, in, or every")),
    };
    if next.timestamp() <= now.timestamp() {
        return Err(anyhow!("{} has passed", stamp(&next)));
    }
    let does = match asked.start {
        Some(agent) => Scheduled::Start {
            agent,
            folder: asked.folder,
            worktree: asked.worktree,
        },
        None if asked.agent.is_none() && by.is_none() => {
            return Err(anyhow!(
                "say which agent the prompt goes to, or which kind to start; outside an agent's \
                 pane there is no agent to give it to"
            ));
        }
        None => Scheduled::Message { to: asked.agent },
    };
    let schedule = Schedule {
        name: asked.name,
        by,
        does,
        prompt: asked.prompt,
        machine,
        every: asked.every,
        next_ms: next.timestamp().as_millisecond(),
    };
    let said = describe(&client.model()?, &schedule);
    client.command(Command::ScheduleSet { schedule })?;
    Ok(format!("Scheduled {said}."))
}

/// Drops the schedule called `name`.
pub(crate) fn remove(client: &mut Client, name: String) -> anyhow::Result<String> {
    client.command(Command::ScheduleDelete { name: name.clone() })?;
    Ok(format!("Dropped the schedule {name:?}."))
}

/// Each schedule in `model`, one line each, the next to run first.
pub(crate) fn listed(model: &Model) -> Vec<String> {
    next_first(model)
        .into_iter()
        .map(|s| describe(model, s))
        .collect()
}

fn next_first(model: &Model) -> Vec<&Schedule> {
    let mut all: Vec<&Schedule> = model.schedules.values().collect();
    all.sort_by_key(|s| (s.next_ms, s.name.clone()));
    all
}

/// One line on what `s` does and when.
fn describe(model: &Model, s: &Schedule) -> String {
    let by = s.by.map(|pane| crate::agent::name_of(model, pane));
    let what = match &s.does {
        Scheduled::Message { to: Some(to) } => format!("prompts {to}"),
        Scheduled::Message { to: None } => format!(
            "prompts {}",
            by.clone()
                .unwrap_or_else(|| "the agent that set it".to_owned())
        ),
        Scheduled::Start {
            agent,
            folder,
            worktree,
        } => format!(
            "starts {agent}{}{}",
            folder
                .as_deref()
                .map(|f| format!(" in {f}"))
                .unwrap_or_default(),
            if *worktree { " in a new worktree" } else { "" }
        ),
    };
    let when = Timestamp::from_millisecond(s.next_ms)
        .map(|t| stamp(&t.to_zoned(TimeZone::system())))
        .unwrap_or_else(|_| s.next_ms.to_string());
    let mut line = format!("{:?} {what}", s.name);
    if let Some(m) = &s.machine {
        line.push_str(&format!(" on {m}"));
    }
    line.push_str(&format!(", next at {when}"));
    if let Some(every) = &s.every {
        line.push_str(&format!(", then every {every}"));
    }
    if let Some(by) = by {
        line.push_str(&format!(", set by {by}"));
    }
    line.push_str(&format!(": {}", crate::mcp::one_line(&s.prompt)));
    line
}

fn span_of(text: &str) -> anyhow::Result<Span> {
    text.parse()
        .map_err(|e| anyhow!("{text:?} is not a length of time, such as 20m, 2h or 1d: {e}"))
}

/// The time `text` names, after `now`: a time of day is its next one.
fn at_time(text: &str, now: &Zoned) -> anyhow::Result<Zoned> {
    if let Ok(t) = text.parse::<Timestamp>() {
        return Ok(t.to_zoned(TimeZone::system()));
    }
    if let Ok(dt) = text.parse::<civil::DateTime>() {
        return Ok(dt.to_zoned(TimeZone::system())?);
    }
    if let Ok(time) = text.parse::<civil::Time>() {
        let today = now.date().to_datetime(time).to_zoned(TimeZone::system())?;
        return Ok(match today.timestamp() > now.timestamp() {
            true => today,
            false => today.checked_add(Span::new().days(1))?,
        });
    }
    Err(anyhow!(
        "{text:?} is not a time, such as 09:00 or 2026-12-01 09:00"
    ))
}

fn stamp(z: &Zoned) -> String {
    z.strftime("%Y-%m-%d %H:%M").to_string()
}
