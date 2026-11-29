//! Prints agents, their history and why they show a state.

use super::*;

/// Prints one agent as a line for people.
pub(super) fn print_row(row: &AgentRow) {
    println!(
        "{}  {}  {} {}  {}",
        row.pane,
        row.name.as_deref().unwrap_or("-"),
        row.agent,
        row.status.word(),
        row.cwd.display()
    );
}

/// Prints `row` as JSON or for people.
pub(crate) fn show(row: &AgentRow, json: bool) -> anyhow::Result<()> {
    if json {
        return print_json(row);
    }
    print_row(row);
    Ok(())
}

/// Prints `explain`: the decision, and
/// with `verbose` every rule. Adapted from Herdr's `src/cli/agent.rs`
/// (`print_agent_explain_text`; Copyright Herdr contributors, Apache-2.0;
/// see NOTICE).
pub(super) fn print_explain(explain: &Explain, verbose: bool) {
    println!("agent: {}", explain.agent);
    println!("state: {}", explain.state.word());
    println!(
        "manifest: {} {}",
        explain.source.as_deref().unwrap_or("none"),
        explain.version.as_deref().unwrap_or("unknown")
    );
    let matched = explain
        .matched
        .as_ref()
        .and_then(|id| explain.rules.iter().find(|r| &r.id == id));
    match matched {
        Some(rule) => {
            println!(
                "rule: {} (region={} priority={})",
                rule.id, rule.region, rule.priority
            );
            if !rule.region_preview.is_empty() {
                println!("evidence: {:?}", rule.region_preview);
            }
        }
        None => println!("rule: none"),
    }
    if let Some(reason) = &explain.fallback_reason {
        println!("fallback_reason: {reason}");
    }
    if !verbose {
        return;
    }
    println!(
        "visible: idle={} blocker={} working={}",
        explain.visible_idle, explain.visible_blocker, explain.visible_working
    );
    if explain.rules.is_empty() {
        return;
    }
    println!("evaluated_rules:");
    for rule in &explain.rules {
        let (all, any, not) = rule.groups;
        println!(
            "  {} {} priority={} region={} state={}",
            if rule.matched { "✓" } else { "✗" },
            rule.id,
            rule.priority,
            rule.region,
            rule.state.word()
        );
        println!(
            "    matchers: contains={:?} regex={:?} line_regex={:?} all={all} any={any} not={not}",
            rule.contains, rule.regex, rule.line_regex
        );
        println!(
            "    region: bytes={} preview={:?}",
            rule.region_bytes, rule.region_preview
        );
    }
}

/// `agent explain --file`: reads `file` with `agent`'s rules, the built-in
/// ones or a local file in `manifests`, without the daemon.
pub(super) fn explain_file(
    file: &Path,
    agent: &str,
    verbose: bool,
    json: bool,
) -> anyhow::Result<()> {
    let id = termada_agents::known_agent(agent).map_err(|reason| anyhow!(reason))?;
    let screen = std::fs::read_to_string(file)
        .map_err(|e| anyhow!("cannot read {}: {e}", file.display()))?;
    for warning in
        termada_agents::use_manifests(termada_config::manifests_dir().as_deref(), Vec::new())
    {
        eprintln!("warning: {warning}");
    }
    let explain = termada_agents::explain(id, termada_agents::Input::screen(&screen));
    if json {
        return print_json(&explain);
    }
    print_explain(&explain, verbose);
    Ok(())
}

/// Prints history lines with local times; `*` marks what someone asked
/// for.
pub(super) fn print_history(lines: &[HistoryLine]) {
    let zone = jiff::tz::TimeZone::system();
    for line in lines {
        let at = jiff::Timestamp::from_millisecond(line.at_ms)
            .map(|t| {
                t.to_zoned(zone.clone())
                    .strftime("%Y-%m-%d %H:%M:%S")
                    .to_string()
            })
            .unwrap_or_default();
        let mark = if line.asked { '*' } else { ' ' };
        match &line.said {
            Some(said) => println!("{at} {mark} {}; the last said: {said}", line.what),
            None => println!("{at} {mark} {}", line.what),
        }
    }
    if lines.iter().any(|l| l.asked) {
        println!("\n* asked for by a command");
    }
}

/// Lists the threads of `pane`'s conversation, newest first,
/// marking the one that ends with the agent's last reply.
pub(super) fn list_threads(model: &Model, pane: PaneId) -> anyhow::Result<()> {
    let session = model
        .session_in(pane)
        .ok_or_else(|| anyhow!("pane {pane} runs no agent"))?;
    let agent = session.agent.as_deref().unwrap_or_default();
    if !termada_agents::can(agent, termada_proto::Ability::SplitConversations) {
        return Err(anyhow!(
            "{} has no threads to split",
            termada_agents::detect::name(agent)
        ));
    }
    let path = session
        .agent_session_path
        .as_ref()
        .ok_or_else(|| anyhow!("Termada has not heard where this conversation is saved"))?;
    let text = std::fs::read_to_string(path)
        .map_err(|e| anyhow!("cannot read {}: {e}", path.display()))?;
    let threads = termada_agents::thread::claude_threads(&text);
    let own = session
        .last_summary
        .as_deref()
        .and_then(|said| termada_agents::thread::thread_ending_with(&threads, said))
        .map(|t| t.leaf.clone());
    for t in threads.iter().take(THREADS_LISTED) {
        let mark = if own.as_deref() == Some(t.leaf.as_str()) {
            "  ← this agent's"
        } else {
            ""
        };
        println!(
            "{}  {}{mark}",
            &t.leaf[..t.leaf.len().min(8)],
            t.at.as_deref().unwrap_or("?")
        );
        if let Some(p) = &t.prompt {
            println!("    asked: {p}");
        }
        if let Some(r) = &t.reply {
            println!("    said:  {r}");
        }
    }
    if let Some(older) = threads.len().checked_sub(THREADS_LISTED).filter(|n| *n > 0) {
        println!("\n{older} older threads; --thread takes any of them");
    }
    for other in model.sharing(pane) {
        println!("\npane {other} resumed this conversation too");
    }
    Ok(())
}

/// How many threads `agent split --list` shows, the newest.
pub(super) const THREADS_LISTED: usize = 10;

/// One agent in `termada agent versions`: its name in a column `width`
/// wide, its version and what installed it, then what is on offer.
pub(super) fn version_line(t: &Tool, width: usize) -> String {
    let have = match (&t.version, &t.by) {
        _ if t.installing => "installing…".to_owned(),
        _ if !t.installed => "not installed".to_owned(),
        (Some(v), Some(by)) => format!("{v} by {by}"),
        (Some(v), None) => v.clone(),
        (None, Some(by)) => format!("installed by {by}"),
        (None, None) => "installed".to_owned(),
    };
    let offer = match &t.latest {
        _ if t.installing => String::new(),
        _ if !t.installed && t.can_install => match &t.how {
            Some(how) => format!("termada agent install {} (with {how})", t.agent),
            None => format!("termada agent install {}", t.agent),
        },
        _ if !t.installed => t
            .why_not
            .clone()
            .unwrap_or_else(|| "cannot install here".to_owned()),
        Some(latest) if t.behind() => format!("{latest} on offer"),
        Some(_) => "up to date".to_owned(),
        None if !t.can_update => "updates itself, or as installed".to_owned(),
        None => String::new(),
    };
    format!("{:<width$}  {:<30}{offer}", t.name, have)
        .trim_end()
        .to_owned()
}

/// Prints what the daemon said.
pub(super) fn notice(done: JobDone) -> anyhow::Result<()> {
    match done {
        JobDone::Notice(text) => {
            println!("{text}");
            Ok(())
        }
        other => anyhow::bail!("the daemon answered {other:?}"),
    }
}
