//! The pairing handshake, on one stream of a `termada-pair/1` connection.
//!
//! Both sides prove they hold the code without sending it: each proof is an
//! HMAC-SHA256 keyed by the code over both random numbers, both device key
//! fingerprints from the TLS handshake, and what the sender says about
//! itself. A key swapped on the way changes a fingerprint, so its proof
//! fails. Only after the device's proof checks does the machine keep
//! anything.
//!
//! ```text
//! device  -> machine  Hello   { nonce }
//! machine -> device   Offer   { name, machine_id, nonce, proof }
//! device  -> machine  Request { name, ssh_key, back?, proof }
//! machine -> device   Answer  { view, user, host_keys, back, proof } | Refused { reason }
//! ```
//!
//! `back` pairs the other way in the same handshake: the device says where
//! the machine reaches it, and a machine granting full access keeps it as a
//! machine of its own. Neither is in a proof: once both proofs hold, the
//! connection's ends are the two proven keys, so nothing on it can be
//! changed on the way. An older side ignores the field and pairs one way.

use hmac::{Hmac, Mac};
use ring::rand::SecureRandom;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use tokio::io::AsyncReadExt;

use crate::LinkError;
use crate::tls::peer_fingerprint;

/// The largest handshake message.
const MAX_MESSAGE: usize = 64 * 1024;

/// What the machine says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    /// Its host name.
    pub name: String,
    /// Its stable ID.
    pub machine_id: String,
}

/// What the device asks for, once its proof checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// The device's name.
    pub name: String,
    /// The device's key fingerprint.
    pub fingerprint: String,
    /// An ssh public key made for this link, for the fallback path.
    pub ssh_key: Option<String>,
    /// Where the machine reaches the device, when it asks to be paired
    /// both ways.
    pub back: Option<Back>,
}

/// What a device asking to be paired both ways says about itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Back {
    /// Its stable ID.
    pub machine_id: String,
    /// Its Termada Link port, at the address it pairs from.
    pub port: u16,
}

/// What the machine grants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairAnswer {
    /// The device may only look.
    pub view: bool,
    /// The user the ssh key logs in as.
    pub user: String,
    /// The machine's ssh host keys (`type base64` lines).
    pub host_keys: Vec<String>,
    /// It kept the device as a machine of its own, so each reaches the
    /// other.
    pub back: bool,
}

/// What the device learns from a pairing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paired {
    /// The machine's name.
    pub name: String,
    /// Its stable ID.
    pub machine_id: String,
    /// Its key fingerprint, pinned from now on.
    pub fingerprint: String,
    /// What it granted.
    pub answer: PairAnswer,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Message {
    Hello {
        nonce: String,
    },
    Offer {
        name: String,
        machine_id: String,
        nonce: String,
        proof: String,
    },
    Request {
        name: String,
        ssh_key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        back: Option<Back>,
        proof: String,
    },
    Answer {
        view: bool,
        user: String,
        host_keys: Vec<String>,
        #[serde(default)]
        back: bool,
        proof: String,
    },
    Refused {
        reason: String,
    },
}

fn nonce() -> Result<String, LinkError> {
    let mut bytes = [0u8; 32];
    ring::rand::SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| LinkError::Setup("no random numbers".into()))?;
    Ok(termada_support::sign::hex(&bytes))
}

fn mac(code: &str, parts: &[&str]) -> Hmac<Sha256> {
    // HMAC takes a key of any length, so this cannot fail.
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(code.as_bytes())
        .unwrap_or_else(|_| unreachable!("HMAC accepts any key length"));
    for part in parts {
        mac.update(part.as_bytes());
        mac.update(&[0]);
    }
    mac
}

fn proof(code: &str, parts: &[&str]) -> String {
    termada_support::sign::hex(&mac(code, parts).finalize().into_bytes())
}

fn proof_holds(code: &str, parts: &[&str], given: &str) -> bool {
    let Some(bytes) = termada_support::sign::unhex(given) else {
        return false;
    };
    mac(code, parts).verify_slice(&bytes).is_ok()
}

/// Whether `text` is a plain user or host name, safe in an ssh command
/// line and a `known_hosts` line: letters, digits, `_`, `.` and `-`, not
/// starting with `-`.
fn plain_name(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with('-')
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// Whether `line` is one plain `type base64` host key.
fn plain_host_key(line: &str) -> bool {
    let Some((kind, body)) = line.split_once(' ') else {
        return false;
    };
    let kind_ok = !kind.is_empty()
        && kind
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'@'));
    let body_ok = !body.is_empty()
        && body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='));
    kind_ok && body_ok
}

/// Whether a device can keep this answer from a machine.
pub fn usable_answer(machine: &str, user: &str, host_keys: &[String]) -> bool {
    plain_name(machine) && plain_name(user) && host_keys.iter().all(|key| plain_host_key(key))
}

async fn send(stream: &mut quinn::SendStream, message: &Message) -> Result<(), LinkError> {
    let body = serde_json::to_vec(message).map_err(LinkError::setup)?;
    let len = u32::try_from(body.len()).map_err(LinkError::setup)?;
    stream
        .write_all(&len.to_be_bytes())
        .await
        .map_err(|e| LinkError::Connection(e.to_string()))?;
    stream
        .write_all(&body)
        .await
        .map_err(|e| LinkError::Connection(e.to_string()))
}

async fn receive(stream: &mut quinn::RecvStream) -> Result<Message, LinkError> {
    let len = stream
        .read_u32()
        .await
        .map_err(|e| LinkError::Connection(format!("the other side stopped ({e})")))?;
    let len = usize::try_from(len).map_err(LinkError::setup)?;
    if len > MAX_MESSAGE {
        return Err(LinkError::Pairing("message too large".into()));
    }
    let mut body = vec![0u8; len];
    stream
        .read_exact(&mut body)
        .await
        .map_err(|e| LinkError::Connection(e.to_string()))?;
    serde_json::from_slice(&body).map_err(|e| LinkError::Pairing(format!("bad message: {e}")))
}

/// Ends the stream and waits up to 5 s for the device to read what was
/// sent, so the last message arrives before the connection closes.
async fn close_after(stream: &mut quinn::SendStream) {
    let _ = stream.finish();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), stream.stopped()).await;
}

/// A failed read on `conn`, in the words of the close reason if the other
/// side closed it.
fn lost(conn: &quinn::Connection, error: LinkError) -> LinkError {
    match conn.close_reason() {
        Some(reason) => LinkError::Connection(crate::why_closed(&reason)),
        None => error,
    }
}

fn fingerprints(conn: &quinn::Connection, own: &str) -> Result<(String, String), LinkError> {
    let peer = peer_fingerprint(conn)
        .ok_or_else(|| LinkError::Pairing("the other side showed no key".into()))?;
    Ok((own.to_owned(), peer))
}

/// The device's side: proves it holds `code` to the machine on `conn` and
/// returns what the machine granted.
pub async fn pair_with(
    conn: &quinn::Connection,
    own_fingerprint: &str,
    code: &str,
    name: &str,
    ssh_key: Option<String>,
    back: Option<Back>,
    known: &[crate::paired::Machine],
) -> Result<Paired, LinkError> {
    let (device_fp, machine_fp) = fingerprints(conn, own_fingerprint)?;
    let (mut tx, mut rx) = conn
        .open_bi()
        .await
        .map_err(|e| LinkError::Connection(crate::why_closed(&e)))?;
    let ours = nonce()?;
    send(
        &mut tx,
        &Message::Hello {
            nonce: ours.clone(),
        },
    )
    .await?;
    let (machine, machine_id, theirs, holds) =
        match receive(&mut rx).await.map_err(|e| lost(conn, e))? {
            Message::Offer {
                name,
                machine_id,
                nonce,
                proof: given,
            } => {
                let parts = [
                    "machine",
                    &ours,
                    &nonce,
                    &machine_fp,
                    &device_fp,
                    &name,
                    &machine_id,
                ];
                let holds = proof_holds(code, &parts, &given);
                (name, machine_id, nonce, holds)
            }
            Message::Refused { reason } => return Err(LinkError::Pairing(reason)),
            _ => return Err(LinkError::Pairing("unexpected answer".into())),
        };
    // Before the request, so the machine records nothing this side refuses.
    if holds && crate::paired::name_taken(known, &machine, &machine_id) {
        return Err(LinkError::Pairing(format!(
            "another machine is already paired as {machine}: forget it with \
             `termada machine remove {machine}`, then pair again"
        )));
    }
    let ssh = ssh_key.clone().unwrap_or_default();
    let parts = [
        "device",
        &ours,
        &theirs,
        &device_fp,
        &machine_fp,
        name,
        &ssh,
    ];
    send(
        &mut tx,
        &Message::Request {
            name: name.to_owned(),
            ssh_key,
            back,
            proof: proof(code, &parts),
        },
    )
    .await?;
    // A machine that does not hold the code gets the request anyway, so a
    // mistyped code counts toward its five tries; nothing it answers is
    // trusted.
    let answer = receive(&mut rx).await.map_err(|e| lost(conn, e))?;
    if !holds {
        return Err(LinkError::Pairing(
            "wrong code, or this machine is showing another one".into(),
        ));
    }
    match answer {
        Message::Answer {
            view,
            user,
            host_keys,
            back,
            proof: given,
        } => {
            let scope = if view { "view" } else { "full" };
            let keys = host_keys.join("\n");
            let parts = ["answer", &ours, &theirs, scope, &user, &keys];
            if !proof_holds(code, &parts, &given) {
                return Err(LinkError::Pairing(
                    "the answer was changed on the way".into(),
                ));
            }
            let _ = tx.finish();
            if !usable_answer(&machine, &user, &host_keys) {
                return Err(LinkError::Pairing(
                    "the machine sent a name, user or host key that cannot be used".into(),
                ));
            }
            Ok(Paired {
                name: machine,
                machine_id,
                fingerprint: machine_fp,
                answer: PairAnswer {
                    view,
                    user,
                    host_keys,
                    back,
                },
            })
        }
        Message::Refused { reason } => Err(LinkError::Pairing(reason)),
        _ => Err(LinkError::Pairing("unexpected answer".into())),
    }
}

/// A device that proved it holds the code, waiting for the machine's
/// answer.
#[derive(Debug)]
pub struct Proven {
    /// What the device asks for.
    pub request: Request,
    tx: quinn::SendStream,
    code: String,
    nonces: (String, String),
}

impl Proven {
    /// Sends the machine's answer: what it granted, or why it refused.
    pub async fn answer(mut self, answer: Result<PairAnswer, String>) -> Result<(), LinkError> {
        let (theirs, ours) = &self.nonces;
        let answer = match answer {
            Ok(answer) => answer,
            Err(reason) => {
                send(&mut self.tx, &Message::Refused { reason }).await?;
                close_after(&mut self.tx).await;
                return Ok(());
            }
        };
        let scope = if answer.view { "view" } else { "full" };
        let keys = answer.host_keys.join("\n");
        let parts = ["answer", theirs, ours, scope, &answer.user, &keys];
        let proof = proof(&self.code, &parts);
        send(
            &mut self.tx,
            &Message::Answer {
                view: answer.view,
                user: answer.user,
                host_keys: answer.host_keys,
                back: answer.back,
                proof,
            },
        )
        .await?;
        close_after(&mut self.tx).await;
        Ok(())
    }
}

/// The machine's side: checks that the device on `conn` holds `code`. A
/// wrong proof is `Err(LinkError::Pairing)`; the device has been told.
pub async fn accept_pairing(
    conn: &quinn::Connection,
    own_fingerprint: &str,
    code: &str,
    offer: &Offer,
) -> Result<Proven, LinkError> {
    let (machine_fp, device_fp) = fingerprints(conn, own_fingerprint)?;
    let (mut tx, mut rx) = conn
        .accept_bi()
        .await
        .map_err(|e| LinkError::Connection(e.to_string()))?;
    let Message::Hello { nonce: theirs } = receive(&mut rx).await? else {
        return Err(LinkError::Pairing("unexpected first message".into()));
    };
    let ours = nonce()?;
    let parts = [
        "machine",
        &theirs,
        &ours,
        &machine_fp,
        &device_fp,
        &offer.name,
        &offer.machine_id,
    ];
    send(
        &mut tx,
        &Message::Offer {
            name: offer.name.clone(),
            machine_id: offer.machine_id.clone(),
            nonce: ours.clone(),
            proof: proof(code, &parts),
        },
    )
    .await?;
    let Message::Request {
        name,
        ssh_key,
        back,
        proof: given,
    } = receive(&mut rx).await?
    else {
        return Err(LinkError::Pairing("unexpected request".into()));
    };
    let ssh = ssh_key.clone().unwrap_or_default();
    let parts = [
        "device",
        &theirs,
        &ours,
        &device_fp,
        &machine_fp,
        &name,
        &ssh,
    ];
    if !proof_holds(code, &parts, &given) {
        let _ = send(
            &mut tx,
            &Message::Refused {
                reason: "wrong code".into(),
            },
        )
        .await;
        close_after(&mut tx).await;
        return Err(LinkError::Pairing("wrong code".into()));
    }
    Ok(Proven {
        request: Request {
            name,
            fingerprint: device_fp,
            ssh_key,
            back: back.filter(|b| plain_name(&b.machine_id) && b.port != 0),
        },
        tx,
        code: code.to_owned(),
        nonces: (theirs, ours),
    })
}
