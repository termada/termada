//! Archived sessions going to their stores: uploaded in the background,
//! resumed after a restart, read back before they count, and failures
//! kept with the reason.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::Path;
use std::time::Duration;

use common::archive::{Agent, WAIT, archived, rule_config, save_key, shell};
use common::{Client, Daemon, ok, termada};
use termada_archive::bundle::sha256_file;
use termada_fake_s3::{FakeS3, Fault};
use termada_proto::{Command, Model, ReplyBody, SessionId, Upload};

/// Writes a config with the store `box` at `s3`, which the default rule
/// sends to, and keeps its key.
fn store_config(home: &Path, s3: &FakeS3) {
    rule_config(home, &[("box", s3)], "");
}

fn upload(m: &Model, session: SessionId) -> Option<&Upload> {
    m.archived.get(&session)?.uploads.get("box")
}

fn verified(c: &mut Client, session: SessionId, limit: Duration) -> Model {
    c.wait_model(limit, |m| {
        upload(m, session).is_some_and(|u| u.verified_ms.is_some())
    })
}

#[test]
fn archive_uploads_to_the_rule_stores() {
    let s3 = FakeS3::start("archive");
    let d = Daemon::start_with(|home| store_config(home, &s3));
    let mut c = Client::ready(&d.sock());
    let (_dir, _pane, session) = shell(&d, &mut c);
    save_key(&mut c);
    c.command(Command::SessionArchive { session }).unwrap();

    let model = verified(&mut c, session, WAIT);
    let entry = &model.archived[&session].entry;
    let key = format!("termada/{session}.termada");
    assert_eq!(upload(&model, session).unwrap().key, key);
    assert_eq!(
        s3.object(&key).unwrap(),
        std::fs::read(&entry.bundle).unwrap()
    );
}

#[test]
fn multipart_upload_resumes_after_a_restart() {
    let s3 = FakeS3::start("archive");
    let mut d = Daemon::start_with(|home| store_config(home, &s3));
    let mut c = Client::ready(&d.sock());
    let agent = Agent::start(&d, &mut c);
    // Bytes that do not compress, so the bundle needs two parts.
    let mut x: u64 = 0x2545_f491_4f6c_dd1d;
    let noise: Vec<u8> = (0..9 * 1024 * 1024)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x.to_le_bytes()[0]
        })
        .collect();
    std::fs::write(
        agent
            .dir
            .path()
            .join("claude/projects/-project/s1/noise.bin"),
        noise,
    )
    .unwrap();
    save_key(&mut c);
    s3.fault(Fault::PartFrom {
        part: 2,
        status: 403,
        code: "AccessDenied",
    });
    let session = agent.session;
    // Bundling and sending 9 MB takes a debug build on a slow machine
    // longer than the usual wait.
    let long = 6 * WAIT;
    c.command_within(Command::SessionArchive { session }, long)
        .unwrap();
    c.wait_model(long, |m| {
        upload(m, session).is_some_and(|u| u.parts.len() == 1 && u.error.is_some())
    });

    s3.clear();
    drop(c);
    d.kill9();
    d.restart();
    let mut c = Client::ready(&d.sock());
    verified(&mut c, session, long);
    let key = format!("termada/{session}.termada");
    assert_eq!(s3.part_puts(&key), vec![1, 2]);
}

#[test]
fn upload_to_a_missing_store_is_reported() {
    let s3 = FakeS3::start("archive");
    s3.fault(Fault::All {
        status: 403,
        code: "AccessDenied",
    });
    let mut d = Daemon::start_with(|home| store_config(home, &s3));
    let mut c = Client::ready(&d.sock());
    let (_dir, _pane, session) = shell(&d, &mut c);
    save_key(&mut c);
    c.command(Command::SessionArchive { session }).unwrap();
    let model = c.wait_model(WAIT, |m| {
        upload(m, session).is_some_and(|u| u.error.is_some())
    });
    let error = upload(&model, session).unwrap().error.clone().unwrap();
    assert!(error.contains("access denied"), "{error}");
    assert_eq!(archived(&mut c).len(), 1);

    std::fs::write(d.path().join("config.toml"), "").unwrap();
    drop(c);
    d.kill9();
    d.restart();
    let mut c = Client::ready(&d.sock());
    let model = c.wait_model(WAIT, |m| {
        upload(m, session)
            .and_then(|u| u.error.as_deref())
            .is_some_and(|e| e.contains("not in the config"))
    });
    let error = upload(&model, session).unwrap().error.clone().unwrap();
    assert!(error.contains("box"), "{error}");
}

#[test]
fn archive_list_shows_uploads() {
    let s3 = FakeS3::start("archive");
    let d = Daemon::start_with(|home| store_config(home, &s3));
    let mut c = Client::ready(&d.sock());
    let (_dir, _pane, session) = shell(&d, &mut c);
    save_key(&mut c);
    c.command(Command::SessionArchive { session }).unwrap();
    verified(&mut c, session, WAIT);
    let list = ok(termada(d.path(), &["archive", "list"]));
    assert!(list.contains("box ✓"), "{list}");
}

/// Archives a shell session, waits for its verified upload, and deletes
/// the local bundle; returns the session, its bundle path, and its hash.
fn archived_away(
    d: &Daemon,
    c: &mut Client,
) -> (tempfile::TempDir, SessionId, std::path::PathBuf, String) {
    let (dir, _pane, session) = shell(d, c);
    save_key(c);
    c.command(Command::SessionArchive { session }).unwrap();
    let model = verified(c, session, WAIT);
    let entry = model.archived[&session].entry.clone();
    std::fs::remove_file(&entry.bundle).unwrap();
    (dir, session, entry.bundle, entry.sha256)
}

#[test]
fn unarchive_downloads_a_missing_bundle() {
    let s3 = FakeS3::start("archive");
    let d = Daemon::start_with(|home| store_config(home, &s3));
    let mut c = Client::ready(&d.sock());
    let (_dir, session, bundle, sha) = archived_away(&d, &mut c);

    let reply = c.command(Command::SessionUnarchive { session }).unwrap();
    let ReplyBody::Unarchived { notes, .. } = reply else {
        panic!("an unarchive reply expected, got {reply:?}");
    };
    assert!(notes.iter().any(|n| n.contains("box")), "{notes:?}");
    assert_eq!(sha256_file(&bundle).unwrap().0, sha);
}

#[test]
fn unarchive_without_a_reachable_copy_is_refused() {
    let s3 = FakeS3::start("archive");
    let d = Daemon::start_with(|home| store_config(home, &s3));
    let mut c = Client::ready(&d.sock());
    let (_dir, session, bundle, _sha) = archived_away(&d, &mut c);
    let workspaces = c.snapshot().1.workspaces.len();
    s3.fault(Fault::All {
        status: 403,
        code: "AccessDenied",
    });

    let err = c
        .command(Command::SessionUnarchive { session })
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("box") && err.contains("access denied"),
        "{err}"
    );
    assert_eq!(archived(&mut c).len(), 1);
    assert_eq!(c.snapshot().1.workspaces.len(), workspaces);
    assert!(!bundle.exists());
}

#[test]
fn a_bundle_leaves_after_its_days() {
    let s3 = FakeS3::start("archive");
    let mut d =
        Daemon::start_with(|home| rule_config(home, &[("box", &s3)], "keep_local_days = 0\n"));
    let mut c = Client::ready(&d.sock());
    let (_dir, _pane, session) = shell(&d, &mut c);
    save_key(&mut c);
    c.command(Command::SessionArchive { session }).unwrap();
    let model = c.wait_model(WAIT, |m| {
        m.archived
            .get(&session)
            .is_some_and(|a| a.bundle_removed_ms.is_some())
    });
    let entry = model.archived[&session].entry.clone();
    assert!(!entry.bundle.exists());
    let list = ok(termada(d.path(), &["archive", "list"]));
    assert!(list.contains("local copy removed"), "{list}");

    drop(c);
    d.kill9();
    d.restart();
    let mut c = Client::ready(&d.sock());
    let kept = archived(&mut c);
    assert!(kept[0].bundle_removed_ms.is_some());
    c.command(Command::SessionUnarchive { session }).unwrap();
    assert!(archived(&mut c).is_empty());
}

#[test]
fn a_bundle_stays_until_every_store_has_it() {
    let good = FakeS3::start("archive");
    let bad = FakeS3::start("archive");
    bad.fault(Fault::All {
        status: 403,
        code: "AccessDenied",
    });
    let d = Daemon::start_with(|home| {
        rule_config(
            home,
            &[("good", &good), ("bad", &bad)],
            "keep_local_days = 0\n",
        );
    });
    let mut c = Client::ready(&d.sock());
    let (_dir, _pane, session) = shell(&d, &mut c);
    save_key(&mut c);
    c.command(Command::SessionArchive { session }).unwrap();
    let model = c.wait_model(WAIT, |m| {
        m.archived.get(&session).is_some_and(|a| {
            a.uploads["good"].verified_ms.is_some() && a.uploads["bad"].error.is_some()
        })
    });
    let entry = &model.archived[&session];
    assert!(entry.entry.bundle.exists());
    assert_eq!(entry.bundle_removed_ms, None);
}
