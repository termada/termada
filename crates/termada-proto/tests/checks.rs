use termada_proto::{CheckKind, check_kinds};

fn assert_kinds(commands: &[&str], kinds: &[CheckKind]) {
    for command in commands {
        assert_eq!(check_kinds(command), kinds, "{command}");
    }
}

#[test]
fn test_commands_are_tests() {
    assert_kinds(
        &[
            "cargo test",
            "cargo nextest run",
            "npm test",
            "npm run test:unit",
            "pnpm test",
            "yarn test",
            "bun test",
            "pytest -x",
            "python -m pytest",
            "uv run pytest",
            "go test ./...",
            "npx vitest run",
            "jest",
            "make test",
            "swift test",
            "./gradlew test",
            "mvn test",
            "dotnet test",
            "just test",
        ],
        &[CheckKind::Test],
    );
}

#[test]
fn lint_commands_are_lint() {
    assert_kinds(
        &[
            "cargo clippy --all-targets",
            "cargo fmt --check",
            "cargo check",
            "eslint .",
            "npx eslint src",
            "npm run lint",
            "ruff check .",
            "mypy src",
            "pyright",
            "tsc --noEmit",
            "golangci-lint run",
            "go vet ./...",
            "biome check",
            "prettier --check .",
            "shellcheck x.sh",
            "make lint",
        ],
        &[CheckKind::Lint],
    );
}

#[test]
fn wrappers_are_seen_through() {
    assert_kinds(
        &[
            "cd app && npm test",
            "FOO=1 cargo test",
            "nice -n 10 cargo test --workspace",
            "timeout 60 pytest",
            "env RUST_LOG=x cargo test",
        ],
        &[CheckKind::Test],
    );
}

#[test]
fn compound_command_counts_every_kind() {
    assert_kinds(
        &["cargo fmt --check && cargo test"],
        &[CheckKind::Test, CheckKind::Lint],
    );
}

#[test]
fn other_commands_are_not_checks() {
    assert_kinds(
        &[
            "ls",
            "cargo build",
            "git status",
            "echo cargo test",
            "cat pytest.ini",
            "npm install",
            "cargo fmt",
            "prettier --write .",
        ],
        &[],
    );
}
