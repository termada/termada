//! This device's clipboard. Reads serve what crosses between machines: an
//! image pasted into a pane on another machine, and text a program copied
//! here for a window whose screen is elsewhere. `osascript` and `pbpaste`
//! on macOS, `wl-paste` on Wayland, `xclip` on X11. Nothing found, a
//! missing tool, or a tool that hangs all read as nothing. Writes go
//! through `pbcopy`, `wl-copy`, or `xclip`, so the terminal never handles
//! the copy.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The largest image sent; a frame holds 16 MB.
pub const MAX_BYTES: usize = 15 * 1024 * 1024;
/// How long a clipboard tool may take.
const PATIENCE: Duration = Duration::from_secs(3);

/// An image read from the clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// Its bytes.
    pub bytes: Vec<u8>,
    /// Its file extension, from its type.
    pub extension: &'static str,
}

/// What the clipboard gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// An image.
    Image(Image),
    /// An image over [`MAX_BYTES`].
    TooLarge,
    /// No image.
    Nothing,
}

const TYPES: &[(&str, &str)] = &[
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/gif", "gif"),
    ("image/webp", "webp"),
    ("image/bmp", "bmp"),
];

/// The Linux clipboard tools this session has, each with the arguments
/// that come before the type it reads.
fn tools() -> Vec<(&'static str, Vec<&'static str>)> {
    [
        std::env::var_os("WAYLAND_DISPLAY").map(|_| ("wl-paste", vec!["--no-newline", "--type"])),
        std::env::var_os("DISPLAY").map(|_| ("xclip", vec!["-selection", "clipboard", "-o", "-t"])),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// `tool` with its arguments, reading the clipboard as `mime`.
fn reading(tool: &str, args: &[&str], mime: &str) -> Command {
    let mut command = Command::new(tool);
    command.args(args).arg(mime);
    command
}

/// Puts `text` on the clipboard with this session's own tool. False when
/// there is none or it would not take the text.
pub fn write_text(text: &str) -> bool {
    let (tool, args): (&str, &[&str]) = if cfg!(target_os = "macos") {
        ("pbcopy", &[])
    } else if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        ("wl-copy", &[])
    } else if std::env::var_os("DISPLAY").is_some() {
        ("xclip", &["-selection", "clipboard", "-in"])
    } else {
        return false;
    };
    let Ok(mut child) = Command::new(tool)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let wrote = child
        .stdin
        .take()
        .is_some_and(|mut stdin| stdin.write_all(text.as_bytes()).is_ok());
    // `wl-copy` and `xclip` stay behind to hand the text out; the one
    // started here is waited for off the caller's thread.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    wrote
}

/// The clipboard's text, if it holds any.
pub fn read_text() -> Option<String> {
    let bytes = if cfg!(target_os = "macos") {
        output(Command::new("pbpaste"))
    } else {
        tools().into_iter().find_map(|(tool, args)| {
            let mime = if tool == "xclip" {
                "UTF8_STRING"
            } else {
                "text"
            };
            output(reading(tool, &args, mime))
        })
    }?;
    String::from_utf8(bytes).ok().filter(|t| !t.is_empty())
}

/// The clipboard's image, if it holds one.
pub fn read_image() -> Found {
    if cfg!(target_os = "macos") {
        return read_macos();
    }
    for (tool, args) in tools() {
        for (mime, extension) in TYPES {
            let command = reading(tool, &args, mime);
            match output(command) {
                Some(bytes) if bytes.len() > MAX_BYTES => return Found::TooLarge,
                Some(bytes) if looks_like(&bytes, extension) => {
                    return Found::Image(Image { bytes, extension });
                }
                _ => {}
            }
        }
    }
    Found::Nothing
}

/// macOS: the clipboard as PNG, written to a temporary file by AppleScript.
fn read_macos() -> Found {
    let file = std::env::temp_dir().join(format!(
        "termada-clipboard-{}-{}.png",
        std::process::id(),
        ulid::Ulid::new()
    ));
    let script = format!(
        "set png to (the clipboard as «class PNGf»)\nset fp to open for access POSIX file \"{}\" with write permission\nwrite png to fp\nclose access fp",
        file.display()
    );
    let mut command = Command::new("osascript");
    command.arg("-e").arg(script);
    let wrote = output(command).is_some();
    let bytes = std::fs::read(&file).ok().filter(|_| wrote);
    let _ = std::fs::remove_file(&file);
    match bytes {
        Some(bytes) if bytes.len() > MAX_BYTES => Found::TooLarge,
        Some(bytes) if looks_like(&bytes, "png") => Found::Image(Image {
            bytes,
            extension: "png",
        }),
        _ => Found::Nothing,
    }
}

/// What `command` printed, if it ran and succeeded within [`PATIENCE`].
fn output(mut command: Command) -> Option<Vec<u8>> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    // Read on a thread so a full pipe never stalls the tool.
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let limit = u64::try_from(MAX_BYTES + 1).unwrap_or(u64::MAX);
        stdout
            .by_ref()
            .take(limit)
            .read_to_end(&mut bytes)
            .map(|_| bytes)
    });
    let deadline = Instant::now() + PATIENCE;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let bytes = reader.join().ok()?.ok()?;
    status.filter(|s| s.success()).map(|_| bytes)
}

/// Whether `bytes` start as an image of the type `extension` names.
fn looks_like(bytes: &[u8], extension: &str) -> bool {
    match extension {
        "png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "jpg" => bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
        "gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        "webp" => bytes.len() > 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP",
        "bmp" => bytes.starts_with(b"BM"),
        _ => false,
    }
}
