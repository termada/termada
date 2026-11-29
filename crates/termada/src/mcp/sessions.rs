//! Lists, searches and reads agents' conversations, live, archived or
//! ended, on this machine and the paired ones.

use termada_proto::{Query, QueryReply, SESSIONS_MINOR, SessionFilter, SessionHit, SessionTurns};

use super::*;

/// How many sessions `list_sessions` shows by default, and at most.
const LISTED: u32 = 20;
const LISTED_MAX: u32 = 100;

/// How many sessions `search_sessions` shows by default, and at most.
const FOUND: u32 = 10;
const FOUND_MAX: u32 = 50;

/// How many turns `read_session` shows by default, and at most.
const TURNS: u32 = 10;
const TURNS_MAX: u32 = 50;

/// How many characters of a prompt or reply `read_session` shows by
/// default, and at most.
const CHARS: usize = 4_000;
const CHARS_MAX: usize = 64 * 1024;

/// `list_sessions`'s and `search_sessions`'s arguments.
#[derive(Debug, Deserialize)]
pub(crate) struct FindArgs {
    #[serde(default)]
    pub(crate) query: Option<String>,
    #[serde(default)]
    pub(crate) agent: Option<String>,
    #[serde(default)]
    pub(crate) folder: Option<String>,
    #[serde(default)]
    pub(crate) before: Option<i64>,
    #[serde(default)]
    pub(crate) limit: Option<u32>,
}

/// `read_session`'s arguments.
#[derive(Debug, Deserialize)]
pub(crate) struct ReadSessionArgs {
    pub(crate) session: String,
    #[serde(default)]
    pub(crate) turn: Option<u32>,
    #[serde(default)]
    pub(crate) count: Option<u32>,
    #[serde(default)]
    pub(crate) max_chars: Option<usize>,
}

/// One machine's daemon to ask: its name (`None` for this one), a
/// connection, and its model.
pub(crate) type Asked<'a> = (Option<&'a str>, &'a mut Client, &'a Model);

/// The filter `args` ask for; a search needs words.
fn filter_of(args: FindArgs, search: bool) -> anyhow::Result<SessionFilter> {
    let query = args.query.unwrap_or_default();
    let terms = termada_proto::terms(&query);
    if search && terms.is_empty() {
        return Err(anyhow!("query is the words to search for"));
    }
    let (default, max) = if search {
        (FOUND, FOUND_MAX)
    } else {
        (LISTED, LISTED_MAX)
    };
    Ok(SessionFilter {
        terms,
        agent: args.agent.filter(|a| !a.trim().is_empty()),
        folder: args.folder.filter(|f| !f.trim().is_empty()),
        before_ms: args.before,
        limit: args.limit.unwrap_or(default).clamp(1, max),
    })
}

/// One machine's answer to `filter`.
fn ask_sessions(
    client: &mut Client,
    filter: &SessionFilter,
) -> anyhow::Result<(Vec<SessionHit>, bool, bool)> {
    if client.server_minor() < SESSIONS_MINOR {
        return Err(anyhow!(
            "Termada there is too old to list sessions; it lists them once updated"
        ));
    }
    match client.query(Query::Sessions(filter.clone()))? {
        QueryReply::Sessions {
            hits,
            more,
            indexing,
        } => Ok((hits, more, indexing)),
        _ => Err(anyhow!("Termada answered with something else")),
    }
}

/// The sessions `args` ask for on `client`'s machine, as JSON.
pub(crate) fn sessions_json(client: &mut Client, args: FindArgs) -> anyhow::Result<Value> {
    let search = args.query.as_deref().is_some_and(|q| !q.trim().is_empty());
    let (hits, more, indexing) = ask_sessions(client, &filter_of(args, search)?)?;
    Ok(json!({ "sessions": hits, "more": more, "indexing": indexing }))
}

/// The turns `args` ask for on `client`'s machine, as JSON.
pub(crate) fn turns_json(
    client: &mut Client,
    model: &Model,
    args: ReadSessionArgs,
) -> anyhow::Result<Value> {
    Ok(serde_json::to_value(ask_turns(client, model, &args)?)?)
}

/// `list_sessions`'s text, or `search_sessions`'s when `search`.
pub(crate) fn find(
    paths: &Paths,
    (machine, client, model): Asked,
    args: FindArgs,
    search: bool,
) -> anyhow::Result<String> {
    let filter = filter_of(args, search)?;
    let mut out = vec![listed(client, model, &filter, search)];
    match machine {
        Some(m) => out[0] = format!("On {m}:\n{}", out[0]),
        None => {
            let (reached, unreached) = paired(paths);
            for mut far in reached {
                let text = listed(&mut far.client, &far.model, &filter, search);
                out.push(format!("On {}:\n{text}", far.machine));
            }
            if !unreached.is_empty() {
                out.push(format!("Not answering: {}.", unreached.join("; ")));
            }
        }
    }
    Ok(out.join("\n\n"))
}

/// One machine's sessions as `filter` finds them, in words.
fn listed(client: &mut Client, model: &Model, filter: &SessionFilter, search: bool) -> String {
    let (hits, more, indexing) = match ask_sessions(client, filter) {
        Ok(answer) => answer,
        Err(e) => return format!("Sessions cannot be listed: {e:#}"),
    };
    let now = now_ms();
    let mut out = Vec::new();
    if hits.is_empty() {
        out.push(if search {
            "No session holds every one of those words.".to_owned()
        } else {
            "No session.".to_owned()
        });
    }
    for hit in &hits {
        out.push(line(model, hit, now));
        let about = hit.title.as_ref().or(hit.first_prompt.as_ref());
        if let Some(about) = about {
            out.push(format!("    {}", one_line(about)));
        }
        if search {
            for m in &hit.matches {
                out.push(format!(
                    "    turn {}, {}: {}",
                    m.turn,
                    if m.in_reply { "agent" } else { "prompt" },
                    m.snippet
                ));
            }
            let unshown = (hit.matched_turns as usize).saturating_sub(hit.matches.len());
            if unshown > 0 {
                out.push(format!("    and {unshown} more turns"));
            }
        }
    }
    if more && let Some(last) = hits.last().and_then(|h| h.last_ms) {
        out.push(format!(
            "More match; the same call with before {last} shows older ones."
        ));
    }
    if indexing {
        out.push(
            "Transcripts were being read when this ran, so the newest turns may be missing."
                .to_owned(),
        );
    }
    out.join("\n")
}

/// A session's first line: its ID, agent, where it is, when it was last
/// active, its folder and branch, and its length.
fn line(model: &Model, hit: &SessionHit, now: i64) -> String {
    format!(
        "{}  {}  {}  {}  {}{}  {} turns",
        hit.id,
        hit.agent,
        place(model, hit),
        hit.last_ms
            .map_or("at no known time".into(), |ms| ago(now, ms)),
        hit.folder
            .as_deref()
            .map_or("(folder unknown)".into(), |f| f.display().to_string()),
        hit.branch
            .as_ref()
            .map(|b| format!(" ({b})"))
            .unwrap_or_default(),
        hit.turns
    )
}

/// Where a session is: running in a pane, archived, or ended.
fn place(model: &Model, hit: &SessionHit) -> String {
    if let Some(pane) = hit.pane
        && let Some(row) = agent::row(model, pane)
    {
        return format!(
            "running as {}, {}",
            agent::name_of(model, pane),
            row.status.word()
        );
    }
    if hit.archived.is_some() {
        return "archived".into();
    }
    "ended".into()
}

/// `read_session`'s text: the session on `machine`, else on this
/// machine, then on each paired one that has it.
pub(crate) fn read_session(
    paths: &Paths,
    (machine, client, model): Asked,
    args: ReadSessionArgs,
) -> anyhow::Result<String> {
    let chars = args.max_chars.unwrap_or(CHARS).clamp(1, CHARS_MAX);
    let ask = |client: &mut Client, model: &Model| ask_turns(client, model, &args);
    let here = ask(client, model);
    let (turns, model, on) = match (here, machine) {
        (Ok(turns), _) => (turns, model.clone(), machine.map(str::to_owned)),
        (Err(e), Some(_)) => return Err(e),
        (Err(e), None) => {
            let (reached, _) = paired(paths);
            let mut found = None;
            for mut far in reached {
                if let Ok(turns) = ask(&mut far.client, &far.model) {
                    found = Some((turns, far.model, Some(far.machine)));
                    break;
                }
            }
            found.ok_or(e)?
        }
    };
    Ok(shown(&model, &turns, on.as_deref(), chars))
}

/// The turns `args` ask for, from `client`'s machine.
fn ask_turns(
    client: &mut Client,
    model: &Model,
    args: &ReadSessionArgs,
) -> anyhow::Result<SessionTurns> {
    let id = conversation(model, &args.session)?;
    if client.server_minor() < SESSIONS_MINOR {
        return Err(anyhow!(
            "Termada there is too old to read sessions; it reads them once updated"
        ));
    }
    let count = args.count.unwrap_or(TURNS).clamp(1, TURNS_MAX);
    match client.query(Query::SessionTurns {
        id,
        from: args.turn,
        count,
    })? {
        QueryReply::SessionTurns(turns) => Ok(turns),
        _ => Err(anyhow!("Termada answered with something else")),
    }
}

/// The conversation ID `session` names: a running agent's, by its name
/// or pane, else `session` itself as an ID or the start of one.
fn conversation(model: &Model, session: &str) -> anyhow::Result<String> {
    let session = session.trim();
    match agent::resolve(model, session) {
        Ok(pane) => model
            .session_in(pane)
            .and_then(|s| s.agent_session_id.clone())
            .ok_or_else(|| anyhow!("{session} has not said which conversation it is on yet")),
        Err(_) => Ok(session.to_owned()),
    }
}

/// `turns` in words, each prompt and reply cut to `chars` characters.
fn shown(model: &Model, turns: &SessionTurns, machine: Option<&str>, chars: usize) -> String {
    let now = now_ms();
    let s = &turns.session;
    let mut out = vec![line(model, s, now)];
    if let Some(m) = machine {
        out[0].push_str(&format!(", on {m}"));
    }
    if let Some(title) = &s.title {
        out.push(format!("Title: {}", one_line(title)));
    }
    out.push(format!("Transcript: {}", s.transcript.display()));
    let (Some(first), Some(last)) = (turns.turns.first(), turns.turns.last()) else {
        out.push("It has no turns there.".to_owned());
        return out.join("\n");
    };
    out.push(format!(
        "Turns {}–{} of {}, oldest first:",
        first.number, last.number, s.turns
    ));
    for t in &turns.turns {
        let mut head = format!("\nTurn {}", t.number);
        if let Some(ms) = t.at_ms {
            head.push_str(&format!(", {}", ago(now, ms)));
        }
        if t.compacted {
            head.push_str(", before the agent compacted its conversation");
        }
        out.push(format!("{head}:"));
        out.push(format!("Prompt: {}", cut(&t.prompt, chars)));
        out.push(format!(
            "Agent: {}",
            if t.reply.is_empty() {
                "(none yet)".to_owned()
            } else {
                cut(&t.reply, chars)
            }
        ));
    }
    let mut after = Vec::new();
    if first.number > 1 {
        let back = first.number.saturating_sub(TURNS).max(1);
        after.push(format!("turn {back} shows earlier turns"));
    }
    if last.number < s.turns {
        after.push(format!("turn {} shows later ones", last.number + 1));
    }
    if !after.is_empty() {
        out.push(format!(
            "\nread_session (or `termada agent session --turn`) with {}.",
            after.join("; ")
        ));
    }
    out.join("\n")
}

/// `text` cut to `max` characters, saying how much was left out.
fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!(
            "{}… ({} more characters; max_chars shows more)",
            &text[..at],
            text[at..].chars().count()
        ),
        None => text.to_owned(),
    }
}
