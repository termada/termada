//! Reads agents for the list and read tools.

use super::*;

/// `list_agents`'s text: who this is, then every other agent the query
/// matches, the most recently active first.
pub(super) fn list(model: &Model, query: Option<&str>, caller: Caller) -> String {
    let mine = caller.pane;
    let words: Vec<String> = query
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let now = now_ms();
    let mut out = Vec::new();
    if let Some(pane) = mine
        && let Some(me) = agent::row(model, pane)
    {
        out.push(format!(
            "You are {} ({}), pane {}.",
            agent::name_of(model, pane),
            me.agent,
            me.pane
        ));
    }
    out.extend(undelivered(model, mine, now));
    let found = agent::find(model, &words, mine);
    if found.is_empty() {
        out.push(if words.is_empty() {
            "No other agent is running.".to_owned()
        } else {
            format!("No other agent matches {}.", words.join(" "))
        });
    }
    for f in &found {
        let a = &f.agent;
        out.push(format!(
            "{}  {}  {}  {}  {}{}",
            a.name.as_deref().unwrap_or(&a.pane),
            a.agent,
            a.status.word(),
            ago(now, f.changed_ms),
            a.cwd.display(),
            f.branch
                .as_ref()
                .map(|b| format!(" ({b})"))
                .unwrap_or_default(),
        ));
        if let Ok(pane) = a.pane.parse::<PaneId>()
            && agent::leads::leads(model, pane, caller.pane, caller.far)
        {
            out.push("    your worker".to_owned());
        }
        if let Some(title) = &a.title {
            out.push(format!("    title: {title}"));
        }
        if let Some(group) = &a.group {
            out.push(format!("    group: {group}"));
        }
        if let Some(prompt) = &f.prompt {
            out.push(format!("    prompt: {prompt}"));
        }
    }
    out.join("\n")
}

/// How many of the caller's undelivered messages `list_agents` shows.
pub(super) const UNDELIVERED_SHOWN: usize = 5;

/// The caller's messages that have not arrived, newest first: those still
/// waiting, and those that failed, with why. Its receiver may be gone.
pub(super) fn undelivered(model: &Model, mine: Option<PaneId>, now: i64) -> Vec<String> {
    let mut lost: Vec<_> = model
        .messages
        .values()
        .filter(|m| mine.is_some() && m.from.as_ref().map(|f| f.pane) == mine)
        .filter(|m| m.status != MessageStatus::Delivered)
        .collect();
    lost.sort_by_key(|m| std::cmp::Reverse((m.created_ms, m.id)));
    if lost.is_empty() {
        return Vec::new();
    }
    let mut out = vec!["Your messages that have not arrived:".to_owned()];
    out.extend(lost.iter().take(UNDELIVERED_SHOWN).map(|m| {
        format!(
            "  to {}, {}, {}: {}",
            m.to_name,
            ago(now, m.created_ms),
            state(m),
            one_line(&m.text)
        )
    }));
    out
}

/// A message's status in words, with why when it failed.
pub(super) fn state(m: &AgentMessage) -> String {
    match m.status {
        MessageStatus::Failed => {
            format!("failed: {}", m.reason.as_deref().unwrap_or("not delivered"))
        }
        other => other.word().to_owned(),
    }
}

/// `read_agent`'s text for the agent in `pane`.
pub(super) fn read(model: &Model, pane: PaneId, caller: Caller, screen: Option<&str>) -> String {
    let mine = caller.pane;
    let now = now_ms();
    let ago = |ms: i64| ago(now, ms);
    let name = agent::name_of(model, pane);
    let mut out = Vec::new();
    let (Some(row), Some(session)) = (agent::row(model, pane), model.session_in(pane)) else {
        return format!("{name} runs no agent now.");
    };
    out.push(format!(
        "{name} ({}), pane {}: {}, last change {}.",
        row.agent,
        row.pane,
        row.status.word(),
        ago(session.last_change_ms)
    ));
    if let Some(p) = &session.pending {
        let what = match p.kind {
            PendingKind::Permission => "permission to use a tool",
            PendingKind::Question => "an answer to its question",
            PendingKind::Plan => "approval of its plan",
            PendingKind::Other => "its user",
        };
        out.push(format!(
            "Waiting {} for {what}{}",
            ago(p.since_ms),
            p.message
                .as_deref()
                .map(|m| format!(": {}", one_line(m)))
                .unwrap_or_default()
        ));
        out.extend(super::leading::asks(model, pane));
    }
    if let Some(title) = &row.title {
        out.push(format!("Title: {title}"));
    }
    let branch = model.pane_git.get(&pane).or_else(|| {
        model
            .workspace_of(pane)
            .and_then(|w| model.git.get(&w))
            .map(|g| &g.branch)
    });
    out.push(format!(
        "Folder: {}{}",
        row.cwd.display(),
        branch.map(|b| format!(" (branch {b})")).unwrap_or_default()
    ));
    let turns = model.turns_of(session.id);
    if let Some(t) = turns.first().filter(|t| t.ended_ms.is_none()) {
        out.push(format!(
            "Working since {} on: {}",
            ago(t.started_ms),
            t.prompt
                .as_deref()
                .map_or("(prompt not reported)".into(), one_line)
        ));
    }
    if let Some(last) = &session.last_summary {
        out.push(format!("Its last message: {}", one_line(last)));
    }
    let ended: Vec<_> = turns
        .iter()
        .filter(|t| t.ended_ms.is_some())
        .take(TURNS_SHOWN)
        .collect();
    if !ended.is_empty() {
        out.push("Recent turns, newest first:".into());
    }
    for t in ended {
        let how = match t.outcome {
            Some(TurnOutcome::Finished) => "finished",
            Some(TurnOutcome::Interrupted) => "interrupted",
            Some(TurnOutcome::Failed) => "failed",
            None => "ended",
        };
        out.push(format!(
            "  {} {how} {}: {}",
            t.number,
            ago(t.ended_ms.unwrap_or(t.started_ms)),
            t.prompt
                .as_deref()
                .map_or("(prompt not reported)".into(), one_line)
        ));
        if !t.authored.is_empty() {
            let files: Vec<String> = t
                .authored
                .iter()
                .take(FILES_SHOWN)
                .map(|f| f.strip_prefix(&row.cwd).unwrap_or(f).display().to_string())
                .collect();
            let more = t.authored.len().saturating_sub(FILES_SHOWN);
            out.push(format!(
                "     wrote {}{}",
                files.join(", "),
                if more > 0 {
                    format!(" and {more} more")
                } else {
                    String::new()
                }
            ));
        }
        if let Some(summary) = &t.summary {
            out.push(format!("     said: {}", one_line(summary)));
        }
    }
    let between: Vec<_> = model
        .messages
        .values()
        .filter(|m| {
            let by_caller = match (mine, caller.far, &m.from_far) {
                (Some(_), _, _) => m.from.as_ref().map(|f| f.pane) == mine,
                (None, Some(me), Some(far)) => far.is(me),
                (None, ..) => false,
            };
            let from_it = m.from.as_ref().is_some_and(|f| f.pane == pane)
                && mine
                    .and_then(|me| model.session_in(me))
                    .is_some_and(|s| s.id == m.to);
            (m.to == session.id && by_caller) || from_it
        })
        .collect();
    if !between.is_empty() {
        out.push("Messages between you:".into());
    }
    for m in between {
        let way = if m.to == session.id {
            format!("you to {name}")
        } else {
            format!("{name} to you")
        };
        out.push(format!(
            "  {way}, {}, {}: {}",
            ago(m.created_ms),
            state(m),
            one_line(&m.text)
        ));
        match (&m.result_schema, &m.result) {
            (_, Some(result)) => out.push(format!("    its result: {result}")),
            (Some(_), None) => out.push("    asked for a result; none given yet".to_owned()),
            (None, None) => {}
        }
    }
    if let Some(screen) = screen {
        out.push(format!("Its screen, last lines:\n{}", screen.trim_end()));
    }
    out.join("\n")
}

/// `text` on one line, cut to about 300 characters.
pub(crate) fn one_line(text: &str) -> String {
    const MAX: usize = 300;
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(MAX) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line,
    }
}
