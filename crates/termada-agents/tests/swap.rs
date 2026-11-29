//! The manifests in use change at runtime: a catalog manifest newer than the
//! built-in one replaces it, a local file beats both. One test, so nothing
//! else in this binary sees the swaps.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use termada_agents::detect::manifest_source;
use termada_agents::{Input, Manifest, Source, agent, detect, rules_in_use, use_manifests};
use termada_proto::AgentState;

/// Claude's built-in manifest at `version`, with a first rule that reads
/// `MAGIC BLOCKER` as blocked.
fn claude_at(version: &str) -> Manifest {
    let built_in = manifest_source(agent("claude").unwrap());
    let text = built_in.replace(
        "version = \"2026.11.27.1\"",
        &format!("version = \"{version}\""),
    ) + "\n[[rules]]\nid = \"magic\"\nstate = \"blocked\"\npriority = 10000\ncontains = [\"MAGIC BLOCKER\"]\n";
    Manifest::parse(&text).unwrap()
}

fn claude_rule() -> Option<String> {
    detect(agent("claude").unwrap(), Input::screen("MAGIC BLOCKER\n")).rule_id
}

fn claude_source() -> (Option<String>, Source) {
    let r = rules_in_use()
        .into_iter()
        .find(|r| r.agent.as_str() == "claude")
        .unwrap();
    (r.version, r.source)
}

#[test]
fn manifests_swap_by_precedence() {
    let claude = agent("claude").unwrap();
    assert_eq!(
        claude_source(),
        (Some("2026.11.27.1".into()), Source::BuiltIn)
    );

    // Newer than the built-in: used, at once.
    use_manifests(None, vec![(claude, claude_at("2026.11.28.1"))]);
    assert_eq!(claude_rule().as_deref(), Some("magic"));
    assert_eq!(
        detect(claude, Input::screen("MAGIC BLOCKER\n")).state,
        AgentState::Blocked
    );
    assert_eq!(
        claude_source(),
        (Some("2026.11.28.1".into()), Source::Catalog)
    );

    // Older than the built-in: not used; a second call replaces the first.
    use_manifests(None, vec![(claude, claude_at("2026.10.01.1"))]);
    assert_ne!(claude_rule().as_deref(), Some("magic"));
    assert_eq!(
        claude_source(),
        (Some("2026.11.27.1".into()), Source::BuiltIn)
    );

    // A local file beats a newer catalog manifest.
    let dir = tempfile::tempdir().unwrap();
    let local = manifest_source(claude);
    std::fs::write(dir.path().join("claude.toml"), local).unwrap();
    let warnings = use_manifests(Some(dir.path()), vec![(claude, claude_at("2026.11.28.1"))]);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_ne!(claude_rule().as_deref(), Some("magic"));
    assert_eq!(
        claude_source(),
        (
            Some("2026.11.27.1".into()),
            Source::File(dir.path().join("claude.toml"))
        )
    );
}
