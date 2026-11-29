//! Asking Codex whether Termada's hooks are trusted, against fake `codex`
//! scripts.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use termada_agents::codex_trust::{Trust, check};

const OURS: &str = "sh '/c/termada-agent-state.sh'";

/// A `codex` that reads the three request lines, then runs `then`. Like
/// the real one, it quits without answering once its input closes: a
/// reader still waiting after a moment means the input is open. The reader
/// takes the input through fd 3: dash gives a background job `/dev/null`
/// before applying `<&0`.
///
/// A `sh` writes it, so this process never holds it open for writing: a
/// program another test thread forks meanwhile would hold that open too,
/// until it runs its own, and running the script then fails with "Text
/// file busy".
fn fake_codex(dir: &Path, then: &str) -> PathBuf {
    let path = dir.join("codex");
    let script = format!(
        "#!/bin/sh\n[ \"$1\" = app-server ] || exit 2\nread a; read b; read c\n\
         exec 3<&0; head -c 1 <&3 >/dev/null & reader=$!\nsleep 0.3\n\
         kill $reader 2>/dev/null || exit 0\n{then}\n"
    );
    let mut writer = Command::new("sh")
        .args(["-c", "cat > \"$0\" && chmod 755 \"$0\""])
        .arg(&path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    writer
        .stdin
        .take()
        .unwrap()
        .write_all(script.as_bytes())
        .unwrap();
    assert!(writer.wait().unwrap().success());
    path
}

fn hook(command: &str, trust: &str) -> serde_json::Value {
    serde_json::json!({ "eventName": "stop", "command": command, "trustStatus": trust })
}

#[test]
fn counts_untrusted_hooks() {
    let dir = tempfile::tempdir().unwrap();
    let answer = serde_json::json!({ "id": 2, "result": { "data": [{ "hooks": [
        hook(&format!("{OURS} working"), "untrusted"),
        hook(&format!("{OURS} idle"), "untrusted"),
        hook(OURS, "trusted"),
        hook("notify-send done", "untrusted"),
    ]}]}});
    // A reply to `initialize` first, as Codex sends.
    let then = format!("cat <<'EOF'\n{{\"id\":1,\"result\":{{}}}}\n{answer}\nEOF\nsleep 5");
    let codex = fake_codex(dir.path(), &then);
    let trust = check(&codex, dir.path(), OURS, Duration::from_secs(5));
    assert_eq!(trust, Trust::Untrusted { count: 2 });
}

#[test]
fn silent_codex_is_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let codex = fake_codex(dir.path(), "sleep 30");
    let start = Instant::now();
    let trust = check(&codex, dir.path(), OURS, Duration::from_secs(1));
    assert!(matches!(trust, Trust::Unknown(_)), "{trust:?}");
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn missing_codex_is_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let trust = check(
        &dir.path().join("codex"),
        dir.path(),
        OURS,
        Duration::from_secs(1),
    );
    assert!(matches!(trust, Trust::Unknown(_)), "{trust:?}");
}
