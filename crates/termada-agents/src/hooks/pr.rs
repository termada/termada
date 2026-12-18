//! Read a PR result or literal arguments from a completed shell call without executing it.
use super::shell::{self, literal};
use std::path::Path;

use serde_json::Value;
use termada_proto::{PrCandidate, ReportBody, TrackedPr};

/// Ignore examples, views and launches that do not wait for the command.
pub(crate) fn candidate(
    tool: Option<&str>,
    input: Option<&Value>,
    output: &str,
    exit_code: Option<i32>,
    cwd: Option<&Path>,
) -> Option<ReportBody> {
    let input = input?;
    if tool != Some("Bash") || input.get("run_in_background").and_then(Value::as_bool) == Some(true)
    {
        return None;
    }
    completed(input.get("command")?.as_str()?, output, exit_code, cwd).map(ReportBody::PrCandidate)
}

/// Prefer the URL printed on its own line. A push can also print a link
/// to the new-PR form, and a command can mention other PRs in its body.
fn completed(
    command: &str,
    output: &str,
    exit_code: Option<i32>,
    cwd: Option<&Path>,
) -> Option<PrCandidate> {
    let direct = command.contains("create") && command.contains("gh");
    let wrapper = exit_code == Some(0) && command.contains("--title") && command.contains("--body");
    if !(direct || wrapper) {
        return None;
    }
    let tree = shell::parse(command)?;
    let root = tree.root_node();
    if wrapper && let Some(candidate) = published(root, command, output) {
        return Some(candidate);
    }
    if !direct {
        return None;
    }
    let text = |n: tree_sitter::Node<'_>| &command[n.byte_range()];
    let mut urls = output.lines().map(str::trim).filter_map(|line| {
        let pr = TrackedPr::from_url(line, 0)?;
        (line == pr.url).then_some(pr)
    });
    let result = urls.next();
    if urls.any(|other| result.as_ref().is_none_or(|pr| pr.url != other.url)) {
        return None;
    }
    let mut needs_repo = false;
    let mut dir = cwd.filter(|p| p.is_absolute()).map(Path::to_owned);
    let last = root.named_child(root.named_child_count().checked_sub(1)?)?;
    let mut node = if let Some(pr) = &result {
        if command.contains(&pr.url) {
            return None;
        }
        output_command(last, command)?
    } else {
        last
    };
    loop {
        match node.kind() {
            "redirected_statement" => node = node.child_by_field_name("body")?,
            "pipeline" => node = node.named_child(0)?,
            "list" if node.child(1)?.kind() == "&&" => {
                // A zero exit status proves the right side of && ran. Unless
                // the prefix is a simple cd, it can leave us in any repo.
                if let Some(word) = shell::cd_argument(node.named_child(0)?, command) {
                    let path = Path::new(literal(text(word)));
                    if !path.is_absolute() {
                        return None;
                    }
                    dir = Some(path.to_owned());
                } else if exit_code == Some(0) {
                    needs_repo = true;
                    dir = None;
                } else {
                    return None;
                }
                node = node.named_child(1)?;
            }
            "command" => break,
            _ => return None,
        }
    }
    if Path::new(text(node.child_by_field_name("name")?)).file_name()? != "gh" {
        return None;
    }
    let mut cursor = node.walk();
    let mut args = node
        .children_by_field_name("argument", &mut cursor)
        .map(text)
        .map(literal);
    let mut head = None;
    let mut title = None;
    let mut repo = None;
    for expected in ["pr", "create"] {
        let arg = args.next()?;
        let subcommand = if matches!(arg, "-R" | "--repo") {
            repo = Some(args.next()?.to_owned());
            args.next()?
        } else if let Some(value) = arg.strip_prefix("--repo=") {
            repo = Some(value.to_owned());
            args.next()?
        } else {
            arg
        };
        if subcommand != expected {
            return None;
        }
    }
    while let Some(arg) = args.next() {
        let (flag, value) = arg
            .split_once('=')
            .map_or((arg, None), |(k, v)| (k, Some(v)));
        match flag {
            "--title" | "-t" => title = Some(literal(value.or_else(|| args.next())?)),
            "--head" | "-H" => head = Some(value.or_else(|| args.next())?),
            "--repo" | "-R" => repo = Some(value.or_else(|| args.next())?.to_owned()),
            "--web" | "-w" | "--dry-run" | "--help" | "-h" => return None,
            "--body" | "-b" | "--body-file" | "-F" | "--base" | "-B" if value.is_none() => {
                args.next()?;
            }
            // Do not guess at grouped short flags such as -dw.
            _ if flag.starts_with('-') && !flag.starts_with("--") && flag.len() > 2 => return None,
            _ => {}
        }
    }
    if let Some(pr) = result {
        if repo.as_deref().is_some_and(|name| {
            !name.contains('$')
                && !name
                    .trim_start_matches("github.com/")
                    .eq_ignore_ascii_case(&pr.repo)
        }) {
            return None;
        }
        let head = head
            .filter(|name| !name.contains(['$', '`', ':']))
            .map(str::to_owned);
        return Some(PrCandidate::Url {
            url: pr.url,
            head,
            title: title
                .filter(|t| !t.contains(['$', '`', '\\']))
                .map(str::to_owned),
        });
    }
    if needs_repo && repo.is_none() {
        return None;
    }
    let head = head?;
    Some(PrCandidate::Branch {
        cwd: dir,
        repo,
        head: head.to_owned(),
    })
}

/// Only the successful side of an AND-list can supply a creation result.
/// A fallback can print an unrelated URL even when the whole shell succeeds.
fn result_command<'a>(
    mut node: tree_sitter::Node<'a>,
    command: &str,
) -> Option<tree_sitter::Node<'a>> {
    loop {
        node = match node.kind() {
            "command" => return Some(node),
            "redirected_statement" => node.child_by_field_name("body")?,
            "subshell" => node.named_child(node.named_child_count().checked_sub(1)?)?,
            "list" if node.child(1)?.kind() == "&&" => node.named_child(1)?,
            "pipeline" if node.named_child_count() == 2 => {
                let filter = node.named_child(1)?;
                if !reads_from(filter, command, None) {
                    return None;
                }
                node.named_child(0)?
            }
            _ => return None,
        };
    }
}

/// An empty operand list reads stdin. Multiple file operands make the
/// source ambiguous. Never open an output file named by the command.
fn reads_from(reader: tree_sitter::Node<'_>, command: &str, source: Option<&str>) -> bool {
    let text = |n: tree_sitter::Node<'_>| literal(&command[n.byte_range()]);
    if !matches!(
        reader.child_by_field_name("name").map(text),
        Some("head" | "tail" | "cat")
    ) {
        return false;
    }
    let mut cursor = reader.walk();
    reader
        .children_by_field_name("argument", &mut cursor)
        .map(text)
        .filter(|s| !s.starts_with('-'))
        .eq(source)
}

/// Trace the last output back to the producer, including a result saved
/// and displayed by the next command. A literal echo adds no PR evidence.
fn output_command<'a>(last: tree_sitter::Node<'a>, command: &str) -> Option<tree_sitter::Node<'a>> {
    let guarded = last.kind() == "list" && last.child(1)?.kind() == "&&";
    let reader = if guarded { last.named_child(1)? } else { last };
    if reader.kind() != "command" {
        return result_command(last, command);
    }
    let name = &command[reader.child_by_field_name("name")?.byte_range()];
    if Path::new(name).file_name()?.to_str()? == "gh" {
        return Some(reader);
    }
    let previous = if guarded {
        last.named_child(0)?
    } else {
        last.prev_named_sibling()?
    };
    let body = if name == "echo" {
        if !reader
            .children_by_field_name("argument", &mut reader.walk())
            .all(|arg| arg.kind() == "word")
        {
            return None;
        }
        previous
    } else {
        let redirect = previous.child_by_field_name("redirect")?;
        let dest = redirect.child_by_field_name("destination")?;
        if redirect.child(0)?.kind() != ">"
            || !reads_from(reader, command, Some(literal(&command[dest.byte_range()])))
        {
            return None;
        }
        previous.child_by_field_name("body")?
    };
    // With ';' the reader can succeed after a skipped producer. Only
    // accept a direct command or a literal cd to an existing directory.
    if !guarded && body.kind() == "list" {
        let word = shell::cd_argument(body.named_child(0)?, command)?;
        let path = Path::new(literal(&command[word.byte_range()]));
        if !path.is_absolute() || !path.is_dir() {
            return None;
        }
    }
    result_command(body, command)
}

/// A project script can publish a PR and then list or inspect others. Only
/// trust an explicit creation result paired with a literal title to verify.
fn published(root: tree_sitter::Node<'_>, command: &str, output: &str) -> Option<PrCandidate> {
    let mut results = output.lines().filter_map(|line| {
        let (label, url) = line.trim().split_once(": ")?;
        let label = label.to_ascii_lowercase();
        if !(label.starts_with("opened ") || label.starts_with("created "))
            || !(label.ends_with(" pr") || label.ends_with(" pull request"))
        {
            return None;
        }
        let pr = TrackedPr::from_url(url, 0)?;
        (url == pr.url).then_some(pr.url)
    });
    let url = results.next()?;
    if results.any(|other| other != url) || command.contains(&url) {
        return None;
    }
    let mut cursor = root.walk();
    let mut titles = root.named_children(&mut cursor).filter_map(|statement| {
        // A script may explicitly abort the shell on failure.
        let source = if statement.kind() == "list" && statement.child(1)?.kind() == "||" {
            let failure = statement.named_child(1)?;
            let exit = failure.named_child(0)?;
            if failure.named_child_count() != 1
                || &command[exit.child_by_field_name("name")?.byte_range()] != "exit"
            {
                return None;
            }
            statement.named_child(0)?
        } else {
            statement
        };
        let node = result_command(source, command)?;
        let name =
            Path::new(&command[node.child_by_field_name("name")?.byte_range()]).file_name()?;
        if matches!(name.to_str()?, "gh" | "echo" | "printf") {
            return None;
        }
        let mut args_cursor = node.walk();
        let mut args = node
            .children_by_field_name("argument", &mut args_cursor)
            .map(|arg| &command[arg.byte_range()]);
        let mut title = None;
        let mut body = false;
        while let Some(arg) = args.next() {
            let (flag, value) = arg
                .split_once('=')
                .map_or((arg, None), |(k, v)| (k, Some(v)));
            match flag {
                "--title" => title = Some(literal(value.or_else(|| args.next())?)),
                "--body" | "--body-file" => {
                    value.or_else(|| args.next())?;
                    body = true;
                }
                "--dry-run" | "--help" | "--web" => return None,
                _ => {}
            }
        }
        title.filter(|s| body && !s.is_empty() && !s.contains(['$', '`', '\\']))
    });
    let title = titles.next()?.to_owned();
    if titles.next().is_some() {
        return None;
    }
    Some(PrCandidate::Url {
        url,
        head: None,
        title: Some(title),
    })
}

/// Accept only completed shell executions, never chat messages or tool input alone.
pub(crate) fn from_record(line: &str) -> Option<crate::chat::CreatedPr> {
    #[derive(serde::Deserialize)]
    struct Record {
        r#type: String,
        payload: Event,
    }
    #[derive(serde::Deserialize)]
    struct Event {
        r#type: String,
        turn_id: String,
        completed_at_ms: i64,
        item: Execution,
    }
    #[derive(serde::Deserialize)]
    struct Execution {
        r#type: String,
        command: Vec<String>,
        cwd: Option<std::path::PathBuf>,
        exit_code: i32,
        aggregated_output: String,
    }
    let record: Record = serde_json::from_str(line).ok()?;
    let event = record.payload;
    let item = event.item;
    if record.r#type != "event_msg"
        || event.r#type != "item_completed"
        || item.r#type != "CommandExecution"
        || item.exit_code != 0
        || event.turn_id.is_empty()
    {
        return None;
    }
    let [shell, flags, command, ..] = item.command.as_slice() else {
        return None;
    };
    if !Path::new(shell).file_name()?.to_str()?.ends_with("sh")
        || !flags.starts_with('-')
        || !flags.ends_with('c')
    {
        return None;
    }
    let candidate = completed(
        command,
        &item.aggregated_output,
        Some(item.exit_code),
        item.cwd.as_deref(),
    )?;
    Some(crate::chat::CreatedPr {
        turn_id: event.turn_id,
        completed_at_ms: event.completed_at_ms,
        candidate,
    })
}
