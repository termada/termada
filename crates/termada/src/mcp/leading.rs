//! The tools a lead uses on its workers: stop one, answer what it asks,
//! see what it changed, and wait for whichever is next.

use std::collections::BTreeMap;

use termada_proto::{Answer, AnswerBy, QuestionAnswer, Request, RequestKind};

use super::reading::one_line;
use super::*;

/// How long `stop_agent` waits for an interrupted worker to stop working.
const STOP_WAIT: Duration = Duration::from_secs(5);

/// How many lines of a diff `read_agent` shows.
const DIFF_LINES: usize = 400;

/// Who the caller is to the machine whose model the tools read: its pane
/// here, or itself as another machine knows it.
#[derive(Clone, Copy)]
pub(super) struct Caller<'a> {
    pub(super) pane: Option<PaneId>,
    pub(super) far: Option<&'a FarSender>,
}

impl Caller<'_> {
    fn leads(&self, model: &Model, pane: PaneId) -> bool {
        agent::leads::leads(model, pane, self.pane, self.far)
    }

    /// Fails unless the caller started the worker in `pane`.
    fn must_lead(&self, model: &Model, pane: PaneId) -> anyhow::Result<()> {
        if self.leads(model, pane) {
            return Ok(());
        }
        Err(anyhow!(
            "{} is not one of your workers: you can only do this to an agent you started with \
             start_agent",
            agent::name_of(model, pane)
        ))
    }
}

/// `detach_agent`'s arguments.
#[derive(Debug, Deserialize)]
pub(super) struct DetachArgs {
    #[serde(default)]
    agent: Option<String>,
}

/// Detaches a worker from its lead without interrupting or closing it.
/// Callable by the worker's lead, or by the worker itself (when `agent` is
/// omitted or names its own pane).
pub(super) fn detach(
    client: &mut Client,
    model: &Model,
    caller: Caller,
    args: DetachArgs,
) -> anyhow::Result<String> {
    let pane = match args.agent {
        Some(a) => agent::resolve(model, &a)?,
        None => caller
            .pane
            .ok_or_else(|| anyhow!("name the worker to detach"))?,
    };
    let is_self = caller.pane == Some(pane);
    if !is_self {
        caller.must_lead(model, pane)?;
    }
    let name = agent::name_of(model, pane);
    if model.panes.get(&pane).is_none_or(|p| p.lead.is_none()) {
        return Ok(if is_self {
            "You have no lead to detach from.".to_owned()
        } else {
            format!("{name} has no lead to detach from.")
        });
    }
    agent::leads::clear(client, pane)?;
    Ok(if is_self {
        "Detached from your lead; your turns and requests will no longer notify it.".to_owned()
    } else {
        format!(
            "Detached {name} from its lead; it keeps running as a standalone thread and will \
             no longer notify you."
        )
    })
}

/// `stop_agent`'s arguments.
#[derive(Debug, Deserialize)]
pub(super) struct StopArgs {
    agent: String,
    #[serde(default)]
    close: bool,
    #[serde(default)]
    remove_worktree: bool,
}

/// Interrupts a worker's turn, or ends it and closes its pane.
pub(super) fn stop(
    client: &mut Client,
    model: &Model,
    caller: Caller,
    args: StopArgs,
) -> anyhow::Result<String> {
    let pane = agent::resolve(model, &args.agent)?;
    caller.must_lead(model, pane)?;
    let name = agent::name_of(model, pane);
    if args.remove_worktree {
        return remove_worktree(client, model, pane, &name);
    }
    if args.close {
        client.command(Command::PaneClose { pane })?;
        return Ok(format!(
            "Closed {name}; its conversation is kept, as any closed pane's is."
        ));
    }
    let session = model
        .session_in(pane)
        .ok_or_else(|| anyhow!("{name} runs no agent"))?;
    if agent::status(session) != agent::Status::Working {
        return Err(anyhow!(
            "{name} is not working, so there is nothing to interrupt; close: true ends it"
        ));
    }
    let expect_session = Some(session.id);
    if client.server_minor() >= termada_proto::INTERRUPT_MINOR {
        client.command(Command::PaneInterrupt {
            pane,
            expect_session,
        })?;
    } else {
        script::send_keys(client, pane, &["Escape".to_owned()], expect_session)?;
    }
    let started = Instant::now();
    while started.elapsed() < STOP_WAIT {
        std::thread::sleep(agent::POLL);
        let now = client.model()?;
        if now
            .session_in(pane)
            .is_none_or(|s| agent::status(s) != agent::Status::Working)
        {
            return Ok(format!(
                "Interrupted {name}; it waits for your next message. send_message gives it one."
            ));
        }
    }
    Err(anyhow!(
        "{name} was sent Escape but still works after {} seconds; close: true ends it",
        STOP_WAIT.as_secs()
    ))
}

/// Starts or stops telling the agent in `agent`'s pane, the caller's own
/// by default, when the pull request of its folder's branch changes.
pub(super) fn watch_pr(
    client: &mut Client,
    model: &Model,
    caller: Caller,
    agent: Option<String>,
    stop: bool,
) -> anyhow::Result<String> {
    let pane = match agent {
        Some(a) => agent::resolve(model, &a)?,
        None => caller
            .pane
            .ok_or_else(|| anyhow!("name the agent whose pull request to watch"))?,
    };
    if caller.pane != Some(pane) {
        caller.must_lead(model, pane)?;
    }
    if client.server_minor() < termada_proto::LEAD_MINOR {
        return Err(anyhow!(
            "that machine's Termada is too old to watch pull requests; update it"
        ));
    }
    let who = match caller.pane == Some(pane) {
        true => "you".to_owned(),
        false => agent::name_of(model, pane),
    };
    if stop {
        client.command(Command::PaneWatchPr { pane, watch: false })?;
        return Ok(format!(
            "Termada no longer tells {who} of its pull request."
        ));
    }
    let termada_proto::QueryReply::PullRequest(reply) =
        client.query(termada_proto::Query::PullRequest { pane })?
    else {
        return Err(anyhow!(
            "the daemon answered a pull request query with something else"
        ));
    };
    let pr = reply.pr.ok_or_else(|| {
        anyhow!(
            "{}",
            reply
                .problem
                .unwrap_or_else(|| "its folder's branch has no pull request".to_owned())
        )
    })?;
    if pr.state != "OPEN" {
        return Err(anyhow!(
            "pull request #{} is {}",
            pr.number,
            pr.state.to_lowercase()
        ));
    }
    client.command(Command::PaneWatchPr { pane, watch: true })?;
    let failed = pr
        .checks
        .iter()
        .filter(|c| c.state == termada_proto::PrCheckState::Failed)
        .count();
    let pending = pr
        .checks
        .iter()
        .filter(|c| c.state == termada_proto::PrCheckState::Pending)
        .count();
    Ok(format!(
        "Watching pull request #{} \"{}\": checks {failed} failed and {pending} running of {}; \
         {} comments so far. Termada tells {who}, as a message, when its checks finish, it gets \
         a review or comment, or it is merged or closed, which ends the watch.",
        pr.number,
        pr.title,
        pr.checks.len(),
        pr.comments.len()
    ))
}

/// Ends the worker in `pane` and removes the worktree it works in, kept
/// to its own workspace, unless the checkout has changes; its branch stays.
fn remove_worktree(
    client: &mut Client,
    model: &Model,
    pane: PaneId,
    name: &str,
) -> anyhow::Result<String> {
    let workspace = model
        .panes
        .get(&pane)
        .and_then(|p| model.tabs.get(&p.tab))
        .map(|t| t.workspace)
        .ok_or_else(|| anyhow!("{name} is in no workspace"))?;
    if model.git.get(&workspace).is_none_or(|g| !g.linked) {
        return Err(anyhow!(
            "{name} does not work in a worktree; close: true ends it"
        ));
    }
    let others = model
        .panes
        .values()
        .filter(|p| p.id != pane)
        .filter(|p| {
            model
                .tabs
                .get(&p.tab)
                .is_some_and(|t| t.workspace == workspace)
        })
        .count();
    if others > 0 {
        return Err(anyhow!(
            "{name}'s worktree has other panes open, {others} of them; close them first, or \
             close {name} alone with close: true"
        ));
    }
    match client.run(termada_proto::Job::WorktreeRemove {
        workspace,
        force: false,
    })? {
        termada_proto::JobDone::Notice(done) => {
            Ok(format!("Closed {name} and {done}; its branch is kept."))
        }
        _ => Ok(format!(
            "Closed {name} and removed its worktree; its branch is kept."
        )),
    }
}

/// `answer_request`'s arguments.
#[derive(Debug, Deserialize)]
pub(super) struct AnswerArgs {
    agent: String,
    #[serde(default)]
    deny: Option<String>,
    #[serde(default)]
    answers: BTreeMap<String, Choice>,
}

/// What a question is answered with: an option's label, or typed text where
/// the question takes it; several labels where it takes several.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub(super) enum Choice {
    One(String),
    Several(Vec<String>),
}

/// Answers the open request of one of the caller's workers. A lead
/// answers questions and refuses anything; allowing a tool or approving a
/// plan stays with the user.
pub(super) fn answer(
    client: &mut Client,
    model: &Model,
    caller: Caller,
    args: AnswerArgs,
) -> anyhow::Result<String> {
    let pane = agent::resolve(model, &args.agent)?;
    caller.must_lead(model, pane)?;
    let name = agent::name_of(model, pane);
    let request = open_request(model, pane)
        .ok_or_else(|| anyhow!("{name} is not asking anything Termada can answer"))?;
    let answer = match (args.deny, request.kind) {
        (Some(instead), _) => Answer::Deny {
            message: Some(instead).filter(|m| !m.trim().is_empty()),
        },
        (None, RequestKind::Question) => Answer::Answers(answers(request, args.answers)?),
        (None, RequestKind::Permission | RequestKind::Plan) => {
            return Err(anyhow!(
                "only your user can allow {name}'s tool or approve its plan; deny it with what \
                 to do instead, or leave it to your user"
            ));
        }
    };
    let status = crate::requests::send(client, request.id, answer, "agent", || {})?;
    Ok(format!("Answered {name}'s request: {status}."))
}

/// The oldest open request in the pane's current session, as in the sidebar.
pub(super) fn open_request(model: &Model, pane: PaneId) -> Option<&Request> {
    model.open_requests(model.session_in(pane)?.id).next()
}

/// `given`, by question ID, as the request's answers: each a label of the
/// question's, or typed text where it takes some.
fn answers(
    request: &Request,
    mut given: BTreeMap<String, Choice>,
) -> anyhow::Result<Vec<QuestionAnswer>> {
    let mut out = Vec::new();
    for q in &request.questions {
        let Some(choice) = given.remove(&q.id) else {
            return Err(anyhow!(
                "answers has nothing for question {}: {}",
                q.id,
                q.text
            ));
        };
        let words = match choice {
            Choice::One(word) => vec![word],
            Choice::Several(words) if q.multi_select => words,
            Choice::Several(_) => {
                return Err(anyhow!("question {} takes one answer", q.id));
            }
        };
        let mut answer = QuestionAnswer {
            id: q.id.clone(),
            chosen: Vec::new(),
            text: None,
        };
        for word in words {
            match q
                .options
                .iter()
                .find(|o| o.label.eq_ignore_ascii_case(word.trim()))
            {
                Some(o) => answer.chosen.push(o.label.clone()),
                None if q.free_text && answer.text.is_none() => answer.text = Some(word),
                None => {
                    let labels: Vec<&str> = q.options.iter().map(|o| o.label.as_str()).collect();
                    return Err(anyhow!(
                        "question {} has no option {word:?}; its options are {}",
                        q.id,
                        labels.join(", ")
                    ));
                }
            }
        }
        out.push(answer);
    }
    if let Some(extra) = given.keys().next() {
        return Err(anyhow!("there is no question {extra}"));
    }
    Ok(out)
}

/// What the open request asks, with each question's ID and options, for
/// `read_agent`.
pub(super) fn asks(model: &Model, pane: PaneId) -> Vec<String> {
    let Some(r) = open_request(model, pane) else {
        return Vec::new();
    };
    let mut out = vec![format!("It asks: {}", one_line(&r.title))];
    if r.questions.is_empty()
        && let (Some(tool), Some(input)) = (&r.tool, &r.tool_input)
    {
        out.push(format!("  {tool}: {}", one_line(input)));
    }
    if let Some(body) = &r.body {
        out.push(format!("  {}", one_line(body)));
    }
    for q in &r.questions {
        let options: Vec<&str> = q.options.iter().map(|o| o.label.as_str()).collect();
        let text = Some(one_line(&q.text))
            .filter(|t| *t != q.id)
            .map(|t| format!(" {t}"))
            .unwrap_or_default();
        let any = if q.multi_select { "; choose any" } else { "" };
        let typed = if q.free_text {
            "; or type an answer"
        } else {
            ""
        };
        out.push(format!(
            "  question {:?}:{text} options {}{any}{typed}",
            q.id,
            options.join(" | ")
        ));
    }
    if r.answer_by == AnswerBy::Keys {
        out.push("  Your user can answer in the pane.".to_owned());
    } else if !r.questions.is_empty() {
        out.push("  answer_request takes answers by these question IDs.".to_owned());
    }
    out
}

/// Every file that changed during the newest turn of the agent in `pane`,
/// not only those its edit tools wrote, since a worker also changes files
/// from its shell; cut to [`DIFF_LINES`], read where the agent runs:
/// through `machine` when it is another one.
pub(super) fn turn_diff(
    paths: &Paths,
    model: &Model,
    pane: PaneId,
    machine: Option<&str>,
) -> anyhow::Result<String> {
    let session = model
        .session_in(pane)
        .ok_or_else(|| anyhow!("{} runs no agent", agent::name_of(model, pane)))?;
    let turn = model
        .turns_of(session.id)
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("{} has no turns yet", agent::name_of(model, pane)))?;
    let patch = match machine {
        None => crate::turn::diff(paths, turn, true)?,
        Some(m) => {
            let out = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--machine",
                    m,
                    "turn",
                    "diff",
                    "--also",
                    &turn.id.to_string(),
                ])
                .stdin(std::process::Stdio::null())
                .output()?;
            if !out.status.success() {
                return Err(anyhow!("{}", String::from_utf8_lossy(&out.stderr).trim()));
            }
            out.stdout
        }
    };
    let text = String::from_utf8_lossy(&patch);
    if text.trim().is_empty() {
        return Ok(format!("Turn {} changed no files.", turn.number));
    }
    let lines: Vec<&str> = text.lines().collect();
    let mut out = format!("What turn {} changed:\n", turn.number);
    out.push_str(&lines[..lines.len().min(DIFF_LINES)].join("\n"));
    if lines.len() > DIFF_LINES {
        out.push_str(&format!(
            "\n… {} more lines; termada turn diff --also {} shows them all.",
            lines.len() - DIFF_LINES,
            turn.id
        ));
    }
    Ok(out)
}

/// The change each of the caller's workers was last reported at, so
/// waiting for the next one skips what the caller already heard.
pub(super) type Heard = HashMap<PaneId, i64>;

/// Waits for whichever of the caller's workers, here or on a paired
/// machine, next reaches one of `until`, and says where it is.
pub(super) fn wait_any(
    paths: &Paths,
    sock: &std::path::Path,
    mine: Option<PaneId>,
    me: Option<&FarSender>,
    until: &[agent::Status],
    seconds: u64,
    heard: &mut Heard,
) -> anyhow::Result<String> {
    let until = if until.is_empty() {
        &agent::SETTLED[..]
    } else {
        until
    };
    let mut places: Vec<(Option<String>, Client)> = vec![(None, connect(sock)?)];
    let (reached, _) = paired(paths);
    places.extend(reached.into_iter().map(|f| (Some(f.machine), f.client)));
    let started = Instant::now();
    let mut any = false;
    loop {
        if let Some(my_pane) = mine
            && let Some((_, local_client)) = places.first_mut()
        {
            let unread = agent::poll_inbox(local_client, my_pane)?;
            if !unread.is_empty() {
                return Ok(agent::format_inbox(&unread));
            }
        }
        for (machine, client) in &mut places {
            let model = client.model()?;
            let caller = match machine {
                None => Caller {
                    pane: mine,
                    far: None,
                },
                Some(_) => Caller {
                    pane: None,
                    far: me,
                },
            };
            for pane in agent::leads::workers(&model, caller.pane, caller.far) {
                any = true;
                let Some(session) = model.session_in(pane) else {
                    continue;
                };
                let new = heard
                    .get(&pane)
                    .is_none_or(|&at| session.last_change_ms > at);
                if new && until.contains(&agent::status(session)) {
                    heard.insert(pane, session.last_change_ms);
                    let text = read(&model, pane, caller, None);
                    return Ok(match machine {
                        Some(m) => format!("On {m}: {text}"),
                        None => text,
                    });
                }
            }
        }
        if !any {
            return Err(anyhow!("you have no workers; start_agent starts one"));
        }
        if started.elapsed().as_secs() >= seconds {
            return Err(anyhow!(
                "none of your workers was {} after {seconds} s",
                agent::words(until)
            ));
        }
        std::thread::sleep(agent::POLL);
    }
}
