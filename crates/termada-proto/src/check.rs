//! Checks: test and lint commands an agent ran during a turn, and their
//! exit codes.

use serde::{Deserialize, Serialize};

/// How many checks a turn keeps; older ones drop first.
pub(crate) const CHECKS_KEPT: usize = 50;

/// What a command checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum CheckKind {
    /// It runs tests.
    Test,
    /// It lints, type checks, or checks formatting.
    Lint,
}

/// One run of a check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    /// What it checks.
    pub kind: CheckKind,
    /// The command as the agent ran it.
    pub command: String,
    /// Its exit code; 0 passed.
    pub exit_code: i32,
    /// When it was reported (Unix milliseconds).
    pub at_ms: i64,
}

impl Check {
    /// Whether it passed.
    pub fn passed(&self) -> bool {
        self.exit_code == 0
    }
}

/// What `command` checks, sorted and unique: one kind per test or lint
/// command it chains. A command that formats or builds checks nothing.
pub fn check_kinds(command: &str) -> Vec<CheckKind> {
    let mut kinds: Vec<CheckKind> = command
        .replace("&&", ";")
        .replace("||", ";")
        .split([';', '|', '&', '\n'])
        .filter_map(|segment| {
            let words: Vec<&str> = segment.split_whitespace().collect();
            kind_of(unwrapped(&words))
        })
        .collect();
    kinds.sort();
    kinds.dedup();
    kinds
}

/// The words with leading assignments and wrappers (`env`, `nice -n 10`,
/// `timeout 60`, `npx`, `uv run`, `python -m`) taken off.
fn unwrapped<'a>(mut words: &'a [&'a str]) -> &'a [&'a str] {
    let flags = |w: &[&str]| w.iter().take_while(|x| x.starts_with('-')).count();
    loop {
        let skip = match words {
            [first, ..] if is_assignment(first) => 1,
            ["env", rest @ ..] => 1 + flags(rest),
            ["nice", "-n", _, ..] => 3,
            ["nice", rest @ ..] => 1 + flags(rest),
            ["timeout", rest @ ..] => {
                let f = flags(rest);
                1 + f + usize::from(rest.len() > f)
            }
            ["time" | "npx" | "bunx", rest @ ..] => 1 + flags(rest),
            ["pnpm", "exec" | "dlx", ..]
            | ["uv" | "poetry", "run", ..]
            | ["bundle", "exec", ..]
            | ["python" | "python3", "-m", ..] => 2,
            _ => return words,
        };
        words = &words[skip.min(words.len())..];
    }
}

/// `NAME=value`.
fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// The kind of one simple command.
fn kind_of(words: &[&str]) -> Option<CheckKind> {
    use CheckKind::{Lint, Test};
    let (first, rest) = words.split_first()?;
    let program = first.rsplit('/').next().unwrap_or(first);
    let second = rest.first().copied().unwrap_or_default();
    let has = |flag: &[&str]| rest.iter().any(|w| flag.contains(w));
    match program {
        "cargo" => match second {
            "test" | "nextest" => Some(Test),
            "clippy" | "check" => Some(Lint),
            "fmt" if has(&["--check"]) => Some(Lint),
            _ => None,
        },
        "npm" | "pnpm" | "yarn" | "bun" => {
            let script = if second == "run" {
                rest.get(1).copied().unwrap_or_default()
            } else {
                second
            };
            script_kind(script)
        }
        "make" | "just" | "task" => match second {
            s if s.starts_with("test") => Some(Test),
            s if s.starts_with("lint") => Some(Lint),
            _ => None,
        },
        "go" | "deno" | "mix" | "swift" | "dotnet" | "gradle" | "gradlew" => match second {
            "test" => Some(Test),
            "vet" | "lint" | "credo" => Some(Lint),
            _ => None,
        },
        "mvn" | "mvnw" => matches!(second, "test" | "verify").then_some(Test),
        "pytest" | "py.test" | "jest" | "vitest" | "mocha" | "rspec" | "ctest" | "phpunit" => {
            Some(Test)
        }
        "ruff" => (second != "format" || has(&["--check"])).then_some(Lint),
        "biome" => matches!(second, "check" | "lint" | "ci").then_some(Lint),
        "prettier" => has(&["--check", "-c", "--list-different", "-l"]).then_some(Lint),
        "black" => has(&["--check"]).then_some(Lint),
        "gofmt" => has(&["-l"]).then_some(Lint),
        "eslint" | "flake8" | "pylint" | "mypy" | "pyright" | "tsc" | "golangci-lint"
        | "shellcheck" | "swiftlint" | "rubocop" | "stylelint" | "ktlint" | "hadolint" => {
            Some(Lint)
        }
        _ => None,
    }
}

/// A package script by its name: `test*` tests, `lint*`, `typecheck*`,
/// and `check*` lint.
fn script_kind(script: &str) -> Option<CheckKind> {
    if script == "t" || script.starts_with("test") {
        Some(CheckKind::Test)
    } else if ["lint", "typecheck", "type-check", "check"]
        .iter()
        .any(|p| script.starts_with(p))
    {
        Some(CheckKind::Lint)
    } else {
        None
    }
}
