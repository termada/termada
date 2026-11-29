//! Finds agents by what they were asked.

use super::*;
use termada_proto::fold;

/// How many of an agent's newest prompts `agent find` searches.
pub(super) const PROMPTS_SEARCHED: usize = 20;

/// About how many characters of a prompt `agent find` shows.
pub(super) const SNIPPET_CHARS: usize = 96;

/// One agent `agent find` found, as `--json` prints it.
#[derive(Debug, Serialize)]
pub(crate) struct Found {
    #[serde(flatten)]
    pub(crate) agent: AgentRow,
    pub(crate) branch: Option<String>,
    /// When anything on its row last changed (Unix milliseconds).
    pub(crate) changed_ms: i64,
    /// The newest searched prompt holding a word (with no words, the
    /// newest prompt), on one line and cut short.
    pub(crate) prompt: Option<String>,
}

/// `text` on one line, cut to about [`SNIPPET_CHARS`] characters from just
/// before the first of `words` it holds. `words` are folded.
pub(super) fn snippet(text: &str, words: &[String]) -> String {
    termada_proto::snippet(text, words, SNIPPET_CHARS)
}

/// The agents holding every one of `words`, except `caller`'s, the most
/// recently active first; with no words, every agent but `caller`'s.
pub(crate) fn find(model: &Model, words: &[String], caller: Option<PaneId>) -> Vec<Found> {
    let words: Vec<String> = words.iter().map(|w| fold(w)).collect();
    let mut found: Vec<Found> = script::pane_order(model)
        .into_iter()
        .filter(|pane| Some(*pane) != caller)
        .filter_map(|pane| {
            let agent = row(model, pane)?;
            let session = model.session_in(pane)?;
            let workspace = model.workspace_of(pane)?;
            let branch = model
                .pane_git
                .get(&pane)
                .or_else(|| model.git.get(&workspace).map(|g| &g.branch))
                .cloned();
            let prompts: Vec<&str> = model
                .turns_of(session.id)
                .into_iter()
                .filter_map(|t| t.prompt.as_deref())
                .take(PROMPTS_SEARCHED)
                .collect();
            let cwd = agent.cwd.to_string_lossy();
            let fields = [
                agent.name.as_deref(),
                Some(agent.agent.as_str()),
                agent.title.as_deref(),
                Some(&*cwd),
                model.workspaces.get(&workspace).map(|w| w.label.as_str()),
                branch.as_deref(),
                session.last_summary.as_deref(),
            ];
            let all = fold(
                &fields
                    .into_iter()
                    .flatten()
                    .chain(prompts.iter().copied())
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
            if !words.iter().all(|w| all.contains(w.as_str())) {
                return None;
            }
            let prompt = prompts
                .iter()
                .find(|p| {
                    let p = fold(p);
                    words.is_empty() || words.iter().any(|w| p.contains(w.as_str()))
                })
                .map(|p| snippet(p, &words));
            Some(Found {
                agent,
                branch,
                changed_ms: session.last_change_ms,
                prompt,
            })
        })
        .collect();
    found.sort_by_key(|f| std::cmp::Reverse(f.changed_ms));
    found
}

/// Prints what `agent find` found for people.
pub(super) fn print_found(found: &[Found]) {
    let now = now_ms();
    for f in found {
        let a = &f.agent;
        println!(
            "{}  {}  {} {}  {}{}  {}",
            a.pane,
            a.name.as_deref().unwrap_or("-"),
            a.agent,
            a.status.word(),
            a.cwd.display(),
            f.branch
                .as_ref()
                .map(|b| format!(" ({b})"))
                .unwrap_or_default(),
            termada_tui::navigator::age(now, f.changed_ms)
        );
        if let Some(title) = &a.title {
            println!("    {title}");
        }
        if let Some(prompt) = &f.prompt {
            println!("    > {prompt}");
        }
    }
}
