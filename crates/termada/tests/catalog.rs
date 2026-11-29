//! Detection rules from a signed catalog, served from a folder through
//! `file://`, never the network.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::Path;
use std::time::Duration;

use common::{Client, Daemon, open, termada};
use termada_agents::catalog;
use termada_agents::detect::manifest_source;
use termada_proto::{AgentState, StateSource};

const NEW: &str = "2099.1.1.1";

/// Codex's built-in manifest at `NEW`, with a first rule that reads
/// `MAGIC BLOCKER` as blocked.
fn new_codex() -> String {
    let built_in = manifest_source(termada_agents::agent("codex").unwrap());
    built_in.replace(
        "version = \"2026.11.27.1\"",
        &format!("version = \"{NEW}\""),
    ) + "\n[[rules]]\nid = \"magic\"\nstate = \"blocked\"\npriority = 10000\ncontains = [\"MAGIC BLOCKER\"]\n"
}

/// A catalog in `<home>/served` signed by `signer`, and a config that
/// trusts `trusted` (both PKCS#8 keys made here).
fn publish(home: &Path, signer: &[u8], trusted: &[u8]) {
    let served = home.join("served");
    std::fs::create_dir_all(&served).unwrap();
    let text = new_codex();
    let index = catalog::index(&[(termada_agents::agent("codex").unwrap(), &text)]).unwrap();
    std::fs::write(served.join("codex.toml"), &text).unwrap();
    std::fs::write(served.join("index.toml"), &index).unwrap();
    std::fs::write(
        served.join("index.toml.sig"),
        termada_support::sign::sign(signer, index.as_bytes()).unwrap(),
    )
    .unwrap();
    std::fs::write(
        home.join("config.toml"),
        format!(
            "[agents]\ncatalog = \"file://{}/index.toml\"\ncatalog_key = \"{}\"\n",
            served.display(),
            termada_support::sign::public_key(trusted).unwrap()
        ),
    )
    .unwrap();
}

fn rules(home: &Path, args: &[&str]) -> (bool, String, String) {
    let out = termada(home, &[&["agent", "rules"], args].concat());
    (
        out.status.success(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

fn codex_line(stdout: &str) -> &str {
    stdout
        .lines()
        .find(|l| l.starts_with("codex "))
        .unwrap_or_else(|| panic!("{stdout}"))
}

#[test]
fn a_signed_catalog_changes_detection() {
    let (key, _) = termada_support::sign::new_key().unwrap();
    let mut d = Daemon::start_with(|home| publish(home, &key, &key));
    let mut c = Client::ready(&d.sock());

    let (ok, stdout, stderr) = rules(d.path(), &[]);
    assert!(ok, "{stderr}");
    assert!(
        codex_line(&stdout).contains("2026.11.27.1 built in"),
        "{stdout}"
    );
    assert!(stdout.contains("catalog not checked yet"), "{stdout}");

    let (ok, stdout, stderr) = rules(d.path(), &["--check"]);
    assert!(ok, "{stderr}");
    assert!(
        codex_line(&stdout).contains(&format!("{NEW} from the catalog")),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!(
            "catalog checked just now: new rules for codex {NEW}"
        )),
        "{stdout}"
    );

    // A program named codex showing the new rule's text: read as blocked.
    let bin = d.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let fake = bin.join("codex");
    std::fs::write(&fake, "#!/bin/sh\nprintf 'MAGIC BLOCKER\\n'\nsleep 60\n").unwrap();
    std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let pane = open(&mut c, d.path(), &[fake.to_str().unwrap()]);
    let model = c.wait_model(Duration::from_secs(5), |m| {
        m.session_in(pane)
            .is_some_and(|s| s.activity == AgentState::Blocked)
    });
    let session = model.session_in(pane).unwrap();
    assert_eq!(session.agent.as_deref(), Some("codex"));
    assert_eq!(session.state_source, StateSource::ScreenGuess);

    // After a restart the cached catalog is used without a check.
    drop(c);
    d.stop();
    std::fs::remove_dir_all(d.path().join("served")).unwrap();
    d.restart();
    let (ok, stdout, stderr) = rules(d.path(), &[]);
    assert!(ok, "{stderr}");
    assert!(
        codex_line(&stdout).contains(&format!("{NEW} from the catalog")),
        "{stdout}"
    );
}

#[test]
fn a_badly_signed_catalog_is_not_used() {
    let (signer, _) = termada_support::sign::new_key().unwrap();
    let (trusted, _) = termada_support::sign::new_key().unwrap();
    let d = Daemon::start_with(|home| publish(home, &signer, &trusted));

    let (ok, stdout, stderr) = rules(d.path(), &["--check"]);
    assert!(!ok, "{stdout}");
    assert!(stderr.contains("signature does not match"), "{stderr}");
    let (ok, stdout, stderr) = rules(d.path(), &[]);
    assert!(ok, "{stderr}");
    assert!(
        codex_line(&stdout).contains("2026.11.27.1 built in"),
        "{stdout}"
    );
    assert!(
        stdout.contains("not used: the catalog's signature does not match its key"),
        "{stdout}"
    );
    assert!(!d.path().join("state/catalog/index.signed").exists());
}
