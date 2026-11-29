//! Attachments: files a device sends to a pane's machine, kept in
//! the pane's session folder.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::os::unix::fs::PermissionsExt;

use std::path::Path;
use std::time::Duration;

use common::archive::{save_key, shell};
use common::{Client, Daemon, open};
use termada_proto::{ClientMsg, Command, CommandId, Job, JobDone, ReplyBody, ServerMsg};

/// Runs `job` and waits for its answer.
fn run(c: &mut Client, job: Job) -> Result<JobDone, String> {
    let id = CommandId::new();
    c.send(&ClientMsg::Run { id, job });
    loop {
        if let ServerMsg::Ran { id: got, result } = c.recv()
            && got == id
        {
            return result;
        }
    }
}

#[test]
fn an_image_put_on_a_machine_lands_in_its_session_folder() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let pane = open(&mut c, d.path(), &[]);
    let session = c.snapshot().1.panes[&pane].session;
    let bytes: Vec<u8> = (0..=255u8).cycle().take(300_000).collect();

    let put = |c: &mut Client, name: &str| {
        let job = Job::PutAttachment {
            pane,
            name: name.into(),
            bytes: bytes.clone(),
        };
        match run(c, job) {
            Ok(JobDone::File(path)) => path,
            other => panic!("expected a file, got {other:?}"),
        }
    };
    let folder = d.path().join("data/attachments").join(session.to_string());
    let path = put(&mut c, "shot.png");
    assert_eq!(path.parent().unwrap(), folder);
    assert!(
        path.to_string_lossy().ends_with("-shot.png"),
        "{}",
        path.display()
    );
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let mode = std::fs::metadata(&folder).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);

    // A name cannot lead out of the folder.
    let path = put(&mut c, "../../x.png");
    assert_eq!(path.parent().unwrap(), folder);
}

/// Waits up to 5 s for `path` to be gone.
fn gone(path: &Path) -> bool {
    for _ in 0..50 {
        if !path.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

#[test]
fn archiving_a_session_removes_its_attachments() {
    let d = Daemon::start();
    let mut c = Client::ready(&d.sock());
    let (_dir, pane, session) = shell(&d, &mut c);
    let job = Job::PutAttachment {
        pane,
        name: "shot.png".into(),
        bytes: vec![1, 2, 3],
    };
    let Ok(JobDone::File(path)) = run(&mut c, job) else {
        panic!("the attachment was not kept");
    };
    let folder = path.parent().unwrap().to_owned();
    save_key(&mut c);
    assert_eq!(
        c.command(Command::SessionArchive { session }).unwrap(),
        ReplyBody::Done
    );
    assert!(gone(&folder), "{} is still there", folder.display());

    // Deleting the archived record removes any left behind too.
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("left.png"), [4]).unwrap();
    assert_eq!(
        c.command(Command::SessionDelete { session }).unwrap(),
        ReplyBody::Done
    );
    assert!(gone(&folder), "{} is still there", folder.display());
}
