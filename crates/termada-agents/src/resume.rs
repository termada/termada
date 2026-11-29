//! The command that resumes an agent's conversation after the machine
//! restarts, for every agent that can resume, and the checks a reported
//! command must pass before Termada runs it.
//!
//! The commands in the manifests follow Herdr's `src/agent_resume.rs`
//! (Copyright Herdr contributors, Apache-2.0; see NOTICE).

use std::path::PathBuf;

use termada_proto::Ability;

use crate::identity::{can, identity};

const MAX_SESSION_ID_LEN: usize = 512;
const MAX_SESSION_PATH_LEN: usize = 4096;
const MAX_RESUME_ARGS: usize = 64;
const MAX_RESUME_ARGV_BYTES: usize = 8192;

/// How an agent names a conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionRef {
    /// A conversation ID.
    Id(String),
    /// A session file, for agents that resume from one (pi, omp).
    Path(PathBuf),
}

/// The command that resumes `session` in `agent`, or none when the agent
/// has no resume command or the value could be read as a flag.
pub fn resume_argv(agent: &str, session: &SessionRef) -> Option<Vec<String>> {
    let value = match session {
        SessionRef::Id(id) => valid_id(id).then(|| id.clone())?,
        SessionRef::Path(path) => valid_path(path).then(|| path.to_str())??.to_owned(),
    };
    let template = &identity(agent)?.agent.resume;
    if matches!(session, SessionRef::Path(_)) && !template.iter().any(|w| w.contains("{file}")) {
        return None;
    }
    if agent == "letta"
        && let Some(letta_agent) = value.strip_prefix("default:")
    {
        return (!letta_agent.is_empty()).then(|| {
            ["letta", "--conversation", "default", "--agent", letta_agent]
                .map(str::to_owned)
                .to_vec()
        });
    }
    (!template.is_empty()).then(|| filled(template, &value))
}

/// The command that continues a copy of conversation `id` as a new one,
/// using the agent's own fork.
pub fn fork_argv(agent: &str, id: &str) -> Option<Vec<String>> {
    let template = &identity(agent)?.agent.fork;
    (valid_id(id) && !template.is_empty()).then(|| filled(template, id))
}

/// The command that starts the agent with a new conversation; `None` for
/// a program that needs arguments to be the agent.
pub fn fresh_argv(agent: &str) -> Option<Vec<String>> {
    let id = crate::detect::agent(agent)?;
    crate::detect::start_refusal(agent, &[])
        .is_none()
        .then(|| vec![crate::detect::executable(id).to_owned()])
}

/// The conversation an agent that reports nothing at first was started
/// on, when `args` are exactly its resume command's. Adapted from Herdr's
/// `src/agent_resume.rs` (`persisted_session_from_launch_args`; Copyright
/// Herdr contributors, Apache-2.0; see NOTICE).
pub fn launched_session(agent: &str, args: &[String]) -> Option<String> {
    if !can(agent, Ability::SilentUntilFirstTurn) {
        return None;
    }
    let template = identity(agent)?.agent.resume.get(1..)?;
    if template.len() != args.len() {
        return None;
    }
    let mut id = None;
    for (word, arg) in template.iter().zip(args) {
        if word == "{id}" {
            id = Some(arg).filter(|a| !a.starts_with('-'));
        } else if word != arg {
            return None;
        }
    }
    id.cloned()
}

/// The command that reopens the latest conversation in the current folder.
pub fn continue_argv(agent: &str) -> Option<Vec<String>> {
    let command = &identity(agent)?.agent.continue_latest;
    (!command.is_empty()).then(|| command.clone())
}

fn filled(template: &[String], value: &str) -> Vec<String> {
    template
        .iter()
        .map(|word| {
            let slot = if word.contains("{id}") {
                "{id}"
            } else {
                "{file}"
            };
            word.replace(slot, value)
        })
        .collect()
}

/// `argv` as one line for a POSIX shell: a word of only safe characters
/// as it is, any other in single quotes.
///
/// Adapted from Herdr's `src/app/agent_resume.rs` `shell_command_from_argv`
/// (Copyright Herdr contributors, Apache-2.0; see NOTICE).
pub fn shell_command(argv: &[String]) -> String {
    argv.iter()
        .map(|word| {
            let safe = !word.is_empty()
                && word.bytes().all(|b| {
                    b.is_ascii_alphanumeric()
                        || matches!(
                            b,
                            b'_' | b'-' | b'.' | b'/' | b':' | b'@' | b'%' | b'+' | b'='
                        )
                });
            if safe {
                word.clone()
            } else {
                format!("'{}'", word.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Checks a resume command an agent reported. Termada runs it directly, so
/// the first element must be a plain command name found on `PATH`, not a
/// path or a flag.
pub fn validate_resume_argv(argv: &[String]) -> Result<(), String> {
    let Some(command) = argv.first() else {
        return Err("resume_argv must not be empty".into());
    };
    if argv.len() > MAX_RESUME_ARGS {
        return Err(format!(
            "resume_argv allows at most {MAX_RESUME_ARGS} arguments"
        ));
    }
    if argv.iter().map(String::len).sum::<usize>() > MAX_RESUME_ARGV_BYTES {
        return Err(format!(
            "resume_argv allows at most {MAX_RESUME_ARGV_BYTES} bytes"
        ));
    }
    if argv.iter().any(|arg| arg.chars().any(char::is_control)) {
        return Err("resume_argv must not contain control characters".into());
    }
    let plain = !command.starts_with('-')
        && command
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
    if !plain {
        return Err("resume_argv must start with a plain command name, not a path".into());
    }
    Ok(())
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_SESSION_ID_LEN
        && !id.starts_with('-')
        && !id.chars().any(char::is_control)
}

fn valid_path(path: &std::path::Path) -> bool {
    path.is_absolute()
        && path.as_os_str().len() <= MAX_SESSION_PATH_LEN
        && path
            .to_str()
            .is_some_and(|p| !p.chars().any(char::is_control))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(parts: &[&str]) -> Option<Vec<String>> {
        Some(parts.iter().map(|p| (*p).to_owned()).collect())
    }

    fn id(value: &str) -> SessionRef {
        SessionRef::Id(value.into())
    }

    #[test]
    fn fork_argv_for_claude_and_codex_only() {
        assert_eq!(
            fork_argv("claude", "s1"),
            argv(&["claude", "--resume", "s1", "--fork-session"])
        );
        assert_eq!(fork_argv("codex", "s1"), argv(&["codex", "fork", "s1"]));
        assert_eq!(fork_argv("qwen", "s1"), None);
        assert_eq!(fork_argv("claude", "--help"), None);
        assert_eq!(fork_argv("claude", ""), None);
    }

    #[test]
    fn fresh_argv_is_the_agents_program() {
        assert_eq!(fresh_argv("claude"), argv(&["claude"]));
        assert_eq!(fresh_argv("cursor"), argv(&["cursor-agent"]));
        assert_eq!(fresh_argv("ollama"), None);
    }

    #[test]
    fn resume_argv_per_agent() {
        let cases: [(&str, Option<Vec<String>>); 19] = [
            ("claude", argv(&["claude", "--resume", "s1"])),
            ("codex", argv(&["codex", "resume", "s1"])),
            ("copilot", argv(&["copilot", "--resume=s1"])),
            ("devin", argv(&["devin", "--resume", "s1"])),
            ("droid", argv(&["droid", "--resume", "s1"])),
            ("kimi", argv(&["kimi", "--session", "s1"])),
            ("mastracode", argv(&["mastracode", "--thread", "s1"])),
            ("pi", argv(&["pi", "--session", "s1"])),
            ("omp", argv(&["omp", "--resume=s1"])),
            ("hermes", argv(&["hermes", "--resume", "s1"])),
            ("opencode", argv(&["opencode", "--session", "s1"])),
            ("qodercli", argv(&["qodercli", "--resume", "s1"])),
            ("qwen", argv(&["qwen", "--resume", "s1"])),
            ("kilo", argv(&["kilo", "--session", "s1"])),
            ("cursor", argv(&["cursor-agent", "--resume", "s1"])),
            ("agy", argv(&["agy", "--conversation", "s1"])),
            ("grok", argv(&["grok", "--resume", "s1"])),
            ("gemini", argv(&["gemini", "--resume", "s1"])),
            ("letta", argv(&["letta", "--conversation", "s1"])),
        ];
        for (agent, want) in cases {
            assert_eq!(resume_argv(agent, &id("s1")), want, "{agent}");
        }
        assert_eq!(
            resume_argv("letta", &id("default:agent-7")),
            argv(&["letta", "--conversation", "default", "--agent", "agent-7"])
        );
        assert_eq!(resume_argv("letta", &id("default:")), None);
        assert_eq!(resume_argv("amp", &id("s1")), None);
        let file = SessionRef::Path(PathBuf::from("/srv/sessions/a.jsonl"));
        if cfg!(unix) {
            assert_eq!(
                resume_argv("pi", &file),
                argv(&["pi", "--session", "/srv/sessions/a.jsonl"])
            );
        }
        assert_eq!(resume_argv("claude", &file), None);
    }

    #[test]
    fn a_reported_id_is_filled_in_once() {
        assert_eq!(
            resume_argv("claude", &id("a{file}")),
            argv(&["claude", "--resume", "a{file}"])
        );
    }

    #[test]
    fn resume_argv_rejects_paths_and_flags() {
        assert_eq!(resume_argv("claude", &id("--dangerous")), None);
        assert_eq!(resume_argv("claude", &id("")), None);
        assert_eq!(resume_argv("claude", &id("a\nb")), None);
        let relative = SessionRef::Path(PathBuf::from("sessions/a.jsonl"));
        assert_eq!(resume_argv("pi", &relative), None);

        let ok = |parts: &[&str]| validate_resume_argv(&argv(parts).unwrap());
        assert!(ok(&["claude", "--resume", "s1"]).is_ok());
        assert!(ok(&["cursor-agent", "--resume", "s1"]).is_ok());
        assert!(ok(&[]).is_err());
        assert!(ok(&["/tmp/claude", "--resume", "s1"]).is_err());
        assert!(ok(&["./claude"]).is_err());
        assert!(ok(&["--resume", "s1"]).is_err());
        assert!(ok(&["claude", "a\u{1b}b"]).is_err());
    }
}
