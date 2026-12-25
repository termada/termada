//! The keeper: one small process per pane that holds the pane's PTY.
//!
//! When the last process holding a PTY master exits, the kernel hangs up the
//! terminal and the program in it dies. A server holding every master would
//! end every agent when it crashed, so each pane has a keeper that holds the
//! master; the daemon only borrows a duplicate. While no daemon is
//! connected, the keeper reads the PTY into a 4 MB ring so the program never
//! blocks on a full terminal.
//!
//! The keeper depends on the system alone and speaks its own versioned
//! protocol, so a new daemon can always adopt an old keeper.

// Fork, PTY, and descriptor passing need raw system calls; each use is
// wrapped in `sys` with a SAFETY comment.
#![allow(unsafe_code)]

#[cfg(unix)]
mod keeper;
#[cfg(unix)]
mod link;
#[cfg(target_os = "linux")]
mod memory;
mod ring;
#[cfg(unix)]
mod sys;

use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

#[cfg(unix)]
pub use keeper::run_keeper;
#[cfg(unix)]
pub use link::{
    Adopted, Handle, KeeperLink, Master, WakeReader, WakeWriter, adopt, handle_of, resize,
    spawn_detached, wake_pair,
};
#[cfg(target_os = "linux")]
pub use memory::stay_in_memory;
#[cfg(unix)]
pub use sys::{
    Ready, end_on_closed_output, foreground_pgid, new_session, poll_io, set_nonblocking,
    window_size,
};
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

/// Protocol version this build speaks. Changes are additive only.
pub const PROTOCOL_VERSION: u16 = 1;
const MAGIC: &[u8; 4] = b"TMDK";
const HEADER_LEN: usize = 32;
/// The keeper's ring buffer size.
pub const RING_BYTES: usize = 4 * 1024 * 1024;

/// Daemon to keeper: the exit was collected; the keeper may go.
const MSG_ACK: u8 = b'A';
/// Daemon to keeper: close the pane, ending its program.
const MSG_CLOSE: u8 = b'C';
/// Keeper to daemon: the program exited; four bytes of exit code follow.
const MSG_EXIT: u8 = b'X';
/// Daemon to keeper: the handshake arrived and the daemon now reads the
/// PTY. Until it comes, the keeper keeps its buffered output and its old
/// link, so a connection that never adopts loses nothing.
const MSG_ADOPTED: u8 = b'O';

/// Everything a keeper needs to start a pane's program.
#[derive(Clone, PartialEq, Eq)]
pub struct KeeperSpec {
    /// The pane, for logs.
    pub pane: String,
    /// Where the keeper listens for its daemon.
    pub socket: PathBuf,
    /// The program's working directory.
    pub cwd: PathBuf,
    /// The program and its arguments.
    pub argv: Vec<String>,
    /// The environment the program starts from, in place of this
    /// process's own; `None` starts it from this process's.
    pub base_env: Option<Vec<(OsString, OsString)>>,
    /// Environment variables added for the program.
    pub env: Vec<(String, String)>,
    /// Initial columns.
    pub cols: u16,
    /// Initial rows.
    pub rows: u16,
}

/// Names the starting environment's variables but not their values,
/// which may be keys.
impl fmt::Debug for KeeperSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let base: Option<Vec<_>> = self
            .base_env
            .as_ref()
            .map(|vars| vars.iter().map(|(name, _)| name).collect());
        f.debug_struct("KeeperSpec")
            .field("pane", &self.pane)
            .field("socket", &self.socket)
            .field("cwd", &self.cwd)
            .field("argv", &self.argv)
            .field("base_env", &base)
            .field("env", &self.env)
            .field("cols", &self.cols)
            .field("rows", &self.rows)
            .finish()
    }
}

impl KeeperSpec {
    /// The arguments that make `termada keeper` rebuild this spec.
    pub fn to_args(&self) -> Vec<String> {
        let mut args = vec![
            "keeper".to_owned(),
            "--pane".to_owned(),
            self.pane.clone(),
            "--socket".to_owned(),
            self.socket.display().to_string(),
            "--cwd".to_owned(),
            self.cwd.display().to_string(),
            "--cols".to_owned(),
            self.cols.to_string(),
            "--rows".to_owned(),
            self.rows.to_string(),
            "--".to_owned(),
        ];
        args.extend(self.argv.iter().cloned());
        args
    }
}

/// Build the handshake header the keeper sends.
pub(crate) fn header(
    exited: Option<i32>,
    child_pid: u32,
    dropped: u64,
    buffered_len: usize,
) -> [u8; HEADER_LEN] {
    let mut out = [0u8; HEADER_LEN];
    out[0..4].copy_from_slice(MAGIC);
    out[4..6].copy_from_slice(&PROTOCOL_VERSION.to_le_bytes());
    out[6..8].copy_from_slice(&u16::from(exited.is_some()).to_le_bytes());
    out[8..12].copy_from_slice(&exited.unwrap_or(0).to_le_bytes());
    out[12..16].copy_from_slice(&child_pid.to_le_bytes());
    out[16..20].copy_from_slice(&std::process::id().to_le_bytes());
    out[20..28].copy_from_slice(&dropped.to_le_bytes());
    // At most `RING_BYTES`, which the reader checks.
    let buffered_len = u32::try_from(buffered_len).unwrap_or(u32::MAX);
    out[28..32].copy_from_slice(&buffered_len.to_le_bytes());
    out
}
