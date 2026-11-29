//! Metadata tokens: short values a plugin reports about a pane or a
//! workspace, which sidebar rows show as `$name` and agent views sort and
//! filter by. Their limits are Herdr's, so plugins written for it fit.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The most tokens one report sets or clears.
pub const TOKENS_PER_REPORT: usize = 16;

/// The most tokens a pane or a workspace keeps.
pub const TOKENS_KEPT: usize = 32;

/// The longest token name, in bytes.
const NAME_MOST: usize = 32;

/// The longest token value, in characters.
const VALUE_MOST: usize = 80;

/// The longest a token may live, in milliseconds: a day.
const TTL_MOST_MS: u64 = 86_400_000;

/// Token names and their new values; `None` clears one.
pub type TokenPatch = BTreeMap<String, Option<String>>;

/// The tokens a pane or a workspace keeps, by name.
pub type Tokens = BTreeMap<String, MetaToken>;

/// One kept token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetaToken {
    /// Its value.
    pub value: String,
    /// When it expires, in Unix milliseconds; never when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_ms: Option<i64>,
}

/// A reported patch, checked and cleaned: names are letters, digits, `_`
/// and `-`; values lose control characters and outer spaces and are cut
/// to length, and a value left empty clears its token.
pub fn token_patch(
    patch: impl IntoIterator<Item = (String, Option<String>)>,
) -> Result<TokenPatch, String> {
    let patch: TokenPatch = patch
        .into_iter()
        .map(|(name, value)| {
            let fits = !name.is_empty()
                && name.len() <= NAME_MOST
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
            if !fits {
                return Err(format!("invalid metadata token name: {name}"));
            }
            let value = value
                .map(|v| {
                    v.trim()
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(VALUE_MOST)
                        .collect::<String>()
                        .trim()
                        .to_owned()
                })
                .filter(|v| !v.is_empty());
            Ok((name, value))
        })
        .collect::<Result<_, _>>()?;
    if patch.len() > TOKENS_PER_REPORT {
        return Err(format!(
            "a metadata report may update at most {TOKENS_PER_REPORT} tokens"
        ));
    }
    Ok(patch)
}

/// When tokens reported now with `ttl_ms` expire.
pub fn token_expiry(now_ms: i64, ttl_ms: Option<u64>) -> Result<Option<i64>, String> {
    match ttl_ms {
        None => Ok(None),
        Some(ttl) if (1..=TTL_MOST_MS).contains(&ttl) => Ok(Some(
            now_ms.saturating_add(i64::try_from(ttl).unwrap_or(i64::MAX)),
        )),
        Some(_) => Err(format!("ttl_ms must be from 1 to {TTL_MOST_MS}")),
    }
}

/// `kept` with `patch` applied at `now_ms`, expired tokens dropped; `None`
/// when the result would keep more than [`TOKENS_KEPT`].
pub fn patched_tokens(
    kept: &Tokens,
    patch: &TokenPatch,
    expires_ms: Option<i64>,
    now_ms: i64,
) -> Option<Tokens> {
    let mut out: Tokens = kept
        .iter()
        .filter(|(_, t)| t.expires_ms.is_none_or(|at| at > now_ms))
        .map(|(n, t)| (n.clone(), t.clone()))
        .collect();
    for (name, value) in patch {
        match value {
            Some(value) => {
                out.insert(
                    name.clone(),
                    MetaToken {
                        value: value.clone(),
                        expires_ms,
                    },
                );
            }
            None => {
                out.remove(name);
            }
        }
    }
    (out.len() <= TOKENS_KEPT).then_some(out)
}

/// The value of token `name` at `now_ms`, unless it has expired.
pub fn token_value<'t>(kept: &'t Tokens, name: &str, now_ms: i64) -> Option<&'t str> {
    kept.get(name)
        .filter(|t| t.expires_ms.is_none_or(|at| at > now_ms))
        .map(|t| t.value.as_str())
}
