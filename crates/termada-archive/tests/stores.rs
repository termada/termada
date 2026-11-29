//! Archive stores against the fake S3 server: the probe and its plain
//! failures, uploads in one put or in parts, resuming, and reading back.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use termada_archive::bundle::sha256_file;
use termada_archive::store::{Credentials, PART_SIZE, Progress, Remote, StoreError, UploadStep};
use termada_config::{StoreConfig, StoreKind};
use termada_fake_s3::{FakeS3, Fault};

fn config(endpoint: &str, bucket: &str) -> StoreConfig {
    StoreConfig {
        name: "box".into(),
        kind: StoreKind::Other,
        bucket: bucket.into(),
        machine: None,
        region: None,
        endpoint: Some(endpoint.into()),
        account: None,
        prefix: "termada/".into(),
        profile: None,
    }
}

fn open(endpoint: &str, bucket: &str) -> Remote {
    let creds = Credentials {
        access_key_id: "K".into(),
        secret_access_key: "S".into(),
        session_token: None,
    };
    Remote::open(&config(endpoint, bucket), &creds, "us-east-1").unwrap()
}

fn remote(s3: &FakeS3) -> Remote {
    open(&s3.endpoint(), "archive")
}

/// A file of `len` bytes that do not compress or repeat.
fn file(dir: &Path, len: usize) -> PathBuf {
    let mut bytes = Vec::with_capacity(len);
    let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
    while bytes.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        bytes.extend_from_slice(&x.to_le_bytes());
    }
    bytes.truncate(len);
    let path = dir.join(format!("bundle-{len}"));
    std::fs::write(&path, bytes).unwrap();
    path
}

const KEY: &str = "termada/s.termada";

async fn upload(
    remote: &Remote,
    path: &Path,
    resume: Progress,
) -> (Result<(), StoreError>, Vec<UploadStep>) {
    let mut steps = Vec::new();
    let result = remote
        .upload(path, KEY, resume, &mut |s| steps.push(s))
        .await;
    (result, steps)
}

#[tokio::test]
async fn probe_passes_and_leaves_nothing() {
    let s3 = FakeS3::start("archive");
    remote(&s3).probe().await.unwrap();
    assert_eq!(s3.keys(), Vec::<String>::new());
}

#[tokio::test]
async fn probe_failures_are_plain() {
    let s3 = FakeS3::start("archive");
    let cases = [
        (
            Fault::All {
                status: 403,
                code: "AccessDenied",
            },
            "access denied",
        ),
        (
            Fault::All {
                status: 403,
                code: "InvalidAccessKeyId",
            },
            "access key",
        ),
        (Fault::BareRedirect, "another region"),
        (
            Fault::All {
                status: 403,
                code: "RequestTimeTooSkewed",
            },
            "clock",
        ),
    ];
    for (fault, want) in cases {
        s3.fault(fault);
        let err = remote(&s3).probe().await.unwrap_err().to_string();
        assert!(err.contains(want), "{fault:?}: {err}");
    }
    s3.clear();
    let err = open(&s3.endpoint(), "other")
        .probe()
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("does not exist"), "{err}");
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let err = open(&endpoint, "archive")
        .probe()
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("cannot reach"), "{err}");
}

#[tokio::test]
async fn small_files_upload_in_one_put() {
    let s3 = FakeS3::start("archive");
    let dir = tempfile::tempdir().unwrap();
    let path = file(dir.path(), 1024);
    let remote = remote(&s3);
    let (result, steps) = upload(&remote, &path, Progress::default()).await;
    result.unwrap();
    assert_eq!(steps, vec![UploadStep::Started { upload_id: None }]);
    assert_eq!(s3.object(KEY).unwrap(), std::fs::read(&path).unwrap());
    let (sha, _) = sha256_file(&path).unwrap();
    remote.verify(KEY, &sha).await.unwrap();
}

#[tokio::test]
async fn large_files_upload_in_parts() {
    let s3 = FakeS3::start("archive");
    let dir = tempfile::tempdir().unwrap();
    let path = file(dir.path(), usize::try_from(2 * PART_SIZE).unwrap() + 1000);
    let (result, steps) = upload(&remote(&s3), &path, Progress::default()).await;
    result.unwrap();
    assert!(
        matches!(&steps[0], UploadStep::Started { upload_id: Some(_) }),
        "{steps:?}"
    );
    let numbers: Vec<u32> = steps
        .iter()
        .filter_map(|s| match s {
            UploadStep::Part { number, .. } => Some(*number),
            UploadStep::Started { .. } => None,
        })
        .collect();
    assert_eq!(numbers, vec![1, 2, 3]);
    assert_eq!(s3.part_puts(KEY), vec![1, 2, 3]);
    assert_eq!(s3.object(KEY).unwrap(), std::fs::read(&path).unwrap());
}

#[tokio::test]
async fn multipart_resumes_from_recorded_parts() {
    let s3 = FakeS3::start("archive");
    let dir = tempfile::tempdir().unwrap();
    let path = file(dir.path(), usize::try_from(2 * PART_SIZE).unwrap() + 1000);
    let remote = remote(&s3);
    s3.fault(Fault::PartFrom {
        part: 2,
        status: 403,
        code: "AccessDenied",
    });
    let (result, steps) = upload(&remote, &path, Progress::default()).await;
    assert!(result.is_err());
    let mut resume = Progress::default();
    for step in steps {
        match step {
            UploadStep::Started { upload_id } => resume.upload_id = upload_id,
            UploadStep::Part { id, .. } => resume.parts.push(id),
        }
    }
    assert!(resume.upload_id.is_some());
    assert_eq!(resume.parts.len(), 1);
    s3.clear();
    let (result, steps) = upload(&remote, &path, resume).await;
    result.unwrap();
    assert!(
        !steps
            .iter()
            .any(|s| matches!(s, UploadStep::Started { .. })),
        "{steps:?}"
    );
    assert_eq!(s3.part_puts(KEY), vec![1, 2, 3]);
    assert_eq!(s3.object(KEY).unwrap(), std::fs::read(&path).unwrap());
}

#[tokio::test]
async fn verify_refuses_a_different_copy() {
    let s3 = FakeS3::start("archive");
    s3.put_object(KEY, b"other");
    let err = remote(&s3).verify(KEY, "00").await.unwrap_err();
    assert!(matches!(err, StoreError::Mismatch { .. }), "{err}");
}

#[tokio::test]
async fn download_checks_before_placing() {
    let s3 = FakeS3::start("archive");
    let dir = tempfile::tempdir().unwrap();
    let path = file(dir.path(), 4096);
    s3.put_object(KEY, &std::fs::read(&path).unwrap());
    let (sha, _) = sha256_file(&path).unwrap();
    let remote = remote(&s3);
    let to = dir.path().join("back.termada");
    remote.download(KEY, &to, &sha).await.unwrap();
    assert_eq!(std::fs::read(&to).unwrap(), std::fs::read(&path).unwrap());
    let wrong = dir.path().join("wrong.termada");
    let err = remote.download(KEY, &wrong, "00").await.unwrap_err();
    assert!(matches!(err, StoreError::Mismatch { .. }), "{err}");
    assert!(!wrong.exists());
    let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
    assert_eq!(left.len(), 2, "no temporary file is left");
}
