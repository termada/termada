//! Sending archived bundles to their stores: off the core, one bundle
//! at a time, each step recorded so an upload that stops resumes from
//! its last stored part, and read back before it counts.

use std::time::Duration;

use termada_archive::secrets;
use termada_archive::store::{self, AwsFiles, Opened, Progress, UploadStep};
use termada_proto::{ArchivedSession, Event};

use crate::pane_actor::{Fact, Facts};

/// The first wait before a failed upload is tried again; it doubles with
/// each failure up to [`RETRY_MAX`].
pub const RETRY_FIRST: Duration = Duration::from_secs(30);
/// The longest wait between attempts.
pub const RETRY_MAX: Duration = Duration::from_secs(3600);

/// The wait after `failures` failed attempts in a row.
pub fn retry_after(failures: u32) -> Duration {
    let doubled = RETRY_FIRST.saturating_mul(1 << failures.saturating_sub(1).min(16));
    doubled.min(RETRY_MAX)
}

/// The store called `name`, from the config file read now; a paired
/// machine is dialed.
async fn open(name: &str) -> Result<Opened, String> {
    let settings = crate::panes::settings();
    let config = settings.archive.store(name).cloned().ok_or_else(|| {
        format!(
            "the store {name} is not in the config: add it again with `termada storage add {name}`"
        )
    })?;
    let aws = AwsFiles::from_env();
    // The secret store may be the keychain, which can wait on an unlock
    // prompt: off the async workers.
    let access = {
        let (config, aws) = (config.clone(), aws.clone());
        tokio::task::spawn_blocking(move || {
            let secrets = secrets::secret_home().map(secrets::open).ok_or_else(|| {
                "cannot find the config folder: set HOME or TERMADA_HOME".to_owned()
            })?;
            store::access(&config, secrets.as_ref(), &aws).map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| format!("the secret store could not be read ({e})"))??
    };
    Opened::open(&config, access, &aws)
        .await
        .map_err(|e| e.to_string())
}

/// Makes sure `archived`'s bundle is on this machine before it is
/// unarchived: when it is missing or damaged, the first store holding a
/// checked copy that answers gives it back, replacing a damaged file.
/// Returns a note naming that store. With no checked copy anywhere, the
/// bundle is left for the unarchive to check as it is.
pub async fn ensure_local(archived: &ArchivedSession) -> Result<Option<String>, String> {
    let copies: Vec<(&String, &termada_proto::Upload)> = archived
        .uploads
        .iter()
        .filter(|(_, u)| u.verified_ms.is_some())
        .collect();
    if copies.is_empty() {
        return Ok(None);
    }
    let entry = archived.entry.clone();
    let here = tokio::task::spawn_blocking(move || {
        termada_archive::bundle::sha256_file(&entry.bundle)
            .is_ok_and(|(sha, _)| sha == entry.sha256)
    })
    .await
    .unwrap_or(false);
    if here {
        return Ok(None);
    }
    let entry = &archived.entry;
    let mut tried = Vec::new();
    for (name, upload) in copies {
        let got = match open(name).await {
            Ok(remote) => remote
                .download(&upload.key, &entry.bundle, &entry.sha256)
                .await
                .map_err(|e| e.to_string()),
            Err(e) => Err(e),
        };
        match got {
            Ok(()) => {
                return Ok(Some(format!(
                    "the bundle was not on this machine; it came back from {name}"
                )));
            }
            Err(e) => tried.push(format!("{name}: {e}")),
        }
    }
    Err(format!(
        "the bundle is not on this machine and no store could give it back: {}",
        tried.join("; ")
    ))
}

/// Uploads `archived`'s bundle to `store`, going on from the parts the
/// model has recorded, then reads it back. Each step goes to the core as
/// facts; the caller records the outcome.
pub async fn upload(archived: &ArchivedSession, store: &str, facts: &Facts) -> Result<(), String> {
    let upload = archived
        .uploads
        .get(store)
        .ok_or_else(|| format!("the archive has no upload to {store}"))?;
    let remote = open(store).await?;
    let session = archived.session.id;
    let resume = Progress {
        upload_id: upload.upload_id.clone(),
        parts: upload.parts.clone(),
    };
    let mut record = |step: UploadStep| {
        let event = match step {
            UploadStep::Started { upload_id } => Event::ArchiveUploadStarted {
                session,
                store: store.to_owned(),
                upload_id,
            },
            UploadStep::Part { number, id } => Event::ArchivePartUploaded {
                session,
                store: store.to_owned(),
                part: number,
                id,
            },
        };
        let _ = facts.send(Fact::Events(vec![event]));
    };
    remote
        .upload(&archived.entry.bundle, &upload.key, resume, &mut record)
        .await
        .map_err(|e| e.to_string())?;
    remote
        .verify(&upload.key, &archived.entry.sha256)
        .await
        .map_err(|e| e.to_string())
}
