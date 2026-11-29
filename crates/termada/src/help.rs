//! `termada --help`: the commands in groups, each with its one-line
//! summary from its own doc comment.

use std::fmt::Write as _;

use clap::Command;

/// The groups the top-level help lists commands in, in order. A visible
/// command not named here is listed under "More", so none goes missing.
const GROUPS: &[(&str, &[&str])] = &[
    (
        "Agents",
        &[
            "agent",
            "request",
            "turn",
            "briefing",
            "connect",
            "disconnect",
            "skill",
            "triage",
        ],
    ),
    (
        "Workspaces",
        &["workspace", "tab", "pane", "worktree", "archive"],
    ),
    (
        "Automation & API",
        &["api", "events", "prompt", "schedule", "notify", "plugin"],
    ),
    (
        "Customize",
        &["customize", "config", "bar", "layout", "shot"],
    ),
    (
        "This machine",
        &[
            "session",
            "setup",
            "machine",
            "storage",
            "doctor",
            "update",
            "upgrade",
            "detach",
            "completions",
        ],
    ),
];

/// Commands routed before clap runs (via `termada-api`), included here so
/// `termada --help` always lists them.
const EXTRA: &[(&str, &str)] = &[
    (
        "api",
        "List, describe, call, or print the schema of every daemon RPC method",
    ),
    (
        "plugin",
        "List, install, enable, disable, or inspect Termada plugins",
    ),
];

/// `cmd` with a help template that lists its commands by [`GROUPS`].
pub fn grouped(cmd: Command) -> Command {
    let styles = cmd.get_styles();
    let (head, lit) = (*styles.get_header(), *styles.get_literal());
    let mut visible: Vec<(String, String)> = cmd
        .get_subcommands()
        .filter(|c| !c.is_hide_set())
        .map(|c| {
            let about = c.get_about().map(ToString::to_string).unwrap_or_default();
            (c.get_name().to_owned(), about)
        })
        .collect();
    for &(name, about) in EXTRA {
        if !visible.iter().any(|(n, _)| n == name) {
            visible.push((name.to_owned(), about.to_owned()));
        }
    }
    let width = visible.iter().map(|(n, _)| n.len()).max().unwrap_or(0) + 2;
    let grouped: Vec<&str> = GROUPS
        .iter()
        .flat_map(|(_, names)| names.iter().copied())
        .collect();
    let more: Vec<&str> = visible
        .iter()
        .map(|(n, _)| n.as_str())
        .filter(|n| !grouped.contains(n))
        .collect();
    let mut list = String::new();
    for (title, names) in GROUPS.iter().copied().chain([("More", &more[..])]) {
        let rows: Vec<&(String, String)> = names
            .iter()
            .filter_map(|n| visible.iter().find(|(v, _)| v == n))
            .collect();
        if rows.is_empty() {
            continue;
        }
        let _ = writeln!(list, "{head}{title}:{head:#}");
        for (name, about) in rows {
            let _ = writeln!(list, "  {lit}{name:<width$}{lit:#}{about}");
        }
        list.push('\n');
    }
    cmd.help_template(format!(
        "{{about-with-newline}}\n{{usage-heading}} {{usage}}\n\n{list}\
         {head}Options:{head:#}\n{{options}}\n\n\
         Run `termada <command> --help` for more on one.\n"
    ))
}
