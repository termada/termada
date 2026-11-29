//! The device side of a paired machine as an archive store: each request
//! is its own Link stream that starts with `ClientMsg::Store` (a bulk
//! stream per transfer).

use std::io::{Read, Seek, SeekFrom, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use termada_proto::{
    ClientMsg, ServerMsg, StoreAsk, StoreReply, read_frame_async, write_frame_async,
};
use tokio::io::AsyncReadExt;

use crate::{ALPN_SESSION, Identity, dial, why_closed};

/// How much of a file goes in one write to the stream.
const CHUNK: usize = 256 * 1024;

/// How to reach a paired machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reach {
    /// Its name.
    pub name: String,
    /// Its key's fingerprint, pinned.
    pub fingerprint: String,
    /// Where it answers.
    pub addresses: Vec<SocketAddr>,
    /// This device's key folder.
    pub identity: PathBuf,
}

/// A connection to a paired machine that keeps this device's archives.
#[derive(Debug)]
pub struct MachineStore {
    name: String,
    endpoint: quinn::Endpoint,
    conn: quinn::Connection,
}

impl Drop for MachineStore {
    fn drop(&mut self) {
        self.conn.close(0u32.into(), b"done");
        self.endpoint.close(0u32.into(), b"done");
    }
}

impl MachineStore {
    /// Dials the machine `reach` names.
    pub async fn connect(reach: &Reach) -> Result<Self, String> {
        let identity = Identity::load_or_create(&reach.identity).map_err(|e| e.to_string())?;
        let (endpoint, conn) = dial(
            &identity,
            Some(&reach.fingerprint),
            ALPN_SESSION,
            &reach.name,
            &reach.addresses,
        )
        .await
        .map_err(|e| e.to_string())?;
        Ok(Self {
            name: reach.name.clone(),
            endpoint,
            conn,
        })
    }

    /// The machine's name, for messages.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Opens a stream, sends `ask`, and reads the first answer.
    async fn ask(
        &self,
        ask: StoreAsk,
    ) -> Result<(quinn::SendStream, quinn::RecvStream, StoreReply), String> {
        let (mut send, mut recv) = self
            .conn
            .open_bi()
            .await
            .map_err(|e| format!("the link to {} ended: {}", self.name, why_closed(&e)))?;
        write_frame_async(&mut send, &ClientMsg::Store(ask))
            .await
            .map_err(|e| format!("cannot ask {}: {e}", self.name))?;
        let reply = self.read_reply(&mut recv).await?;
        Ok((send, recv, reply))
    }

    async fn read_reply(&self, recv: &mut quinn::RecvStream) -> Result<StoreReply, String> {
        match read_frame_async::<_, ServerMsg>(recv).await {
            Ok(ServerMsg::Store(reply)) => Ok(reply),
            Ok(ServerMsg::Refused { reason }) => Err(reason),
            Ok(other) => Err(format!("{} answered {other:?}", self.name)),
            Err(e) if e.is_closed() => Err(format!(
                "{} did not answer: it may run an older Termada; update it there",
                self.name
            )),
            Err(e) => Err(format!("{} did not answer: {e}", self.name)),
        }
    }

    /// Stores `file` as `key`, going on from what an earlier, cut-off put
    /// left there.
    pub async fn put(&self, file: &Path, key: &str) -> Result<(), String> {
        let read_err = |e: std::io::Error| format!("cannot read {}: {e}", file.display());
        let source = std::fs::File::open(file).map_err(read_err)?;
        let size = source.metadata().map_err(read_err)?.len();
        self.put_from(source, size, key).await
    }

    /// Stores the `size` bytes `source` holds as `key`, going on from what
    /// an earlier, cut-off put left there.
    pub async fn put_from<R: Read + Seek + Send>(
        &self,
        mut source: R,
        size: u64,
        key: &str,
    ) -> Result<(), String> {
        let read_err = |e: std::io::Error| format!("cannot read what goes to {key}: {e}");
        let ask = StoreAsk::Put {
            key: key.to_owned(),
            size,
        };
        let (mut send, mut recv, reply) = self.ask(ask).await?;
        let StoreReply::Have { bytes } = reply else {
            return Err(format!("{} answered {reply:?}", self.name));
        };
        source.seek(SeekFrom::Start(bytes)).map_err(read_err)?;
        let mut chunk = vec![0; CHUNK];
        loop {
            let n = source.read(&mut chunk).map_err(read_err)?;
            if n == 0 {
                break;
            }
            send.write_all(&chunk[..n])
                .await
                .map_err(|e| format!("the link to {} ended: {e}", self.name))?;
        }
        let _ = send.finish();
        match self.read_reply(&mut recv).await? {
            StoreReply::Stored => Ok(()),
            other => Err(format!("{} answered {other:?}", self.name)),
        }
    }

    /// Writes `key` into `out`; returns its SHA-256 in hex.
    pub async fn get_into(
        &self,
        key: &str,
        out: &mut (dyn Write + Send),
    ) -> Result<String, String> {
        let (_send, mut recv, reply) = self
            .ask(StoreAsk::Get {
                key: key.to_owned(),
            })
            .await?;
        let StoreReply::Sending { size } = reply else {
            return Err(format!("{} answered {reply:?}", self.name));
        };
        let mut hash = Sha256::new();
        let mut left = size;
        let mut chunk = vec![0; CHUNK];
        while left > 0 {
            let want = usize::try_from(left.min(CHUNK as u64)).unwrap_or(CHUNK);
            let n = AsyncReadExt::read(&mut recv, &mut chunk[..want])
                .await
                .map_err(|e| format!("the link to {} ended: {e}", self.name))?;
            if n == 0 {
                return Err(format!(
                    "{} sent {} of {size} bytes",
                    self.name,
                    size - left
                ));
            }
            hash.update(&chunk[..n]);
            out.write_all(&chunk[..n])
                .map_err(|e| format!("cannot write the download: {e}"))?;
            left -= n as u64;
        }
        Ok(termada_support::sign::hex(&hash.finalize()))
    }

    /// The SHA-256 and length of the machine's copy of `key`.
    pub async fn check(&self, key: &str) -> Result<(String, u64), String> {
        match self
            .ask(StoreAsk::Check {
                key: key.to_owned(),
            })
            .await?
            .2
        {
            StoreReply::Hash { sha256, size } => Ok((sha256, size)),
            other => Err(format!("{} answered {other:?}", self.name)),
        }
    }

    /// The keys the machine keeps for this device.
    pub async fn list(&self) -> Result<Vec<String>, String> {
        match self.ask(StoreAsk::List).await?.2 {
            StoreReply::Keys(keys) => Ok(keys),
            other => Err(format!("{} answered {other:?}", self.name)),
        }
    }

    /// Removes `key` from the machine.
    pub async fn delete(&self, key: &str) -> Result<(), String> {
        match self
            .ask(StoreAsk::Delete {
                key: key.to_owned(),
            })
            .await?
            .2
        {
            StoreReply::Done => Ok(()),
            other => Err(format!("{} answered {other:?}", self.name)),
        }
    }
}
