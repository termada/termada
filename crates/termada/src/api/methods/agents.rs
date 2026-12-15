//! API methods on agents.

use super::*;

pub(super) fn read_agent(client: &mut Client, p: termada_api::schema::AgentReadParams) -> Answer {
    let model = client_model(client)?;
    let pane = find_agent(&model, &p.target)?;
    read(client, &model, pane, p.source, p.lines, p.format)
        .map(|read| ResponseResult::PaneRead { read })
}

pub(super) fn explain(client: &mut Client, p: termada_api::schema::AgentTarget) -> Answer {
    let pane = find_agent(&client_model(client)?, &p.target)?;
    let QueryReply::Explain(explain) = query(client, Query::AgentExplain { pane })? else {
        return Err(Fail::new(
            "agent_explain_failed",
            "the daemon answered with something else",
        ));
    };
    done(ResponseResult::AgentExplain {
        explain: serde_json::to_value(explain).map_err(|e| Fail::new("agent_explain_failed", e))?,
    })
}

pub(super) fn view_set(
    client: &mut Client,
    view: termada_api::schema::AgentViewSetParams,
) -> Answer {
    let view =
        termada_proto::agent_view::checked(view).map_err(|e| Fail::new("invalid_agent_view", e))?;
    if let Some(id) = view.source.strip_prefix("plugin:") {
        plugins::enabled(&client_model(client)?, id)?;
    }
    command(
        client,
        "invalid_agent_view",
        Command::AgentViewSet { view: view.clone() },
    )?;
    done(ResponseResult::AgentView {
        active: true,
        source: Some(view.source),
        label: view.label,
    })
}

pub(super) fn view_clear(
    client: &mut Client,
    p: termada_api::schema::AgentViewClearParams,
) -> Answer {
    command(
        client,
        "invalid_agent_view",
        Command::AgentViewClear { source: p.source },
    )?;
    let on = client_model(client)?.agent_view;
    done(ResponseResult::AgentView {
        active: on.is_some(),
        source: on.as_ref().map(|v| v.source.clone()),
        label: on.and_then(|v| v.label),
    })
}

pub(super) fn rename(client: &mut Client, p: termada_api::schema::AgentRenameParams) -> Answer {
    let pane = find_agent(&client_model(client)?, &p.target)?;
    script::rename(client, pane, p.name.filter(|n| !n.is_empty()))
        .map_err(|e| Fail::new("agent_rename_failed", e))?;
    agent_info(client, pane)
}

pub(super) fn start(client: &mut Client, p: termada_api::schema::AgentStartParams) -> Answer {
    let pane = find_pane(&client_model(client)?, &p.pane_id)?;
    let argv = std::iter::once(p.kind.clone())
        .chain(p.args.iter().cloned())
        .collect();
    if p.scope == Some(termada_api::schema::AgentScope::Own) {
        agent::limit(client, pane).map_err(|e| Fail::new("agent_start_failed", e))?;
    }
    agent::start(
        client,
        pane,
        Some(p.name),
        p.kind,
        p.args,
        p.timeout_ms.unwrap_or(agent::START_MS),
    )
    .map_err(|e| Fail::new("agent_start_failed", e))?;
    let (model, shown) = look(client)?;
    done(ResponseResult::AgentStarted {
        agent: gone(info::agent(&model, &shown, pane), "agent")?,
        argv,
    })
}

pub(super) fn prompt(client: &mut Client, p: termada_api::schema::AgentPromptParams) -> Answer {
    let model = client_model(client)?;
    let pane = find_agent(&model, &p.target)?;
    let until: Vec<Status> = p
        .wait
        .as_ref()
        .map(|w| w.until.iter().map(|s| status(*s)).collect())
        .unwrap_or_default();
    let settle = p.wait.as_ref().map(|w| (until.as_slice(), w.timeout_ms));
    agent::prompt(client, &model, pane, p.text, settle)
        .map_err(|e| Fail::new("agent_prompt_failed", e))?;
    let (model, shown) = look(client)?;
    done(ResponseResult::AgentPrompted {
        agent: gone(info::agent(&model, &shown, pane), "agent")?,
    })
}

pub(super) fn wait(client: &mut Client, p: termada_api::schema::AgentWaitParams) -> Answer {
    let pane = find_agent(&client_model(client)?, &p.target)?;
    let until: Vec<Status> = p.until.iter().map(|s| status(*s)).collect();
    agent::wait_for(client, pane, &until, p.timeout_ms, p.timeout_ms)
        .map_err(|e| Fail::new("timeout", e))?;
    agent_info(client, pane)
}

pub(super) fn message(client: &mut Client, p: termada_api::schema::AgentMessageParams) -> Answer {
    let model = client_model(client)?;
    let to = find_agent(&model, &p.target)?;
    let from = p.from_pane_id.map(|p| find_pane(&model, &p)).transpose()?;
    let mode = match p.mode.unwrap_or_default() {
        termada_api::schema::AgentMessageMode::Auto => termada_proto::MessageMode::Auto,
        termada_api::schema::AgentMessageMode::Steer => termada_proto::MessageMode::Steer,
        termada_api::schema::AgentMessageMode::Queue => termada_proto::MessageMode::Queue,
        termada_api::schema::AgentMessageMode::Interrupt => termada_proto::MessageMode::Interrupt,
    };
    let outcome = agent::message(client, to, from, None, p.text, mode, None)
        .map_err(|e| Fail::new("agent_message_failed", e))?;
    done(ResponseResult::AgentMessaged { outcome })
}
