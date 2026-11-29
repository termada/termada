//! Playing a notification's sound on the machine the window runs on, with
//! the program the platform has for it: a sound file, or one of Termada's
//! chimes.

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// How long a sound may play before its player is stopped.
const LONGEST: Duration = Duration::from_secs(15);

/// One of Termada's own sounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chime {
    /// An agent finished: two notes, falling.
    Done,
    /// An agent needs you: three notes, rising.
    NeedsYou,
}

impl Chime {
    fn name(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::NeedsYou => "needs-you",
        }
    }

    /// Each note's pitch in hertz and its start in milliseconds.
    fn notes(self) -> &'static [(f32, u32)] {
        match self {
            Self::Done => &[(1046.5, 0), (784.0, 110)],
            Self::NeedsYou => &[(659.3, 0), (880.0, 90), (1318.5, 180)],
        }
    }
}

/// Starts playing `chime` without waiting for it, from a file written
/// under Termada's state folder the first time.
pub fn chime(chime: Chime) -> Result<(), String> {
    let dirs = termada_config::dirs().ok_or("no home folder to keep the chimes in")?;
    let file = dirs
        .state
        .join("sounds")
        .join(format!("{}.wav", chime.name()));
    let wav = wav(chime.notes());
    if std::fs::metadata(&file).map(|m| m.len()).ok() != Some(wav.len() as u64) {
        write(&file, &wav).map_err(|e| format!("cannot write {}: {e}", file.display()))?;
    }
    play(&file)
}

/// Writes `bytes` to `file` whole, so a player never reads half of it.
fn write(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let part = file.with_extension(format!("{}.part", std::process::id()));
    std::fs::write(&part, bytes)?;
    std::fs::rename(&part, file)
}

/// Starts playing `file` without waiting for it, stopping it after
/// [`LONGEST`]. A window reached over ssh plays nothing, since the user
/// would not hear this machine; the error says why, and the caller rings
/// the bell instead.
pub fn play(file: &Path) -> Result<(), String> {
    if std::env::var_os("SSH_CONNECTION").is_some() {
        return Err("sound files play only in a window on this machine, not over ssh".into());
    }
    let file = match std::env::var_os("HOME") {
        Some(home) => termada_config::expand_home(file, Path::new(&home)),
        None => file.to_path_buf(),
    };
    if !file.is_file() {
        return Err(format!("no sound file at {}", file.display()));
    }
    let wav = file
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("wav"));
    let players = players(wav);
    for (program, args) in players {
        match player(program, args, &file).spawn() {
            Ok(child) => {
                stop_after(child);
                return Ok(());
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot run {program}: {e}")),
        }
    }
    let names: Vec<&str> = players.iter().map(|(p, _)| *p).collect();
    Err(format!(
        "no program here plays sound files; install one of {}",
        names.join(", ")
    ))
}

/// The programs tried in turn, with the arguments before the file: for a
/// wav file when `wav`, else an mp3.
#[cfg(target_os = "macos")]
fn players(_wav: bool) -> &'static [(&'static str, &'static [&'static str])] {
    &[("afplay", &[])]
}

/// The file is in `TERMADA_SOUND`, so no part of its path is PowerShell
/// input.
#[cfg(windows)]
fn players(_wav: bool) -> &'static [(&'static str, &'static [&'static str])] {
    &[(
        "powershell",
        &[
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Add-Type -AssemblyName PresentationCore; \
             $p = New-Object System.Windows.Media.MediaPlayer; \
             $p.Open([uri]$env:TERMADA_SOUND); $p.Play(); Start-Sleep -Milliseconds 300; \
             while ($p.NaturalDuration.HasTimeSpan -and \
             $p.Position -lt $p.NaturalDuration.TimeSpan) { Start-Sleep -Milliseconds 100 }",
        ],
    )]
}

#[cfg(not(any(target_os = "macos", windows)))]
fn players(wav: bool) -> &'static [(&'static str, &'static [&'static str])] {
    if wav {
        &[
            ("pw-play", &[]),
            ("paplay", &[]),
            ("aplay", &["-q"]),
            ("ffplay", &["-nodisp", "-autoexit", "-loglevel", "quiet"]),
        ]
    } else {
        &[
            ("mpg123", &["-q"]),
            ("ffplay", &["-nodisp", "-autoexit", "-loglevel", "quiet"]),
            ("pw-play", &[]),
            ("paplay", &[]),
        ]
    }
}

/// `program` with `args`, playing `file`.
fn player(program: &str, args: &[&str], file: &Path) -> Command {
    let mut command = Command::new(program);
    command.args(args);
    if cfg!(windows) {
        command.env("TERMADA_SOUND", file);
    } else {
        command.arg(file);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

/// Waits for `child` off this thread, so it leaves no zombie, and stops it
/// once it has played [`LONGEST`].
fn stop_after(mut child: Child) {
    let _ = std::thread::Builder::new()
        .name("sound".into())
        .spawn(move || {
            let until = Instant::now() + LONGEST;
            while let Ok(None) = child.try_wait() {
                if Instant::now() >= until {
                    let _ = child.kill();
                    let _ = child.wait();
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
}

/// How many samples a second the chimes have.
const RATE: u32 = 22_050;

/// A mono 16-bit wav of `notes`, each a struck bell: its pitch with a
/// softer octave above, dying away.
#[allow(clippy::cast_possible_truncation)]
fn wav(notes: &[(f32, u32)]) -> Vec<u8> {
    const RING_MS: u32 = 450;
    let last = notes.iter().map(|(_, at)| *at).max().unwrap_or(0);
    let count = (last + RING_MS) * RATE / 1000;
    let samples: Vec<i16> = (0..count)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            let sum: f32 = notes
                .iter()
                .map(|(hz, at)| (hz, t - *at as f32 / 1000.0))
                .filter(|(_, since)| *since >= 0.0)
                .map(|(hz, since)| {
                    let attack = (since / 0.004).min(1.0);
                    let decay = (-since / 0.09).exp();
                    let tone = (std::f32::consts::TAU * hz * since).sin()
                        + 0.3 * (std::f32::consts::TAU * 2.0 * hz * since).sin();
                    attack * decay * tone
                })
                .sum();
            // Clamped to the range first, so the cast keeps the value.
            (sum * 0.22 * f32::from(i16::MAX)).clamp(-32767.0, 32767.0) as i16
        })
        .collect();
    let data = count * 2;
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 2).to_le_bytes());
    out.extend_from_slice(&2_u16.to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}
