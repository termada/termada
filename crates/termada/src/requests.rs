//! `termada request …`: list what agents are asking and answer it from the
//! command line. The answer goes the agent's own way: to its waiting hook,
//! or typed into its pane after a screen check.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use anyhow::anyhow;
use clap::{ArgGroup, Args, Subcommand};
use termada_core::Paths;
use termada_proto::{
    Answer, Command, Model, QuestionAnswer, ReplyBody, Request, RequestId, RequestStatus,
};

use crate::client::{Client, by_prefix, print_json};
use termada_proto::now_ms;

/// How long `answer` waits for a typed answer to be confirmed; above the
/// daemon's 5 s.
const CONFIRM_LIMIT: Duration = Duration::from_secs(7);

/// `termada request …`.
#[derive(Debug, Subcommand)]
pub enum RequestCmd {
    /// What agents are asking now, newest first.
    List {
        /// Also list requests resolved in the last day.
        #[arg(long)]
        all: bool,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// One request in full: its text, tool input, and choices.
    Show {
        /// The request's ID, or the start of it.
        id: String,
    },
    /// Answer a request; the first answer from anywhere wins.
    Answer {
        /// The request's ID, or the start of it.
        id: String,
        #[command(flatten)]
        decision: Decision,
    },
}

/// One decision, in one of three forms.
#[derive(Debug, Args)]
#[command(group(ArgGroup::new("decision").required(true).args(["allow", "deny", "choose", "text"])))]
pub struct Decision {
    /// Allow the tool, or approve the plan.
    #[arg(long)]
    pub(crate) allow: bool,
    /// Deny the tool, or send the plan back.
    #[arg(long)]
    pub(crate) deny: bool,
    /// What the agent should do instead, with --deny.
    #[arg(long, requires = "deny")]
    pub(crate) message: Option<String>,
    /// Choose an option: QUESTION=LABEL. Repeat to answer several
    /// questions, or to pick several options of one.
    #[arg(long, value_name = "QUESTION=LABEL")]
    pub(crate) choose: Vec<String>,
    /// Type an answer: QUESTION=TEXT, where the question takes one.
    #[arg(long, value_name = "QUESTION=TEXT")]
    pub(crate) text: Vec<String>,
}

/// Runs a `request` command.
pub fn run(cmd: RequestCmd) -> anyhow::Result<()> {
    let paths = Paths::resolve()?;
    let mut client = Client::connect(&paths)?;
    let model = client.model()?;
    match cmd {
        RequestCmd::List { all, json } => {
            let list = listed(&model, all);
            if json {
                return print_json(&list);
            }
            if list.is_empty() {
                println!("nothing is waiting");
            }
            let now = now_ms();
            for r in list {
                println!(
                    "{}  {}  {:?}  {}  {}  {}",
                    short(r.id),
                    place(&model, r),
                    r.kind,
                    r.title,
                    r.status,
                    termada_tui::navigator::age(now, r.opened_ms)
                );
            }
            Ok(())
        }
        RequestCmd::Show { id } => {
            let r = find(&model, &id)?;
            println!(
                "{}  {}  {:?}  {}",
                short(r.id),
                place(&model, r),
                r.kind,
                r.status
            );
            println!("{}", r.title);
            if let Some(body) = &r.body {
                println!("\n{body}");
            }
            if let (Some(tool), Some(input)) = (&r.tool, &r.tool_input) {
                println!("\n{tool}: {input}");
            }
            for q in &r.questions {
                let more = if q.multi_select { " (choose any)" } else { "" };
                println!("\n{} [{}]{more}", q.text, q.id);
                for (i, o) in q.options.iter().enumerate() {
                    match &o.description {
                        Some(d) => println!("  {}. {} — {d}", i + 1, o.label),
                        None => println!("  {}. {}", i + 1, o.label),
                    }
                }
                if q.free_text {
                    println!("  or type an answer with --text {}=…", q.id);
                }
            }
            Ok(())
        }
        RequestCmd::Answer { id, decision } => {
            let request = find(&model, &id)?.id;
            let status = answer(&mut client, request, decision, "cli", || {
                println!("typed; waiting for the agent");
            })?;
            println!("{status}");
            Ok(())
        }
    }
}

/// Requests, newest first: the open ones, or `all` from the last day.
pub(crate) fn listed(model: &Model, all: bool) -> Vec<&Request> {
    let mut list: Vec<&Request> = model
        .requests
        .values()
        .filter(|r| all || r.status.is_open())
        .collect();
    list.sort_by_key(|r| std::cmp::Reverse(r.opened_ms));
    list
}

/// Answers `request` from `surface` and waits until the agent takes the
/// answer; `typed` runs when the answer is typed and the wait begins.
pub(crate) fn answer(
    client: &mut Client,
    request: RequestId,
    decision: Decision,
    surface: &str,
    typed: impl FnOnce(),
) -> anyhow::Result<RequestStatus> {
    send(client, request, decision.answer()?, surface, typed)
}

/// [`answer`] with the answer made.
pub(crate) fn send(
    client: &mut Client,
    request: RequestId,
    answer: Answer,
    surface: &str,
    typed: impl FnOnce(),
) -> anyhow::Result<RequestStatus> {
    let reply = client.command(Command::RequestAnswer {
        request,
        answer,
        surface: surface.into(),
        device: Some(termada_config::host_name()),
    })?;
    let status = match reply {
        ReplyBody::Request {
            status: RequestStatus::Answering,
            ..
        } => {
            typed();
            confirmed(client, request)?
        }
        ReplyBody::Request { status, .. } => status,
        other => return Err(anyhow!("unexpected reply {other:?}")),
    };
    match status {
        RequestStatus::Answered => Ok(status),
        RequestStatus::Pending => Err(anyhow!(
            "the answer could not be typed; the request is waiting again"
        )),
        RequestStatus::Answering => Err(anyhow!("typed, but the agent has not taken it yet")),
        other => Err(anyhow!("the agent did not take the answer: {other}")),
    }
}

impl Decision {
    fn answer(self) -> anyhow::Result<Answer> {
        if self.allow {
            return Ok(Answer::Allow);
        }
        if self.deny {
            return Ok(Answer::Deny {
                message: self.message,
            });
        }
        let mut answers: BTreeMap<String, QuestionAnswer> = BTreeMap::new();
        for pair in &self.choose {
            let (id, label) = split(pair, "--choose")?;
            slot(&mut answers, id).chosen.push(label.into());
        }
        for pair in &self.text {
            let (id, text) = split(pair, "--text")?;
            slot(&mut answers, id).text = Some(text.into());
        }
        Ok(Answer::Answers(answers.into_values().collect()))
    }
}

/// The answer being built for question `id`.
fn slot<'a>(answers: &'a mut BTreeMap<String, QuestionAnswer>, id: &str) -> &'a mut QuestionAnswer {
    answers
        .entry(id.to_owned())
        .or_insert_with(|| QuestionAnswer {
            id: id.to_owned(),
            chosen: Vec::new(),
            text: None,
        })
}

fn split<'a>(pair: &'a str, flag: &str) -> anyhow::Result<(&'a str, &'a str)> {
    pair.split_once('=')
        .filter(|(id, _)| !id.is_empty())
        .ok_or_else(|| anyhow!("{flag} takes QUESTION=VALUE, got {pair:?}"))
}

/// The request whose ID is `text` or starts with it.
pub(crate) fn find<'m>(model: &'m Model, text: &str) -> anyhow::Result<&'m Request> {
    by_prefix(
        model.requests.values().map(|r| (r.id.to_string(), r)),
        text,
        "request",
        "termada request list --all",
    )
}

/// The ID's first twelve characters: its prefix and eight more.
fn short(id: RequestId) -> String {
    id.to_string().chars().take(12).collect()
}

/// `workspace › pane` for a request's pane.
fn place(model: &Model, r: &Request) -> String {
    let ws = model
        .workspace_of(r.pane)
        .and_then(|w| model.workspaces.get(&w))
        .map_or("?", |w| w.label.as_str());
    let pane = model
        .panes
        .get(&r.pane)
        .and_then(|p| p.label.clone())
        .or_else(|| r.agent.clone())
        .unwrap_or_else(|| "pane".into());
    format!("{ws} › {pane}")
}

/// Waits for a typed answer to leave `Answering` and returns where it ended.
fn confirmed(client: &mut Client, request: RequestId) -> anyhow::Result<RequestStatus> {
    let start = Instant::now();
    loop {
        let status = client
            .model()?
            .requests
            .get(&request)
            .map(|r| r.status)
            .ok_or_else(|| anyhow!("the request disappeared"))?;
        if status != RequestStatus::Answering || start.elapsed() > CONFIRM_LIMIT {
            return Ok(status);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
