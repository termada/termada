//! Devices paired with this machine over Termada Link.

use serde::{Deserialize, Serialize};

/// What a paired device may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Scope {
    /// Everything a local client may do.
    Full,
    /// Look only: queries, subscribe, attach, and scroll.
    View,
}

/// A device that may connect to this machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Peer {
    /// The SHA-256 of its certificate, in hex.
    pub fingerprint: String,
    /// Its name.
    pub name: String,
    /// What it may do.
    pub scope: Scope,
    /// The ssh public key it sent for the fallback path.
    #[serde(default)]
    pub ssh_key: Option<String>,
    /// When it paired (Unix milliseconds).
    pub paired_ms: i64,
}
