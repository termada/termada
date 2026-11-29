//! Starts, prompts, messages and waits on agents.

use super::*;

/// How long a new message is watched before saying where it is.
pub(super) const MESSAGE_WATCH: Duration = Duration::from_secs(3);

/// Queues `text` for the agent in pane `to`, from the agent in `from`,
/// or from `far` on another machine, asking for a result that matches
/// `result_schema` when given, and says where it is after at most
/// [`MESSAGE_WATCH`]: delivered, typed, or what it waits for. Fails when
/// it cannot be sent or delivered.
pub(crate) fn message(
    client: &mut Client,
    to: PaneId,
    from: Option<PaneId>,
    far: Option<termada_proto::FarSender>,
    text: String,
    result_schema: Option<String>,
) -> anyhow::Result<String> {
    if result_schema.is_some() && client.server_minor() < termada_proto::LEAD_MINOR {
        return Err(anyhow!(
            "that machine's Termada is too old to ask for a result; update it"
        ));
    }
    let ReplyBody::Message { message: id } = client.command(Command::MessageSend {
        to,
        from,
        far,
        text,
        result_schema,
    })?
    else {
        return Err(anyhow!("the daemon answered a message with something else"));
    };
    let started = Instant::now();
    loop {
        let model = client.model()?;
        let name = name_of(&model, to);
        let m = model
            .messages
            .get(&id)
            .ok_or_else(|| anyhow!("the daemon lost message {id}"))?;
        let late = started.elapsed() >= MESSAGE_WATCH;
        match m.status {
            MessageStatus::Delivered => return Ok(format!("Delivered to {name}.")),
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
                let why = match model.session_in(to).map(status) {
                    Some(Status::Working) => "is working; it gets your message when its turn ends",
                    Some(Status::Blocked) => {
                        "is asking its user something; it gets your message once that is answered"
                    }
                    _ => "is not ready; it gets your message once it is idle",
                };
                return Ok(format!("Queued: {name} {why}."));
            }
            MessageStatus::Typed | MessageStatus::Waiting => std::thread::sleep(POLL),
        }
    }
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
    let start = Instant::now();
    loop {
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
        if session.is_some_and(&reached)
            && let Some(row) = row(&model, pane)
        {
            return Ok(row);
        }
        if timeout_ms.is_some_and(|ms| start.elapsed() >= Duration::from_millis(ms)) {
            return Err(anyhow!("{late}"));
        }
        std::thread::sleep(POLL);
    }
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
    script::send_keys(client, pane, &["Enter".to_owned()], Some(session.id))?;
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
pub(super) const SHOWN_MS: u64 = 10_000;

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
