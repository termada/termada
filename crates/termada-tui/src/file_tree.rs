//! The Files tab's listing as a tree, and a search over every path.
//!
//! Folders stay closed until opened, so a large repository starts as a
//! screen of top-level folders. A folder holding only one folder is drawn
//! as one row with it (`src/store/`). Folders of dependencies and build
//! output (`node_modules`, `target`, …) come after the rest, drawn dim,
//! and rank last in a search.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Folders of other people's code or of build output.
const DEPENDENCY_DIRS: &[&str] = &[
    ".cache",
    ".gradle",
    ".next",
    ".nuxt",
    ".turbo",
    ".venv",
    ".yarn",
    "Pods",
    "__pycache__",
    "bower_components",
    "build",
    "coverage",
    "dist",
    "node_modules",
    "target",
    "vendor",
    "venv",
];

/// Whether a folder named `name` holds dependencies or build output.
pub fn is_dependency(name: &str) -> bool {
    DEPENDENCY_DIRS.contains(&name)
}

/// One row of the tree or of a search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    /// A folder, or a chain of folders each holding only the next.
    Dir {
        /// Relative to the repository's top; the chain's last folder.
        path: PathBuf,
        /// `store` or, for a chain, `src/store`.
        label: String,
        /// Folders above it.
        depth: usize,
        /// Its rows follow.
        open: bool,
        /// Files under it, at any depth.
        files: usize,
        /// Changed files under it.
        changed: usize,
        /// It holds dependencies or build output.
        dependency: bool,
    },
    /// A file.
    File {
        /// Relative to the repository's top.
        path: PathBuf,
        /// Its name in the tree, its whole path in a search.
        label: String,
        /// Folders above it in the tree; 0 in a search.
        depth: usize,
        /// It changed.
        changed: bool,
        /// The characters of `label` the search matched.
        hits: Vec<usize>,
    },
}

impl Row {
    /// The folder's or file's path.
    pub fn path(&self) -> &Path {
        match self {
            Self::Dir { path, .. } | Self::File { path, .. } => path,
        }
    }

    /// Folders above it in the tree.
    pub fn depth(&self) -> usize {
        match self {
            Self::Dir { depth, .. } | Self::File { depth, .. } => *depth,
        }
    }

    /// The file's path, for a file.
    pub fn file(&self) -> Option<&Path> {
        match self {
            Self::File { path, .. } => Some(path),
            Self::Dir { .. } => None,
        }
    }
}

/// A folder while the tree is built.
#[derive(Default)]
struct Node {
    dirs: BTreeMap<String, Node>,
    files: Vec<String>,
    count: usize,
    changed: usize,
}

/// `paths`, sorted, as folders and files.
fn build(paths: &[&PathBuf], changed: &[PathBuf]) -> Node {
    let mut root = Node::default();
    for path in paths {
        let is_changed = changed.binary_search(path).is_ok();
        let parts: Vec<String> = path
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        let Some((name, folders)) = parts.split_last() else {
            continue;
        };
        let mut node = &mut root;
        node.count += 1;
        node.changed += usize::from(is_changed);
        for folder in folders {
            node = node.dirs.entry(folder.clone()).or_default();
            node.count += 1;
            node.changed += usize::from(is_changed);
        }
        node.files.push(name.clone());
    }
    root
}

/// A run of a name, for sorting.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    /// Digits, by value: their count without leading zeros, then them.
    Number(usize, String),
    /// Anything else, any case.
    Text(String),
}

/// `name` as runs that sort as people expect: any case, and numbers by
/// value, so `n2` comes before `n10`.
fn natural(name: &str) -> (Vec<Part>, String) {
    let mut parts = Vec::new();
    let mut chars = name.chars().peekable();
    while let Some(&first) = chars.peek() {
        let digits = first.is_ascii_digit();
        let mut run = String::new();
        while let Some(&c) = chars.peek()
            && c.is_ascii_digit() == digits
        {
            run.push(c);
            chars.next();
        }
        parts.push(if digits {
            let value = run.trim_start_matches('0').to_owned();
            Part::Number(value.len(), value)
        } else {
            Part::Text(run.to_lowercase())
        });
    }
    (parts, name.to_owned())
}

/// The rows of `node`'s folders, then its files, each folder's own rows
/// after it when `open` says so.
fn flatten(
    node: &Node,
    prefix: &Path,
    depth: usize,
    open: &dyn Fn(&Path) -> bool,
    changed: &[PathBuf],
    out: &mut Vec<Row>,
) {
    let mut dirs: Vec<(&String, &Node)> = node.dirs.iter().collect();
    dirs.sort_by_cached_key(|(n, _)| (is_dependency(n), natural(n)));
    for (name, child) in dirs {
        let mut label = name.clone();
        let mut path = prefix.join(name);
        let mut node = child;
        while node.files.is_empty() && node.dirs.len() == 1 {
            let Some((next, inner)) = node.dirs.iter().next() else {
                break;
            };
            label = format!("{label}/{next}");
            path = path.join(next);
            node = inner;
        }
        let is_open = open(&path);
        out.push(Row::Dir {
            path: path.clone(),
            label,
            depth,
            open: is_open,
            files: node.count,
            changed: node.changed,
            dependency: is_dependency(name),
        });
        if is_open {
            flatten(node, &path, depth + 1, open, changed, out);
        }
    }
    let mut names: Vec<&String> = node.files.iter().collect();
    names.sort_by_cached_key(|n| natural(n));
    for name in names {
        let path = prefix.join(name);
        out.push(Row::File {
            changed: changed.binary_search(&path).is_ok(),
            path,
            label: name.clone(),
            depth,
            hits: Vec::new(),
        });
    }
}

/// The tree of `paths` (sorted), with the folders in `open` open, or every
/// folder when `all_open`. `changed` is sorted.
pub fn tree(
    paths: &[&PathBuf],
    changed: &[PathBuf],
    open: &BTreeSet<PathBuf>,
    all_open: bool,
) -> Vec<Row> {
    let mut out = Vec::new();
    let is_open = |p: &Path| all_open || open.contains(p);
    flatten(
        &build(paths, changed),
        Path::new(""),
        0,
        &is_open,
        changed,
        &mut out,
    );
    out
}

/// Every file of `paths` in the tree's order, as if every folder were
/// open.
pub fn order(paths: &[&PathBuf]) -> Vec<PathBuf> {
    tree(paths, &[], &BTreeSet::new(), true)
        .into_iter()
        .filter_map(|r| r.file().map(Path::to_path_buf))
        .collect()
}

/// The folders holding `path`, outermost first.
pub fn folders_of(path: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = path.ancestors().skip(1).map(Path::to_path_buf).collect();
    out.retain(|p| !p.as_os_str().is_empty());
    out.reverse();
    out
}

/// Every folder holding one of `paths`, but folders of dependencies or
/// build output and the folders inside them: what opening every folder
/// opens.
pub fn folders(paths: &[&PathBuf]) -> BTreeSet<PathBuf> {
    paths
        .iter()
        .flat_map(|p| folders_of(p))
        .filter(|f| !f.iter().any(|name| is_dependency(&name.to_string_lossy())))
        .collect()
}

/// The most results a search shows.
pub const SEARCH_LIMIT: usize = 500;

/// The paths matching `query`, best first, at most [`SEARCH_LIMIT`]. A path
/// matches when it holds the query's characters in order, any case;
/// matches in the file name, at the start of a word and next to each
/// other rank higher, shorter paths before longer, and paths inside
/// dependency folders last.
pub fn search(paths: &[&PathBuf], changed: &[PathBuf], query: &str) -> Vec<Row> {
    let needle: Vec<char> = query.chars().filter(|c| *c != ' ').map(lower).collect();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<(i64, &PathBuf, Vec<usize>)> = paths
        .iter()
        .filter_map(|p| score(&p.to_string_lossy(), &needle).map(|(s, hits)| (s, *p, hits)))
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    found
        .into_iter()
        .take(SEARCH_LIMIT)
        .map(|(_, path, hits)| Row::File {
            changed: changed.binary_search(path).is_ok(),
            label: path.to_string_lossy().into_owned(),
            path: path.clone(),
            depth: 0,
            hits,
        })
        .collect()
}

/// `c` in lower case, one character for one.
fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// Where `lower` holds `needle`: unbroken if it can, else in order with
/// gaps; the last place either way, so the file name wins over a folder.
fn hits_of(lower: &[char], needle: &[char]) -> Option<Vec<usize>> {
    if let Some(at) = lower.windows(needle.len()).rposition(|w| w == needle) {
        return Some((at..at + needle.len()).collect());
    }
    let mut hits = Vec::with_capacity(needle.len());
    let mut at = lower.len();
    for want in needle.iter().rev() {
        let found = lower[..at].iter().rposition(|c| c == want)?;
        hits.push(found);
        at = found;
    }
    hits.reverse();
    Some(hits)
}

/// How well `path` matches `needle` (lower case, not empty), and the
/// characters it matched; `None` when it does not hold them all in order.
fn score(path: &str, needle: &[char]) -> Option<(i64, Vec<usize>)> {
    let chars: Vec<char> = path.chars().collect();
    let lower: Vec<char> = chars.iter().copied().map(lower).collect();
    let hits = hits_of(&lower, needle)?;
    let name_start = chars.iter().rposition(|c| *c == '/').map_or(0, |i| i + 1);
    let mut total: i64 = 0;
    for (n, &i) in hits.iter().enumerate() {
        total += 1;
        if i >= name_start {
            total += 2;
        }
        let boundary = i == 0
            || matches!(chars[i - 1], '/' | '_' | '-' | '.' | ' ')
            || (chars[i].is_uppercase() && chars[i - 1].is_lowercase());
        if boundary {
            total += 3;
        }
        if n > 0 && hits[n - 1] + 1 == i {
            total += 5;
        }
    }
    let name: String = lower[name_start..].iter().collect();
    let query: String = needle.iter().collect();
    if name == query {
        total += 50;
    } else if name.starts_with(&query) {
        total += 20;
    }
    total -= i64::try_from(chars.len() / 8).unwrap_or(i64::MAX);
    if path.split('/').any(is_dependency) {
        total -= 1_000;
    }
    Some((total, hits))
}
