//! `termada archive export`: a bundle written to plain files with the key
//! from this machine's secret store or from a recovery key file.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::{Path, PathBuf};

use common::termada;
use termada_archive::bundle::{self, BundleInput};
use termada_archive::keys;
use termada_archive::secrets::{FileStore, SecretStore};

/// A bundle of one transcript, and the identity it was encrypted to.
fn bundle_in(dir: &Path) -> (PathBuf, age::x25519::Identity) {
    let root = dir.join("agent");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("s1.jsonl"), "{\"turn\":1}\n").unwrap();
    let id = keys::generate();
    let input = BundleInput {
        agent: Some("claude".into()),
        agent_session_id: Some("s1".into()),
        project: dir.to_path_buf(),
        session: serde_json::Value::Null,
        created_ms: 0,
        agent_root: root.clone(),
        agent_files: vec![root.join("s1.jsonl")],
        records: vec![],
        checkpoints: None,
        transcript: "# Session\n".into(),
    };
    let path = dir.join("s1.termada");
    bundle::write(&input, &id, &path).unwrap();
    (path, id)
}

fn export(home: &Path, args: &[&str]) -> std::process::Output {
    let mut all = vec!["archive", "export"];
    all.extend_from_slice(args);
    termada(home, &all)
}

#[test]
fn export_with_the_stored_key() {
    let home = common::home();
    let work = tempfile::tempdir().unwrap();
    let (bundle, id) = bundle_in(work.path());
    use age::secrecy::ExposeSecret;
    FileStore::new(home.path().join("secrets.toml"))
        .set(keys::IDENTITY_SECRET, id.to_string().expose_secret())
        .unwrap();
    let out = work.path().join("out");
    let run = export(
        home.path(),
        &[bundle.to_str().unwrap(), out.to_str().unwrap()],
    );
    assert!(run.status.success(), "{run:?}");
    assert_eq!(
        std::fs::read_to_string(out.join("agent/s1.jsonl")).unwrap(),
        "{\"turn\":1}\n"
    );
    assert_eq!(
        std::fs::read_to_string(out.join("transcript.md")).unwrap(),
        "# Session\n"
    );
    let said = String::from_utf8_lossy(&run.stdout);
    assert!(said.contains("3 files"), "{said}");
}

#[test]
fn export_with_a_recovery_key_file() {
    let home = common::home();
    let work = tempfile::tempdir().unwrap();
    let (bundle, id) = bundle_in(work.path());
    let key = work.path().join("recovery.txt");
    std::fs::write(&key, keys::recovery_key(&id)).unwrap();
    let out = work.path().join("out");
    let run = export(
        home.path(),
        &[
            bundle.to_str().unwrap(),
            out.to_str().unwrap(),
            "--recovery-key",
            key.to_str().unwrap(),
        ],
    );
    assert!(run.status.success(), "{run:?}");
    assert!(out.join("agent/s1.jsonl").exists());
}

#[test]
fn export_without_a_key_says_what_to_do() {
    let home = common::home();
    let work = tempfile::tempdir().unwrap();
    let (bundle, _) = bundle_in(work.path());
    let out = work.path().join("out");
    let run = export(
        home.path(),
        &[bundle.to_str().unwrap(), out.to_str().unwrap()],
    );
    assert!(!run.status.success());
    let said = String::from_utf8_lossy(&run.stderr);
    assert!(said.contains("--recovery-key"), "{said}");
    assert!(!out.exists());
}

/// Regression: a daemon that stopped mid-unarchive left the decrypted
/// files it was unpacking in the archive folder. The next start removes
/// them and nothing else.
#[test]
fn a_start_removes_an_unarchive_left_unpacked() {
    let d = common::Daemon::start_with(|home| {
        let archive = home.join("data/archive");
        let left = archive.join(".sess_1.restore-99-0/agent");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::write(left.join("transcript.jsonl"), "decrypted\n").unwrap();
        std::fs::write(archive.join("kept.age"), "bundle").unwrap();
    });
    let _c = common::Client::ready(&d.sock());
    let archive = d.path().join("data/archive");
    assert!(!archive.join(".sess_1.restore-99-0").exists());
    assert!(archive.join("kept.age").exists());
}
