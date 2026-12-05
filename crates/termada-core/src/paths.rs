//! Where Termada keeps its files.
//!
//! `TERMADA_HOME`, when set, puts everything under one folder; tests always set
//! it so they never touch real state.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use termada_proto::PaneId;

/// The daemon socket's name in the runtime folder.
const DAEMON_SOCK: &str = "daemon.sock";

/// Termada's directories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// Durable data: the database.
    pub data: PathBuf,
    /// Sockets and the daemon lock (0700).
    pub runtime: PathBuf,
    /// Log files.
    pub logs: PathBuf,
    /// Small state that is not the record, such as the last boot ID.
    pub state: PathBuf,
}

impl From<termada_config::Dirs> for Paths {
    fn from(dirs: termada_config::Dirs) -> Self {
        Self {
            data: dirs.data,
            runtime: dirs.runtime,
            logs: dirs.logs,
            state: dirs.state,
        }
    }
}

/// Why paths could not be resolved or created.
#[derive(Debug, thiserror::Error)]
pub enum PathsError {
    /// Neither `TERMADA_HOME` nor `HOME` is set.
    #[error("cannot find a home folder: set HOME or TERMADA_HOME")]
    NoHome,
    /// A pane's socket under the runtime folder would be longer than this
    /// system allows a socket path to be.
    #[error(
        "socket paths under {dir} would be {len} bytes, too long for this system; \
         set TERMADA_HOME or XDG_STATE_HOME to a shorter folder"
    )]
    TooLong {
        /// The runtime folder.
        dir: PathBuf,
        /// The length of a pane's socket path under it.
        len: usize,
    },
    /// A directory could not be created or secured.
    #[error("cannot prepare {path}: {source}")]
    Io {
        /// The directory.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
}

impl Paths {
    /// Resolves paths from the environment.
    pub fn resolve() -> Result<Self, PathsError> {
        termada_config::dirs()
            .map(Self::from)
            .ok_or(PathsError::NoHome)
    }

    /// Every path under one folder.
    pub fn under(home: &Path) -> Self {
        termada_config::Dirs::under(home).into()
    }

    /// Creates the directories; the runtime and archive folders are
    /// owner-only. Refuses a runtime folder too long for a pane's socket,
    /// the longest path Termada listens on.
    pub fn create(&self) -> Result<(), PathsError> {
        #[cfg(unix)]
        {
            let longest = self.keeper_sock(PaneId::new());
            if std::os::unix::net::SocketAddr::from_pathname(&longest).is_err() {
                return Err(PathsError::TooLong {
                    dir: self.runtime.clone(),
                    len: longest.as_os_str().len(),
                });
            }
        }
        for dir in [&self.data, &self.logs, &self.state] {
            fs::create_dir_all(dir).map_err(|source| PathsError::Io {
                path: dir.clone(),
                source,
            })?;
        }
        for dir in [self.runtime.clone(), self.keepers(), self.archive()] {
            let io_err = |source| PathsError::Io {
                path: dir.clone(),
                source,
            };
            termada_support::fs::create_private_dir(&dir, true).map_err(io_err)?;
            termada_support::fs::set_private_dir(&dir).map_err(io_err)?;
        }
        Ok(())
    }

    /// The daemon's PID file. Windows blocks reads of a locked file, so it
    /// cannot be the lock itself.
    pub fn pid_file(&self) -> PathBuf {
        #[cfg(unix)]
        return self.lock();
        #[cfg(windows)]
        self.lock().with_extension("pid")
    }

    /// The database file.
    pub fn db(&self) -> PathBuf {
        self.data.join("termada.db")
    }

    /// The empty folder agents are asked questions from.
    pub fn asking(&self) -> PathBuf {
        self.data.join("asking")
    }

    /// Where checkpoints are written, one object directory per repository.
    pub fn objects(&self) -> PathBuf {
        self.data.join("objects")
    }

    /// Where archived sessions' bundles are written.
    pub fn archive(&self) -> PathBuf {
        self.data.join("archive")
    }

    /// The agents' settings files Termada turned saving on in.
    pub fn saving(&self) -> PathBuf {
        self.data.join("saving.json")
    }

    /// The lock a running daemon holds.
    pub fn lock(&self) -> PathBuf {
        self.runtime.join("daemon.lock")
    }

    /// Where clients connect.
    pub fn daemon_sock(&self) -> PathBuf {
        self.runtime.join(DAEMON_SOCK)
    }

    /// The daemon socket of the daemon whose keeper listens on
    /// `keeper_sock`, which `keeper_sock` builds.
    pub fn daemon_sock_of_keeper(keeper_sock: &Path) -> Option<PathBuf> {
        Some(keeper_sock.parent()?.parent()?.join(DAEMON_SOCK))
    }

    /// Where plugins and scripts send API requests.
    pub fn api_sock(&self) -> PathBuf {
        self.runtime.join("api.sock")
    }

    /// Where pane reports arrive.
    pub fn pane_sock(&self) -> PathBuf {
        self.runtime.join("pane.sock")
    }

    /// The folder of keeper sockets.
    pub fn keepers(&self) -> PathBuf {
        self.runtime.join("keepers")
    }

    /// Transparent CLI shims (`gh -> termada`) prepended to new panes' `PATH`.
    pub fn shims(&self) -> PathBuf {
        self.data.join("shims")
    }

    /// Launch-time shell bootstrap files (`zsh`, `bash`, `fish`) that keep
    /// Termada's CLI shims ahead of `PATH` without modifying user dotfiles.
    pub fn shell_integration(&self) -> PathBuf {
        self.data.join("shell")
    }

    /// This machine's ID: 16 random hex characters, created once in
    /// `data/machine-id` (owner-only) and the same ever after.
    pub fn machine_id(&self) -> io::Result<String> {
        let path = self.data.join("machine-id");
        if let Ok(id) = fs::read_to_string(&path) {
            let id = id.trim();
            if !id.is_empty() {
                return Ok(id.to_owned());
            }
        }
        let bytes: [u8; 8] = termada_support::sign::random_bytes()?;
        let id = termada_support::sign::hex(&bytes);
        // Written aside and linked into place, so two daemons starting at
        // once agree and no reader sees a half-written file.
        let aside = self.data.join(format!("machine-id.{}", std::process::id()));
        termada_support::fs::private_file(
            fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true),
        )
        .open(&aside)?
        .write_all(format!("{id}\n").as_bytes())?;
        let linked = fs::hard_link(&aside, &path);
        let _ = fs::remove_file(&aside);
        match linked {
            Ok(()) => Ok(id),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                Ok(fs::read_to_string(&path)?.trim().to_owned())
            }
            Err(e) => Err(e),
        }
    }

    /// One pane's saved output, kept for after a restart.
    pub fn saved_output(&self, pane: PaneId) -> PathBuf {
        self.data.join("panes").join(format!("{pane}.log"))
    }

    /// The input modes one pane's program has on, kept so a daemon that
    /// adopts the program sets them again.
    pub fn pane_modes(&self, pane: PaneId) -> PathBuf {
        self.data.join("panes").join(format!("{pane}.modes"))
    }

    /// The token one pane's program was given and the command it reported
    /// to resume with (OSC 7577).
    pub fn program_resume(&self, pane: PaneId) -> PathBuf {
        self.data.join("panes").join(format!("{pane}.resume"))
    }

    /// The command one pane runs once, to resume its program after a
    /// restart.
    pub fn resume_run(&self, pane: PaneId) -> PathBuf {
        self.data.join("panes").join(format!("{pane}.run"))
    }

    /// One pane's keeper socket.
    pub fn keeper_sock(&self, pane: PaneId) -> PathBuf {
        self.keepers().join(format!("{pane}.sock"))
    }
}
