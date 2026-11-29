//! One question put to an agent: the `ask` command of its built-in
//! manifest, run once through the user's login shell in an empty folder
//! with Termada's hooks off, so it uses no tools, saves nothing and shows
//! no chat.

use std::path::Path;
use std::time::Duration;

use crate::identity::{identities, identity};
use crate::resume::shell_command;
use crate::tools::{MARK, run};

/// Set to [`HOOKS_OFF`] for an asked agent, so its Termada hooks report
/// nothing.
pub const HOOKS_ENV: &str = "TERMADA_HOOKS";
/// See [`HOOKS_ENV`].
pub const HOOKS_OFF: &str = "off";

/// The agents that can be asked, in catalog order.
pub fn askable() -> impl Iterator<Item = &'static str> {
    identities()
        .filter(|(_, i)| !i.agent.ask.is_empty())
        .map(|(id, _)| id)
}

/// Asks `agent` `prompt` with `model`, else its manifest's, from the empty
/// folder `folder`, through the login shell `shell`, for at most `limit`;
/// its answer, or why there is none.
pub fn ask(
    shell: &Path,
    agent: &str,
    model: Option<&str>,
    prompt: &str,
    folder: &Path,
    limit: Duration,
) -> Result<String, String> {
    let facts = &identity(agent)
        .filter(|i| !i.agent.ask.is_empty())
        .ok_or_else(|| format!("{agent} cannot be asked"))?
        .agent;
    let model = model
        .or(facts.ask_model.as_deref())
        .ok_or_else(|| format!("{agent} needs a model to be asked"))?;
    let argv: Vec<String> = facts
        .ask
        .iter()
        .map(|word| match word.as_str() {
            "{prompt}" => prompt.to_owned(),
            "{model}" => model.to_owned(),
            _ => word.clone(),
        })
        .collect();
    // The mark sets the answer apart from whatever the login shell prints
    // first; `exec` lets the time limit stop the agent, not only its shell.
    let script = format!(
        "export {HOOKS_ENV}={HOOKS_OFF}\ncd {} || exit 1\necho {MARK}\nexec {}\n",
        shell_command(&[folder.display().to_string()]),
        shell_command(&argv)
    );
    let out = run(shell, &script, limit)?;
    let answer = out
        .rsplit_once(&format!("{MARK}\n"))
        .map_or(out.as_str(), |(_, after)| after)
        .trim();
    if answer.is_empty() {
        return Err(format!("{agent} answered nothing"));
    }
    Ok(answer.to_owned())
}
