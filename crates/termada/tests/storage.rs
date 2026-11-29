//! `termada storage …`: adding a store only after its probe passes, the
//! key kept in the secret store or read from an AWS profile, and removing
//! a store no rule sends to.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::Path;
use std::process::Output;

use common::{ok, termada, termada_with_input};
use termada_fake_s3::{FakeS3, Fault};

fn add(home: &Path, s3: &FakeS3, name: &str, extra: &[&str], input: &str) -> Output {
    let endpoint = s3.endpoint();
    let mut args = vec![
        "storage",
        "add",
        name,
        "--kind",
        "other",
        "--bucket",
        "archive",
        "--endpoint",
        &endpoint,
    ];
    args.extend_from_slice(extra);
    termada_with_input(home, &args, input)
}

fn read(home: &Path, file: &str) -> String {
    std::fs::read_to_string(home.join(file)).unwrap_or_default()
}

fn stderr(out: &Output) -> String {
    assert!(!out.status.success(), "expected a failure: {out:?}");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn add_probes_then_saves() {
    let home = common::home();
    let s3 = FakeS3::start("archive");
    let out = ok(add(home.path(), &s3, "box", &[], "KEYID\nSECRET\n"));
    assert!(out.contains("probe passed"), "{out}");
    let config = read(home.path(), "config.toml");
    assert!(
        config.contains("[[archive.store]]") && config.contains("\"box\""),
        "{config}"
    );
    assert!(!config.contains("SECRET"), "{config}");
    let secrets = read(home.path(), "secrets.toml");
    assert!(
        secrets.contains("store.box") && secrets.contains("SECRET"),
        "{secrets}"
    );
    let list = ok(termada(home.path(), &["storage", "list"]));
    assert!(list.contains("box  other  archive  secret store"), "{list}");
    assert_eq!(s3.keys(), Vec::<String>::new());
}

#[test]
fn add_with_a_failing_probe_saves_nothing() {
    let home = common::home();
    let s3 = FakeS3::start("archive");
    s3.fault(Fault::All {
        status: 403,
        code: "InvalidAccessKeyId",
    });
    let err = stderr(&add(home.path(), &s3, "box", &[], "KEYID\nSECRET\n"));
    assert!(err.contains("access key"), "{err}");
    assert!(!read(home.path(), "config.toml").contains("box"));
    assert!(!read(home.path(), "secrets.toml").contains("box"));
}

#[test]
fn add_refuses_a_taken_name() {
    let home = common::home();
    let s3 = FakeS3::start("archive");
    ok(add(home.path(), &s3, "box", &[], "K\nS\n"));
    let err = stderr(&add(home.path(), &s3, "box", &[], "K\nS\n"));
    assert!(err.contains("a store named box"), "{err}");
}

#[test]
fn profile_stores_keep_no_secret() {
    let home = common::home();
    let s3 = FakeS3::start("archive");
    std::fs::create_dir(home.path().join(".aws")).unwrap();
    std::fs::write(
        home.path().join(".aws/credentials"),
        "[work]\naws_access_key_id = W\naws_secret_access_key = WS\n",
    )
    .unwrap();
    let out = ok(add(home.path(), &s3, "w", &["--profile", "work"], ""));
    assert!(out.contains("probe passed"), "{out}");
    assert!(!read(home.path(), "secrets.toml").contains("store.w"));
    let list = ok(termada(home.path(), &["storage", "list"]));
    assert!(list.contains("AWS profile work"), "{list}");
}

#[test]
fn remove_respects_rules() {
    let home = common::home();
    let s3 = FakeS3::start("archive");
    std::fs::write(home.path().join("config.toml"), "# my settings\n").unwrap();
    ok(add(home.path(), &s3, "box", &[], "K\nS\n"));
    let config = read(home.path(), "config.toml");
    std::fs::write(
        home.path().join("config.toml"),
        format!("{config}\n[archive]\nsend_to = [\"box\"]\n"),
    )
    .unwrap();
    let err = stderr(&termada(home.path(), &["storage", "remove", "box"]));
    assert!(err.contains("take it out of the rule"), "{err}");
    std::fs::write(home.path().join("config.toml"), &config).unwrap();
    ok(termada(home.path(), &["storage", "remove", "box"]));
    let after = read(home.path(), "config.toml");
    assert!(!after.contains("box"), "{after}");
    assert!(after.contains("# my settings"), "{after}");
    assert!(!read(home.path(), "secrets.toml").contains("store.box"));
}

#[test]
fn probe_names_the_failure() {
    let home = common::home();
    let s3 = FakeS3::start("archive");
    ok(add(home.path(), &s3, "box", &[], "K\nS\n"));
    ok(termada(home.path(), &["storage", "probe", "box"]));
    s3.fault(Fault::All {
        status: 403,
        code: "AccessDenied",
    });
    let err = stderr(&termada(home.path(), &["storage", "probe", "box"]));
    assert!(err.contains("access denied"), "{err}");
}
