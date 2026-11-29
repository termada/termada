//! The end of an agent's transcript, where its latest turn is written.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde_json::Value;

/// How much of a transcript's end is read; one reply's line fits.
const TAIL_BYTES: u64 = 256 * 1024;

/// The JSON lines in the last [`TAIL_BYTES`] of a transcript, oldest
/// first. A line cut by the start of the tail, and any line that is not
/// JSON, is skipped. `None` when the file cannot be read.
pub(crate) fn rows(path: &Path) -> Option<Vec<Value>> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    Some(
        text.lines()
            .skip(usize::from(start > 0))
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .collect(),
    )
}
