//! The release feed: `release.toml`, published with each release and
//! signed into `release.toml.sig`, names the release's version and, for
//! each platform, its archive's address and SHA-256.
//!
//! `termada update` reads nothing in the feed before its signature checks
//! against [`RELEASE_KEY`], and installs an archive only when its bytes
//! match the signed SHA-256.

use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use super::{PublicKey, SignError, check};

/// The public key releases are signed with, in hex.
pub const RELEASE_KEY: &str = "502380ef4f8338ccd67e1265c398389b5a7e5f298b0eb10d7e871db9f2c9ee7d";

/// The latest release's feed.
pub const FEED_URL: &str =
    "https://github.com/termada/termada/releases/latest/download/release.toml";

/// The feed's file name in a release; its signature is this with `.sig`.
pub const FEED: &str = "release.toml";

/// The platforms releases are built for.
pub const TARGETS: [&str; 5] = [
    "x86_64-unknown-linux-musl",
    "aarch64-unknown-linux-musl",
    "x86_64-apple-darwin",
    "aarch64-apple-darwin",
    "x86_64-pc-windows-msvc",
];

/// The only feed format this Termada reads.
const SCHEMA_VERSION: u32 = 1;

/// Why a feed was not used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReleaseError {
    /// The signature did not check.
    #[error("the release feed is not used: {0}")]
    Sign(SignError),
    /// The signed feed cannot be used.
    #[error("the release feed is not usable: {0}")]
    Feed(String),
}

impl From<SignError> for ReleaseError {
    fn from(e: SignError) -> Self {
        Self::Sign(e)
    }
}

/// A release version: three numbers, as in `0.2.0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version([u64; 3]);

impl FromStr for Version {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let numbers: Vec<u64> = s
            .split('.')
            .map(|p| {
                p.chars()
                    .all(|c| c.is_ascii_digit())
                    .then(|| p.parse().ok())
                    .flatten()
            })
            .collect::<Option<_>>()
            .ok_or_else(|| format!("{s:?} is not a version like 0.2.0"))?;
        <[u64; 3]>::try_from(numbers)
            .map(Self)
            .map_err(|_| format!("{s:?} is not a version like 0.2.0"))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch] = self.0;
        write!(f, "{major}.{minor}.{patch}")
    }
}

/// One platform's archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asset {
    /// The platform, one of [`TARGETS`].
    pub target: String,
    /// Where the archive is, an `https://` or `file://` URL.
    pub url: String,
    /// The archive's SHA-256, in lowercase hex.
    pub sha256: String,
}

/// A release, as its signed feed describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    /// Each platform's archive.
    pub assets: Vec<Asset>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFeed {
    schema_version: u32,
    version: String,
    assets: Vec<Asset>,
}

impl Release {
    /// Checks `signature` (hex) over `feed` with `key`, then reads the feed.
    pub fn verify(feed: &[u8], signature: &str, key: &PublicKey) -> Result<Self, ReleaseError> {
        check(feed, signature, key)?;
        let bad = ReleaseError::Feed;
        let text = std::str::from_utf8(feed).map_err(|_| bad("not UTF-8".into()))?;
        let raw: RawFeed = toml::from_str(text).map_err(|e| bad(e.to_string()))?;
        if raw.schema_version != SCHEMA_VERSION {
            return Err(bad(format!(
                "schema_version {} is not {SCHEMA_VERSION}",
                raw.schema_version
            )));
        }
        let version = raw.version.parse().map_err(bad)?;
        let mut seen = BTreeSet::new();
        let mut assets = Vec::with_capacity(raw.assets.len());
        for a in raw.assets {
            if !seen.insert(a.target.clone()) {
                return Err(bad(format!("{} is listed twice", a.target)));
            }
            if !(a.url.starts_with("https://") || a.url.starts_with("file://")) {
                return Err(bad(format!("{} has an unsafe URL {:?}", a.target, a.url)));
            }
            if a.sha256.len() != 64 || !a.sha256.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(bad(format!("{} has no SHA-256", a.target)));
            }
            assets.push(Asset {
                sha256: a.sha256.to_ascii_lowercase(),
                ..a
            });
        }
        Ok(Self { version, assets })
    }

    /// The feed's text, for signing.
    pub fn to_toml(&self) -> Result<String, ReleaseError> {
        toml::to_string(&RawFeed {
            schema_version: SCHEMA_VERSION,
            version: self.version.to_string(),
            assets: self.assets.clone(),
        })
        .map_err(|e| ReleaseError::Feed(e.to_string()))
    }

    /// The archive for `target`, if the release has one.
    pub fn asset(&self, target: &str) -> Option<&Asset> {
        self.assets.iter().find(|a| a.target == target)
    }
}

/// The platform this Termada was built for, if releases are built for it.
pub fn this_target() -> Option<&'static str> {
    platform(&format!(
        "{}-{}",
        std::env::consts::OS,
        std::env::consts::ARCH
    ))
}

/// What a binary for `target`, in either way of naming one, has after its
/// name.
pub fn suffix(target: &str) -> &'static str {
    if target.contains("windows") {
        ".exe"
    } else {
        ""
    }
}

/// The release target for the system and processor a daemon reports.
pub fn platform(target: &str) -> Option<&'static str> {
    match target {
        "linux-x86_64" => Some(TARGETS[0]),
        "linux-aarch64" => Some(TARGETS[1]),
        "macos-x86_64" => Some(TARGETS[2]),
        "macos-aarch64" => Some(TARGETS[3]),
        "windows-x86_64" => Some(TARGETS[4]),
        _ => None,
    }
}

/// The archive's file name for `target`; it holds one folder, named the
/// same without `.tar.gz`, with the `termada` binary in it.
pub fn archive_name(target: &str) -> String {
    format!("termada-{target}.tar.gz")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::sign::{new_key, sign};

    fn sample_release() -> Release {
        Release {
            version: "0.2.0".parse().unwrap(),
            assets: vec![Asset {
                target: TARGETS[0].to_owned(),
                url: "https://example.com/termada-x86_64-unknown-linux-musl.tar.gz".to_owned(),
                sha256: "a".repeat(64),
            }],
        }
    }

    #[test]
    fn verify_accepts_valid_signed_feed_and_rejects_tampering() {
        let (pkcs8, pub_hex) = new_key().unwrap();
        let key: PublicKey = pub_hex.parse().unwrap();
        let release = sample_release();
        let feed = release.to_toml().unwrap();
        let sig = sign(&pkcs8, feed.as_bytes()).unwrap();
        let parsed = Release::verify(feed.as_bytes(), &sig, &key).unwrap();
        assert_eq!(parsed, release);

        // Tampered payload fails signature check.
        let tampered = feed.replace("0.2.0", "0.9.0");
        assert!(matches!(
            Release::verify(tampered.as_bytes(), &sig, &key),
            Err(ReleaseError::Sign(_))
        ));

        // Wrong public key fails signature check.
        let (_, other_hex) = new_key().unwrap();
        let other: PublicKey = other_hex.parse().unwrap();
        assert!(matches!(
            Release::verify(feed.as_bytes(), &sig, &other),
            Err(ReleaseError::Sign(_))
        ));
    }

    #[test]
    fn verify_rejects_unsafe_urls_duplicates_and_bad_schema() {
        let (pkcs8, pub_hex) = new_key().unwrap();
        let key: PublicKey = pub_hex.parse().unwrap();
        let sign_raw = |raw: &str| {
            let sig = sign(&pkcs8, raw.as_bytes()).unwrap();
            Release::verify(raw.as_bytes(), &sig, &key)
        };

        let http_feed = format!(
            "schema_version = 1\nversion = \"0.2.0\"\n\n[[assets]]\ntarget = \"{}\"\nurl = \"http://example.com/a.tar.gz\"\nsha256 = \"{}\"\n",
            TARGETS[0],
            "b".repeat(64)
        );
        assert!(matches!(sign_raw(&http_feed), Err(ReleaseError::Feed(_))));

        let dup_feed = format!(
            "schema_version = 1\nversion = \"0.2.0\"\n\n[[assets]]\ntarget = \"{t}\"\nurl = \"https://example.com/1.tar.gz\"\nsha256 = \"{h}\"\n\n[[assets]]\ntarget = \"{t}\"\nurl = \"https://example.com/2.tar.gz\"\nsha256 = \"{h}\"\n",
            t = TARGETS[0],
            h = "c".repeat(64)
        );
        assert!(matches!(sign_raw(&dup_feed), Err(ReleaseError::Feed(_))));

        let bad_schema = format!(
            "schema_version = 99\nversion = \"0.2.0\"\n\n[[assets]]\ntarget = \"{}\"\nurl = \"https://example.com/a.tar.gz\"\nsha256 = \"{}\"\n",
            TARGETS[0],
            "d".repeat(64)
        );
        assert!(matches!(sign_raw(&bad_schema), Err(ReleaseError::Feed(_))));
    }
}
