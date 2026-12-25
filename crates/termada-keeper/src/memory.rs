//! Keeps the daemon out of swap on Linux, and the panes it starts as they
//! were.
//!
//! Every key goes through the daemon. When agents fill the memory, the
//! kernel moves what the daemon has not used lately to swap, and typing
//! waits while it is read back. systemd gives the daemon a scope of its own
//! to divide: `daemon`, which never swaps, and `panes`, without that limit.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const DAEMON: &str = "daemon";
const PANES: &str = "panes";

/// Moves this process, the daemon, to a group that never swaps. Returns
/// whether it did: not where the last logout would end the user's systemd,
/// and the panes with it.
pub fn stay_in_memory() -> io::Result<bool> {
    let uid = said("id", &["-u"])?;
    let manager = format!("/user@{uid}.service/");
    if !group()?.to_string_lossy().contains(&manager)
        && said("loginctl", &["show-user", &uid, "-p", "Linger", "--value"])? != "yes"
    {
        return Ok(false);
    }
    let pid = std::process::id().to_string();
    let scope = format!("termada-{pid}.scope");
    // The panes share a group, so what ends one group must not pick it:
    // systemd-oomd often watches app.slice, the default, and one pane out of
    // memory would stop a scope without OOMPolicy.
    #[rustfmt::skip]
    said("busctl", &[
        "--user", "call", "org.freedesktop.systemd1", "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager", "StartTransientUnit", "ssa(sv)a(sa(sv))",
        &scope, "fail", "4",
        "PIDs", "au", "1", &pid,
        "Delegate", "b", "true",
        "OOMPolicy", "s", "continue",
        "Slice", "s", "session.slice",
        "0",
    ])?;
    let deadline = Instant::now() + Duration::from_secs(2);
    let root = loop {
        let group = group()?;
        if group.ends_with(&scope) {
            break group;
        }
        if Instant::now() >= deadline {
            return Err(io::Error::other(format!("systemd did not start {scope}")));
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    std::fs::create_dir(root.join(PANES))?;
    std::fs::create_dir(root.join(DAEMON))?;
    // A group with processes of its own cannot limit the groups in it.
    std::fs::write(root.join(DAEMON).join("cgroup.procs"), &pid)?;
    std::fs::write(root.join("cgroup.subtree_control"), "+memory")?;
    std::fs::write(root.join(DAEMON).join("memory.swap.max"), "0")?;
    Ok(true)
}

/// Moves this process, a keeper, out of the daemon's group before it starts
/// the pane's program, so an idle agent can still be swapped out.
pub(crate) fn leave_daemon() -> io::Result<()> {
    let group = group()?;
    match group.parent() {
        Some(scope) if group.ends_with(DAEMON) && scope.join(PANES).is_dir() => std::fs::write(
            scope.join(PANES).join("cgroup.procs"),
            std::process::id().to_string(),
        ),
        _ => Ok(()),
    }
}

/// This process's control group.
fn group() -> io::Result<PathBuf> {
    let groups = std::fs::read_to_string("/proc/self/cgroup")?;
    let path = groups
        .lines()
        .find_map(|line| line.strip_prefix("0::/"))
        .ok_or_else(|| io::Error::other("this system has no unified control groups"))?;
    Ok(Path::new("/sys/fs/cgroup").join(path))
}

/// What `program` prints, trimmed.
fn said(program: &str, args: &[&str]) -> io::Result<String> {
    let out = Command::new(program).args(args).output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!(
            "{program}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}
