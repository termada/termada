//! The machine a plain `termada` attaches to: the one this device used last.

use std::io;
use std::path::Path;

/// What the file holds for this machine's own daemon.
pub const LOCAL: &str = "local";

/// Records `machine` (a host, or [`LOCAL`]) in `file`, replacing it whole.
pub fn remember(file: &Path, machine: &str) -> io::Result<()> {
    if read(file).as_deref() == Some(machine) {
        return Ok(());
    }
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    termada_support::fs::write_private(file, format!("{machine}\n").as_bytes())
}

/// The machine recorded in `file`, if any.
pub fn read(file: &Path) -> Option<String> {
    std::fs::read_to_string(file)
        .ok()
        .map(|text| text.trim().to_owned())
        .filter(|name| !name.is_empty())
}
