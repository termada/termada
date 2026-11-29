//! Reading processes on Linux, from `/proc`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use super::{ForegroundProcess, Listener};

/// Open files read per process when looking for its sockets.
const FD_LIMIT: usize = 4_096;
/// The kernel's TCP state number for a listening socket.
const LISTEN: &str = "0A";

/// Most candidate processes visited per lookup.
const TREE_SCAN_LIMIT: usize = 512;
/// `/proc/<pid>/task` entries one root's walk may read.
const TASK_ENTRY_LIMIT: usize = 2_048;
/// `/proc/<pid>/task/<tid>/children` bytes one root's walk may read.
const CHILD_BYTE_LIMIT: usize = 128 * 1024;
/// Child pids one root's walk may queue.
const CHILD_PID_LIMIT: usize = 2_048;

/// Per-root work budget, so a huge subtree under one root cannot starve
/// the other.
struct Budget {
    task_entries: usize,
    child_bytes: usize,
    child_pids: usize,
}

impl Budget {
    fn new() -> Self {
        Self {
            task_entries: TASK_ENTRY_LIMIT,
            child_bytes: CHILD_BYTE_LIMIT,
            child_pids: CHILD_PID_LIMIT,
        }
    }
}

pub(super) fn members(child_pid: u32, pgid: u32) -> Vec<ForegroundProcess> {
    // The group leader's subtree and the pane program's subtree advance in
    // turns, so a large accumulation under one cannot hide the other.
    tree_pids([pgid, child_pid])
        .into_iter()
        .filter_map(|pid| {
            let stat = stat(pid)?;
            (stat.group == pgid).then(|| describe(pid, stat))
        })
        .collect()
}

pub(super) fn process(pid: u32) -> Option<(ForegroundProcess, u32)> {
    let stat = stat(pid)?;
    let parent = stat.parent;
    Some((describe(pid, stat), parent))
}

fn describe(pid: u32, stat: Stat) -> ForegroundProcess {
    ForegroundProcess {
        pid,
        // Reading cmdline of a process in uninterruptible sleep or
        // exiting can block; use the short name alone then.
        argv: (!matches!(stat.state, 'D' | 'Z' | 'X' | 'x'))
            .then(|| argv(pid))
            .flatten(),
        name: stat.name,
        argv0: None,
    }
}

pub(super) fn leader_name(pgid: u32) -> Option<String> {
    let stat = stat(pgid)?;
    (stat.group == pgid).then_some(stat.name)
}

pub(super) fn cwd(pid: u32) -> Option<std::path::PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

pub(super) fn environ(pid: u32) -> Option<Vec<u8>> {
    std::fs::read(format!("/proc/{pid}/environ")).ok()
}

pub(super) fn descendants(root: u32) -> Vec<u32> {
    tree_pids([root, root])
}

pub(super) fn listening(pids: &[u32]) -> Vec<Listener> {
    let owners = socket_owners(pids);
    if owners.is_empty() {
        return Vec::new();
    }
    [("/proc/net/tcp", false), ("/proc/net/tcp6", true)]
        .into_iter()
        .flat_map(|(file, v6)| {
            let table = std::fs::read_to_string(file).unwrap_or_default();
            table
                .lines()
                .filter_map(|line| net_line(line, v6))
                .filter_map(|(address, port, inode)| {
                    let pid = *owners.get(&inode)?;
                    Some(Listener {
                        port,
                        address,
                        pid,
                        program: stat(pid).map(|s| s.name).unwrap_or_default(),
                    })
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The socket inodes processes `pids` hold open, each with its first
/// holder.
fn socket_owners(pids: &[u32]) -> HashMap<u64, u32> {
    let mut owners = HashMap::new();
    for &pid in pids {
        let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
            continue;
        };
        for fd in fds.flatten().take(FD_LIMIT) {
            let inode = std::fs::read_link(fd.path()).ok().and_then(|target| {
                target
                    .to_str()?
                    .strip_prefix("socket:[")?
                    .strip_suffix(']')?
                    .parse()
                    .ok()
            });
            if let Some(inode) = inode {
                owners.entry(inode).or_insert(pid);
            }
        }
    }
    owners
}

/// A listening socket's address, port, and inode from one line of
/// `/proc/net/tcp` (`v6` false) or `/proc/net/tcp6`.
pub(super) fn net_line(line: &str, v6: bool) -> Option<(IpAddr, u16, u64)> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    if fields.get(3) != Some(&LISTEN) {
        return None;
    }
    let (address, port) = fields.get(1)?.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    let inode = fields.get(9)?.parse().ok()?;
    // The kernel prints each 32-bit word of the address in host
    // order, little-endian on the machines Termada supports.
    let words = |hex: &str| -> Option<Vec<u8>> {
        (0..hex.len() / 8)
            .map(|i| u32::from_str_radix(hex.get(i * 8..i * 8 + 8)?, 16).ok())
            .collect::<Option<Vec<u32>>>()
            .map(|w| w.into_iter().flat_map(u32::to_le_bytes).collect())
    };
    let bytes = words(address)?;
    let address = if v6 {
        let octets: [u8; 16] = bytes.try_into().ok()?;
        IpAddr::V6(Ipv6Addr::from(octets)).to_canonical()
    } else {
        let octets: [u8; 4] = bytes.try_into().ok()?;
        IpAddr::V4(Ipv4Addr::from(octets))
    };
    Some((address, port, inode))
}

fn tree_pids(roots: [u32; 2]) -> Vec<u32> {
    struct Frontier {
        pending: VecDeque<u32>,
        budget: Budget,
    }
    let mut visited = HashSet::new();
    let mut frontiers: Vec<Frontier> = roots
        .into_iter()
        .filter(|r| *r > 0 && visited.insert(*r))
        .map(|r| Frontier {
            pending: VecDeque::from([r]),
            budget: Budget::new(),
        })
        .collect();
    let mut pids = Vec::new();
    loop {
        let mut progressed = false;
        for f in &mut frontiers {
            if pids.len() >= TREE_SCAN_LIMIT {
                return pids;
            }
            let Some(pid) = f.pending.pop_front() else {
                continue;
            };
            progressed = true;
            pids.push(pid);
            for tid in task_ids(pid, &mut f.budget) {
                for child in task_children(pid, tid, &mut f.budget) {
                    if child > 0 && visited.insert(child) {
                        f.pending.push_back(child);
                    }
                }
            }
        }
        if !progressed {
            return pids;
        }
    }
}

fn task_ids(pid: u32, budget: &mut Budget) -> Vec<u32> {
    let Ok(entries) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for entry in entries.flatten() {
        if budget.task_entries == 0 {
            break;
        }
        budget.task_entries -= 1;
        if let Some(tid) = entry.file_name().to_str().and_then(|n| n.parse().ok()) {
            ids.push(tid);
        }
    }
    ids
}

/// Reads a whitespace-separated pid list, charging the budget for every
/// byte and pid. A token cut off by the byte budget is dropped.
fn task_children(pid: u32, tid: u32, budget: &mut Budget) -> Vec<u32> {
    let Ok(mut file) = std::fs::File::open(format!("/proc/{pid}/task/{tid}/children")) else {
        return Vec::new();
    };
    let mut pids = Vec::new();
    let mut token = String::new();
    let mut buffer = [0u8; 4096];
    while budget.child_bytes > 0 && budget.child_pids > 0 {
        let want = budget.child_bytes.min(buffer.len());
        let n = match file.read(&mut buffer[..want]) {
            Ok(0) => {
                push_pid(&mut pids, &mut token, budget);
                return pids;
            }
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return pids,
        };
        budget.child_bytes -= n;
        for &b in &buffer[..n] {
            if b.is_ascii_digit() {
                token.push(char::from(b));
            } else {
                push_pid(&mut pids, &mut token, budget);
            }
        }
    }
    pids
}

fn push_pid(pids: &mut Vec<u32>, token: &mut String, budget: &mut Budget) {
    if !token.is_empty()
        && budget.child_pids > 0
        && let Ok(pid) = token.parse()
    {
        budget.child_pids -= 1;
        pids.push(pid);
    }
    token.clear();
}

/// What `/proc/<pid>/stat` says about a process.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Stat {
    /// The short name (`comm`).
    pub(super) name: String,
    /// The state letter.
    pub(super) state: char,
    /// The parent's pid.
    pub(super) parent: u32,
    /// The process group.
    pub(super) group: u32,
}

fn stat(pid: u32) -> Option<Stat> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_stat(&stat)
}

/// `pid (comm) state ppid pgrp ...`; comm may hold spaces and parens.
pub(super) fn parse_stat(stat: &str) -> Option<Stat> {
    let close = stat.rfind(')')?;
    let name = stat.get(stat.find('(')? + 1..close)?.to_owned();
    let mut fields = stat.get(close + 2..)?.split_whitespace();
    let state = fields.next()?.chars().next()?;
    let parent = fields.next()?.parse().ok()?;
    let group: i64 = fields.next()?.parse().ok()?;
    Some(Stat {
        name,
        state,
        parent,
        group: u32::try_from(group).ok()?,
    })
}

/// The user process `pid` runs as: the owner of its `/proc` folder.
pub(super) fn user(pid: u32) -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(format!("/proc/{pid}"))
        .ok()
        .map(|m| m.uid())
}

pub(super) fn job(pid: u32) -> Option<super::Job> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_job(&stat)
}

/// After `(comm)`: state, ppid, pgrp, session, tty_nr, tpgid, ...,
/// starttime (the 20th), in clock ticks since boot.
pub(super) fn parse_job(stat: &str) -> Option<super::Job> {
    let fields: Vec<&str> = stat
        .get(stat.rfind(')')? + 2..)?
        .split_whitespace()
        .collect();
    let state = fields.first()?.chars().next()?;
    Some(super::Job {
        alive: !matches!(state, 'Z' | 'X'),
        group: fields.get(2)?.parse().ok()?,
        // -1 without a terminal.
        front: fields.get(5)?.parse().unwrap_or(0),
        terminal: fields.get(3)?.parse().ok()?,
        started: fields.get(19)?.parse().ok()?,
    })
}

/// A start in clock ticks since boot, as Unix milliseconds: the boot
/// time from `/proc/stat` plus the ticks.
pub(super) fn epoch_ms(ticks: u64) -> Option<i64> {
    let stat = std::fs::read_to_string("/proc/stat").ok()?;
    let boot: i64 = stat
        .lines()
        .find_map(|l| l.strip_prefix("btime "))?
        .trim()
        .parse()
        .ok()?;
    // Linux reports times to user space in USER_HZ, 100 a second on
    // every architecture.
    let ms = i64::try_from(ticks.saturating_mul(10)).ok()?;
    Some(boot.saturating_mul(1000).saturating_add(ms))
}

fn argv(pid: u32) -> Option<Vec<String>> {
    let bytes = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let parts: Vec<String> = bytes
        .split(|&b| b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).into_owned())
        .collect();
    (!parts.is_empty()).then_some(parts)
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    use super::{Stat, net_line, parse_stat};

    #[test]
    fn net_line_parses_v4_and_v6() {
        let v4 = "   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 \
                  00000000  1000        0 12345 1 0000000000000000 100 0 0 10 0";
        assert_eq!(
            net_line(v4, false),
            Some((IpAddr::V4(Ipv4Addr::LOCALHOST), 8080, 12345))
        );
        let v6 = "   1: 00000000000000000000000000000000:1435 \
                  00000000000000000000000000000000:0000 0A 00000000:00000000 \
                  00:00000000 00000000  1000        0 777 1 0000000000000000 100 0 0 10 0";
        assert_eq!(
            net_line(v6, true),
            Some((IpAddr::V6(Ipv6Addr::UNSPECIFIED), 5173, 777))
        );
        let loopback6 = "   2: 00000000000000000000000001000000:1435 \
                  00000000000000000000000000000000:0000 0A 00000000:00000000 \
                  00:00000000 00000000  1000        0 778 1 0000000000000000 100 0 0 10 0";
        assert_eq!(
            net_line(loopback6, true),
            Some((IpAddr::V6(Ipv6Addr::LOCALHOST), 5173, 778))
        );
        let established = v4.replace(" 0A ", " 01 ");
        assert_eq!(net_line(&established, false), None);
        assert_eq!(
            net_line("  sl  local_address rem_address   st", false),
            None
        );
    }

    #[test]
    fn stat_with_spaces_and_parens_in_comm() {
        assert_eq!(
            parse_stat("42 (my (odd) prog) S 1 77 77 34816 77 4194560"),
            Some(Stat {
                name: "my (odd) prog".into(),
                state: 'S',
                parent: 1,
                group: 77,
            })
        );
    }
}
