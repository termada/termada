//! Read a PR result or literal arguments from a completed shell call without executing it.
use super::shell::{self, literal};
use std::path::Path;

use serde_json::Value;
use termada_proto::{PrCandidate, ReportBody, TrackedPr};

/// Ignore examples, views and launches that do not wait for the command.
pub(crate) fn candidates(
    tool: Option<&str>,
    input: Option<&Value>,
    output: &str,
    exit_code: Option<i32>,
    cwd: Option<&Path>,
) -> Vec<ReportBody> {
    let Some(input) = input else {
        return Vec::new();
    };
    if tool != Some("Bash") || input.get("run_in_background").and_then(Value::as_bool) == Some(true)
    {
        return Vec::new();
    }
    input
        .get("command")
        .and_then(Value::as_str)
        .and_then(|command| completed(command, output, exit_code, cwd))
        .unwrap_or_default()
        .into_iter()
        .map(ReportBody::PrCandidate)
        .collect()
}

/// Prefer the URL printed on its own line. A push can also print a link
/// to the new-PR form, and a command can mention other PRs in its body.
fn completed(
    command: &str,
    output: &str,
    exit_code: Option<i32>,
    cwd: Option<&Path>,
) -> Option<Vec<PrCandidate>> {
    let direct = command.contains("create") && command.contains("gh");
    let wrapper = exit_code == Some(0) && command.contains("--title") && command.contains("--body");
    if !(direct || wrapper) {
        return None;
    }
    let tree = shell::parse(command)?;
    let root = tree.root_node();
    if wrapper && let Some(candidate) = published(root, command, output) {
        return Some(vec![candidate]);
    }
    if !direct {
        return None;
    }
    traced(root, command, output, exit_code, cwd)
        .or_else(|| titled(root, command, output).map(|pr| vec![pr]))
}

/// The pull requests the command's last output can be traced back to.
fn traced(
    root: tree_sitter::Node<'_>,
    command: &str,
    output: &str,
    exit_code: Option<i32>,
    cwd: Option<&Path>,
) -> Option<Vec<PrCandidate>> {
    let mut urls: Vec<_> = output
        .lines()
        .map(str::trim)
        .filter_map(|line| {
            let pr = TrackedPr::from_url(line, 0)?;
            (line == pr.url).then_some(pr)
        })
        .take(crate::chat::MAX_CREATES + 1)
        .collect();
    let last = root.named_child(root.named_child_count().checked_sub(1)?)?;
    if last.kind() == "for_statement" || urls.len() > 1 {
        if exit_code != Some(0) || urls.is_empty() || urls.len() > crate::chat::MAX_CREATES {
            return None;
        }
        if last.kind() == "for_statement" {
            let (node, count) = loop_create(root, last, command)?;
            return batch(command, std::iter::repeat_n(node, count), urls);
        }
        return batch(command, root.named_children(&mut root.walk()), urls);
    }
    let result = urls.pop();
    let mut needs_repo = false;
    let mut dir = cwd.filter(|p| p.is_absolute()).map(Path::to_owned);
    let mut node = if let Some(pr) = &result {
        if command.contains(&pr.url) {
            return None;
        }
        let create = output_command(last, command)?;
        only_source(root, create, command)?;
        create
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
                if let Some(path) = shell::cd(node.named_child(0)?, command, dir.as_deref()) {
                    dir = Some(path);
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
    Some(vec![creation(node, command, result, dir, needs_repo)?])
}

/// The only creation in a command that goes on to do other work, such as
/// looking the pull request up. Its literal title is what tells its URL from
/// any other printed: GitHub must show that title on it.
fn titled(root: tree_sitter::Node<'_>, command: &str, output: &str) -> Option<PrCandidate> {
    let mut printed = output
        .split_whitespace()
        .filter_map(|word| TrackedPr::from_url(word, 0).filter(|pr| word == pr.url));
    let pr = printed.next()?;
    if printed.any(|other| other.url != pr.url) || command.contains(&pr.url) {
        return None;
    }
    let created: Vec<_> = commands(root)
        .into_iter()
        .filter_map(|node| creation(node, command, Some(pr.clone()), None, false))
        .collect();
    match created.as_slice() {
        [one @ PrCandidate::Url { title: Some(_), .. }] => Some(one.clone()),
        _ => None,
    }
}

/// Every command under `root`, those in lists, groups and pipelines too.
fn commands(root: tree_sitter::Node<'_>) -> Vec<tree_sitter::Node<'_>> {
    let mut found = Vec::new();
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        if node.kind() == "command" {
            found.push(node);
        }
        pending.extend(node.named_children(&mut node.walk()));
    }
    found
}

/// Only a literal iteration list gives a known number of results. Reject
/// other gh invocations, including lookups nested in a substitution.
fn loop_create<'a>(
    root: tree_sitter::Node<'a>,
    statement: tree_sitter::Node<'a>,
    command: &str,
) -> Option<(tree_sitter::Node<'a>, usize)> {
    let mut count = 0;
    for value in statement.children_by_field_name("value", &mut statement.walk()) {
        if !matches!(value.kind(), "raw_string" | "word" | "number")
            || command[value.byte_range()].contains(['*', '?', '[', '{'])
        {
            return None;
        }
        count += 1;
    }
    if !(1..=crate::chat::MAX_CREATES).contains(&count) {
        return None;
    }
    let body = statement.child_by_field_name("body")?;
    let mut create = body.named_child(body.named_child_count().checked_sub(1)?)?;
    if create.kind() == "subshell" {
        create = create.named_child(create.named_child_count().checked_sub(1)?)?;
    }
    if create.kind() != "command" || create.child_by_field_name("redirect").is_some() {
        return None;
    }
    only_source(root, create, command)?;
    Some((create, count))
}

/// A pipeline can succeed after a failed create. A lookup sharing stdout
/// could then supply the only URL, even when the author and date match.
fn only_source(
    root: tree_sitter::Node<'_>,
    create: tree_sitter::Node<'_>,
    command: &str,
) -> Option<()> {
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        if node.kind() == "command" && node != create {
            let name = node.child_by_field_name("name")?;
            let path = Path::new(literal(&command[name.byte_range()]));
            let before = node.end_byte() <= create.start_byte();
            let prints = match path.file_name()?.to_str()? {
                "gh" => true,
                "cat" | "head" | "tail" => before,
                "echo" | "printf" => before && !literal_args(node),
                _ => false,
            };
            if prints && saved_to(node.parent()?, command).is_none() {
                return None;
            }
        }
        pending.extend(node.named_children(&mut node.walk()));
    }
    Some(())
}

/// Pair results in output order only when every creation has one distinct
/// URL and a literal repository. A missing or extra line breaks that pairing.
fn batch<'a>(
    command: &str,
    mut commands: impl Iterator<Item = tree_sitter::Node<'a>>,
    urls: Vec<TrackedPr>,
) -> Option<Vec<PrCandidate>> {
    let mut results = Vec::new();
    for pr in urls {
        let create = commands.next()?;
        if create.kind() != "command" || command.contains(&pr.url) {
            return None;
        }
        if results
            .iter()
            .any(|seen| matches!(seen, PrCandidate::Url { url, .. } if url == &pr.url))
        {
            return None;
        }
        results.push(creation(create, command, Some(pr), None, true)?);
    }
    commands.next().is_none().then_some(results)
}

fn creation(
    node: tree_sitter::Node<'_>,
    command: &str,
    result: Option<TrackedPr>,
    dir: Option<std::path::PathBuf>,
    needs_repo: bool,
) -> Option<PrCandidate> {
    let text = |n: tree_sitter::Node<'_>| &command[n.byte_range()];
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
                // Bash's syntax tree can leave the '-' in '--body-file - <<EOF'
                // between the last argument and the heredoc.
                if args.next().is_none() {
                    let redirect = node.parent()?.child_by_field_name("redirect")?;
                    if command.get(node.end_byte()..redirect.start_byte())?.trim() != "-" {
                        return None;
                    }
                }
            }
            // Do not guess at grouped short flags such as -dw.
            _ if flag.starts_with('-') && !flag.starts_with("--") && flag.len() > 2 => return None,
            _ => {}
        }
    }
    if let Some(pr) = result {
        if needs_repo && repo.as_ref().is_none_or(|name| name.contains('$')) {
            return None;
        }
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

fn literal_args(node: tree_sitter::Node<'_>) -> bool {
    node.children_by_field_name("argument", &mut node.walk())
        .all(|arg| arg.kind() == "word")
}

/// Feeding a body to gh leaves its stdout intact. Feeding a file to
/// the last command of a pipeline replaces the pipe's contents.
fn preserves_output(redirect: tree_sitter::Node<'_>, command: &str) -> bool {
    if let Some(fd) = redirect.child_by_field_name("descriptor") {
        return &command[fd.byte_range()] == "2";
    }
    command[redirect.byte_range()].starts_with('<')
        && redirect
            .parent()
            .and_then(|n| n.child_by_field_name("body"))
            .is_some_and(|body| body.kind() == "command")
}

/// Match a single output file. Do not accept a second redirect that
/// overwrites it or sends a different file into the reader.
fn saved_to<'a>(node: tree_sitter::Node<'_>, command: &'a str) -> Option<&'a str> {
    let mut cursor = node.walk();
    let mut redirects = node
        .children_by_field_name("redirect", &mut cursor)
        .filter(|r| !preserves_output(*r, command));
    let redirect = redirects.next()?;
    if redirect.child(0)?.kind() != ">" || redirects.next().is_some() {
        return None;
    }
    let dest = redirect.child_by_field_name("destination")?;
    Some(literal(&command[dest.byte_range()]))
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
            "redirected_statement"
                if node
                    .children_by_field_name("redirect", &mut node.walk())
                    .all(|r| preserves_output(r, command)) =>
            {
                node.child_by_field_name("body")?
            }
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
    if reader.child_by_field_name("redirect").is_some() {
        return false;
    }
    let text = |n: tree_sitter::Node<'_>| literal(&command[n.byte_range()]);
    let Some(name @ ("head" | "tail" | "cat")) = reader.child_by_field_name("name").map(text)
    else {
        return false;
    };
    let mut args: Vec<_> = reader
        .children_by_field_name("argument", &mut reader.walk())
        .map(text)
        .collect();
    if source.is_some() && args.pop() != source {
        return false;
    }
    let count = match args.as_slice() {
        [] => return true,
        ["-n" | "--lines", count] => Some(*count),
        [flag] => flag
            .strip_prefix("--lines=")
            .or_else(|| flag.strip_prefix("-n"))
            .or_else(|| flag.strip_prefix('-')),
        _ => None,
    };
    name != "cat" && count.is_some_and(|n| n.parse::<usize>().is_ok_and(|n| n > 0))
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
        if !literal_args(reader) {
            return None;
        }
        previous
    } else {
        if !reads_from(reader, command, Some(saved_to(previous, command)?)) {
            return None;
        }
        previous.child_by_field_name("body")?
    };
    // With ';' the reader can succeed after a skipped producer. Only
    // accept a direct command or a literal cd to an existing directory.
    if !guarded
        && body.kind() == "list"
        && !shell::cd(body.named_child(0)?, command, None)?.is_dir()
    {
        return None;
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
    let mut titles = commands(root).into_iter().filter_map(|node| {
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
pub(crate) fn from_record(line: &str) -> Option<Vec<crate::chat::CreatedPr>> {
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
    let candidates = completed(
        command,
        &item.aggregated_output,
        Some(item.exit_code),
        item.cwd.as_deref(),
    )?;
    Some(
        candidates
            .into_iter()
            .map(|candidate| crate::chat::CreatedPr {
                turn_id: event.turn_id.clone(),
                completed_at_ms: event.completed_at_ms,
                candidate,
            })
            .collect(),
    )
}
