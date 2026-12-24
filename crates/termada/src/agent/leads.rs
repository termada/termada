//! A worker's lead: told when the worker's turn ends or it asks something,
//! on this machine or the lead's own.

use termada_api::schema::{AgentStatus, EventData, EventEnvelope};
use termada_proto::{AnswerBy, FarSender, Lead, PendingKind, RequestId, RequestKind};

use super::*;

/// Records `lead` as the lead of the worker in `pane`. Fails on a daemon
/// too old to keep it.
pub(crate) fn set(client: &mut Client, pane: PaneId, lead: Lead) -> anyhow::Result<()> {
    if client.server_minor() < termada_proto::LEAD_MINOR {
        return Err(anyhow!(
            "that machine's Termada is too old to tell you when this worker finishes; update it"
        ));
    }
    client.command(Command::PaneLead { pane, lead })?;
    Ok(())
}

/// Fails on a daemon too old to keep groups of chats.
pub(crate) fn can_group(client: &Client) -> anyhow::Result<()> {
    if client.server_minor() < termada_proto::GROUP_MINOR {
        return Err(anyhow!(
            "that machine's Termada is too old to group chats; update it"
        ));
    }
    Ok(())
}

/// Puts the worker in pane `worker` on the machine of `far` in the group of
/// its lead, pane `lead` on the machine of `home`, as a daemon does for a
/// worker of its own. Nothing when either is too old to keep groups.
pub(crate) fn join_far_group(
    home: &mut Client,
    lead: PaneId,
    far: &mut Client,
    worker: PaneId,
) -> anyhow::Result<()> {
    if can_group(home).is_err() || can_group(far).is_err() {
        return Ok(());
    }
    let (model, there) = (home.model()?, far.model()?);
    let (Some(lead), Some(worker)) = (model.session_in(lead), there.session_in(worker)) else {
        return Ok(());
    };
    if worker.group.is_some() {
        return Ok(());
    }
    let group = termada_proto::Group::of(&model, lead);
    if lead.group.is_none() {
        home.command(Command::SessionGroup {
            session: lead.id,
            group: Some(group.clone()),
        })?;
    }
    far.command(Command::SessionGroup {
        session: worker.id,
        group: Some(group),
    })?;
    Ok(())
}

/// Detaches the worker in `pane` from its lead. Fails on a daemon too old
/// to clear it.
pub(crate) fn clear(client: &mut Client, pane: PaneId) -> anyhow::Result<()> {
    if client.server_minor() < termada_proto::UNLEAD_MINOR {
        return Err(anyhow!(
            "that machine's Termada is too old to detach a worker; update it"
        ));
    }
    client.command(Command::PaneUnlead { pane })?;
    Ok(())
}

/// Whether the caller, the agent in `mine` here or `far` on another
/// machine, leads the worker in `pane`.
pub(crate) fn leads(
    model: &Model,
    pane: PaneId,
    mine: Option<PaneId>,
    far: Option<&FarSender>,
) -> bool {
    match model.panes.get(&pane).and_then(|p| p.lead.as_ref()) {
        Some(Lead::Pane(lead)) => mine == Some(*lead),
        Some(Lead::Far(lead)) => far.is_some_and(|me| lead.is(me)),
        None => false,
    }
}

/// The panes whose workers the caller leads.
pub(crate) fn workers(model: &Model, mine: Option<PaneId>, far: Option<&FarSender>) -> Vec<PaneId> {
    model
        .panes
        .keys()
        .copied()
        .filter(|&pane| leads(model, pane, mine, far))
        .collect()
}

/// Tells the lead of the worker `event` is about that its turn ended or
/// that it asks something.
pub(crate) fn tell(paths: &Paths, model: &Model, event: &EventEnvelope) {
    let (pane, news) = match &event.data {
        EventData::TurnFinished {
            pane_id,
            outcome,
            summary,
            ..
        } => (pane_id, News::Ended(outcome, summary.as_deref())),
        EventData::RequestAsked {
            pane_id,
            request_id,
            title,
            ..
        } => (pane_id, News::Asks(request_id, title)),
        EventData::PaneAgentStatusChanged {
            pane_id,
            agent_status: AgentStatus::Blocked,
            ..
        } => (pane_id, News::Blocked),
        _ => return,
    };
    let Ok(worker) = PaneId::from_str(pane) else {
        return;
    };
    let Some(lead) = model.panes.get(&worker).and_then(|p| p.lead.clone()) else {
        return;
    };
    let name = name_of(model, worker);
    let blocked = matches!(news, News::Blocked);
    let text = match news {
        News::Ended(outcome, summary) => {
            ended(outcome, summary, told_already(model, worker, &lead))
        }
        News::Asks(id, title) => asking(model, id, title),
        News::Blocked => "is waiting on its user.] read_agent shows its screen.".to_owned(),
    };
    let paths = paths.clone();
    let spawned = std::thread::Builder::new()
        .name("termada-leads".into())
        .spawn(move || {
            if blocked {
                std::thread::sleep(BLOCKED_GRACE);
                let still = crate::client::running_daemon(&paths, "termada-leads")
                    .and_then(|mut c| c.model().ok())
                    .is_some_and(|m| asks_nothing(&m, worker));
                if !still {
                    return;
                }
            }
            if let Err(e) = deliver(&paths, &lead, &name, &text) {
                tracing::warn!(error = %e, pane = %worker, "lead not told");
            }
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "lead not told: no thread for it");
    }
}

/// How long a blocked worker is given to say what it asks, as a request,
/// before its lead hears only that it waits on its user.
const BLOCKED_GRACE: Duration = Duration::from_secs(2);

/// Queues `text` about the worker `name` for `lead`, here or on its machine.
fn deliver(paths: &Paths, lead: &Lead, name: &str, text: &str) -> anyhow::Result<()> {
    match lead {
        Lead::Pane(to) => {
            let mut client = crate::client::running_daemon(paths, "termada-leads")
                .ok_or_else(|| anyhow!("the daemon is not answering"))?;
            send(
                &mut client,
                *to,
                format!("[Termada: your worker \"{name}\" {text}"),
            )
        }
        Lead::Far(to) => {
            let mut client = Client::to_machine(paths, &to.machine)?;
            let model = client.model()?;
            let pane = resolve(&model, &to.address())?;
            let here = termada_config::host_name();
            send(
                &mut client,
                pane,
                format!("[Termada: your worker \"{name}\" on {here} {text}"),
            )
        }
    }
}

/// Queues `text` for the agent in pane `to`, from Termada.
pub(crate) fn send(client: &mut Client, to: PaneId, text: String) -> anyhow::Result<()> {
    client.command(Command::MessageSend {
        to,
        from: None,
        far: None,
        text,
        mode: termada_proto::MessageMode::Auto,
        result_schema: None,
    })?;
    Ok(())
}

/// Gives `result` for the newest message that asked the agent in `pane`
/// for one, then sends it to the agent that asked, here or on its machine.
pub(crate) fn submit(
    paths: &Paths,
    client: &mut Client,
    pane: PaneId,
    result: String,
) -> anyhow::Result<String> {
    if client.server_minor() < termada_proto::LEAD_MINOR {
        return Err(anyhow!(
            "this Termada is too old to take results; update it"
        ));
    }
    let ReplyBody::Message { message } = client.command(Command::MessageResult { pane, result })?
    else {
        return Err(anyhow!("the daemon answered a result with something else"));
    };
    let model = client.model()?;
    let m = model
        .messages
        .get(&message)
        .ok_or_else(|| anyhow!("the daemon lost message {message}"))?;
    let text = format!("My result: {}", m.result.as_deref().unwrap_or("null"));
    match (&m.from, &m.from_far) {
        (Some(asker), _) => {
            super::message(
                client,
                asker.pane,
                Some(pane),
                None,
                text,
                termada_proto::MessageMode::Auto,
                None,
            )?;
            Ok(format!(
                "Your result matches its schema and went to {}.",
                asker.name
            ))
        }
        (None, Some(asker)) => {
            let me = FarSender {
                name: name_of(&model, pane),
                agent: row(&model, pane).map(|r| r.agent).unwrap_or_default(),
                machine: termada_config::host_name(),
                pane: Some(pane),
            };
            let mut far = Client::to_machine(paths, &asker.machine)?;
            let far_model = far.model()?;
            let to = resolve(&far_model, &asker.address())?;
            super::message(
                &mut far,
                to,
                None,
                Some(me),
                text,
                termada_proto::MessageMode::Auto,
                None,
            )?;
            Ok(format!(
                "Your result matches its schema and went to {} on {}.",
                asker.name, asker.machine
            ))
        }
        (None, None) => {
            Ok("Your result matches its schema and is kept for whoever asked.".to_owned())
        }
    }
}

/// What a turn's end says, after the worker's name; without what it said
/// when it `messaged` the lead during the turn.
fn ended(outcome: &str, summary: Option<&str>, messaged: bool) -> String {
    let how = match outcome {
        "failed" => "failed",
        "interrupted" => "was interrupted",
        _ => "finished its turn",
    };
    if messaged {
        return format!("{how} after messaging you.]");
    }
    match summary.map(str::trim).filter(|s| !s.is_empty()) {
        Some(said) => format!("{how}.] It said: {said}"),
        None => format!("{how}.] read_agent shows where it is."),
    }
}

/// What happened to a worker that its lead hears of.
enum News<'e> {
    /// Its turn ended, by outcome and what it said last.
    Ended(&'e str, Option<&'e str>),
    /// It asked something, by request ID and title.
    Asks(&'e str, &'e str),
    /// It waits on its user.
    Blocked,
}

/// What the worker asks in request `id`, after its name.
fn asking(model: &Model, id: &str, title: &str) -> String {
    let request = RequestId::from_str(id)
        .ok()
        .and_then(|id| model.requests.get(&id))
        .map(|r| (r.kind, r.answer_by));
    let how = match request {
        Some((RequestKind::Question, AnswerBy::Keys)) => {
            "read_agent shows its choices. Your user can answer in the pane."
        }
        Some((RequestKind::Question, AnswerBy::Reply)) => {
            "read_agent shows its choices; answer_request answers it, or leave it to your user."
        }
        Some((_, AnswerBy::Keys)) => "Your user can review and answer it in the pane.",
        _ => "Only your user can allow it; answer_request can deny it with what to do instead.",
    };
    format!("asks: {}] {how}", title.trim())
}

/// Whether a worker still waits on its user with no request, which would
/// have told its lead what it asks.
fn asks_nothing(model: &Model, pane: PaneId) -> bool {
    let blocked = model
        .session_in(pane)
        .is_some_and(|s| status(s) == Status::Blocked);
    let pending = model
        .session_in(pane)
        .and_then(|s| s.pending.as_ref())
        .map(|p| p.kind);
    blocked
        && matches!(pending, None | Some(PendingKind::Other))
        && !model
            .requests
            .values()
            .any(|r| r.pane == pane && r.status.is_open())
}

/// Whether the worker messaged a lead on this machine since its turn before
/// this one ended, which said what the news would.
fn told_already(model: &Model, worker: PaneId, lead: &Lead) -> bool {
    let Lead::Pane(lead) = lead else {
        return false;
    };
    let (Some(session), Some(to)) = (model.session_in(worker), model.session_in(*lead)) else {
        return false;
    };
    // Since the turn before ended: a message the worker sends at the very
    // start of a turn can be older than the turn's own record.
    let since = model
        .turns_of(session.id)
        .get(1)
        .and_then(|t| t.ended_ms)
        .unwrap_or(0);
    model.messages.values().any(|m| {
        m.to == to.id && m.created_ms >= since && m.from.as_ref().is_some_and(|f| f.pane == worker)
    })
}
