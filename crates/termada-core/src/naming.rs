//! Names each chat once, from its first prompt, by asking one agent (see
//! [`termada_agents::ask`]): the one `[naming] model` names, else the first
//! agent here that can be asked. A chat the user named, or one named
//! already, is left alone; one the namer cannot name keeps its first prompt
//! as its name.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use termada_config::{Namer, NamingConfig};
use termada_proto::{Model, SessionId};
use tokio::sync::broadcast::error::RecvError;

use crate::core::CoreHandle;
use crate::pane_actor::{Fact, Facts};
use crate::store::Store;

/// The rules every namer is given.
const RULES: &str = "\
Give a short name for the user's task inside <user_request>...</user_request> \
so the user will recognize this chat later.
Return a JSON object with one field, \"title\", containing only the name on
one line of plain text. Never name these naming instructions.

The name says what the work is about and what should come of it, not
the steps asked for.
- Make it a short noun phrase, not an instruction: \"Login Timeout
  Fix\", not \"Fix the Login Timeout on Staging\".
- Write it like the user's names listed below: as long, as worded and
  as capitalized. With none listed, use 2 to 5 words in Title Case.
- Say what changes in the product; a pull request, branch, plan or
  report is only how it gets there.
- Leave out the agent, model, tools and output format unless the work
  is about them.
- Leave out the project's name unless the work is about it.
- No quotes, labels, ticket numbers or end punctuation.
- Write a name, never a shortened copy of the request.";

/// The most of the first prompt a namer reads.
const REQUEST_CHARS: usize = 4000;
/// The most of the user's own names given as examples.
const EXAMPLES: usize = 12;
/// The longest name kept.
const NAME_CHARS: usize = 60;
/// The most words in a name kept.
const NAME_WORDS: usize = 8;
/// How long one answer may take.
const ASK_LIMIT: Duration = Duration::from_secs(60);
/// The waits before asking again after a failed answer.
const RETRY_AFTER: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(8)];

/// Names chats as they need it, one at a time, for as long as the daemon
/// runs. A chat is tried once a run; one still unnamed after a restart is
/// tried again.
pub async fn watch(core: CoreHandle, store: Store, facts: Facts, folder: PathBuf) {
    let mut events = core.subscribe();
    let mut tried: HashSet<SessionId> = HashSet::new();
    loop {
        let Ok(model) = store.model().await else {
            return;
        };
        for (session, request) in unnamed(&model, &tried) {
            tried.insert(session);
            let naming = crate::panes::settings().naming;
            if let Some(title) = name(&model, session, &request, &naming, &folder).await {
                let _ = facts.send(Fact::Named { session, title });
            }
        }
        match events.recv().await {
            Ok(_) | Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => return,
        }
        while events.try_recv().is_ok() {}
    }
}

/// The chats an agent runs in that nobody has named and that have a first
/// prompt, with that prompt; leaving out those in `tried`.
fn unnamed(model: &Model, tried: &HashSet<SessionId>) -> Vec<(SessionId, String)> {
    model
        .sessions
        .values()
        .filter(|s| s.agent.is_some() && s.title.is_none() && !tried.contains(&s.id))
        .filter(|s| model.panes.get(&s.pane).is_some_and(|p| p.label.is_none()))
        .filter_map(|s| Some((s.id, model.first_prompt(s.id)?.to_owned())))
        .collect()
}

/// A name for `session` from its first prompt `request`, or `None` when
/// naming is off or the namer gave none.
async fn name(
    model: &Model,
    session: SessionId,
    request: &str,
    naming: &NamingConfig,
    folder: &Path,
) -> Option<String> {
    let (agent, chosen_model) = match &naming.namer {
        Namer::Off => return None,
        Namer::Agent { agent, model } => (agent.clone(), model.clone()),
        Namer::Auto => (first_askable().await?, None),
    };
    let prompt = prompt(model, session, request, naming.instructions.as_deref());
    let shell = crate::tools::login_shell();
    let folder = folder.to_path_buf();
    let mut waits = RETRY_AFTER.iter();
    loop {
        let (shell, agent_id, asked, prompt, folder) = (
            shell.clone(),
            agent.clone(),
            chosen_model.clone(),
            prompt.clone(),
            folder.clone(),
        );
        let answer = crate::blocking(move || {
            std::fs::create_dir_all(&folder)
                .map_err(|e| format!("cannot make {}: {e}", folder.display()))?;
            termada_agents::ask::ask(
                &shell,
                &agent_id,
                asked.as_deref(),
                &prompt,
                &folder,
                ASK_LIMIT,
            )
        })
        .await
        .and_then(|said| read_title(&said));
        match (answer, waits.next()) {
            (Ok(title), _) => return Some(title),
            (Err(why), Some(wait)) => {
                tracing::debug!(%agent, %why, "naming a chat failed; trying again");
                tokio::time::sleep(*wait).await;
            }
            (Err(why), None) => {
                tracing::warn!(%agent, %why, "could not name a chat");
                return None;
            }
        }
    }
}

/// The first agent here, in catalog order, that can be asked.
async fn first_askable() -> Option<String> {
    for agent in termada_agents::ask::askable() {
        if crate::tools::found(agent).await == Some(true) {
            return Some(agent.to_owned());
        }
    }
    tracing::debug!("no agent here can name chats");
    None
}

/// What the namer is asked: the rules, the user's own names and words, the
/// project, and the request.
fn prompt(model: &Model, session: SessionId, request: &str, instructions: Option<&str>) -> String {
    let mut own: Vec<&str> = Vec::new();
    for label in model.panes.values().filter_map(|p| p.label.as_deref()) {
        if own.len() < EXAMPLES && !own.contains(&label) {
            own.push(label);
        }
    }
    let project = model
        .sessions
        .get(&session)
        .and_then(|s| model.panes.get(&s.pane))
        .and_then(|p| p.cwd.file_name())
        .map(|n| n.to_string_lossy().into_owned());
    let request: String = request.chars().take(REQUEST_CHARS).collect();
    let mut prompt = format!("{RULES}\n\n");
    if !own.is_empty() {
        prompt.push_str(&format!("User's own names: {}\n", own.join(" · ")));
    }
    if let Some(words) = instructions {
        prompt.push_str(&format!("User's instructions: {}\n", words.trim()));
    }
    if let Some(project) = project {
        prompt.push_str(&format!("Project: {project}\n"));
    }
    prompt.push_str(&format!(
        "<user_request>\n{}\n</user_request>\n",
        request.trim()
    ));
    prompt
}

/// Only the requested field can name a chat. Keep the answer out of logs.
fn read_title(answer: &str) -> Result<String, String> {
    #[derive(serde::Deserialize)]
    struct Reply {
        title: String,
    }
    // A helper may print metadata before the final object. Require one
    // complete object from there on. Serde also accepts arrays for structs.
    let object = answer.trim_start_matches(|c| !matches!(c, '{' | '['));
    if !object.starts_with('{') {
        return Err("expected a JSON object containing a title".to_owned());
    }
    let decode = |json: &str| {
        serde_json::from_str::<Reply>(json).map_err(|err| {
            format!(
                "expected a string title in JSON at line {}, column {}",
                err.line(),
                err.column()
            )
        })
    };
    let Reply { title } = decode(object)?;
    // Some helpers encode the title object a second time inside the field.
    let title = if title.trim_start().starts_with('{') {
        decode(&title)?.title
    } else {
        title
    };
    checked(&title).ok_or_else(|| "expected a short, plain-text chat name".to_owned())
}

/// Check the whole title before removing quotes, a label or end punctuation.
fn checked(answer: &str) -> Option<String> {
    if answer.contains(char::is_control) || answer.contains(['\u{2028}', '\u{2029}']) {
        return None;
    }
    let line = answer.trim();
    let line = ["name:", "title:"]
        .iter()
        .find_map(|label| {
            line.get(..label.len())
                .filter(|head| head.eq_ignore_ascii_case(label))
                .map(|_| &line[label.len()..])
        })
        .unwrap_or(line);
    let quotes: &[char] = &['"', '\'', '`', '“', '”', '‘', '’', '*'];
    let line = line
        .trim()
        .trim_matches(quotes)
        .trim_end_matches(['.', '!', '?', ':', ';', ','])
        .trim_matches(quotes)
        .trim();
    if line.starts_with(['{', '['])
        || line
            .split_once('<')
            .is_some_and(|(_, tail)| tail.contains('>'))
    {
        return None;
    }
    let words: Vec<&str> = line.split_whitespace().collect();
    let name = words.join(" ");
    let no_name = [
        "title",
        "name",
        "new chat",
        "untitled",
        "chat name",
        "chat title",
        "chat naming",
        "chat naming request",
        "naming request",
        "session name",
        "session title",
    ]
    .iter()
    .any(|n| name.eq_ignore_ascii_case(n));
    (!words.is_empty()
        && words.len() <= NAME_WORDS
        && name.chars().count() <= NAME_CHARS
        && !no_name)
        .then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chat_name_is_one_line_of_plain_text() {
        for title in [
            "<thinking_mode>none</thinking_mode>",
            "Title: \"<status>ready</status>\".",
            "Usage Report\nMore details",
            "Usage \u{1b}[31mReport",
            r#"{"title":"<mode>none</mode>"}"#,
        ] {
            let answer = serde_json::json!({ "title": title });
            assert!(read_title(&answer.to_string()).is_err(), "{title:?}");
        }
        assert!(read_title("<status>ready</status>\nUsage Report").is_err());
        assert!(read_title(r#"{"result":"Usage Report"}"#).is_err());
        assert!(read_title(r#"["Usage Report"]"#).is_err());
        assert!(read_title(r#"[{"title":"Usage Report"}]"#).is_err());
        assert!(read_title(r#"{"title":"First"} {"title":"Second"}"#).is_err());
        assert!(read_title(r#"<status>{"title":"Ignored"}</status>"#).is_err());
        for answer in [
            r#"{"title":"Usage Report"}"#,
            "<thinking_mode>none</thinking_mode>\n{\"title\":\"Usage Report\"}",
            r#"{"title":"{\"title\":\"Usage Report\"}"}"#,
        ] {
            assert_eq!(
                read_title(answer).as_deref(),
                Ok("Usage Report"),
                "{answer}"
            );
        }
    }

    #[test]
    fn prompt_delimits_user_request_and_checked_rejects_meta_titles() {
        let model = Model::default();
        let built = prompt(&model, SessionId::new(), "Audit SSH timeout handling", None);
        assert!(
            built.contains("<user_request>\nAudit SSH timeout handling\n</user_request>"),
            "{built}"
        );
        for meta in [
            "Chat Naming Request",
            "naming request",
            "Chat Name",
            "Chat Title",
            "Session Title",
            "Session Name",
            "Title: Chat Naming Request.",
        ] {
            assert_eq!(checked(meta), None, "meta-title should be rejected: {meta}");
        }
        assert_eq!(
            checked("Title: \"Login Timeout Fix\"."),
            Some("Login Timeout Fix".to_owned())
        );
    }
}
