//! Literal shell working directories. Never expand or run a command.
use std::path::{Path, PathBuf};
use tree_sitter::{Node, Tree};

pub(super) fn parse(command: &str) -> Option<Tree> {
    if command.len() > 64 * 1024 {
        return None;
    }
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_bash::LANGUAGE.into())
        .ok()?;
    let tree = parser.parse(command, None)?;
    (!tree.root_node().has_error()).then_some(tree)
}

pub(super) fn cd(node: Node<'_>, command: &str, cwd: Option<&Path>) -> Option<PathBuf> {
    let name = node.child_by_field_name("name")?;
    if node.kind() != "command"
        || &command[name.byte_range()] != "cd"
        || node.named_child_count() != 2
    {
        return None;
    }
    let word = node.child_by_field_name("argument")?;
    if !matches!(word.kind(), "word" | "raw_string" | "string") {
        return None;
    }
    let path = literal(&command[word.byte_range()]);
    if path.is_empty() || path.contains(['$', '`', '\\']) || path.starts_with(['-', '~']) {
        return None;
    }
    let dir = Path::new(path);
    Some(if dir.is_absolute() {
        dir.to_owned()
    } else {
        cwd?.join(dir)
    })
}

/// Only a leading directory change can establish the command's starting
/// worktree. A path in an argument, example or conditional block cannot.
pub(super) fn worktree(cwd: Option<&Path>, command: &str) -> Option<PathBuf> {
    let cwd = cwd.filter(|dir| dir.is_absolute());
    let target = if command
        .trim_start()
        .strip_prefix("cd")
        .is_some_and(|s| s.starts_with(char::is_whitespace))
    {
        let tree = parse(command)?;
        let mut first = tree.root_node().named_child(0)?;
        loop {
            first = match first.kind() {
                "redirected_statement" => first.child_by_field_name("body")?,
                "list" if first.child(1)?.kind() == "&&" => first.named_child(0)?,
                _ => break,
            };
        }
        cd(first, command, cwd)?
    } else {
        cwd?.to_owned()
    };
    let dir = termada_support::fs::canonical(&target).ok()?;
    dir.is_dir().then(|| super::linked_worktree(&dir))?
}

pub(super) fn literal(word: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(inner) = word.strip_prefix(quote).and_then(|s| s.strip_suffix(quote)) {
            return inner;
        }
    }
    word
}
