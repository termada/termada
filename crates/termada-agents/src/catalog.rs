//! The signed manifest catalog: detection manifests that update without a
//! Termada release.
//!
//! The catalog is a folder: `index.toml` names each agent's manifest file
//! with its SHA-256 and version, and `index.toml.sig` is an Ed25519
//! signature over the index's bytes, in hex. Nothing in an index is read
//! before its signature is checked against the key, and a manifest is used
//! only when its bytes match the signed SHA-256.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use termada_support::sign::{PublicKey, SignError, sha256_hex};

use crate::detect::{AgentId, agent};
use crate::manifest::{ENGINE_VERSION, Manifest};

/// The public key of the published catalog, in hex.
pub const CATALOG_KEY: &str = "86c9df3769a7105d1bbef239ee12635bbf46a892118398be75fb1049e3fa868d";

/// The only index format this Termada reads.
const SCHEMA_VERSION: u32 = 1;

/// Why a catalog or one of its manifests was not used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CatalogError {
    /// The key is not usable.
    #[error("the catalog key is not 64 hex characters")]
    Key,
    /// The signature is not 128 hex characters.
    #[error("the catalog's signature is not 128 hex characters")]
    SignatureFormat,
    /// The signature does not match the index and the key.
    #[error("the catalog's signature does not match its key")]
    Signature,
    /// The signed index cannot be used.
    #[error("the catalog index is not usable: {0}")]
    Index(String),
    /// One agent's manifest is written for a later Termada.
    #[error(
        "the catalog's {agent} manifest needs engine {needed}, this engine is {ENGINE_VERSION}"
    )]
    NewerEngine { agent: String, needed: u32 },
    /// One agent's manifest cannot be used.
    #[error("the catalog's {agent} manifest is not used: {reason}")]
    Manifest {
        agent: String,
        /// Why.
        reason: String,
    },
}

impl From<SignError> for CatalogError {
    fn from(e: SignError) -> Self {
        match e {
            SignError::PublicKey | SignError::SigningKey => Self::Key,
            SignError::SignatureFormat => Self::SignatureFormat,
            SignError::Signature => Self::Signature,
        }
    }
}

/// One agent's manifest, as the signed index names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub agent: AgentId,
    /// The file, relative to the index.
    pub path: String,
    /// The file's SHA-256, in lowercase hex.
    pub sha256: String,
    /// The manifest's version.
    pub version: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawIndex {
    schema_version: u32,
    #[serde(default)]
    agents: Vec<RawEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    id: String,
    path: String,
    sha256: String,
    version: String,
}

/// Checks `signature` (hex) over `index` with `key`, then reads the index.
/// An agent this Termada does not know is skipped.
pub fn verify(index: &[u8], signature: &str, key: &PublicKey) -> Result<Vec<Entry>, CatalogError> {
    termada_support::sign::check(index, signature, key)?;
    let text = std::str::from_utf8(index).map_err(|_| CatalogError::Index("not UTF-8".into()))?;
    let raw: RawIndex = toml::from_str(text).map_err(|e| CatalogError::Index(e.to_string()))?;
    if raw.schema_version != SCHEMA_VERSION {
        return Err(CatalogError::Index(format!(
            "schema_version {} is not {SCHEMA_VERSION}",
            raw.schema_version
        )));
    }
    let mut seen = BTreeSet::new();
    let mut entries = Vec::new();
    for e in raw.agents {
        if !seen.insert(e.id.clone()) {
            return Err(CatalogError::Index(format!("{} is listed twice", e.id)));
        }
        if e.path.is_empty()
            || e.path.contains("://")
            || e.path.starts_with('/')
            || e.path.split('/').any(|p| p == ".." || p.is_empty())
        {
            return Err(CatalogError::Index(format!(
                "{} has an unsafe path {:?}",
                e.id, e.path
            )));
        }
        let Some(agent) = agent(&e.id) else {
            continue;
        };
        entries.push(Entry {
            agent,
            path: e.path,
            sha256: e.sha256.to_ascii_lowercase(),
            version: e.version,
        });
    }
    Ok(entries)
}

/// The manifest in `bytes`, when they are what `entry` signed: the same
/// SHA-256, the agent's id, the same version, and an engine this Termada has.
pub fn manifest(entry: &Entry, bytes: &[u8]) -> Result<Manifest, CatalogError> {
    let refuse = |reason: String| CatalogError::Manifest {
        agent: entry.agent.as_str().to_owned(),
        reason,
    };
    if sha256_hex(bytes) != entry.sha256 {
        return Err(refuse("its SHA-256 is not the signed one".into()));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| refuse("not UTF-8".into()))?;
    if let Some(needed) = crate::manifest::declared_min_engine(text)
        && needed > ENGINE_VERSION
    {
        return Err(CatalogError::NewerEngine {
            agent: entry.agent.as_str().to_owned(),
            needed,
        });
    }
    let m = Manifest::parse(text).map_err(|e| refuse(e.to_string()))?;
    if m.id() != entry.agent.as_str() {
        return Err(refuse(format!("its id is {:?}", m.id())));
    }
    if m.version() != Some(entry.version.as_str()) {
        return Err(refuse(format!(
            "its version is {:?}, the index says {:?}",
            m.version(),
            entry.version
        )));
    }
    if m.min_engine_version().is_none() {
        return Err(refuse("it names no engine version".into()));
    }
    Ok(m)
}

pub use termada_proto::newer_version as newer;

/// The index text for these manifest files (agent, contents), in order.
pub fn index(files: &[(AgentId, &str)]) -> Result<String, CatalogError> {
    let agents = files
        .iter()
        .map(|(a, text)| {
            let m = Manifest::parse(text).map_err(|e| CatalogError::Manifest {
                agent: a.as_str().to_owned(),
                reason: e.to_string(),
            })?;
            let version = m.version().ok_or_else(|| CatalogError::Manifest {
                agent: a.as_str().to_owned(),
                reason: "it has no version".into(),
            })?;
            Ok(RawEntry {
                id: a.as_str().to_owned(),
                path: format!("{}.toml", a.as_str()),
                sha256: sha256_hex(text.as_bytes()),
                version: version.to_owned(),
            })
        })
        .collect::<Result<_, CatalogError>>()?;
    toml::to_string(&RawIndex {
        schema_version: SCHEMA_VERSION,
        agents,
    })
    .map_err(|e| CatalogError::Index(e.to_string()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use termada_support::sign::{new_key, sign};

    use super::*;
    use crate::detect::manifest_source;

    /// A signing key (PKCS#8) and its public half.
    struct Pair(Vec<u8>, String);

    fn pair() -> Pair {
        let (pkcs8, public) = new_key().unwrap();
        Pair(pkcs8, public)
    }

    fn key_of(p: &Pair) -> PublicKey {
        p.1.parse().unwrap()
    }

    fn signed_by(p: &Pair, index: &str) -> String {
        sign(&p.0, index.as_bytes()).unwrap()
    }

    fn claude() -> (AgentId, &'static str) {
        let a = agent("claude").unwrap();
        (a, manifest_source(a))
    }

    #[test]
    fn a_signed_index_verifies() {
        let p = pair();
        let (a, text) = claude();
        let index = index(&[(a, text)]).unwrap();
        let entries = verify(index.as_bytes(), &signed_by(&p, &index), &key_of(&p)).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].agent, a);
        assert_eq!(entries[0].path, "claude.toml");
        assert_eq!(entries[0].version, "2026.11.27.1");
        assert!(manifest(&entries[0], text.as_bytes()).is_ok());
    }

    #[test]
    fn anything_changed_fails_the_signature() {
        let p = pair();
        let (a, text) = claude();
        let index = index(&[(a, text)]).unwrap();
        let sig = signed_by(&p, &index);
        let changed = index.replace("claude.toml", "claude.tomm");
        assert_eq!(
            verify(changed.as_bytes(), &sig, &key_of(&p)),
            Err(CatalogError::Signature)
        );
        assert_eq!(
            verify(index.as_bytes(), &sig, &key_of(&pair())),
            Err(CatalogError::Signature)
        );
        assert_eq!(
            verify(index.as_bytes(), "abc", &key_of(&p)),
            Err(CatalogError::SignatureFormat)
        );
        assert_eq!("zz".parse::<PublicKey>(), Err(SignError::PublicKey));
    }

    #[test]
    fn a_manifest_must_be_what_was_signed() {
        let (a, text) = claude();
        let entry = |sha256: String, version: &str, agent: AgentId| Entry {
            agent,
            path: "claude.toml".into(),
            sha256,
            version: version.into(),
        };
        let sha = sha256_hex(text.as_bytes());
        let other = format!("{text}\n# changed\n");
        assert!(matches!(
            manifest(&entry(sha.clone(), "2026.11.22.1", a), other.as_bytes()),
            Err(CatalogError::Manifest { .. })
        ));
        let codex = agent("codex").unwrap();
        let wrong_id = manifest(&entry(sha.clone(), "2026.11.22.1", codex), text.as_bytes());
        assert!(
            matches!(&wrong_id, Err(CatalogError::Manifest { reason, .. }) if reason.contains("id")),
            "{wrong_id:?}"
        );
        let wrong_version = manifest(&entry(sha, "2026.10.12.1", a), text.as_bytes());
        assert!(
            matches!(&wrong_version, Err(CatalogError::Manifest { reason, .. }) if reason.contains("version")),
            "{wrong_version:?}"
        );
    }

    fn signed(p: &Pair, body: &str) -> Result<Vec<Entry>, CatalogError> {
        verify(body.as_bytes(), &signed_by(p, body), &key_of(p))
    }

    #[test]
    fn unsafe_paths_and_duplicates_are_refused() {
        let p = pair();
        for path in ["../x.toml", "/x.toml", "https://x/x.toml", "a//b.toml"] {
            let body = format!(
                "schema_version = 1\n[[agents]]\nid = \"claude\"\npath = \"{path}\"\nsha256 = \"00\"\nversion = \"1\"\n"
            );
            assert!(
                matches!(signed(&p, &body), Err(CatalogError::Index(_))),
                "{path}"
            );
        }
        let one = "[[agents]]\nid = \"claude\"\npath = \"claude.toml\"\nsha256 = \"00\"\nversion = \"1\"\n";
        let twice = format!("schema_version = 1\n{one}{one}");
        assert!(matches!(signed(&p, &twice), Err(CatalogError::Index(_))));
        let future = format!("schema_version = 2\n{one}");
        assert!(matches!(signed(&p, &future), Err(CatalogError::Index(_))));
    }

    #[test]
    fn an_unknown_agent_is_skipped() {
        let p = pair();
        let body = "schema_version = 1\n\
            [[agents]]\nid = \"someday\"\npath = \"someday.toml\"\nsha256 = \"00\"\nversion = \"1\"\n\
            [[agents]]\nid = \"claude\"\npath = \"claude.toml\"\nsha256 = \"00\"\nversion = \"1\"\n";
        let entries = signed(&p, body).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].agent.as_str(), "claude");
    }

    #[test]
    fn versions_compare_by_number() {
        assert!(newer("2026.11.28.1", "2026.11.22.1"));
        assert!(!newer("2026.11.22.1", "2026.11.28.1"));
        assert!(newer("1.10", "1.9"));
        assert!(!newer("1.0", "1"));
        assert!(!newer("1", "1.0"));
    }

    #[test]
    fn committed_catalog_is_signed_and_current() {
        let index = include_str!("../manifests/index.toml");
        let sig = include_str!("../manifests/index.toml.sig");
        let entries = verify(index.as_bytes(), sig, &CATALOG_KEY.parse().unwrap()).unwrap();
        let bundled: Vec<AgentId> = crate::detect::all_agents().collect();
        assert_eq!(
            entries.iter().map(|e| e.agent).collect::<Vec<_>>(),
            bundled,
            "every bundled manifest is in the catalog, in order"
        );
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("manifests");
        for e in &entries {
            let text = manifest_source(e.agent);
            // The catalog is served from this folder: each path is a file here.
            let served = std::fs::read_to_string(dir.join(&e.path))
                .unwrap_or_else(|err| panic!("{}: {err}", e.path));
            assert_eq!(
                served, text,
                "{} is the bundled {} manifest",
                e.path, e.agent
            );
            manifest(e, text.as_bytes()).unwrap_or_else(|err| {
                panic!("{err}: run `cargo run -p termada-agents --example catalog -- sign <key>`")
            });
        }
    }
}
