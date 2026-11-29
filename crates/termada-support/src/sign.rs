//! Signatures and digests for what Termada publishes: the agent manifest
//! catalog and the release feed.
//!
//! A published file is signed with Ed25519 and its signature kept beside it
//! in hex. A copy of Termada checks the signature against the public key it
//! was built with before it reads anything in the file, and checks each
//! file the signed one names by its SHA-256.

pub mod release;

use std::fmt::Write as _;
use std::str::FromStr;

use ring::rand::SystemRandom;
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use sha2::{Digest, Sha256};

/// Why a key or a signature was not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SignError {
    /// A public key is not 64 hex characters.
    #[error("the public key is not 64 hex characters")]
    PublicKey,
    /// A signing key is not an Ed25519 key in PKCS#8.
    #[error("the signing key is not an Ed25519 key in PKCS#8")]
    SigningKey,
    /// The signature is not 128 hex characters.
    #[error("the signature is not 128 hex characters")]
    SignatureFormat,
    /// The signature does not match the bytes and the key.
    #[error("the signature does not match the key")]
    Signature,
}

/// An Ed25519 public key that signatures are checked against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicKey([u8; 32]);

impl FromStr for PublicKey {
    type Err = SignError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        unhex(s.trim())
            .and_then(|b| <[u8; 32]>::try_from(b).ok())
            .map(Self)
            .ok_or(SignError::PublicKey)
    }
}

/// Checks `signature` (hex) over `bytes` with `key`.
pub fn check(bytes: &[u8], signature: &str, key: &PublicKey) -> Result<(), SignError> {
    let signature = unhex(signature.trim())
        .filter(|s| s.len() == 64)
        .ok_or(SignError::SignatureFormat)?;
    UnparsedPublicKey::new(&ED25519, &key.0)
        .verify(bytes, &signature)
        .map_err(|_| SignError::Signature)
}

/// A new signing key: its PKCS#8 bytes, and its public half in hex.
pub fn new_key() -> Result<(Vec<u8>, String), SignError> {
    let pkcs8 =
        Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).map_err(|_| SignError::SigningKey)?;
    let public = public_key(pkcs8.as_ref())?;
    Ok((pkcs8.as_ref().to_vec(), public))
}

/// The public half, in hex, of a PKCS#8 signing key.
pub fn public_key(pkcs8: &[u8]) -> Result<String, SignError> {
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8).map_err(|_| SignError::SigningKey)?;
    Ok(hex(pair.public_key().as_ref()))
}

/// The signature, in hex, of `bytes` with a PKCS#8 signing key.
pub fn sign(pkcs8: &[u8], bytes: &[u8]) -> Result<String, SignError> {
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8).map_err(|_| SignError::SigningKey)?;
    Ok(hex(pair.sign(bytes).as_ref()))
}

/// SHA-256 of `bytes`, in lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// `N` bytes from the system's secure random source.
pub fn random_bytes<const N: usize>() -> std::io::Result<[u8; N]> {
    use ring::rand::SecureRandom;
    let mut bytes = [0u8; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| std::io::Error::other("the system gave no random bytes"))?;
    Ok(bytes)
}

/// `bytes` in lowercase hex.
pub fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// The bytes `s` spells in hex; `None` unless it is whole hex pairs.
pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}
