//! Termada Link: QUIC between a device and a machine, so a session on the
//! worker feels local on the Mac and survives a network change. Each device
//! has one Ed25519 key; pairing records the peer's key, and a connection is
//! accepted only from a paired key.
//!
//! This crate holds the parts both sides share: the device identity, the
//! TLS and QUIC settings, the pairing handshake, and the client connector
//! that gives the synchronous terminal client an ordinary socket.

pub mod clipboard;
mod code;
mod connect;
mod identity;
mod pair;
pub mod paired;
pub mod store;
mod sync;
pub mod tailnet;
mod tls;
mod tunnel;

pub use code::{Invitation, OPEN_FOR, WRONG_TRIES, normalize_code};
pub use connect::{
    CLOSE_NO_INVITATION, CLOSE_NOT_PAIRED, CLOSE_REVOKED, Connected, HANDSHAKE, connect_blocking,
    dial, why_closed,
};
pub use identity::Identity;
pub use pair::{
    Back, Offer, PairAnswer, Paired, Proven, Request, accept_pairing, pair_with, usable_answer,
};
pub use tls::{client_config, peer_fingerprint, server_config};
pub use tunnel::Tunnels;

/// The default UDP port.
pub const PORT: u16 = 47610;
/// The ALPN of a session: the Termada protocol on one bidirectional stream.
pub const ALPN_SESSION: &[u8] = b"termada/1";
/// The ALPN of a pairing handshake.
pub const ALPN_PAIR: &[u8] = b"termada-pair/1";
/// The name both sides put in TLS; keys, not names, are checked.
pub const SERVER_NAME: &str = "termada";

/// What went wrong on a link.
#[derive(Debug, thiserror::Error)]
pub enum LinkError {
    /// A key or certificate file could not be read or written.
    #[error("{what} {path}: {source}")]
    Io {
        /// What was being done.
        what: &'static str,
        /// The file.
        path: std::path::PathBuf,
        /// The cause.
        source: std::io::Error,
    },
    /// TLS or certificate setup failed.
    #[error("Termada Link setup failed: {0}")]
    Setup(String),
    /// No QUIC handshake in time: UDP may be blocked.
    #[error("no answer on UDP {port} from {host} within {seconds} s (UDP blocked?)")]
    NoHandshake {
        /// The address tried.
        host: String,
        port: u16,
        /// How long it waited.
        seconds: u64,
    },
    /// The QUIC connection failed.
    #[error("{0}")]
    Connection(String),
    /// The other side did not prove it holds the code, or answered wrongly.
    #[error("pairing refused: {0}")]
    Pairing(String),
}

impl LinkError {
    fn setup(e: impl std::fmt::Display) -> Self {
        Self::Setup(e.to_string())
    }
}
