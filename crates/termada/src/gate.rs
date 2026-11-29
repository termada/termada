//! `termada gate`: this machine's daemon on stdin and stdout, for a client
//! on another machine that ran `ssh <host> termada gate`.
//!
//! The gate copies bytes, so the client and the daemon speak to each other
//! exactly as they do over the local socket. With `--link <fp>` (a paired
//! device's ssh key runs that) it first names the device in the client's
//! hello, so the daemon gives the connection that device's access.
//!
//! `copy_flushing` is adapted from Herdr's `src/platform/unix_common.rs`
//! (`copy_flush`; Copyright Herdr contributors, Apache-2.0; see NOTICE).
//! Changed: a larger buffer.

use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::time::Duration;

use termada_proto::{ClientMsg, Hello, read_frame, write_frame};

/// How long the daemon may take to start.
const START_LIMIT: Duration = Duration::from_secs(5);

/// Joins stdin and stdout to the daemon socket until either side closes.
pub fn run(link: Option<String>) -> anyhow::Result<()> {
    if let Some(fp) = &link
        && !(fp.len() == 64 && fp.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        anyhow::bail!("--link takes a 64-digit key fingerprint");
    }
    let paths = termada_core::Paths::resolve()?;
    let endpoint = crate::endpoint(&paths)?;
    let socket = termada_tui::connect_socket(&endpoint, START_LIMIT)?;
    let mut to_daemon = socket.try_clone()?;
    if let Some(fp) = link {
        let mut stdin = io::stdin().lock();
        let ClientMsg::Hello(hello) = read_frame::<_, ClientMsg>(&mut stdin)? else {
            anyhow::bail!("the client did not say hello first");
        };
        let hello = Hello {
            link_peer: Some(fp),
            ..hello
        };
        write_frame(&mut to_daemon, &ClientMsg::Hello(hello))?;
    }
    // The client closing its side ends the gate: the daemon sees the
    // connection close and keeps every pane running.
    std::thread::spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut to_daemon);
        let _ = to_daemon.shutdown(Shutdown::Both);
    });
    copy_flushing(&mut &socket, &mut io::stdout().lock())?;
    Ok(())
}

/// Copies until `from` ends, flushing after every read: stdout is line
/// buffered, and frames have no line ends.
fn copy_flushing(from: &mut impl Read, to: &mut impl Write) -> io::Result<()> {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = match from.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        to.write_all(&buf[..n])?;
        to.flush()?;
    }
}
