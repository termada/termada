//! Starts, prompts, messages and waits on agents.

use super::*;
use anyhow::Context as _;
use termada_proto::{KeyCode, KeyInput};

/// How long a new message is watched before saying where it is.
pub(super) const MESSAGE_WATCH: Duration = Duration::from_secs(3);

/// How long `send_message` watches an `Auto` message on a working agent for
/// immediate inbox/hook consumption before returning non-blockingly.
const AUTO_INBOX_WATCH: Duration = Duration::from_millis(400);

/// How long `send_message` watches an explicit `Steer` message on a working
/// agent for live PTY submission before returning non-blockingly.
const STEER_WATCH: Duration = Duration::from_secs(2);

/// Sends `text` to the agent in pane `to`, delivered according to `mode`, and
/// says whether it was delivered, steered mid-turn, or queued. Never blocks
/// unnecessarily when queueing onto a working agent.
#[allow(clippy::too_many_arguments)]
pub(crate) fn message(
    client: &mut Client,
    to: PaneId,
    from: Option<PaneId>,
    far: Option<termada_proto::FarSender>,
    text: String,
    mode: termada_proto::MessageMode,
    result_schema: Option<String>,
) -> anyhow::Result<String> {
    if result_schema.is_some() && client.server_minor() < termada_proto::LEAD_MINOR {
        return Err(anyhow!(
            "that machine's Termada is too old to ask for a result; update it"
        ));
    }
    if mode != termada_proto::MessageMode::Auto
        && client.server_minor() < termada_proto::STEER_MINOR
    {
        return Err(anyhow!(
            "that machine's Termada is too old for delivery mode {}; update it",
            mode.word()
        ));
    }
    let before = client.model()?;
    let target_status = before.session_in(to).map(status);
    let was_working = target_status == Some(Status::Working);
    let ReplyBody::Message { message: id } = client.command(Command::MessageSend {
        to,
        from,
        far: far.map(Box::new),
        text,
        mode,
        result_schema,
    })?
    else {
        return Err(anyhow!("the daemon answered a message with something else"));
    };
    let name = name_of(&before, to);
    // Explicit queue on a busy agent returns immediately without spinning.
    if mode == termada_proto::MessageMode::Queue
        && !matches!(target_status, Some(Status::Idle | Status::Done))
    {
        let why = match target_status {
            Some(Status::Working) => "is working; it will receive your message when its turn ends",
            Some(Status::Blocked) => {
                "is asking its user something; it will receive your message once answered"
            }
            _ => "is not idle; it will receive your message once free",
        };
        return Ok(format!("Queued: {name} {why}."));
    }
    delivery(client, (to, id), mode, was_working)
}

/// Waits a moment for message `id` to reach the agent in `to`, and says how
/// far it got.
pub(crate) fn delivery(
    client: &mut Client,
    (to, id): (PaneId, termada_proto::MessageId),
    mode: termada_proto::MessageMode,
    was_working: bool,
) -> anyhow::Result<String> {
    let watch = match (mode, was_working) {
        (termada_proto::MessageMode::Auto, true) => AUTO_INBOX_WATCH,
        (termada_proto::MessageMode::Steer, true) => STEER_WATCH,
        _ => MESSAGE_WATCH,
    };
    let started = Instant::now();
    loop {
        let model = client.model()?;
        let name = name_of(&model, to);
        let m = model
            .messages
            .get(&id)
            .ok_or_else(|| anyhow!("the daemon lost message {id}"))?;
        let late = started.elapsed() >= watch;
        match m.status {
            MessageStatus::Delivered => {
                return Ok(match (mode, was_working) {
                    (termada_proto::MessageMode::Interrupt, true) => {
                        format!("Interrupted {name} and delivered your message.")
                    }
                    (termada_proto::MessageMode::Steer, true) => {
                        format!("Steered {name} mid-turn.")
                    }
                    _ => format!("Delivered to {name}."),
                });
            }
            MessageStatus::Failed => {
                return Err(anyhow!(
                    "{}",
                    m.reason.as_deref().unwrap_or("not delivered")
                ));
            }
            MessageStatus::Typed if late => {
                return Ok(format!("Typed into {name}; it has not started on it yet."));
            }
            MessageStatus::Waiting if late => {
                let why = match (mode, model.session_in(to).map(status)) {
                    (termada_proto::MessageMode::Interrupt, Some(Status::Working)) => {
                        "was sent Escape and is still stopping; it will receive your message once idle"
                    }
                    (termada_proto::MessageMode::Queue, Some(Status::Working)) => {
                        "is working; it will receive your message when its turn ends"
                    }
                    (_, Some(Status::Working)) => {
                        "is working; it will receive your message on its next inbox check, tool call, or turn boundary"
                    }
                    (_, Some(Status::Blocked)) => {
                        "is asking its user something; it will receive your message once that is answered"
                    }
                    _ => "is not ready; it will receive your message once it is idle",
                };
                return Ok(format!("Queued: {name} {why}."));
            }
            MessageStatus::Typed | MessageStatus::Waiting => std::thread::sleep(POLL),
        }
    }
}

/// Reads and acknowledges all unread (`Waiting`) messages addressed to `pane`'s
/// session, oldest first, so a working agent can consume peer messages mid-turn
/// without deadlocking or receiving duplicate PTY pastes.
pub(crate) fn read_inbox(
    client: &mut Client,
    pane: PaneId,
) -> anyhow::Result<Vec<termada_proto::AgentMessage>> {
    if client.server_minor() < termada_proto::STEER_MINOR {
        return Err(anyhow!(
            "that machine's Termada is too old to read inbox messages; update it"
        ));
    }
    let model = client.model()?;
    let Some(session) = model.session_in(pane) else {
        return Ok(Vec::new());
    };
    let mut unread: Vec<termada_proto::AgentMessage> = model
        .messages_to(session.id)
        .into_iter()
        .filter(|m| m.status == MessageStatus::Waiting)
        .cloned()
        .collect();
    unread.sort_by_key(|m| (m.created_ms, m.id));
    if !unread.is_empty() {
        let ids = unread.iter().map(|m| m.id).collect();
        client.command(Command::MessagesAck {
            pane,
            messages: ids,
        })?;
    }
    Ok(unread)
}

/// Polls unread inbox messages when the daemon supports
/// [`termada_proto::STEER_MINOR`]; returns empty on older daemons so wait loops
/// never spin on unacknowledged messages.
pub(crate) fn poll_inbox(
    client: &mut Client,
    pane: PaneId,
) -> anyhow::Result<Vec<termada_proto::AgentMessage>> {
    if client.server_minor() < termada_proto::STEER_MINOR {
        return Ok(Vec::new());
    }
    read_inbox(client, pane)
}

/// Formats unread inbox messages for an agent to read directly.
pub(crate) fn format_inbox(messages: &[termada_proto::AgentMessage]) -> String {
    if messages.is_empty() {
        return "No unread messages.".to_owned();
    }
    let header = if messages.len() == 1 {
        "1 incoming message:".to_owned()
    } else {
        format!("{} incoming messages:", messages.len())
    };
    let mut out = vec![header];
    for m in messages {
        let sender = match (&m.from, &m.from_far) {
            (_, Some(far)) => format!("{} ({}) on {}", far.name, far.agent, far.machine),
            (Some(from), None) => format!("{} ({})", from.name, from.agent),
            (None, None) => "Termada".to_owned(),
        };
        let mut entry = format!("- From {sender}: {}", m.text.trim());
        if let Some(schema) = &m.result_schema {
            entry.push_str(&format!(
                "\n  (Result requested via submit_result matching JSON Schema: {schema})"
            ));
        }
        out.push(entry);
    }
    out.join("\n")
}

/// Where to poll the caller's own inbox while waiting on a target pane.
pub(crate) enum Inbox<'a> {
    /// Same daemon as the watched pane (reuses the existing connection).
    Local(PaneId),
    /// Separate local daemon connection (when watching a pane on another machine).
    Separate(&'a mut Client, PaneId),
}

/// Outcome of waiting on a target agent while also listening to the caller's own inbox.
pub(crate) enum WaitResult {
    /// The watched agent reached one of the requested states.
    Agent,
    /// One or more incoming messages arrived for the caller while waiting.
    Messages(Vec<termada_proto::AgentMessage>),
}

/// Waits until `pane` reaches one of `until` (or settles), OR until an unread
/// incoming message arrives in `inbox` (preventing A↔B deadlocks).
pub(crate) fn wait_for_or_inbox(
    client: &mut Client,
    pane: PaneId,
    until: &[Status],
    timeout_ms: Option<u64>,
    inbox: Option<Inbox<'_>>,
) -> anyhow::Result<WaitResult> {
    let states = if until.is_empty() {
        &SETTLED[..]
    } else {
        until
    };
    wait_loop(
        client,
        pane,
        timeout_ms,
        inbox,
        |s| states.contains(&status(s)),
        |model| {
            format!(
                "{} was not {} after {} s",
                name_of(model, pane),
                words(states),
                timeout_ms.unwrap_or(0) / 1_000
            )
        },
    )
}

/// The states `agent wait` waits for when none are given.
pub(crate) const SETTLED: [Status; 3] = [Status::Idle, Status::Done, Status::Blocked];

/// How often a wait reads the model.
pub(crate) const POLL: Duration = Duration::from_millis(100);

/// The states, joined for a message: "idle, done or blocked".
pub(crate) fn words(states: &[Status]) -> String {
    match states {
        [] => String::new(),
        [one] => one.word().to_owned(),
        [rest @ .., last] => format!(
            "{} or {}",
            rest.iter().map(|s| s.word()).collect::<Vec<_>>().join(", "),
            last.word()
        ),
    }
}

/// Core polling loop shared by [`wait`] and [`wait_for_or_inbox`].
fn wait_loop(
    client: &mut Client,
    pane: PaneId,
    timeout_ms: Option<u64>,
    mut inbox: Option<Inbox<'_>>,
    reached: impl Fn(&Session) -> bool,
    late: impl Fn(&Model) -> String,
) -> anyhow::Result<WaitResult> {
    let start = Instant::now();
    loop {
        if let Some(target_inbox) = inbox.as_mut() {
            let unread = match target_inbox {
                Inbox::Local(my_pane) => poll_inbox(client, *my_pane)?,
                Inbox::Separate(inbox_client, my_pane) => poll_inbox(inbox_client, *my_pane)?,
            };
            if !unread.is_empty() {
                return Ok(WaitResult::Messages(unread));
            }
        }
        let model = client.model()?;
        let p = model
            .panes
            .get(&pane)
            .ok_or_else(|| anyhow!("pane {pane} closed"))?;
        let session = model.sessions.get(&p.session);
        let ended = matches!(p.status, PaneStatus::Exited { .. })
            || session.is_none_or(|s| s.agent.is_none());
        if ended {
            return Err(anyhow!("the agent in pane {pane} ended"));
        }
        if session.is_some_and(&reached) {
            return Ok(WaitResult::Agent);
        }
        if timeout_ms.is_some_and(|ms| start.elapsed() >= Duration::from_millis(ms)) {
            return Err(anyhow!("{}", late(&model)));
        }
        std::thread::sleep(POLL);
    }
}

/// Reads the model every [`POLL`] until `pane`'s session satisfies
/// `reached`, and returns its agent. Fails at once when the pane closes or
/// exits or its agent ends, and with `late` after `timeout_ms`.
pub(crate) fn wait(
    client: &mut Client,
    pane: PaneId,
    timeout_ms: Option<u64>,
    reached: impl Fn(&Session) -> bool,
    late: &str,
) -> anyhow::Result<AgentRow> {
    wait_loop(client, pane, timeout_ms, None, reached, |_| late.to_owned())?;
    let model = client.model()?;
    row(&model, pane).ok_or_else(|| anyhow!("the agent in pane {pane} ended"))
}

/// How long a prompt's text has before its Enter, so the agent takes the
/// Enter as sending it.
pub(super) const SUBMIT_DELAY: Duration = Duration::from_millis(300);

/// How long `prompt --wait` gives the agent to start on the prompt.
pub(super) const EFFECT_MS: u64 = 5_000;

/// Types `text` into `pane`'s agent and presses Enter; with `settle`, waits
/// for the agent to start on it, then for one of `until`, within
/// `timeout_ms` in all. Adapted from Herdr's `src/api/wait.rs`
/// (`prompt_agent`) and `src/app/api/agents.rs` (Copyright Herdr
/// contributors, Apache-2.0; see NOTICE).
pub(crate) fn prompt(
    client: &mut Client,
    model: &Model,
    pane: PaneId,
    text: String,
    settle: Option<(&[Status], Option<u64>)>,
) -> anyhow::Result<Option<AgentRow>> {
    if text.trim().is_empty() {
        return Err(anyhow!("the prompt is empty"));
    }
    let p = model
        .panes
        .get(&pane)
        .ok_or_else(|| anyhow!("pane {pane} closed"))?;
    if !matches!(p.status, PaneStatus::Running { .. }) {
        return Err(anyhow!("pane {pane} is not running"));
    }
    let session = model
        .sessions
        .get(&p.session)
        .ok_or_else(|| anyhow!("pane {pane} runs no agent"))?;
    let before = status(session);
    if before == Status::Blocked {
        return Err(anyhow!(
            "the agent in pane {pane} is asking you something; answer it first"
        ));
    }
    let finished = session.last_finished_ms;
    client.command(Command::PaneSendText {
        pane,
        text,
        expect_session: Some(session.id),
        now: true,
    })?;
    std::thread::sleep(SUBMIT_DELAY);
    client
        .command(Command::PaneSendKeys {
            pane,
            keys: vec![KeyInput::press(KeyCode::Enter)],
            expect_session: Some(session.id),
            unless_asking: true,
        })
        .context("typed but not sent")?;
    let Some((until, timeout_ms)) = settle else {
        return Ok(None);
    };
    let started = Instant::now();
    let left = |started: Instant| {
        timeout_ms.map(|ms| {
            ms.saturating_sub(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX))
        })
    };
    // Working, asking, or a turn that started and ended between two reads.
    if before != Status::Working {
        let effect = left(started).map_or(EFFECT_MS, |ms| ms.min(EFFECT_MS));
        wait(
            client,
            pane,
            Some(effect),
            |s| {
                matches!(status(s), Status::Working | Status::Blocked)
                    || s.last_finished_ms != finished
            },
            &format!("the agent did not start working within {effect} ms"),
        )?;
    }
    wait_for(client, pane, until, left(started), timeout_ms).map(Some)
}

/// How long `agent start` waits by default, and its bounds.
pub(crate) const START_MS: u64 = 30_000;

pub(super) const SETTLE_MS: u64 = 3_000;

pub(super) const MAX_START_MS: u64 = 300_000;

/// How long `agent start` waits for an idle agent to show its prompt, on
/// its screen or through its hooks, before taking idle as ready: some
/// agents show neither.
pub(crate) const SHOWN_MS: u64 = 10_000;

/// The agent in `pane` shows that it is idle: its hooks said so, its
/// screen rules matched its prompt, or it has no screen rules to match.
pub(super) fn shown_idle(client: &mut Client, session: &Session, pane: PaneId) -> bool {
    session.state_source == StateSource::Report
        || matches!(
            client.query(Query::AgentExplain { pane }),
            Ok(QueryReply::Explain(e)) if e.matched.is_some() || e.source.is_none()
        )
}

/// How long `agent start` retries a busy pane, for the shell's start-up
/// programs.
pub(super) const BUSY_RETRY: Duration = Duration::from_secs(2);

/// Limits `pane` to the panes it opens, and itself, before an agent starts
/// in it: `agent start --scope own`.
pub(crate) fn limit(client: &mut Client, pane: PaneId) -> anyhow::Result<()> {
    if client.server_minor() < termada_proto::SCOPE_MINOR {
        return Err(anyhow!(
            "that machine's Termada is too old to limit an agent to its own panes; update it"
        ));
    }
    client.command(Command::PaneLimit { pane })?;
    Ok(())
}

/// Starts `agent` in `pane` with `args`, named `name` when there is one, and
/// waits for it to be ready for a prompt. Adapted from Herdr's `src/cli/agent.rs`
/// (`agent_start`, `wait_for_named_agent`; Copyright Herdr contributors,
/// Apache-2.0; see NOTICE).
pub(crate) fn start(
    client: &mut Client,
    pane: PaneId,
    name: Option<String>,
    agent: String,
    args: Vec<String>,
    timeout_ms: u64,
) -> anyhow::Result<AgentRow> {
    if name.is_none() && client.server_minor() < termada_proto::UNNAMED_START_MINOR {
        return Err(anyhow!(
            "Termada on that machine is too old to start an agent without a name; update it"
        ));
    }
    if timeout_ms <= SETTLE_MS || timeout_ms > MAX_START_MS {
        return Err(anyhow!(
            "--timeout must be more than {SETTLE_MS} and at most {MAX_START_MS} ms"
        ));
    }
    let started = Instant::now();
    loop {
        let sent = client.command(Command::AgentStart {
            pane,
            name: name.clone(),
            agent: agent.clone(),
            args: args.clone(),
        });
        match sent {
            Ok(_) => break,
            Err(e)
                if matches!(e.downcast_ref(), Some(CommandError::PaneBusy { .. }))
                    && started.elapsed() < BUSY_RETRY =>
            {
                std::thread::sleep(POLL);
            }
            Err(e) => return Err(e),
        }
    }
    let mut seen = false;
    loop {
        let model = client.model()?;
        let p = model
            .panes
            .get(&pane)
            .ok_or_else(|| anyhow!("pane {pane} closed"))?;
        if matches!(p.status, PaneStatus::Exited { .. }) {
            return Err(anyhow!("pane {pane} exited before the agent was ready"));
        }
        let session = model.sessions.get(&p.session);
        match session.and_then(|s| s.agent.as_deref()) {
            Some(other) if other != agent => {
                return Err(anyhow!("detected {other}, expected {agent}"));
            }
            Some(_) => seen = true,
            None if seen => return Err(anyhow!("the agent exited before it was ready")),
            None => {}
        }
        let ready = session.filter(|_| seen).map(status).and_then(|s| match s {
            Status::Blocked => Some(Err(anyhow!(
                "the agent was asking you something as it started; answer it in pane {pane}"
            ))),
            // The settle delay, then a sign the prompt is up: an agent shows
            // idle as soon as its program does, before it takes input or
            // asks something on starting (a folder trust question).
            Status::Idle | Status::Done
                if started.elapsed() >= Duration::from_millis(SETTLE_MS)
                    && (started.elapsed() >= Duration::from_millis(SHOWN_MS)
                        || session.is_some_and(|s| shown_idle(client, s, pane))) =>
            {
                Some(Ok(()))
            }
            Status::Unknown
                if termada_agents::can(&agent, termada_proto::Ability::SilentUntilFirstTurn)
                    && started.elapsed() >= Duration::from_millis(SETTLE_MS) =>
            {
                Some(Ok(()))
            }
            _ => None,
        });
        if let Some(ready) = ready {
            ready?;
            return row(&model, pane)
                .ok_or_else(|| anyhow!("the agent exited before it was ready"));
        }
        if started.elapsed() >= Duration::from_millis(timeout_ms) {
            return Err(anyhow!("the agent was not ready within {timeout_ms} ms"));
        }
        std::thread::sleep(POLL);
    }
}

/// [`wait`] for one of `until`, or [`SETTLED`] when it is empty, for
/// `timeout_ms`; a late answer names `total_ms`, the time the caller gave.
pub(crate) fn wait_for(
    client: &mut Client,
    pane: PaneId,
    until: &[Status],
    timeout_ms: Option<u64>,
    total_ms: Option<u64>,
) -> anyhow::Result<AgentRow> {
    let until = if until.is_empty() {
        &SETTLED[..]
    } else {
        until
    };
    let late = format!(
        "the agent was not {} after {} ms",
        words(until),
        total_ms.unwrap_or_default()
    );
    wait(
        client,
        pane,
        timeout_ms,
        |s| until.contains(&status(s)),
        &late,
    )
}
