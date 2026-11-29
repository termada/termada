//! Fetching what Termada publishes, with curl: an `https://` URL, or a
//! `file://` one for a local copy. A redirect may only go to `https`.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::Duration;

/// Fetches `url`, at most `max_bytes` of it, giving up after `limit`.
///
/// curl's own `--max-filesize` stops a body that is too long only when the
/// server sends its length, or with curl 8.4 or later, so the body is also
/// read here through a cap: an older curl cannot make this hold more than
/// `max_bytes` and one byte.
pub fn fetch(url: &str, max_bytes: usize, limit: Duration) -> Result<Vec<u8>, String> {
    let mut child = Command::new("curl")
        .args([
            "-sSfL",
            "--proto",
            "=https,file",
            "--proto-redir",
            "=https",
            "--max-time",
            &limit.as_secs().to_string(),
            "--max-filesize",
            &max_bytes.to_string(),
            url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => format!("curl is needed to fetch {url}"),
            _ => format!("cannot run curl: {e}"),
        })?;
    let mut body = Vec::new();
    let read = child
        .stdout
        .take()
        .ok_or_else(|| format!("cannot read curl's output for {url}"))?
        .take(
            u64::try_from(max_bytes)
                .unwrap_or(u64::MAX)
                .saturating_add(1),
        )
        .read_to_end(&mut body);
    if body.len() > max_bytes {
        // Stops a transfer that would go on; its exit is of no interest.
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("{url} is larger than {max_bytes} bytes"));
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("cannot wait for curl: {e}"))?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(format!("cannot fetch {url}: {why}"));
    }
    read.map_err(|e| format!("cannot read {url}: {e}"))?;
    Ok(body)
}
