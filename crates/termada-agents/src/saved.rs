//! Conversation files as they are on disk. Codex compresses one left alone
//! for some days, so `rollout.jsonl` becomes `rollout.jsonl.zst`, and writes
//! it plain again when it resumes it. Termada names a conversation by its
//! plain file in both forms, and positions in it are bytes of its text.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// What a compressed file's name ends in.
const PACKED: &str = "zst";

/// The plain name of the conversation file `path`.
pub fn plain(path: &Path) -> PathBuf {
    if path.extension().is_some_and(|e| e == PACKED) {
        path.with_extension("")
    } else {
        path.to_path_buf()
    }
}

/// The file that holds the conversation `path` names: the compressed one
/// when only that is there, else the plain one.
pub fn on_disk(path: &Path) -> PathBuf {
    let plain = plain(path);
    let packed = packed(&plain);
    if !plain.is_file() && packed.is_file() {
        packed
    } else {
        plain
    }
}

/// Whether a file holds the conversation `path` names.
pub fn exists(path: &Path) -> bool {
    path.is_file() || on_disk(path).is_file()
}

/// The size of a conversation's file, by the form it is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    /// The bytes of its text.
    Plain(u64),
    /// The bytes of its compressed file.
    Packed(u64),
}

/// The size of the file that holds the conversation `path` names, without
/// opening it.
pub fn size(path: &Path) -> io::Result<Size> {
    let plain = plain(path);
    match plain.metadata() {
        Ok(m) => Ok(Size::Plain(m.len())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            packed(&plain).metadata().map(|m| Size::Packed(m.len()))
        }
        Err(e) => Err(e),
    }
}

fn packed(plain: &Path) -> PathBuf {
    let mut name = plain.as_os_str().to_owned();
    name.push(".");
    name.push(PACKED);
    PathBuf::from(name)
}

/// An opened conversation file.
#[derive(Debug)]
pub enum Saved {
    /// Its text as it is.
    Plain(File),
    /// Its text compressed.
    Packed(File),
}

impl Saved {
    /// Opens the conversation `path` names, whichever form it is in.
    pub fn open(path: &Path) -> io::Result<Self> {
        let plain = plain(path);
        match File::open(&plain) {
            Ok(file) => Ok(Self::Plain(file)),
            Err(gone) if gone.kind() == io::ErrorKind::NotFound => {
                match File::open(packed(&plain)) {
                    Ok(file) => Ok(Self::Packed(file)),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Err(gone),
                    Err(e) => Err(e),
                }
            }
            Err(e) => Err(e),
        }
    }

    /// How long the text is. Reads all of a compressed file.
    pub fn text_len(&mut self) -> io::Result<u64> {
        if let Self::Plain(file) = self {
            return file.metadata().map(|m| m.len());
        }
        self.text_from(0)?
            .map_or(Ok(0), |mut text| io::copy(&mut text, &mut io::sink()))
    }

    /// The text from byte `at` on; `None` when it ends before that.
    pub fn text_from(&mut self, at: u64) -> io::Result<Option<Box<dyn Read + '_>>> {
        match self {
            Self::Plain(file) => {
                if file.metadata()?.len() < at {
                    return Ok(None);
                }
                file.seek(SeekFrom::Start(at))?;
                Ok(Some(Box::new(file)))
            }
            Self::Packed(file) => {
                file.rewind()?;
                let mut text = zstd::stream::read::Decoder::new(file)?;
                let skipped = io::copy(&mut text.by_ref().take(at), &mut io::sink())?;
                Ok((skipped == at).then(|| Box::new(text) as Box<dyn Read + '_>))
            }
        }
    }
}
