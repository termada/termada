//! A new build installed under the running daemon: whether there is one,
//! taking one another machine sends, and switching to it. Installing a build only replaces the file; the
//! daemon and its windows keep running the old one until asked, then
//! `termada upgrade` restarts the daemon from the new file with every pane
//! kept, and windows start again from it once they reconnect.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use termada_proto::{BUILD_PIECE, InstallPart, JobDone};
use termada_support::fs::{FileId, file_id};

/// The largest build a machine takes.
const BUILD_MOST: u64 = 1024 * 1024 * 1024;

/// The binary the daemon started from: its path and what the file was then.
#[derive(Debug, Clone)]
pub struct Binary {
    path: PathBuf,
    file: Option<FileId>,
}

impl Binary {
    /// The daemon's binary at `path`, as the file is now.
    pub fn at(path: PathBuf) -> Self {
        let file = file_id(&path);
        Self { path, file }
    }

    /// Where the daemon's binary is installed.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether another file is installed at the path, and its build when
    /// it names one, with `released`, a newer published release.
    pub fn check(&self, released: Option<String>) -> JobDone {
        let ready = self.replaced();
        let build = ready.then(|| installed_build(&self.path)).flatten();
        JobDone::Installed {
            ready,
            build,
            released,
        }
    }

    /// Starts `termada upgrade` from the installed file, on its own, so it
    /// outlives this daemon, which it stops. What it prints goes to the
    /// daemon's log.
    pub fn update(&self, log: &Path) -> Result<JobDone, String> {
        if !self.replaced() {
            return Err(format!(
                "Termada {} is running here and nothing newer is installed",
                termada_proto::BUILD
            ));
        }
        let out = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .map_err(|e| format!("cannot open {}: {e}", log.display()))?;
        let err = out
            .try_clone()
            .map_err(|e| format!("cannot open {}: {e}", log.display()))?;
        let mut child = termada_support::process::detach(
            Command::new(&self.path)
                .arg("upgrade")
                .stdin(Stdio::null())
                .stdout(out)
                .stderr(err),
        )
        .spawn()
        .map_err(|e| format!("cannot start {} upgrade: {e}", self.path.display()))?;
        // Reaped here while this daemon lasts; the upgrade stops it soon.
        std::thread::spawn(move || child.wait());
        Ok(JobDone::Ran)
    }

    /// Takes one piece of a build sent from another machine, written beside
    /// the installed binary. The last piece installs the whole file in its
    /// place once its size and SHA-256 check and it runs here; the daemon
    /// keeps running until `update` switches to it.
    pub fn receive(&self, part: InstallPart) -> Result<JobDone, String> {
        let own = termada_proto::target();
        if part.target != own {
            return Err(format!(
                "this machine runs {own}, and that build is for {}",
                part.target
            ));
        }
        let end = part.offset.saturating_add(part.bytes.len() as u64);
        if part.total > BUILD_MOST || end > part.total {
            return Err(format!("a build of {} bytes is not taken", part.total));
        }
        let incoming = self.path.with_extension("incoming");
        let have = match part.offset {
            0 => 0,
            _ => std::fs::metadata(&incoming).map_or(u64::MAX, |m| m.len()),
        };
        if part.offset != have {
            return Err("a piece of the build came out of order; send it again".into());
        }
        let write = |file: &mut std::fs::File| {
            file.write_all(&part.bytes)?;
            file.sync_all()
        };
        termada_support::fs::executable_file(
            std::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .append(part.offset != 0)
                .truncate(part.offset == 0),
        )
        .open(&incoming)
        .and_then(|mut file| write(&mut file))
        .map_err(|e| format!("cannot write {}: {e}", incoming.display()))?;
        if end < part.total {
            return Ok(JobDone::Ran);
        }
        let refuse = |why: String| {
            let _ = std::fs::remove_file(&incoming);
            Err(why)
        };
        let whole = std::fs::read(&incoming)
            .map_err(|e| format!("cannot read {}: {e}", incoming.display()))?;
        if termada_support::sign::sha256_hex(&whole) != part.sha256 {
            return refuse("the build changed on the way; send it again".into());
        }
        if installed_build(&incoming).is_none() {
            return refuse("the build does not run on this machine".into());
        }
        termada_support::fs::replace_running(&incoming, &self.path)
            .map_err(|e| format!("cannot install {}: {e}", self.path.display()))?;
        Ok(self.check(None))
    }

    /// The piece of the running build from `offset`.
    pub fn read_piece(&self, offset: u64) -> Result<JobDone, String> {
        if self.replaced() {
            return Err("a newer build is installed there; update it first".into());
        }
        let cannot = |e: std::io::Error| format!("cannot read {}: {e}", self.path.display());
        let mut file = std::fs::File::open(&self.path).map_err(cannot)?;
        let total = file.metadata().map_err(cannot)?.len();
        let sha256 = match offset {
            0 => Some(termada_support::sign::sha256_hex(
                &std::fs::read(&self.path).map_err(cannot)?,
            )),
            _ => None,
        };
        file.seek(SeekFrom::Start(offset)).map_err(cannot)?;
        let mut bytes = Vec::new();
        file.take(BUILD_PIECE as u64)
            .read_to_end(&mut bytes)
            .map_err(cannot)?;
        Ok(JobDone::BuildPiece {
            total,
            sha256,
            bytes,
        })
    }

    /// True when an executable file other than the one started from sits
    /// at the path.
    fn replaced(&self) -> bool {
        termada_support::fs::is_executable(&self.path)
            && self.file.is_some()
            && file_id(&self.path) != self.file
    }
}

/// The build the file at `path` names in its `--version`.
fn installed_build(path: &Path) -> Option<String> {
    let out = Command::new(path)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    termada_proto::build_in_version(&String::from_utf8_lossy(&out.stdout))
}
