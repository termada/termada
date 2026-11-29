//! Wire framing: a 4-byte big-endian length, then one CBOR message.

use std::io::Read;

use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// The largest frame either side accepts, 16 MB.
pub const MAX_FRAME: usize = 16 * 1024 * 1024;

/// Why a frame could not be read or written.
#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    /// The peer announced or produced a frame above [`MAX_FRAME`].
    #[error("frame of {len} bytes exceeds the {MAX_FRAME}-byte limit")]
    TooLarge {
        /// The announced or encoded length.
        len: usize,
    },
    /// The connection failed or closed mid-frame.
    #[error("connection error: {0}")]
    Io(#[from] std::io::Error),
    /// The frame was not a valid message.
    #[error("malformed message: {0}")]
    Decode(String),
    /// The message could not be encoded.
    #[error("could not encode message: {0}")]
    Encode(String),
}

impl FrameError {
    /// True when the peer closed the connection cleanly between frames.
    pub fn is_closed(&self) -> bool {
        matches!(self, Self::Io(e) if e.kind() == std::io::ErrorKind::UnexpectedEof)
    }
}

fn encode<M: Serialize>(msg: &M) -> Result<Vec<u8>, FrameError> {
    let mut body = Vec::new();
    ciborium::into_writer(msg, &mut body).map_err(|e| FrameError::Encode(e.to_string()))?;
    if body.len() > MAX_FRAME {
        return Err(FrameError::TooLarge { len: body.len() });
    }
    let len = u32::try_from(body.len()).map_err(|_| FrameError::TooLarge { len: body.len() })?;
    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(&body);
    Ok(frame)
}

fn check_len(header: [u8; 4]) -> Result<usize, FrameError> {
    let len = u32::from_be_bytes(header) as usize;
    if len > MAX_FRAME {
        return Err(FrameError::TooLarge { len });
    }
    Ok(len)
}

fn decode<M: DeserializeOwned>(body: &[u8]) -> Result<M, FrameError> {
    ciborium::from_reader(body).map_err(|e| FrameError::Decode(e.to_string()))
}

/// One message as it goes on a stream: its length, then its CBOR.
pub fn encode_frame<M: Serialize>(msg: &M) -> Result<Vec<u8>, FrameError> {
    encode(msg)
}

/// Zstandard's magic number. CBOR alone never starts with it (it would be
/// the integer -9 followed by more), so a body that does is compressed.
const PACKED_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];
/// The compression level: screens compress about tenfold at it, in well
/// under a millisecond.
const PACKED_LEVEL: i32 = 3;

/// One message as compressed CBOR, for a datagram. Screen rows repeat a
/// style per cell, so a screen shrinks from tens of kilobytes to a few,
/// mostly to one datagram.
pub fn to_packed_cbor<M: Serialize>(msg: &M) -> Result<Vec<u8>, FrameError> {
    zstd::bulk::compress(&to_cbor(msg)?, PACKED_LEVEL)
        .map_err(|e| FrameError::Encode(e.to_string()))
}

/// One message as CBOR alone, for a datagram.
pub fn to_cbor<M: Serialize>(msg: &M) -> Result<Vec<u8>, FrameError> {
    let mut body = Vec::new();
    ciborium::into_writer(msg, &mut body).map_err(|e| FrameError::Encode(e.to_string()))?;
    Ok(body)
}

/// One message from CBOR alone, as a datagram carries it, compressed by
/// [`to_packed_cbor`] or not.
pub fn from_cbor<M: DeserializeOwned>(body: &[u8]) -> Result<M, FrameError> {
    if !body.starts_with(&PACKED_MAGIC) {
        return decode(body);
    }
    let mut unpacked = Vec::new();
    zstd::stream::read::Decoder::new(body)?
        .take(MAX_FRAME as u64 + 1)
        .read_to_end(&mut unpacked)?;
    if unpacked.len() > MAX_FRAME {
        return Err(FrameError::TooLarge {
            len: unpacked.len(),
        });
    }
    decode(&unpacked)
}

/// Write one framed message.
pub fn write_frame<W: std::io::Write, M: Serialize>(w: &mut W, msg: &M) -> Result<(), FrameError> {
    w.write_all(&encode(msg)?)?;
    w.flush()?;
    Ok(())
}

/// Read one framed message. The length is checked before the body is read.
pub fn read_frame<R: std::io::Read, M: DeserializeOwned>(r: &mut R) -> Result<M, FrameError> {
    let mut header = [0u8; 4];
    r.read_exact(&mut header)?;
    let mut body = vec![0u8; check_len(header)?];
    r.read_exact(&mut body)?;
    decode(&body)
}

/// Write one framed message to an async stream.
pub async fn write_frame_async<W: AsyncWrite + Unpin, M: Serialize>(
    w: &mut W,
    msg: &M,
) -> Result<(), FrameError> {
    w.write_all(&encode(msg)?).await?;
    w.flush().await?;
    Ok(())
}

/// Read one framed message from an async stream as it came, length and
/// all, without decoding it.
pub async fn read_frame_bytes_async<R: AsyncRead + Unpin>(
    r: &mut R,
) -> Result<Vec<u8>, FrameError> {
    let mut header = [0u8; 4];
    r.read_exact(&mut header).await?;
    let len = check_len(header)?;
    let mut frame = vec![0u8; 4 + len];
    frame[..4].copy_from_slice(&header);
    r.read_exact(&mut frame[4..]).await?;
    Ok(frame)
}

/// Read one framed message from an async stream.
pub async fn read_frame_async<R: AsyncRead + Unpin, M: DeserializeOwned>(
    r: &mut R,
) -> Result<M, FrameError> {
    let mut header = [0u8; 4];
    r.read_exact(&mut header).await?;
    let mut body = vec![0u8; check_len(header)?];
    r.read_exact(&mut body).await?;
    decode(&body)
}
