//! The newest published release. Two minutes after start, and every six
//! hours while `[update] version_check` is on, the daemon fetches the
//! signed release feed and keeps its version when it is newer than this
//! build, so a window can say a new release is out. A check that fails
//! keeps what the last one found. `termada update` fetches the feed the
//! same way.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use termada_config::UpdateConfig;
use termada_support::sign::PublicKey;
use termada_support::sign::release::{FEED_URL, RELEASE_KEY, Release, Version};

use crate::fetch::fetch;

/// The largest feed or signature fetched, and how long each may take.
const FEED_BYTES: usize = 64 * 1024;
const FEED_LIMIT: Duration = Duration::from_secs(30);
/// The first check waits this long after start, so a short-lived daemon
/// never reaches out.
const FIRST_CHECK: Duration = Duration::from_secs(120);
/// Then a check this often.
const EVERY: Duration = Duration::from_secs(6 * 3600);

/// The release the feed `[update]` names, once its signature checks
/// against `[update]`'s key. Blocking: it runs curl.
pub fn latest(config: &UpdateConfig) -> Result<Release, String> {
    let url = config.feed.as_deref().unwrap_or(FEED_URL);
    let key: PublicKey = config
        .key
        .as_deref()
        .unwrap_or(RELEASE_KEY)
        .parse()
        .map_err(|e| format!("[update] key: {e}"))?;
    let feed = fetch(url, FEED_BYTES, FEED_LIMIT)?;
    let signature = fetch(&format!("{url}.sig"), FEED_BYTES, FEED_LIMIT)?;
    let signature = String::from_utf8(signature)
        .map_err(|_| "the release feed's signature is not text".to_owned())?;
    Release::verify(&feed, &signature, &key).map_err(|e| e.to_string())
}

/// This build's version.
pub fn running() -> Option<Version> {
    env!("CARGO_PKG_VERSION").parse().ok()
}

/// What the last check found.
#[derive(Debug, Default)]
pub struct Releases {
    newer: Mutex<Option<Version>>,
}

impl Releases {
    /// A published release newer than this build, while
    /// `[update] version_check` is on.
    pub fn newer(&self) -> Option<String> {
        let newer = *self.newer.lock().unwrap_or_else(|e| e.into_inner());
        newer
            .filter(|_| crate::panes::settings().update.version_check)
            .map(|v| v.to_string())
    }

    /// Checks two minutes after start, then every six hours.
    pub fn spawn(self: Arc<Self>) {
        tokio::spawn(async move {
            tokio::time::sleep(FIRST_CHECK).await;
            loop {
                let update = crate::panes::settings().update;
                if update.version_check {
                    match crate::blocking(move || latest(&update)).await {
                        Ok(release) => {
                            let newer = running().filter(|v| release.version > *v);
                            if newer.is_some() {
                                tracing::info!(version = %release.version, "a newer release is out");
                            }
                            *self.newer.lock().unwrap_or_else(|e| e.into_inner()) =
                                newer.map(|_| release.version);
                        }
                        Err(e) => {
                            tracing::info!(error = %e, "release feed not checked");
                        }
                    }
                }
                tokio::time::sleep(EVERY).await;
            }
        });
    }
}
