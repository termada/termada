//! This device's Termada Link key: an Ed25519 key pair with a self-signed
//! certificate, made once and kept in an owner-only folder.
//!
//! The key is a file, like an SSH key, rather than a keychain entry: the
//! daemon and clients start from desktop and ssh sessions alike and must
//! all read the same key, and a keychain prompt must never hold a
//! connection.

use std::fs;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

use crate::LinkError;

/// This device's key and certificate.
#[derive(Clone)]
pub struct Identity {
    cert: CertificateDer<'static>,
    key: Vec<u8>,
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Identity")
            .field("fingerprint", &self.fingerprint())
            .finish_non_exhaustive()
    }
}

impl Identity {
    /// The identity kept in `dir` (`identity`, owner-only), made on first
    /// use. Two processes making one at once agree on whichever was linked
    /// into place first.
    pub fn load_or_create(dir: &Path) -> Result<Self, LinkError> {
        let path = dir.join("identity");
        match fs::read(&path) {
            Ok(bytes) => {
                return Self::decode(&bytes).ok_or_else(|| {
                    LinkError::Setup(format!(
                        "{} is damaged; move it aside to make a new key (paired machines must pair again)",
                        path.display()
                    ))
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(LinkError::Io {
                    what: "cannot read",
                    path,
                    source,
                });
            }
        }
        termada_support::fs::create_private_dir(dir, true).map_err(|source| LinkError::Io {
            what: "cannot create",
            path: dir.to_path_buf(),
            source,
        })?;
        let pair = rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519).map_err(LinkError::setup)?;
        let cert = rcgen::CertificateParams::new(vec![crate::SERVER_NAME.into()])
            .and_then(|params| params.self_signed(&pair))
            .map_err(LinkError::setup)?;
        let made = Self {
            key: pair.serialize_der(),
            cert: cert.der().clone(),
        };
        let aside = dir.join(format!("identity.{}", std::process::id()));
        write_private(&aside, &made.encode())?;
        let linked = fs::hard_link(&aside, &path);
        let _ = fs::remove_file(&aside);
        match linked {
            Ok(()) => Ok(made),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Self::load_or_create(dir),
            Err(source) => Err(LinkError::Io {
                what: "cannot write",
                path,
                source,
            }),
        }
    }

    fn encode(&self) -> Vec<u8> {
        let mut out = u32::try_from(self.key.len())
            .unwrap_or(u32::MAX)
            .to_be_bytes()
            .to_vec();
        out.extend_from_slice(&self.key);
        out.extend_from_slice(&self.cert);
        out
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        let len = usize::try_from(u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?)).ok()?;
        let key = bytes.get(4..4 + len)?.to_vec();
        let cert = bytes.get(4 + len..)?.to_vec();
        (!key.is_empty() && !cert.is_empty()).then(|| Self {
            key,
            cert: CertificateDer::from(cert),
        })
    }

    /// The SHA-256 of the certificate, in hex: what a peer records.
    pub fn fingerprint(&self) -> String {
        fingerprint(&self.cert)
    }

    pub(crate) fn cert(&self) -> CertificateDer<'static> {
        self.cert.clone()
    }

    pub(crate) fn key(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.clone()))
    }
}

/// The SHA-256 of a certificate, in hex.
pub(crate) fn fingerprint(cert: &[u8]) -> String {
    termada_support::sign::sha256_hex(cert)
}

/// Writes `bytes` to a new owner-only file at `path`.
fn write_private(path: &PathBuf, bytes: &[u8]) -> Result<(), LinkError> {
    let io = |source| LinkError::Io {
        what: "cannot write",
        path: path.clone(),
        source,
    };
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path).map_err(io)?;
    file.write_all(bytes).map_err(io)?;
    file.sync_all().map_err(io)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression: any read error counted as "no key yet", so a key file
    /// that could not be read made a new key, failed to link it over the
    /// existing file, and tried again until the stack overflowed.
    #[test]
    fn a_key_file_that_cannot_be_read_is_an_error() {
        let dir = tempfile::tempdir().expect("temp dir");
        fs::create_dir(dir.path().join("identity")).expect("folder in the key's place");
        let loaded = Identity::load_or_create(dir.path());
        assert!(
            matches!(
                &loaded,
                Err(LinkError::Io {
                    what: "cannot read",
                    ..
                })
            ),
            "{loaded:?}"
        );
    }
}
