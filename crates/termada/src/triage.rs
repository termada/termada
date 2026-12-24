//! `termada triage`: a folder holding a playbook built into Termada and
//! the facts Termada knows, redacted by Termada, and an agent started in a
//! pane beside the trouble to work through them with the user.

use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use anyhow::{Context, anyhow};
use clap::Args;
use regex::Regex;
use termada_core::Paths;
use termada_proto::{
    Command, HistoryLine, Model, PaneId, Query, QueryReply, ReplyBody, SplitDirection,
};

use crate::client::{Client, running_daemon};
use crate::doctor::{Doctor, doctor_report};

/// The playbook the agent follows; `{{folder}}` and `{{issue_link}}` are
/// filled in.
const PLAYBOOK: &str = include_str!("triage/playbook.md");

/// Where a triage report is filed.
const ISSUE_LINK: &str = "https://github.com/termada/termada/issues/new?template=triage.yml";

/// What the agent started for triage is named, before a number.
const AGENT_NAME: &str = "triage";

/// `termada triage`.
#[derive(Debug, Args)]
pub struct TriageArgs {
    /// The pane in trouble: an agent's name, pane, or session. By default
    /// the first one `termada doctor` finds a problem with.
    target: Option<String>,
    /// The agent to start, by label (`claude`, `codex`). By default the
    /// agent of the pane in trouble, else the one that ran last.
    #[arg(long)]
    agent: Option<String>,
    /// Write the playbook and facts and start no agent: for when the
    /// daemon is down, or to use an agent elsewhere.
    #[arg(long)]
    files_only: bool,
}

/// Runs `termada triage`.
pub fn run(args: TriageArgs) -> anyhow::Result<()> {
    let paths = Paths::resolve()?;
    let mut client = running_daemon(&paths, "termada triage");
    let read = client.as_mut().map(Client::model);
    let report = doctor_report(&paths, client.as_mut(), read.as_ref());
    let model = match read {
        Some(Ok(model)) => Some(model),
        Some(Err(e)) => {
            println!("The daemon is running, but its projects cannot be read: {e}");
            None
        }
        None => {
            println!("The daemon is not running.");
            None
        }
    };
    let target = match (&args.target, &model) {
        (Some(target), Some(model)) => Some(crate::agent::resolve(model, target)?),
        (Some(_), None) => {
            return Err(anyhow!(
                "no pane can be named without the daemon's projects; \
                 `termada triage --files-only` still writes the facts"
            ));
        }
        (None, _) => report.sessions.first().map(|f| f.pane),
    };
    let folder = new_folder(&paths)?;
    let redact = Redactor::new(model.as_ref());
    let facts = facts(&report, client.as_mut(), model.as_ref(), target, &redact)?;
    write_private(&folder.join("facts.md"), &facts)?;
    let playbook = PLAYBOOK
        .replace("{{folder}}", &folder.display().to_string())
        .replace("{{issue_link}}", ISSUE_LINK);
    write_private(&folder.join("playbook.md"), &playbook)?;
    let ask = format!(
        "Termada triage: read {} and follow it.{}",
        folder.join("playbook.md").display(),
        target.map_or_else(String::new, |p| format!(" The pane in trouble is {p}."))
    );
    println!("Wrote the playbook and facts to {}", folder.display());
    let started = match (args.files_only, client.as_mut(), &model) {
        (false, Some(client), Some(model)) => {
            let beside = target
                .or_else(|| crate::agent::own_pane(&paths))
                .ok_or_else(|| {
                    anyhow!(
                        "doctor found nothing to look at; name the pane in trouble, \
                         or run this from a pane"
                    )
                })?;
            args.agent
                .or_else(|| model.session_in(beside)?.agent.clone())
                .or_else(|| newest_agent(model))
                .map(|kind| start(client, model, beside, kind, &ask))
        }
        (false, None, _) | (false, _, None) => {
            println!("No agent was started.");
            None
        }
        (true, ..) => None,
    };
    match started {
        Some(Ok(pane)) => {
            println!(
                "Started the triage agent in pane {pane}; it asks before it repairs anything."
            );
        }
        Some(Err(e)) => println!("Could not start the triage agent: {e:#}\nAsk any agent: {ask}"),
        None => println!("Ask any agent: {ask}"),
    }
    println!("Its report goes to {}", folder.join("report.md").display());
    Ok(())
}

/// The agent of the session that changed last.
fn newest_agent(model: &Model) -> Option<String> {
    model
        .sessions
        .values()
        .filter(|s| s.agent.is_some())
        .max_by_key(|s| s.last_change_ms)?
        .agent
        .clone()
}

/// Opens a pane beside `beside`, starts `kind` there and asks it `ask`;
/// the new pane.
fn start(
    client: &mut Client,
    model: &Model,
    beside: PaneId,
    kind: String,
    ask: &str,
) -> anyhow::Result<PaneId> {
    let reply = client.command(Command::PaneSplit {
        pane: beside,
        direction: SplitDirection::SideBySide,
        cwd: None,
        argv: Vec::new(),
        temporary: false,
    })?;
    let ReplyBody::Pane { pane } = reply else {
        return Err(anyhow!("the daemon answered a split with something else"));
    };
    let name = (1..)
        .map(|n| match n {
            1 => AGENT_NAME.to_owned(),
            n => format!("{AGENT_NAME}-{n}"),
        })
        .find(|name| model.agent_name_refusal(pane, name).is_none())
        .unwrap_or_else(|| AGENT_NAME.to_owned());
    crate::agent::start(
        client,
        pane,
        Some(name),
        kind,
        Vec::new(),
        crate::agent::START_MS,
    )
    .with_context(|| format!("in pane {pane}"))?;
    let model = client.model()?;
    crate::agent::prompt(client, &model, pane, ask.to_owned(), None)?;
    Ok(pane)
}

/// A new folder for this triage, named for now, readable by the user
/// alone.
fn new_folder(paths: &Paths) -> anyhow::Result<PathBuf> {
    let parent = paths.data.join("triage");
    termada_support::fs::create_private_dir(&parent, true)
        .with_context(|| format!("cannot make {}", parent.display()))?;
    let stamp = jiff::Zoned::now().strftime("%Y-%m-%d-%H%M%S").to_string();
    for n in 1..100 {
        let folder = match n {
            1 => parent.join(&stamp),
            n => parent.join(format!("{stamp}-{n}")),
        };
        match termada_support::fs::create_private_dir(&folder, false) {
            Ok(()) => return Ok(folder),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(anyhow!("cannot make {}: {e}", folder.display())),
        }
    }
    Err(anyhow!("too many triage folders named {stamp}"))
}

/// Writes `text` to a new file at `path` that only the user can read.
fn write_private(path: &Path, text: &str) -> anyhow::Result<()> {
    termada_support::fs::private_file(fs::OpenOptions::new().write(true).create_new(true))
        .open(path)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .with_context(|| format!("cannot write {}", path.display()))
}

/// The facts: versions, doctor's report, and each pane in trouble with its
/// history, without the conversations' words. What comes from the user's
/// machine passes through `redact`; the file's own words do not.
fn facts(
    report: &Doctor,
    mut client: Option<&mut Client>,
    model: Option<&Model>,
    target: Option<PaneId>,
    redact: &Redactor,
) -> anyhow::Result<String> {
    let mut out = String::new();
    let now = jiff::Timestamp::now();
    writeln!(out, "# Termada facts\n")?;
    writeln!(
        out,
        "Written {now} by `termada triage`. Termada redacted it: the home \
         folder reads ~, and user and machine names, the folders panes run in, \
         pane names, and anything shaped like a key are replaced.\n"
    )?;
    writeln!(out, "## Versions\n")?;
    writeln!(out, "- termada: {}", termada_proto::VERSION)?;
    match client.as_deref() {
        Some(c) => writeln!(
            out,
            "- daemon: {}, protocol minor {}",
            c.server_build().as_deref().unwrap_or("unknown build"),
            c.server_minor()
        )?,
        None => writeln!(out, "- daemon: not running")?,
    }
    writeln!(
        out,
        "- platform: {}\n",
        termada_support::process::platform()
    )?;
    writeln!(out, "## Doctor\n\n```json")?;
    let doctor = redact.json(serde_json::to_value(report)?);
    writeln!(out, "{}", serde_json::to_string_pretty(&doctor)?)?;
    writeln!(out, "```")?;
    let Some(model) = model else {
        return Ok(out);
    };
    let mut panes: Vec<PaneId> = target.into_iter().collect();
    for f in &report.sessions {
        if !panes.contains(&f.pane) {
            panes.push(f.pane);
        }
    }
    for pane in panes {
        writeln!(out, "\n## Pane {pane}\n")?;
        pane_facts(&mut out, model, pane, redact)?;
        let history = match client.as_deref_mut() {
            Some(c) => history(c, pane),
            None => Err(anyhow!("the daemon is not running")),
        };
        match history {
            Ok(lines) => {
                writeln!(
                    out,
                    "\nHistory, oldest first (`*` asked for by a command):\n"
                )?;
                writeln!(out, "```")?;
                for line in lines {
                    let at = jiff::Timestamp::from_millisecond(line.at_ms)
                        .map_or_else(|_| "?".to_owned(), |t| t.to_string());
                    let mark = if line.asked { '*' } else { ' ' };
                    writeln!(out, "{at} {mark} {}", redact.apply(&line.what))?;
                }
                writeln!(out, "```")?;
            }
            Err(e) => writeln!(out, "\nNo history: {e:#}")?,
        }
    }
    Ok(out)
}

/// What the model says about `pane`, as list lines.
fn pane_facts(
    out: &mut String,
    model: &Model,
    pane: PaneId,
    redact: &Redactor,
) -> anyhow::Result<()> {
    let Some(p) = model.panes.get(&pane) else {
        writeln!(out, "- gone")?;
        return Ok(());
    };
    let program = if p.argv.is_empty() {
        "the login shell".to_owned()
    } else {
        format!("`{}`", redact.apply(&p.argv.join(" ")))
    };
    writeln!(out, "- status: {:?}", p.status)?;
    writeln!(out, "- program: {program}")?;
    if let Some(s) = model.sessions.get(&p.session) {
        writeln!(out, "- agent: {}", s.agent.as_deref().unwrap_or("none"))?;
        writeln!(
            out,
            "- conversation: {}",
            s.agent_session_id.as_deref().unwrap_or("none heard")
        )?;
        if let Some(path) = &s.agent_session_path {
            writeln!(
                out,
                "- conversation file: {}",
                redact.apply(&path.display().to_string())
            )?;
        }
        writeln!(out, "- not saving: {}", s.not_saving)?;
    }
    for other in model.sharing(pane) {
        writeln!(out, "- shares its conversation with pane {other}")?;
    }
    Ok(())
}

/// `pane`'s history from the daemon.
fn history(client: &mut Client, pane: PaneId) -> anyhow::Result<Vec<HistoryLine>> {
    match client.query(Query::AgentHistory { pane })? {
        QueryReply::AgentHistory(lines) => Ok(lines),
        _ => Err(anyhow!(
            "the daemon answered a history query with something else"
        )),
    }
}

/// Shapes of keys and tokens: well-known prefixes, and any long run of
/// key characters.
static KEYS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:sk-[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|xox[abpr]-[A-Za-z0-9-]{10,}|AKIA[A-Z0-9]{16}|[A-Za-z0-9+_=-]{40,})",
    )
    .unwrap_or_else(|e| unreachable!("{e}"))
});

/// Replaces what names the user, their machine and their work in text
/// meant to be shared. A name that is also Termada's or an agent's is
/// left, so the facts still say which agent ran.
struct Redactor {
    /// Folders and what replaces them, longest first.
    folders: Vec<(String, String)>,
    /// Names, matched as whole words, and what replaces them.
    words: Vec<(Regex, String)>,
}

impl Redactor {
    /// Names from this machine and `model`'s workspaces and panes.
    fn new(model: Option<&Model>) -> Self {
        let home = std::env::var("HOME").ok().filter(|h| h.len() > 1);
        let mut folders: Vec<(String, String)> = std::env::var("TERMADA_HOME")
            .ok()
            .filter(|t| t.len() > 1)
            .map(|t| (t, "<termada home>".to_owned()))
            .into_iter()
            .collect();
        if let Some(home) = &home {
            folders.push((home.clone(), "~".into()));
            folders.push((claude_folder(home), "~".into()));
        }
        let mut names: Vec<(String, String)> = vec![
            (std::env::var("USER").unwrap_or_default(), "<user>".into()),
            (
                termada_support::process::node_name().unwrap_or_default(),
                "<machine>".into(),
            ),
        ];
        if let Some(model) = model {
            let mut paths: Vec<String> = model
                .workspaces
                .values()
                .map(|w| w.cwd.display().to_string())
                .chain(model.panes.values().map(|p| p.cwd.display().to_string()))
                .filter(|f| home.as_deref() != Some(f.as_str()) && f.len() > 1)
                .collect();
            paths.sort();
            paths.dedup();
            for (n, path) in paths.into_iter().enumerate() {
                let with = format!("<folder {}>", n + 1);
                folders.push((claude_folder(&path), with.clone()));
                folders.push((path, with));
            }
            let mut labels: Vec<String> = model
                .workspaces
                .values()
                .map(|w| w.label.clone())
                .chain(model.panes.values().filter_map(|p| p.label.clone()))
                .collect();
            labels.sort();
            labels.dedup();
            names.extend(
                labels
                    .into_iter()
                    .enumerate()
                    .map(|(n, label)| (label, format!("<name {}>", n + 1))),
            );
        }
        folders.sort_by_key(|(text, _)| std::cmp::Reverse(text.len()));
        let ours = |name: &str| {
            name.eq_ignore_ascii_case("termada")
                || termada_agents::install::agents().any(|a| name.eq_ignore_ascii_case(a))
        };
        let words = names
            .into_iter()
            .filter(|(name, _)| name.chars().count() >= 3 && !ours(name))
            .filter_map(|(name, with)| {
                Regex::new(&format!(r"\b{}\b", regex::escape(&name)))
                    .ok()
                    .map(|re| (re, with))
            })
            .collect();
        Self { folders, words }
    }

    /// `value` with every string in it redacted; keys stay.
    fn json(&self, value: serde_json::Value) -> serde_json::Value {
        use serde_json::Value;
        match value {
            Value::String(text) => Value::String(self.apply(&text)),
            Value::Array(items) => Value::Array(items.into_iter().map(|v| self.json(v)).collect()),
            Value::Object(fields) => Value::Object(
                fields
                    .into_iter()
                    .map(|(key, v)| (key, self.json(v)))
                    .collect(),
            ),
            other => other,
        }
    }

    /// `text` with every folder, name and key replaced.
    fn apply(&self, text: &str) -> String {
        let text = self
            .folders
            .iter()
            .fold(text.to_owned(), |text, (folder, with)| {
                text.replace(folder, with)
            });
        let text = self.words.iter().fold(text, |text, (word, with)| {
            word.replace_all(&text, with.as_str()).into_owned()
        });
        KEYS.replace_all(&text, "<redacted>").into_owned()
    }
}

/// How Claude Code names its folder of conversations for `folder`.
fn claude_folder(folder: &str) -> String {
    folder.replace(['/', '.'], "-")
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use termada_proto::{Model, Workspace, WorkspaceId};

    use super::Redactor;

    /// Regression: a workspace named Termada turned the facts file's own
    /// "Termada" into a placeholder; names that are Termada's or an
    /// agent's stay, and the user's own are replaced.
    #[test]
    fn redaction_keeps_termada_and_agent_names() {
        let mut model = Model::default();
        for (label, cwd) in [
            ("Termada", "/w/termada"),
            ("claude", "/w/agent"),
            ("Portal", "/w/portal-work"),
        ] {
            let id = WorkspaceId::new();
            model.workspaces.insert(
                id,
                Workspace {
                    id,
                    label: label.to_owned(),
                    cwd: PathBuf::from(cwd),
                    tabs: Vec::new(),
                    tokens: Default::default(),
                },
            );
        }
        let redacted = Redactor::new(Some(&model))
            .apply("Termada ran claude for Portal in /w/portal-work/src");
        assert!(
            redacted.starts_with("Termada ran claude for <name "),
            "{redacted}"
        );
        assert!(!redacted.contains("Portal"), "{redacted}");
        assert!(!redacted.contains("portal-work"), "{redacted}");
    }
}
