//! Handing a chat to another agent in its own tab, on the same machine.

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use termada_agents::chat::transcript::{self, Format, Message, Transcript};
use termada_proto::{
    AgentMessage, Command, Handoff, HandoffPart, MessageMode, Model, PaneId, ReplyBody,
};

use super::{Client, agent, open_pane};

/// `handoff_session`'s arguments, and `termada agent handoff`'s.
#[derive(Debug, Deserialize, clap::Args)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    /// The agent to take over, such as `codex`.
    pub agent: String,
    /// What to do next, in a few sentences. The agent reads the chat itself.
    #[arg(long)]
    pub brief: String,
    /// The pane whose chat to hand off, once its agent is idle; without it,
    /// the one this runs in.
    #[arg(long)]
    #[serde(skip)]
    pub pane: Option<PaneId>,
}

/// `read_handoff`'s arguments, and `termada agent read-handoff`'s.
#[derive(Debug, Deserialize, clap::Args)]
#[serde(deny_unknown_fields)]
pub struct Read {
    /// The previous page's `next`; the first page without it.
    #[arg(long)]
    pub cursor: Option<String>,
}

/// A page of the chat offered to an agent.
#[derive(Debug, Serialize)]
struct Page {
    /// The agent this page of the chat was with.
    agent: String,
    messages: Vec<Message>,
    /// The next page's cursor; none on the last page.
    next: Option<String>,
}

/// Refuses on a daemon that cannot hand chats off.
pub(crate) fn supported(client: &Client) -> Result<()> {
    ensure!(
        client.server_minor() >= termada_proto::HANDOFF_MINOR,
        "this Termada daemon is too old to hand off a chat; update it"
    );
    Ok(())
}

/// Starts `asked.agent` in a tab of its own and offers it the chat in `from`.
pub(crate) fn offer(client: &mut Client, from: PaneId, asked: Offer) -> Result<String> {
    supported(client)?;
    let model = client.model()?;
    // An agent hands its own chat off in the middle of a turn, which ends with
    // it. Anyone else's request would cut a turn short.
    ensure!(
        asked.pane.is_none() || model.session_in(from).is_some_and(|s| model.at_rest(s)),
        "its agent is still working; hand the chat off once it is idle"
    );
    let handoff = whole_chat(&model, from, &asked.agent)?;
    let to = open_pane(
        client,
        &model,
        Some(from),
        None,
        &None,
        &mut super::Workers::new(),
        true,
    )?;
    join_group(client, &model, from, to)?;
    let row = agent::start(client, to, None, asked.agent, Vec::new(), agent::START_MS)
        .and_then(|row| match row.status {
            // Some agents say nothing until they show their prompt.
            agent::Status::Unknown => {
                let wait = Some(agent::SHOWN_MS);
                agent::wait_for(client, to, &agent::SETTLED, wait, wait)
            }
            _ => Ok(row),
        })
        .with_context(|| format!("nothing was handed off; check pane {to}"))?;
    let reply = client.command(Command::HandoffOffer {
        from,
        to,
        handoff: Box::new(handoff),
        brief: asked.brief,
    })?;
    let ReplyBody::Message { message } = reply else {
        bail!("the daemon answered a handoff with something else");
    };
    let said = agent::delivery(client, (to, message), MessageMode::Queue, false)?;
    Ok(format!(
        "{said} {} reads this chat in pane {to} and then takes over. Finish your turn now: it \
         can take over only once you are idle.",
        row.agent
    ))
}

/// Puts the chat in `to` in the group of the one in `from`, whose place in
/// the sidebar it takes while it reads.
fn join_group(client: &mut Client, model: &Model, from: PaneId, to: PaneId) -> Result<()> {
    let Some(group) = model.session_in(from).and_then(|s| s.group.clone()) else {
        return Ok(());
    };
    let session = client
        .model()?
        .session_in(to)
        .map(|s| s.id)
        .ok_or_else(|| anyhow!("no pane {to}"))?;
    client.command(Command::SessionGroup {
        session,
        group: Some(group),
    })?;
    Ok(())
}

/// The chat in `from`, for `agent` to take over, once all of it is readable.
fn whole_chat(model: &Model, from: PaneId, agent: &str) -> Result<Handoff> {
    let source = model
        .session_in(from)
        .ok_or_else(|| anyhow!("no pane {from}"))?;
    ensure!(
        model
            .panes
            .get(&from)
            .is_some_and(|p| matches!(p.status, termada_proto::PaneStatus::Running { .. })),
        "the agent in pane {from} is not running; open its chat first"
    );
    ensure!(
        termada_agents::resume::fresh_argv(agent).is_some(),
        "Termada cannot start {agent:?}; `termada agent rules` lists the agents it knows"
    );
    if let Some(offered) = model.handoff_from(source) {
        bail!(
            "this chat is already offered to {}; finish your turn",
            offered.to_name
        );
    }
    let own = source
        .agent
        .as_deref()
        .ok_or_else(|| anyhow!("no agent runs in pane {from}"))?;
    let format = Format::of(own).ok_or_else(|| {
        anyhow!(
            "Termada cannot read {own}'s whole conversations, only those of {}",
            Format::agents().collect::<Vec<_>>().join(", ")
        )
    })?;
    let conversation = source
        .agent_session_id
        .clone()
        .ok_or_else(|| anyhow!("this agent has not said which conversation it is in"))?;
    let path = format
        .locate(source.agent_session_path.as_deref(), &conversation, |key| {
            std::env::var_os(key)
        })
        .ok_or_else(|| anyhow!("this agent has not saved its conversation"))?;
    let bytes = Transcript::open(own, &path, &conversation)
        .and_then(|mut t| {
            let end = t.end()?;
            transcript::check(&mut t, end)?;
            Ok(end)
        })
        .context("cannot read this conversation")?;
    Ok(Handoff {
        conversation,
        turn: model.turns_of(source.id).first().map(|t| t.id),
        agent: agent.to_owned(),
        path,
        bytes,
        earlier: source.history.clone(),
    })
}

/// A page of the chat offered to the agent in `pane`, as JSON. An agent that
/// took over can still read it.
pub(crate) fn read(model: &Model, pane: PaneId, asked: &Read) -> Result<String> {
    let parts = model
        .session_in(pane)
        .and_then(|s| model.handoff_to(s))
        .and_then(parts_of)
        .ok_or_else(|| anyhow!("no chat was offered to this agent"))?;
    // A cursor is the part's number, then the place in it.
    let (index, at) = match asked.cursor.as_deref() {
        None => (0, None),
        Some(cursor) => match cursor.split_once(':') {
            Some((index, "")) => (index.parse()?, None),
            Some((index, at)) => (index.parse::<usize>()?, Some(at)),
            None => bail!("invalid cursor; start reading again without one"),
        },
    };
    let part = parts
        .get(index)
        .ok_or_else(|| anyhow!("invalid cursor; start reading again without one"))?;
    let read = Transcript::open(&part.agent, &part.path, &part.conversation)
        .and_then(|mut t| transcript::page(&mut t, part.to, at))
        .with_context(|| format!("cannot read the part of this chat with {}", part.agent))?;
    let next = match read.next {
        Some(at) => Some(format!("{index}:{at}")),
        None => (index + 1 < parts.len()).then(|| format!("{}:", index + 1)),
    };
    Ok(serde_json::to_string(&Page {
        agent: part.agent.clone(),
        messages: read.messages,
        next,
    })?)
}

fn parts_of(offer: &AgentMessage) -> Option<Vec<HandoffPart>> {
    Some(offer.handoff.as_ref()?.parts(&offer.from.as_ref()?.agent))
}

/// Makes the agent in `pane` take over the chat offered to it.
pub(crate) fn accept(client: &mut Client, pane: PaneId) -> Result<String> {
    supported(client)?;
    client.command(Command::HandoffAccept { pane })?;
    Ok("You have taken over this chat. The original is settled; its pane stays open.".to_owned())
}
