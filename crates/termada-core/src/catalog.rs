//! Keeps detection rules current from the signed catalog.
//!
//! At start the daemon uses the last catalog it verified, kept in
//! `state/catalog/`. Two minutes later, and every six hours, it fetches the
//! published `index.toml` and its signature with curl, checks the signature
//! before reading anything, fetches each manifest that changed, and swaps
//! the rules in use. A check that fails changes nothing.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use termada_agents::catalog::{self, CATALOG_KEY, Entry};
use termada_agents::{Manifest, Source};
use termada_config::AgentsConfig;
use termada_proto::{AgentRules, RulesFrom, RulesReport};
use termada_support::sign::PublicKey;

/// The published catalog.
pub const PUBLISHED: &str = "https://raw.githubusercontent.com/termada/termada/main/crates/termada-agents/manifests/index.toml";
/// The first check waits this long after start, so a short-lived daemon
/// never reaches out.
const FIRST_CHECK: Duration = Duration::from_secs(120);
/// Then a check this often.
const EVERY: Duration = Duration::from_secs(6 * 3600);
/// The largest file fetched.
const MAX_BYTES: usize = 256 * 1024;
/// How long one fetch may take.
const FETCH_LIMIT: Duration = Duration::from_secs(15);
/// The verified index: its signature on the first line, then its bytes.
const SIGNED: &str = "index.signed";
/// The last check.
const STATUS: &str = "status.json";

/// The catalog this daemon detects by: its cache folder and the local
/// manifest folder that wins over it. One check runs at a time.
#[derive(Debug)]
pub struct Catalog {
    dir: PathBuf,
    local: Option<PathBuf>,
    checking: tokio::sync::Mutex<()>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Status {
    checked_ms: Option<i64>,
    outcome: Option<String>,
}

impl Catalog {
    /// A catalog cached in `dir`, under the local manifests in `local`.
    pub fn new(dir: PathBuf, local: Option<PathBuf>) -> Self {
        Self {
            dir,
            local,
            checking: tokio::sync::Mutex::new(()),
        }
    }

    /// Detects by the cached catalog, when it verifies, and the local
    /// manifests. Call before detection starts.
    pub fn load(&self) {
        let key = source(&crate::panes::settings().agents)
            .ok()
            .flatten()
            .map(|(_, key)| key);
        for warning in apply(&self.dir, self.local.as_deref(), key.as_ref()) {
            tracing::warn!(%warning, "agent manifest not used");
        }
    }

    /// Checks the catalog now and uses what changed. Returns what came of
    /// it in a sentence, which is also kept for [`Catalog::report`].
    pub async fn check(&self) -> Result<String, String> {
        let _one = self.checking.lock().await;
        let agents = crate::panes::settings().agents;
        let result = match source(&agents) {
            Err(e) => Err(e),
            Ok(None) => Err("checking is off: [agents] catalog is \"\"".to_owned()),
            Ok(Some((url, key))) => match update(&self.dir, &url, &key).await {
                Ok(outcome) => {
                    for warning in apply(&self.dir, self.local.as_deref(), Some(&key)) {
                        tracing::warn!(%warning, "agent manifest not used");
                    }
                    Ok(outcome)
                }
                Err(e) => Err(e),
            },
        };
        let outcome = match &result {
            Ok(o) => o.clone(),
            Err(e) => format!("not used: {e}"),
        };
        let status = Status {
            checked_ms: Some(crate::now_ms()),
            outcome: Some(outcome),
        };
        if let Err(e) = write_status(&self.dir, &status) {
            tracing::warn!(error = %e, "cannot keep the catalog check");
        }
        result
    }

    /// Checks two minutes after start, then every six hours, while
    /// `[update] manifest_check` is on. Asking for a check, as Settings
    /// does, checks whatever it says.
    pub fn spawn(self: Arc<Self>) {
        tokio::spawn(async move {
            tokio::time::sleep(FIRST_CHECK).await;
            loop {
                if crate::panes::settings().update.manifest_check {
                    match self.check().await {
                        Ok(outcome) => tracing::info!(%outcome, "agent catalog checked"),
                        Err(e) => tracing::warn!(error = %e, "agent catalog not used"),
                    }
                }
                tokio::time::sleep(EVERY).await;
            }
        });
    }

    /// Where each agent's rules come from now, and the last check.
    pub fn report(&self) -> RulesReport {
        let status: Status = std::fs::read(self.dir.join(STATUS))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        RulesReport {
            checked_ms: status.checked_ms,
            outcome: status.outcome,
            agents: termada_agents::rules_in_use()
                .into_iter()
                .map(|r| AgentRules {
                    agent: r.agent.as_str().to_owned(),
                    version: r.version,
                    from: match r.source {
                        Source::BuiltIn => RulesFrom::BuiltIn,
                        Source::Catalog => RulesFrom::Catalog,
                        Source::File(path) => RulesFrom::File(path),
                    },
                })
                .collect(),
        }
    }
}

/// The catalog URL and key `[agents]` names; `None` when checking is off.
fn source(agents: &AgentsConfig) -> Result<Option<(String, PublicKey)>, String> {
    let url = agents.catalog.as_deref().unwrap_or(PUBLISHED);
    if url.is_empty() {
        return Ok(None);
    }
    let key = agents
        .catalog_key
        .as_deref()
        .unwrap_or(CATALOG_KEY)
        .parse()
        .map_err(|e: termada_support::sign::SignError| {
            catalog::CatalogError::from(e).to_string()
        })?;
    Ok(Some((url.to_owned(), key)))
}

/// Detects by the local manifests and, with a key, the cached catalog.
fn apply(dir: &Path, local: Option<&Path>, key: Option<&PublicKey>) -> Vec<String> {
    let cached = key.map(|k| cached(dir, k)).unwrap_or_default();
    termada_agents::use_manifests(
        local,
        cached.into_iter().map(|(e, m)| (e.agent, m)).collect(),
    )
}

/// The cached catalog's manifests that verify. A cache whose signature
/// does not verify gives none; a file that does not match is left out.
fn cached(dir: &Path, key: &PublicKey) -> Vec<(Entry, Manifest)> {
    let Ok(signed) = std::fs::read(dir.join(SIGNED)) else {
        return Vec::new();
    };
    let Some(split) = signed.iter().position(|b| *b == b'\n') else {
        return Vec::new();
    };
    let (signature, index) = (&signed[..split], &signed[split + 1..]);
    let entries = match std::str::from_utf8(signature)
        .map_err(|_| "the signature is not text".to_owned())
        .and_then(|s| catalog::verify(index, s, key).map_err(|e| e.to_string()))
    {
        Ok(entries) => entries,
        Err(e) => {
            tracing::warn!(error = %e, "the cached agent catalog is not used");
            return Vec::new();
        }
    };
    entries
        .into_iter()
        .filter_map(|e| {
            let bytes = std::fs::read(dir.join(&e.path)).ok()?;
            let m = catalog::manifest(&e, &bytes).ok()?;
            Some((e, m))
        })
        .collect()
}

/// Fetches the catalog at `url`, checks it against `key` and against the
/// cache in `dir`, and keeps what changed. Nothing is written unless the
/// signature verifies, no manifest goes back a version, and every changed
/// manifest is fetched and matches.
async fn update(dir: &Path, url: &str, key: &PublicKey) -> Result<String, String> {
    let index = fetch(url).await?;
    let signature = fetch(&format!("{url}.sig")).await?;
    let signature = String::from_utf8(signature)
        .map_err(|_| "the catalog's signature is not text".to_owned())?;
    let entries = catalog::verify(&index, &signature, key).map_err(|e| e.to_string())?;
    let held = cached(dir, key);
    for e in &entries {
        let Some((old, _)) = held.iter().find(|(old, _)| old.agent == e.agent) else {
            continue;
        };
        if catalog::newer(&old.version, &e.version) {
            return Err(format!(
                "it is older than the one in use ({} {} is before {})",
                e.agent, e.version, old.version
            ));
        }
        if !catalog::newer(&e.version, &old.version) && old.sha256 != e.sha256 {
            return Err(format!(
                "it changed {} {} without a new version",
                e.agent, e.version
            ));
        }
    }
    let base = url
        .rsplit_once('/')
        .map_or(url, |(base, _)| base)
        .to_owned();
    let mut fetched = Vec::new();
    for e in &entries {
        if held
            .iter()
            .any(|(old, _)| old.agent == e.agent && old.sha256 == e.sha256)
        {
            continue;
        }
        let bytes = fetch(&format!("{base}/{}", e.path)).await?;
        match catalog::manifest(e, &bytes) {
            Err(catalog::CatalogError::NewerEngine { .. }) => continue,
            checked => checked.map_err(|err| err.to_string())?,
        };
        fetched.push((e, bytes));
    }
    for (e, bytes) in &fetched {
        write_file(&dir.join(&e.path), bytes)?;
    }
    let mut signed = signature.trim().as_bytes().to_vec();
    signed.push(b'\n');
    signed.extend_from_slice(&index);
    write_file(&dir.join(SIGNED), &signed)?;
    // Only rules newer than the built-in ones are used, so only they are news.
    let names: Vec<String> = fetched
        .iter()
        .filter(|(e, _)| built_in_version(e.agent).is_none_or(|b| catalog::newer(&e.version, &b)))
        .map(|(e, _)| format!("{} {}", e.agent, e.version))
        .collect();
    Ok(if names.is_empty() {
        "no new rules".to_owned()
    } else {
        format!("new rules for {}", names.join(", "))
    })
}

/// The version of `agent`'s built-in manifest.
fn built_in_version(agent: termada_agents::AgentId) -> Option<String> {
    Manifest::parse(termada_agents::detect::manifest_source(agent))
        .ok()
        .and_then(|m| m.version().map(str::to_owned))
}

/// Fetches `url` (`https` or `file`), at most [`MAX_BYTES`].
async fn fetch(url: &str) -> Result<Vec<u8>, String> {
    let url = url.to_owned();
    tokio::task::spawn_blocking(move || crate::fetch::fetch(&url, MAX_BYTES, FETCH_LIMIT))
        .await
        .map_err(|e| format!("the fetch failed ({e})"))?
}

/// Writes `bytes` to `path` whole or not at all.
fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("{} has no folder", path.display()))?;
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("cannot make {}: {e}", parent.display()))?;
    termada_support::fs::write(path, bytes, 0o644)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn write_status(dir: &Path, status: &Status) -> Result<(), String> {
    let bytes = serde_json::to_vec(status).map_err(|e| e.to_string())?;
    write_file(&dir.join(STATUS), &bytes)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use termada_agents::agent;
    use termada_agents::detect::manifest_source;

    use super::*;

    /// A catalog folder signed by a new key, serving Claude's built-in
    /// manifest at `version` (plus `extra`). Returns the key and the URL.
    fn publish(dir: &Path, version: &str, extra: &str) -> (PublicKey, String, Vec<u8>) {
        let (pkcs8, public) = termada_support::sign::new_key().unwrap();
        let text = claude_at(version, extra);
        let claude = agent("claude").unwrap();
        let index = catalog::index(&[(claude, &text)]).unwrap();
        resign(dir, &pkcs8, &index, &text);
        (
            public.parse().unwrap(),
            format!("file://{}/index.toml", dir.display()),
            pkcs8,
        )
    }

    fn resign(dir: &Path, pkcs8: &[u8], index: &str, text: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("claude.toml"), text).unwrap();
        std::fs::write(dir.join("index.toml"), index).unwrap();
        std::fs::write(
            dir.join("index.toml.sig"),
            termada_support::sign::sign(pkcs8, index.as_bytes()).unwrap(),
        )
        .unwrap();
    }

    fn claude_at(version: &str, extra: &str) -> String {
        let built_in = manifest_source(agent("claude").unwrap());
        built_in.replace(
            "version = \"2026.11.27.1\"",
            &format!("version = \"{version}\""),
        ) + extra
    }

    fn versions(dir: &Path, key: &PublicKey) -> Vec<String> {
        cached(dir, key)
            .into_iter()
            .map(|(e, _)| format!("{} {}", e.agent, e.version))
            .collect()
    }

    #[tokio::test]
    async fn a_new_version_is_kept_and_an_older_one_refused() {
        let home = tempfile::tempdir().unwrap();
        let (served, cache) = (home.path().join("served"), home.path().join("cache"));
        let (key, url, pkcs8) = publish(&served, "2026.11.28.1", "");
        let outcome = update(&cache, &url, &key).await.unwrap();
        assert_eq!(outcome, "new rules for claude 2026.11.28.1");
        assert_eq!(versions(&cache, &key), ["claude 2026.11.28.1"]);
        assert_eq!(update(&cache, &url, &key).await.unwrap(), "no new rules");

        // A replayed older catalog, signed by the same key: refused whole.
        let old = claude_at("2026.11.25.1", "");
        let index = catalog::index(&[(agent("claude").unwrap(), &old)]).unwrap();
        resign(&served, &pkcs8, &index, &old);
        let refused = update(&cache, &url, &key).await.unwrap_err();
        assert!(refused.contains("older than the one in use"), "{refused}");
        assert_eq!(versions(&cache, &key), ["claude 2026.11.28.1"]);

        // The same version with other bytes: refused, the cache stays.
        let changed = claude_at("2026.11.28.1", "\n# changed\n");
        let index = catalog::index(&[(agent("claude").unwrap(), &changed)]).unwrap();
        resign(&served, &pkcs8, &index, &changed);
        let refused = update(&cache, &url, &key).await.unwrap_err();
        assert!(refused.contains("without a new version"), "{refused}");
        assert_eq!(versions(&cache, &key), ["claude 2026.11.28.1"]);
    }

    #[tokio::test]
    async fn a_manifest_that_does_not_match_changes_nothing() {
        let home = tempfile::tempdir().unwrap();
        let (served, cache) = (home.path().join("served"), home.path().join("cache"));
        let (key, url, pkcs8) = publish(&served, "2026.11.28.1", "");
        update(&cache, &url, &key).await.unwrap();
        // A newer index whose file is not the one it signed.
        let newer = claude_at("2026.11.30.1", "");
        let index = catalog::index(&[(agent("claude").unwrap(), &newer)]).unwrap();
        resign(&served, &pkcs8, &index, &format!("{newer}\n# not signed\n"));
        let err = update(&cache, &url, &key).await.unwrap_err();
        assert!(err.contains("SHA-256"), "{err}");
        assert_eq!(versions(&cache, &key), ["claude 2026.11.28.1"]);
    }

    #[tokio::test]
    async fn a_manifest_for_a_newer_engine_leaves_the_others_usable() {
        let home = tempfile::tempdir().unwrap();
        let (served, cache) = (home.path().join("served"), home.path().join("cache"));
        let (key, url, pkcs8) = publish(&served, "2026.11.28.1", "");
        let claude = claude_at("2026.11.30.1", "");
        let codex = agent("codex").unwrap();
        let current = manifest_source(codex);
        let future = current
            .lines()
            .map(|l| {
                if l.starts_with("min_engine_version") {
                    "min_engine_version = 999\nfuture_field = true"
                } else {
                    l
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let index = catalog::index(&[(agent("claude").unwrap(), &claude), (codex, current)])
            .unwrap()
            .replace(
                &termada_support::sign::sha256_hex(current.as_bytes()),
                &termada_support::sign::sha256_hex(future.as_bytes()),
            );
        resign(&served, &pkcs8, &index, &claude);
        std::fs::write(served.join("codex.toml"), &future).unwrap();
        let outcome = update(&cache, &url, &key).await.unwrap();
        assert_eq!(outcome, "new rules for claude 2026.11.30.1");
        assert_eq!(versions(&cache, &key), ["claude 2026.11.30.1"]);
    }

    #[tokio::test]
    async fn the_built_in_version_is_not_news() {
        let home = tempfile::tempdir().unwrap();
        let (served, cache) = (home.path().join("served"), home.path().join("cache"));
        let (key, url, _) = publish(&served, "2026.11.27.1", "");
        assert_eq!(update(&cache, &url, &key).await.unwrap(), "no new rules");
        assert_eq!(versions(&cache, &key), ["claude 2026.11.27.1"]);
    }

    #[tokio::test]
    async fn a_cache_that_does_not_verify_gives_nothing() {
        let home = tempfile::tempdir().unwrap();
        let (served, cache) = (home.path().join("served"), home.path().join("cache"));
        let (key, url, _) = publish(&served, "2026.11.28.1", "");
        update(&cache, &url, &key).await.unwrap();
        // Another key, or a cut-short index, verifies nothing.
        let (_, other) = termada_support::sign::new_key().unwrap();
        assert!(cached(&cache, &other.parse().unwrap()).is_empty());
        let signed = std::fs::read(cache.join(SIGNED)).unwrap();
        std::fs::write(cache.join(SIGNED), &signed[..signed.len() - 10]).unwrap();
        assert!(cached(&cache, &key).is_empty());
    }

    #[tokio::test]
    async fn an_unreachable_catalog_writes_nothing() {
        let home = tempfile::tempdir().unwrap();
        let cache = home.path().join("cache");
        let (_, public) = termada_support::sign::new_key().unwrap();
        let url = format!("file://{}/missing/index.toml", home.path().display());
        let err = update(&cache, &url, &public.parse().unwrap())
            .await
            .unwrap_err();
        assert!(err.contains("cannot fetch"), "{err}");
        assert!(!cache.exists());

        // Signed by another key: refused before anything is read.
        let served = home.path().join("served");
        let (_, url, _) = publish(&served, "2026.11.28.1", "");
        let err = update(&cache, &url, &public.parse().unwrap())
            .await
            .unwrap_err();
        assert!(err.contains("signature"), "{err}");
        assert!(!cache.exists());
    }
}
