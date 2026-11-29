//! This machine as a paired device's archive store. Each Termada Link
//! stream that starts with `ClientMsg::Store` is one request. A device's
//! bundles live in `<data>/archive/devices/<device key fingerprint>/`, so
//! a device that pairs again under another name still finds them.

use std::path::{Path, PathBuf};

use termada_proto::{Peer, Scope, ServerMsg, StoreAsk, StoreReply, write_frame_async};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// The folder `peer`'s bundles are kept in.
pub fn folder(data: &Path, peer: &Peer) -> PathBuf {
    data.join("archive/devices").join(&peer.fingerprint)
}

/// Answers `ask` from the paired device `peer`; the put's bytes come on
/// `reader`, a get's go on `writer`.
pub async fn serve<R, W>(data: PathBuf, peer: Peer, ask: StoreAsk, mut reader: R, mut writer: W)
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    if let Err(reason) = answer(&data, &peer, ask, &mut reader, &mut writer).await {
        let _ = write_frame_async(&mut writer, &ServerMsg::Refused { reason }).await;
    }
    let _ = writer.shutdown().await;
}

async fn answer<R, W>(
    data: &Path,
    peer: &Peer,
    ask: StoreAsk,
    reader: &mut R,
    writer: &mut W,
) -> Result<(), String>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    if peer.scope == Scope::View {
        return Err(
            "this device is paired to look only; pair it again with full access to keep archives here"
                .into(),
        );
    }
    let dir = folder(data, peer);
    termada_support::fs::create_private_dir(&dir, true)
        .map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
    match ask {
        StoreAsk::Put { key, size } => put(&dir, &checked(&key)?, size, reader, writer).await,
        StoreAsk::Get { key } => get(&dir.join(checked(&key)?), writer).await,
        StoreAsk::Check { key } => {
            let file = dir.join(checked(&key)?);
            let (sha256, size) = tokio::task::spawn_blocking(move || {
                termada_archive::bundle::sha256_file(&file).map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| e.to_string())??;
            reply(writer, StoreReply::Hash { sha256, size }).await
        }
        StoreAsk::List => {
            let mut keys = Vec::new();
            let mut entries = tokio::fs::read_dir(&dir)
                .await
                .map_err(|e| format!("cannot list {}: {e}", dir.display()))?;
            while let Ok(Some(entry)) = entries.next_entry().await {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !name.starts_with('.') {
                    keys.push(name);
                }
            }
            keys.sort();
            reply(writer, StoreReply::Keys(keys)).await
        }
        StoreAsk::Delete { key } => {
            let file = dir.join(checked(&key)?);
            match tokio::fs::remove_file(&file).await {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("cannot remove {}: {e}", file.display()));
                }
                _ => {}
            }
            reply(writer, StoreReply::Done).await
        }
    }
}

/// `key` when it is a plain file name: letters, digits, `.`, `_`, and `-`,
/// not starting with `.`.
fn checked(key: &str) -> Result<String, String> {
    let plain = !key.is_empty()
        && !key.starts_with('.')
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if plain {
        Ok(key.to_owned())
    } else {
        Err(format!(
            "{key:?} is not a plain file name: use letters, digits, '.', '_', and '-'"
        ))
    }
}

/// Writes `key` on from what an earlier put left in its partial file, and
/// keeps it once all `size` bytes are there.
async fn put<R, W>(
    dir: &Path,
    key: &str,
    size: u64,
    reader: &mut R,
    writer: &mut W,
) -> Result<(), String>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let partial = dir.join(format!(".{key}.partial"));
    let kept = dir.join(key);
    let mut have = tokio::fs::metadata(&partial).await.map_or(0, |m| m.len());
    if have > size {
        have = 0;
    }
    crate::attachments::room(dir, size - have, "the archive")?;
    let write_err = |e: std::io::Error| format!("cannot write {}: {e}", partial.display());
    let mut options = std::fs::OpenOptions::new();
    termada_support::fs::private_file(options.create(true).append(true));
    let file = tokio::fs::OpenOptions::from(options)
        .open(&partial)
        .await
        .map_err(write_err)?;
    // A partial longer than the file is stale: start again.
    file.set_len(have).await.map_err(write_err)?;
    let mut file = tokio::io::BufWriter::new(file);
    reply(writer, StoreReply::Have { bytes: have }).await?;
    let copied = tokio::io::copy(&mut reader.take(size - have), &mut file).await;
    let flushed = file.flush().await;
    let file = file.into_inner();
    let synced = file.sync_all().await;
    let got = have + copied.as_ref().copied().unwrap_or(0);
    let length = tokio::fs::metadata(&partial).await.map_or(got, |m| m.len());
    if length != size {
        return Err(format!("the upload stopped at {length} of {size} bytes"));
    }
    flushed.and(synced).map_err(write_err)?;
    tokio::fs::rename(&partial, &kept)
        .await
        .map_err(|e| format!("cannot keep {}: {e}", kept.display()))?;
    reply(writer, StoreReply::Stored).await
}

async fn get<W: AsyncWrite + Unpin>(file: &Path, writer: &mut W) -> Result<(), String> {
    let mut opened = tokio::fs::File::open(file)
        .await
        .map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    let size = opened
        .metadata()
        .await
        .map_err(|e| format!("cannot read {}: {e}", file.display()))?
        .len();
    reply(writer, StoreReply::Sending { size }).await?;
    tokio::io::copy(&mut opened, writer)
        .await
        .map_err(|e| format!("cannot send {}: {e}", file.display()))?;
    Ok(())
}

async fn reply<W: AsyncWrite + Unpin>(writer: &mut W, answer: StoreReply) -> Result<(), String> {
    write_frame_async(writer, &ServerMsg::Store(answer))
        .await
        .map_err(|e| format!("cannot answer: {e}"))
}
