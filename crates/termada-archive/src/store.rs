//! Archive stores: Amazon S3, Backblaze B2, Cloudflare R2, and other
//! S3-compatible services, all through `object_store`'s S3 client. A
//! store's key comes from the secret store, or from a named AWS profile.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use termada_config::{StoreConfig, StoreKind};
use termada_proto::SessionId;

use crate::secrets::SecretStore;

mod open;
mod remote;

pub use open::{Access, Opened, access};
pub use remote::{PART_SIZE, Progress, Remote, UploadStep};
pub use termada_link::store::Reach;

/// A store's access key.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credentials {
    /// The access key ID.
    pub access_key_id: String,
    /// Its secret.
    pub secret_access_key: String,
    /// A session token, for temporary keys.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_token: Option<String>,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("access_key_id", &self.access_key_id)
            .finish_non_exhaustive()
    }
}

impl Credentials {
    /// The text kept in the secret store.
    pub fn to_secret(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// The object name `session`'s bundle gets in a store with `prefix`.
pub fn object_key(prefix: &str, session: SessionId) -> String {
    format!("{prefix}{session}.termada")
}

/// The secret store name a store's key is kept under.
pub fn secret_name(store: &str) -> String {
    format!("store.{store}")
}

/// The AWS shared files profiles are read from.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AwsFiles {
    /// The credentials file.
    pub credentials: Option<PathBuf>,
    /// The config file.
    pub config: Option<PathBuf>,
}

impl AwsFiles {
    /// `AWS_SHARED_CREDENTIALS_FILE` and `AWS_CONFIG_FILE`, else the files
    /// in `~/.aws`.
    pub fn from_env() -> Self {
        let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
        let aws = var("HOME").map(|h| PathBuf::from(h).join(".aws"));
        Self {
            credentials: var("AWS_SHARED_CREDENTIALS_FILE")
                .map(PathBuf::from)
                .or_else(|| aws.as_ref().map(|d| d.join("credentials"))),
            config: var("AWS_CONFIG_FILE")
                .map(PathBuf::from)
                .or_else(|| aws.as_ref().map(|d| d.join("config"))),
        }
    }
}

/// The key for `config`: from its AWS profile when it names one, else from
/// the secret store.
pub fn credentials(
    config: &StoreConfig,
    secrets: &dyn SecretStore,
    aws: &AwsFiles,
) -> Result<Credentials, StoreError> {
    if let Some(profile) = &config.profile {
        return profile_credentials(profile, aws);
    }
    let missing = || {
        StoreError::Credentials(format!(
            "no key for the store {} is kept in {}: add the store with `termada storage add`",
            config.name,
            secrets.describe()
        ))
    };
    let text = secrets
        .get(&secret_name(&config.name))
        .map_err(|e| StoreError::Credentials(e.to_string()))?
        .ok_or_else(missing)?;
    serde_json::from_str(&text).map_err(|e| {
        StoreError::Credentials(format!(
            "the key kept for the store {} cannot be read ({e}): add the store again",
            config.name
        ))
    })
}

fn profile_credentials(profile: &str, aws: &AwsFiles) -> Result<Credentials, StoreError> {
    let file = aws.credentials.as_ref().ok_or_else(|| {
        StoreError::Credentials("cannot find the AWS credentials file: set HOME".into())
    })?;
    let text = std::fs::read_to_string(file).map_err(|e| {
        StoreError::Credentials(format!(
            "cannot read the AWS credentials file {}: {e}",
            file.display()
        ))
    })?;
    let section = ini_section(&text, profile).ok_or_else(|| {
        StoreError::Credentials(format!(
            "the AWS profile {profile} is not in {}",
            file.display()
        ))
    })?;
    let key = |name: &str| section.get(name).cloned().filter(|v| !v.is_empty());
    match (key("aws_access_key_id"), key("aws_secret_access_key")) {
        (Some(access_key_id), Some(secret_access_key)) => Ok(Credentials {
            access_key_id,
            secret_access_key,
            session_token: key("aws_session_token"),
        }),
        _ => Err(StoreError::Credentials(format!(
            "the AWS profile {profile} in {} has no access key: Termada reads static keys only",
            file.display()
        ))),
    }
}

/// The keys of `[name]` in an INI file such as the AWS ones.
fn ini_section(text: &str, name: &str) -> Option<BTreeMap<String, String>> {
    let mut found = None;
    let mut current = false;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(section) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            current = section.trim() == name;
            if current {
                found.get_or_insert_with(BTreeMap::new);
            }
            continue;
        }
        if current && let (Some(map), Some((k, v))) = (found.as_mut(), line.split_once('=')) {
            map.insert(k.trim().to_owned(), v.trim().to_owned());
        }
    }
    found
}

/// The service address for `config`; Amazon S3 needs none.
pub fn endpoint(config: &StoreConfig) -> Option<String> {
    match config.kind {
        StoreKind::S3 => None,
        StoreKind::B2 => config
            .region
            .as_ref()
            .map(|r| format!("https://s3.{r}.backblazeb2.com")),
        StoreKind::R2 => config
            .account
            .as_ref()
            .map(|a| format!("https://{a}.r2.cloudflarestorage.com")),
        StoreKind::Other => config.endpoint.clone(),
        StoreKind::Machine => None,
    }
}

/// The region requests are signed for: the store's own, R2's `auto`, its
/// AWS profile's, else `us-east-1`.
pub fn region(config: &StoreConfig, aws: &AwsFiles) -> String {
    if config.kind == StoreKind::R2 {
        return "auto".into();
    }
    config
        .region
        .clone()
        .or_else(|| {
            let profile = config.profile.as_deref()?;
            let text = std::fs::read_to_string(aws.config.as_ref()?).ok()?;
            let section = if profile == "default" {
                "default".to_owned()
            } else {
                format!("profile {profile}")
            };
            ini_section(&text, &section)?.get("region").cloned()
        })
        .unwrap_or_else(|| "us-east-1".into())
}

/// Why a store could not be used, in words for the reader.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// The store's key could not be found or read.
    #[error("{0}")]
    Credentials(String),
    /// The client could not be made from the settings.
    #[error("cannot set up the store {store}: {message}")]
    Setup {
        store: String,
        /// Why.
        message: String,
    },
    /// The key may not do what archiving needs.
    #[error("access denied: the key may not write, read, list, and delete in bucket {bucket}")]
    AccessDenied { bucket: String },
    /// The access key or its secret is wrong.
    #[error("the access key or its secret is wrong")]
    BadKey,
    /// The bucket is not there.
    #[error("bucket {bucket} does not exist")]
    NoBucket { bucket: String },
    /// The bucket is in another region.
    #[error("bucket {bucket} is in another region than {region}: set the bucket's region")]
    WrongRegion {
        bucket: String,
        /// The region asked for.
        region: String,
    },
    /// The store refused this machine's clock.
    #[error("this machine's clock is more than 15 minutes off: correct it and try again")]
    ClockSkew,
    /// The store did not answer.
    #[error("cannot reach {endpoint}: {cause}")]
    Unreachable {
        /// Where it was asked.
        endpoint: String,
        /// The innermost cause.
        cause: String,
    },
    /// What the store holds is not the bundle.
    #[error("the copy in {store} does not match the bundle")]
    Mismatch { store: String },
    /// A local file could not be read or written.
    #[error("cannot use {}: {source}", path.display())]
    Io {
        /// The file.
        path: PathBuf,
        /// The cause.
        source: std::io::Error,
    },
    /// Anything else the store said.
    #[error("the store {store} failed: {message}")]
    Other {
        store: String,
        /// Its message.
        message: String,
    },
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use super::*;
    use crate::secrets::FileStore;

    fn store(kind: StoreKind) -> StoreConfig {
        StoreConfig {
            name: "box".into(),
            kind,
            bucket: "b".into(),
            machine: None,
            region: None,
            endpoint: None,
            account: None,
            prefix: "termada/".into(),
            profile: None,
        }
    }

    #[test]
    fn endpoints_follow_the_kind() {
        let aws = AwsFiles::default();
        let r2 = StoreConfig {
            account: Some("acc".into()),
            ..store(StoreKind::R2)
        };
        assert_eq!(
            endpoint(&r2).as_deref(),
            Some("https://acc.r2.cloudflarestorage.com")
        );
        assert_eq!(region(&r2, &aws), "auto");
        let b2 = StoreConfig {
            region: Some("us-west-004".into()),
            ..store(StoreKind::B2)
        };
        assert_eq!(
            endpoint(&b2).as_deref(),
            Some("https://s3.us-west-004.backblazeb2.com")
        );
        assert_eq!(region(&b2, &aws), "us-west-004");
        assert_eq!(endpoint(&store(StoreKind::S3)), None);
        let other = StoreConfig {
            endpoint: Some("http://127.0.0.1:9000".into()),
            ..store(StoreKind::Other)
        };
        assert_eq!(endpoint(&other).as_deref(), Some("http://127.0.0.1:9000"));
        assert_eq!(region(&other, &aws), "us-east-1");
    }

    #[test]
    fn profile_credentials_are_read_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let aws = AwsFiles {
            credentials: Some(dir.path().join("credentials")),
            config: Some(dir.path().join("config")),
        };
        std::fs::write(
            dir.path().join("credentials"),
            "[default]\naws_access_key_id = D\naws_secret_access_key = DS\n\n\
             # work keys\n[work]\naws_access_key_id = W\naws_secret_access_key = WS\n\
             aws_session_token = WT\n\n[sso]\nsso_session = x\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("config"),
            "[default]\nregion = us-west-2\n[profile work]\nregion = eu-central-1\n",
        )
        .unwrap();
        let secrets = FileStore::new(dir.path().join("secrets.toml"));
        let work = StoreConfig {
            profile: Some("work".into()),
            ..store(StoreKind::S3)
        };
        let creds = credentials(&work, &secrets, &aws).unwrap();
        assert_eq!(creds.access_key_id, "W");
        assert_eq!(creds.secret_access_key, "WS");
        assert_eq!(creds.session_token.as_deref(), Some("WT"));
        assert_eq!(region(&work, &aws), "eu-central-1");
        assert!(!format!("{creds:?}").contains("WS"));

        let gone = StoreConfig {
            profile: Some("gone".into()),
            ..store(StoreKind::S3)
        };
        let err = credentials(&gone, &secrets, &aws).unwrap_err().to_string();
        assert!(err.contains("gone") && err.contains("credentials"), "{err}");
        let sso = StoreConfig {
            profile: Some("sso".into()),
            ..store(StoreKind::S3)
        };
        let err = credentials(&sso, &secrets, &aws).unwrap_err().to_string();
        assert!(err.contains("static keys"), "{err}");
    }

    #[test]
    fn stored_credentials_are_read_from_the_secret_store() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = FileStore::new(dir.path().join("secrets.toml"));
        let aws = AwsFiles::default();
        let config = store(StoreKind::R2);
        let err = credentials(&config, &secrets, &aws)
            .unwrap_err()
            .to_string();
        assert!(err.contains("termada storage add"), "{err}");
        let kept = Credentials {
            access_key_id: "K".into(),
            secret_access_key: "S".into(),
            session_token: None,
        };
        secrets.set(&secret_name("box"), &kept.to_secret()).unwrap();
        assert_eq!(credentials(&config, &secrets, &aws).unwrap(), kept);
        secrets.remove(&secret_name("box")).unwrap();
        secrets.remove(&secret_name("box")).unwrap();
        assert!(credentials(&config, &secrets, &aws).is_err());
    }
}
