//! Read literal PR arguments from a completed shell call without executing it.
use std::path::Path;

use serde_json::Value;
use termada_proto::{PrCandidate, ReportBody};

/// Ignore examples, views and launches that do not wait for the command.
pub(crate) fn candidate(
    tool: Option<&str>,
    input: Option<&Value>,
    cwd: Option<&Path>,
) -> Option<ReportBody> {
    let input = input?;
    if tool != Some("Bash") || input.get("run_in_background").and_then(Value::as_bool) == Some(true)
    {
        return None;
    }
    let command = input.get("command")?.as_str()?;
    if command.len() > 64 * 1024 || !command.contains("gh pr create") {
        return None;
    }
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_bash::LANGUAGE.into())
        .ok()?;
    let tree = parser.parse(command, None)?;
    let root = tree.root_node();
    if root.has_error() {
        return None;
    }
    let text = |n: tree_sitter::Node<'_>| &command[n.byte_range()];
    let mut dir = cwd.filter(|p| p.is_absolute()).map(Path::to_owned);
    let mut node = root.named_child(root.named_child_count().checked_sub(1)?)?;
    loop {
        match node.kind() {
            "redirected_statement" => node = node.child_by_field_name("body")?,
            "pipeline" => node = node.named_child(0)?,
            "list" if node.child(1)?.kind() == "&&" => {
                // A completed shell call need not have reached the right
                // side of &&. Only accept a direct worktree change.
                let before = node.named_child(0)?;
                if text(before.child_by_field_name("name")?) != "cd"
                    || before.named_child_count() != 2
                {
                    return None;
                }
                let path = Path::new(literal(text(before.child_by_field_name("argument")?)));
                if !path.is_absolute() {
                    return None;
                }
                dir = Some(path.to_owned());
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
    if args.next()? != "pr" || args.next()? != "create" {
        return None;
    }
    let mut head = None;
    let mut repo = None;
    while let Some(arg) = args.next() {
        let (flag, value) = arg
            .split_once('=')
            .map_or((arg, None), |(k, v)| (k, Some(v)));
        match flag {
            "--head" | "-H" => head = Some(value.or_else(|| args.next())?),
            "--repo" | "-R" => repo = Some(value.or_else(|| args.next())?.to_owned()),
            "--web" | "-w" | "--dry-run" | "--help" | "-h" => return None,
            "--body" | "-b" | "--body-file" | "-F" | "--title" | "-t" | "--base" | "-B"
                if value.is_none() =>
            {
                args.next()?;
            }
            // Do not guess at grouped short flags such as -dw.
            _ if flag.starts_with('-') && !flag.starts_with("--") && flag.len() > 2 => return None,
            _ => {}
        }
    }
    let head = head?;
    Some(ReportBody::PrCandidate(PrCandidate {
        cwd: dir,
        repo,
        head: head.to_owned(),
    }))
}

fn literal(word: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(inner) = word.strip_prefix(quote).and_then(|s| s.strip_suffix(quote)) {
            return inner;
        }
    }
    word
}
