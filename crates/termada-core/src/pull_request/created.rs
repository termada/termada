//! Fallback for panes that report completed commands but bypass the gh shim.
//! Only literal arguments are evidence. Never run the reported command.
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Instant;

use termada_proto::TrackedPr;

use super::{BG_LIMIT, INSPECT_FIELDS, gh_login, inspection, origin_github_repo, run};

/// Check the final create invocation off the daemon loop. A missing literal
/// or an ambiguous match leaves discovery to the shim and turn evidence.
pub(super) fn verify(
    command: &str,
    cwd: &Path,
    reported_ms: i64,
) -> Result<Option<TrackedPr>, &'static str> {
    let Some(request) = Created::from_command(command) else {
        return Ok(None);
    };
    request.verify(cwd, reported_ms)
}

struct Created {
    dir: Option<PathBuf>,
    repo: Option<String>,
    head: String,
}

impl Created {
    /// Recognize a direct invocation, optionally following a literal directory
    /// change or another completed command. Ignore quoted examples and views.
    fn from_command(command: &str) -> Option<Self> {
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
        let mut dir = None;
        let mut node = root.named_child(root.named_child_count().checked_sub(1)?)?;
        loop {
            match node.kind() {
                "redirected_statement" => node = node.child_by_field_name("body")?,
                "pipeline" => node = node.named_child(0)?,
                "list" if node.child(1)?.kind() == "&&" => {
                    let before = node.named_child(0)?;
                    if before.child_by_field_name("name").map(text) == Some("cd") {
                        let path =
                            PathBuf::from(literal(text(before.child_by_field_name("argument")?)));
                        if !path.is_absolute() {
                            return None;
                        }
                        dir = Some(path);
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
        if args.next()? != "pr" || args.next()? != "create" {
            return None;
        }
        let mut head = None;
        let mut repo = None;
        while let Some(arg) = args.next() {
            match arg {
                "--head" | "-H" => head = Some(args.next()?),
                "--repo" | "-R" => repo = Some(args.next()?.to_owned()),
                "--web" | "-w" | "--dry-run" | "--help" | "-h" => return None,
                "--body" | "-b" | "--body-file" | "-F" | "--title" | "-t" | "--base" | "-B" => {
                    args.next()?;
                }
                _ => match arg.split_once('=') {
                    Some(("--head", value)) => head = Some(value),
                    Some(("--repo", value)) => repo = Some(value.to_owned()),
                    _ => {}
                },
            }
        }
        let head = head?;
        if head.is_empty()
            || head.starts_with('-')
            || !head
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-/".contains(&b))
        {
            return None;
        }
        Some(Self {
            dir,
            repo,
            head: head.to_owned(),
        })
    }

    /// A pipeline can succeed even if creation failed. Require the signed-in
    /// author's newly created PR in the exact repository and head branch.
    fn verify(self, cwd: &Path, reported_ms: i64) -> Result<Option<TrackedPr>, &'static str> {
        if !crate::panes::settings().terminal.track_cli_prs {
            return Ok(None);
        }
        let Some(repo) = self
            .repo
            .or_else(|| origin_github_repo(self.dir.as_deref().unwrap_or(cwd)))
        else {
            return Ok(None);
        };
        let Some((owner, name)) = repo.split_once('/') else {
            return Ok(None);
        };
        let slug = |s: &str| {
            !s.is_empty()
                && !s.starts_with('-')
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        };
        if !slug(owner) || !slug(name) {
            return Ok(None);
        }
        let gh = OsStr::new("gh");
        let raw = super::lookup(|| {
            run(
                &std::env::temp_dir(),
                gh,
                &[
                    "pr",
                    "view",
                    &self.head,
                    "--repo",
                    &repo,
                    "--json",
                    INSPECT_FIELDS,
                ],
                Instant::now() + BG_LIMIT,
                BG_LIMIT,
            )
        })?;
        let info = inspection(&raw).map_err(|_| "invalid pull request metadata")?;
        // A slow command can return well after creation. Allow a small clock
        // skew, but never match a later PR merely because verification queued.
        if !info.pr.repo.eq_ignore_ascii_case(&repo)
            || info.pr.head.as_deref() != Some(&self.head)
            || !info
                .created_ms
                .is_some_and(|ms| ms >= reported_ms - 120_000 && ms <= reported_ms + 5_000)
        {
            return Ok(None);
        }
        let login = gh_login(gh, BG_LIMIT).ok_or("GitHub login unavailable")?;
        Ok(info
            .author
            .is_some_and(|a| a.eq_ignore_ascii_case(&login))
            .then_some(info.pr))
    }
}

fn literal(word: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(inner) = word.strip_prefix(quote).and_then(|s| s.strip_suffix(quote)) {
            return inner;
        }
    }
    word
}
