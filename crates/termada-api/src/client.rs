//! Sends one request to the API socket and reads its reply line.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;

use crate::schema::Request;

/// Sends `request` to `socket` and returns the reply line as JSON.
pub fn request_value(socket: &Path, request: &Request) -> std::io::Result<serde_json::Value> {
    let mut stream = termada_support::local::connect(socket)?;
    let mut line = serde_json::to_vec(request).map_err(std::io::Error::other)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply)?;
    if reply.trim().is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "the API socket closed without a reply",
        ));
    }
    serde_json::from_str(&reply).map_err(std::io::Error::other)
}
