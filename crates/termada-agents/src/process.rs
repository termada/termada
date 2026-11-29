//! The processes in a pane's foreground job, for telling which program (and
//! which agent) is running in it, and the ports a pane's processes listen
//! on, for the review panel's Preview tab.
//!
//! Adapted from Herdr's `src/platform/linux.rs` and `src/platform/macos.rs`
//! (Copyright Herdr contributors, Apache-2.0; see NOTICE). Changes: the
//! foreground group comes from the PTY master (`tcgetpgrp`) instead of the
//! shell's `/proc` stat, and the WSL and child-groups modes are left out.

use std::ffi::OsString;
use std::net::IpAddr;
use std::path::PathBuf;

/// One process in the foreground job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForegroundProcess {
    /// Process ID.
    pub pid: u32,
    /// The kernel's short name for it (`comm`).
    pub name: String,
    /// `argv[0]`'s basename where the platform reports a runtime title
    /// separately from the command line (macOS).
    pub argv0: Option<String>,
    /// The command line, when it could be read.
    pub argv: Option<Vec<String>>,
}

impl ForegroundProcess {
    /// The command line joined by spaces.
    pub fn cmdline(&self) -> Option<String> {
        self.argv.as_ref().map(|a| a.join(" "))
    }
}

/// The processes in a terminal's foreground process group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForegroundJob {
    /// The group.
    pub process_group_id: u32,
    /// Its members, by pid.
    pub processes: Vec<ForegroundProcess>,
}

impl ForegroundJob {
    /// The group leader, if it is still a member.
    pub fn leader(&self) -> Option<&ForegroundProcess> {
        self.processes
            .iter()
            .find(|p| p.pid == self.process_group_id)
    }
}

/// The members of foreground group `pgid` of the pane whose program is
/// `child_pid`. Bounded: a pathological process tree yields a partial job,
/// never unbounded work.
pub fn foreground_job(child_pid: u32, pgid: u32) -> Option<ForegroundJob> {
    if pgid == 0 {
        return None;
    }
    let mut processes = platform::members(child_pid, pgid);
    processes.sort_unstable_by_key(|p| p.pid);
    (!processes.is_empty()).then_some(ForegroundJob {
        process_group_id: pgid,
        processes,
    })
}

/// True when the pane's own shell, `child_pid`, is alone in front: at its
/// prompt, running nothing. Adapted from Herdr's `src/platform/mod.rs`
/// (`available_pane_shell_from_job`, `is_pane_shell_process_name`;
/// Copyright Herdr contributors, Apache-2.0; see NOTICE).
pub fn shell_in_front(child_pid: u32, job: &ForegroundJob) -> bool {
    job.process_group_id == child_pid
        && job.processes.iter().all(|p| p.pid == child_pid)
        && job
            .processes
            .iter()
            .any(|p| p.pid == child_pid && is_shell(&p.name))
}

/// True when `name`, a program's short name or path, is a shell.
pub fn is_shell(name: &str) -> bool {
    let name = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .trim_start_matches('-')
        .to_ascii_lowercase();
    matches!(
        name.strip_suffix(".exe").unwrap_or(&name),
        "sh" | "bash"
            | "dash"
            | "zsh"
            | "fish"
            | "ksh"
            | "mksh"
            | "csh"
            | "tcsh"
            | "elvish"
            | "xonsh"
            | "nu"
            | "pwsh"
            | "powershell"
            | "cmd"
    )
}

/// A process under a pane, with its parent and when it started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeProcess {
    pub process: ForegroundProcess,
    /// Its parent's process ID.
    pub parent: u32,
    /// When it started (Unix milliseconds), when the system says.
    pub started_ms: Option<i64>,
}

/// `root` and the processes under it, root first, each with its parent and
/// when it started. Bounded like [`descendants`].
pub fn tree(root: u32) -> Vec<TreeProcess> {
    descendants(root)
        .into_iter()
        .filter_map(|pid| {
            let (process, parent) = platform::process(pid)?;
            let started_ms = platform::job(pid).and_then(|job| platform::epoch_ms(job.started));
            Some(TreeProcess {
                process,
                parent,
                started_ms,
            })
        })
        .collect()
}

/// A TCP port a process listens on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listener {
    pub port: u16,
    /// The address it is bound to; unspecified for all addresses.
    pub address: IpAddr,
    /// The listening process.
    pub pid: u32,
    /// Its short name.
    pub program: String,
}

/// `root` and the processes under it, root first. Bounded like the
/// foreground walk: a huge tree yields a partial list.
pub fn descendants(root: u32) -> Vec<u32> {
    if root == 0 {
        return Vec::new();
    }
    platform::descendants(root)
}

/// The TCP ports processes `pids` listen on, by port and address, each
/// once.
pub fn listening(pids: &[u32]) -> Vec<Listener> {
    let mut found = platform::listening(pids);
    found.sort_by_key(|l| (l.port, l.address));
    found.dedup_by(|a, b| a.port == b.port && a.address == b.address);
    found
}

/// The short name of group `pgid`'s leader, if it still leads the group.
/// One cheap read: for noticing a new program without a full job lookup.
pub fn leader_name(pgid: u32) -> Option<String> {
    (pgid > 0).then(|| platform::leader_name(pgid)).flatten()
}

/// The folder process `pid` works in, when it can be read.
pub fn cwd(pid: u32) -> Option<PathBuf> {
    (pid > 0).then(|| platform::cwd(pid)).flatten()
}

/// A process's environment variables, in order, by name and value.
pub type Environment = Vec<(OsString, OsString)>;

/// True for a variable that names the session a pane's environment came
/// from, which the pane must not inherit: a Herdr or tmux pane (their
/// tools would act on that pane), or an agent's command (an agent started
/// in a pane would think itself a child of it).
pub fn session_marker(name: &str) -> bool {
    name.starts_with("HERDR_")
        || name == "TMUX"
        || name == "TMUX_PANE"
        || crate::detect::session_env().contains(name)
}

/// The environment process `pid` started with, when it can be read, as it
/// is for one's own processes on Linux. macOS keeps every other process's
/// environment private (macOS 26 gives none, even for one's own child), so
/// there it is `None`.
#[cfg(unix)]
pub fn environ(pid: u32) -> Option<Environment> {
    use std::os::unix::ffi::OsStringExt;
    let blob = (pid > 0).then(|| platform::environ(pid)).flatten()?;
    let vars: Environment = blob
        .split(|&b| b == 0)
        .filter_map(|entry| {
            let eq = entry.iter().position(|&b| b == b'=').filter(|&i| i > 0)?;
            Some((
                OsString::from_vec(entry[..eq].to_vec()),
                OsString::from_vec(entry[eq + 1..].to_vec()),
            ))
        })
        .collect();
    (!vars.is_empty()).then_some(vars)
}

/// Windows keeps another process's environment out of reach.
#[cfg(not(unix))]
pub fn environ(_pid: u32) -> Option<Environment> {
    None
}

/// A process told apart from a later one that reuses its pid by when it
/// started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessStart {
    /// The process.
    pub pid: u32,
    started: u64,
}

/// `pid` and when it started, while it runs.
pub fn process_start(pid: u32) -> Option<ProcessStart> {
    let job = (pid > 0).then(|| platform::job(pid)).flatten()?;
    job.alive.then_some(ProcessStart {
        pid,
        started: job.started,
    })
}

/// Most parents [`ancestors`] climbs.
const ANCESTOR_LIMIT: usize = 64;

/// The processes above `pid`, nearest first, up to (not including) init.
pub fn ancestors(pid: u32) -> Vec<ForegroundProcess> {
    let mut chain = Vec::new();
    let mut next = platform::process(pid).map(|(_, parent)| parent);
    while let Some(pid) = next.filter(|&p| p > 1 && chain.len() < ANCESTOR_LIMIT) {
        let Some((process, parent)) = platform::process(pid) else {
            break;
        };
        chain.push(process);
        next = (parent != pid).then_some(parent);
    }
    chain
}

/// The process on the other end of the Unix socket `socket`, as the
/// kernel recorded it when it connected; `None` where that is not known.
#[cfg(unix)]
pub fn peer_pid(socket: &termada_support::local::Stream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    peer::pid(socket.as_raw_fd())
}

/// The PID at the other end of a local socket.
#[cfg(windows)]
pub fn peer_pid(socket: &termada_support::local::Stream) -> Option<u32> {
    termada_support::local::peer_pid(socket)
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
mod peer {
    pub(super) fn pid(fd: std::os::fd::RawFd) -> Option<u32> {
        let mut cred = libc::ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        };
        let mut len = libc::socklen_t::try_from(size_of::<libc::ucred>()).ok()?;
        // SAFETY: `cred` and `len` are live and sized for the kernel to
        // write; `fd` is borrowed for the call.
        let got = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&raw mut cred).cast(),
                &raw mut len,
            )
        };
        (got == 0)
            .then(|| u32::try_from(cred.pid).ok())
            .flatten()
            .filter(|&p| p > 0)
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod peer {
    pub(super) fn pid(fd: std::os::fd::RawFd) -> Option<u32> {
        let mut pid: libc::pid_t = 0;
        let mut len = libc::socklen_t::try_from(size_of::<libc::pid_t>()).ok()?;
        // SAFETY: `pid` and `len` are live and sized for the kernel to
        // write; `fd` is borrowed for the call.
        let got = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_LOCAL,
                libc::LOCAL_PEERPID,
                (&raw mut pid).cast(),
                &raw mut len,
            )
        };
        (got == 0)
            .then(|| u32::try_from(pid).ok())
            .flatten()
            .filter(|&p| p > 0)
    }
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
mod peer {
    pub(super) fn pid(_fd: std::os::fd::RawFd) -> Option<u32> {
        None
    }
}

/// The process group of `process` while that same process is alive on the
/// terminal of the pane whose program is `child_pid`. A job stopped with
/// Ctrl+Z, or running behind another program, still counts.
///
/// Adapted from Herdr's `src/platform/linux.rs` and `src/platform/macos.rs`
/// `live_pane_process_group` (Copyright Herdr contributors, Apache-2.0; see
/// NOTICE).
pub fn live_group(child_pid: u32, process: ProcessStart) -> Option<u32> {
    let job = platform::job(process.pid)?;
    let pane = platform::job(child_pid)?;
    (job.alive && job.started == process.started && job.terminal == pane.terminal && job.group > 0)
        .then_some(job.group)
}

/// The user `process` runs as, while that same process is alive on the
/// terminal of the pane whose program is `child_pid` and runs as this
/// process's user.
#[cfg(unix)]
pub fn live_own_user(child_pid: u32, process: ProcessStart) -> Option<u32> {
    let job = platform::job(process.pid)?;
    let pane = platform::job(child_pid)?;
    let user = platform::user(process.pid)?;
    (job.alive
        && job.started == process.started
        && job.terminal == pane.terminal
        && user == termada_support::process::own_user())
    .then_some(user)
}

/// Windows has no user IDs to match, so no process counts.
#[cfg(windows)]
pub fn live_own_user(_child_pid: u32, _process: ProcessStart) -> Option<u32> {
    None
}

/// The process group in front on the terminal of the pane whose program
/// is `child_pid`, as job control reports it; `None` when it has no
/// terminal or has ended.
pub fn foreground_group(child_pid: u32) -> Option<u32> {
    let job = platform::job(child_pid)?;
    (job.alive && job.front > 0).then_some(job.front)
}

/// What job control knows about one process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Job {
    /// Neither a zombie nor dead.
    alive: bool,
    /// Its process group.
    group: u32,
    /// The process group in front on its terminal.
    front: u32,
    /// Its terminal session on Linux, its terminal device on macOS.
    terminal: u64,
    /// When it started, in the platform's own unit.
    started: u64,
}

#[cfg(target_os = "linux")]
#[path = "process/linux.rs"]
mod platform;

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
#[path = "process/macos.rs"]
mod platform;

#[cfg(windows)]
#[allow(unsafe_code)]
#[path = "process/windows.rs"]
mod platform;

#[cfg(all(test, target_os = "linux"))]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    use super::{descendants, listening};

    #[test]
    fn listening_finds_this_process() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let found = listening(&[std::process::id()]);
        assert!(found.iter().any(|l| l.port == port), "{found:?}");
    }

    #[test]
    fn listening_finds_a_grandchild_server() {
        // A server the shell started in the background, as an agent's
        // shell tool does: another process group, one level down.
        let server = "import socket, sys, time\n\
                      s = socket.socket(); s.bind(('127.0.0.1', 0)); s.listen()\n\
                      print(s.getsockname()[1], flush=True); time.sleep(30)";
        let mut child = Command::new("sh")
            .args(["-c", "python3 -c \"$0\" & wait", server])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let port: u16 = line.trim().parse().unwrap();
        let tree = descendants(child.id());
        assert_eq!(tree.first(), Some(&child.id()));
        let found = listening(&tree);
        for pid in tree.iter().rev() {
            let _ = Command::new("kill").arg(pid.to_string()).status();
        }
        let _ = child.wait();
        let hit = found.iter().find(|l| l.port == port);
        assert!(hit.is_some_and(|l| l.program == "python3"), "{found:?}");
    }
}
