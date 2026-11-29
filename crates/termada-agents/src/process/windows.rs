//! Reading processes on Windows.
//!
//! Windows has no process groups or foreground job on a console, so they are
//! worked out from the process tree: a pane's program is its own group, each
//! program it started is another with everything under it, and the newest
//! of those is in front.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::PathBuf;

use termada_support::process::{table_port, tcp_table};
use windows_sys::Wdk::System::Threading::{
    NtQueryInformationProcess, ProcessCommandLineInformation,
};
use windows_sys::Win32::Foundation::{
    FILETIME, INVALID_HANDLE_VALUE, LocalFree, STILL_ACTIVE, UNICODE_STRING,
};
use windows_sys::Win32::NetworkManagement::IpHelper::TCP_TABLE_OWNER_PID_LISTENER;
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Shell::CommandLineToArgvW;

use super::{ForegroundProcess, Job, Listener};

/// Most processes a walk of one tree visits.
const TREE_LIMIT: usize = 4096;
/// The process that holds a pane's console, above the pane's program.
const KEEPER: &str = "termada";
/// Milliseconds from the start of 1601, Windows' clock, to the Unix epoch.
const EPOCH_GAP_MS: i64 = 11_644_473_600_000;
/// The most a command line can be, with its header, in bytes.
const COMMAND_LINE_BYTES: usize = 70_000;

struct Entry {
    parent: u32,
    name: String,
}

fn snapshot() -> HashMap<u32, Entry> {
    let mut found = HashMap::new();
    // SAFETY: taking a snapshot has no memory effects.
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if raw == INVALID_HANDLE_VALUE {
        return found;
    }
    // SAFETY: the handle is new and owned here alone.
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    // SAFETY: an all-zero entry is valid; its size is set next.
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = u32::try_from(size_of::<PROCESSENTRY32W>()).unwrap_or(u32::MAX);
    // SAFETY: the snapshot is open and `entry` states its size.
    let mut more = unsafe { Process32FirstW(handle.as_raw_handle(), &raw mut entry) } != 0;
    while more {
        let end = entry
            .szExeFile
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.szExeFile.len());
        let file = String::from_utf16_lossy(&entry.szExeFile[..end]);
        found.insert(
            entry.th32ProcessID,
            Entry {
                parent: entry.th32ParentProcessID,
                name: short_name(&file),
            },
        );
        // SAFETY: as above.
        more = unsafe { Process32NextW(handle.as_raw_handle(), &raw mut entry) } != 0;
    }
    found
}

/// A program's file name without `.exe`, as other systems name it.
fn short_name(file: &str) -> String {
    let len = file.len();
    match file.get(len.saturating_sub(4)..) {
        Some(end) if end.eq_ignore_ascii_case(".exe") => file[..len - 4].to_owned(),
        _ => file.to_owned(),
    }
}

fn children(all: &HashMap<u32, Entry>) -> HashMap<u32, Vec<u32>> {
    let mut map: HashMap<u32, Vec<u32>> = HashMap::new();
    for (&pid, entry) in all {
        if pid != entry.parent {
            map.entry(entry.parent).or_default().push(pid);
        }
    }
    map
}

fn walk(root: u32, under: &HashMap<u32, Vec<u32>>) -> Vec<u32> {
    let mut seen = HashSet::from([root]);
    let mut order = vec![root];
    let mut queue = VecDeque::from([root]);
    while let Some(pid) = queue.pop_front() {
        for &child in under.get(&pid).into_iter().flatten() {
            if order.len() < TREE_LIMIT && seen.insert(child) {
                order.push(child);
                queue.push_back(child);
            }
        }
    }
    order
}

fn open(pid: u32) -> Option<OwnedHandle> {
    // SAFETY: opening a process by ID has no memory effects.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    // SAFETY: a non-null handle is new and owned here alone.
    (!raw.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(raw) })
}

/// When the process started, in 100 ns units since 1601, and whether it
/// still runs.
fn started(pid: u32) -> Option<(u64, bool)> {
    let process = open(pid)?;
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut ended, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: the handle is open and all four times are written.
    let read = unsafe {
        GetProcessTimes(
            process.as_raw_handle(),
            &raw mut created,
            &raw mut ended,
            &raw mut kernel,
            &raw mut user,
        )
    };
    if read == 0 {
        return None;
    }
    let mut code = 0u32;
    // SAFETY: the handle is open and `code` is written.
    let known = unsafe { GetExitCodeProcess(process.as_raw_handle(), &raw mut code) } != 0;
    let time = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    Some((time, known && code == STILL_ACTIVE.cast_unsigned()))
}

/// The command line of `pid`, split as Windows programs split it, with
/// forward slashes so its paths read as on other systems.
fn argv(pid: u32) -> Option<Vec<String>> {
    let process = open(pid)?;
    // Eight-aligned for the structure at its start.
    let mut buffer = vec![0u64; COMMAND_LINE_BYTES / 8];
    let mut written = 0u32;
    // SAFETY: the buffer is live and its size is given.
    let status = unsafe {
        NtQueryInformationProcess(
            process.as_raw_handle(),
            ProcessCommandLineInformation,
            buffer.as_mut_ptr().cast(),
            u32::try_from(COMMAND_LINE_BYTES).ok()?,
            &raw mut written,
        )
    };
    if status < 0 {
        return None;
    }
    // SAFETY: on success the buffer starts with this structure, whose text
    // lies inside the buffer.
    let text = unsafe {
        let line = &*buffer.as_ptr().cast::<UNICODE_STRING>();
        if line.Buffer.is_null() {
            return None;
        }
        std::slice::from_raw_parts(line.Buffer, usize::from(line.Length) / 2).to_vec()
    };
    let mut line: Vec<u16> = text;
    line.push(0);
    let mut count = 0i32;
    // SAFETY: `line` ends in NUL and `count` is written.
    let list = unsafe { CommandLineToArgvW(line.as_ptr(), &raw mut count) };
    if list.is_null() {
        return None;
    }
    let count = usize::try_from(count).unwrap_or(0);
    // SAFETY: the list holds `count` NUL-terminated strings until freed below.
    let args = unsafe {
        std::slice::from_raw_parts(list, count)
            .iter()
            .map(|&arg| {
                let len = (0..).take_while(|&i| *arg.add(i) != 0).count();
                String::from_utf16_lossy(std::slice::from_raw_parts(arg, len)).replace('\\', "/")
            })
            .collect()
    };
    // SAFETY: the list came from the call above and is not used again.
    unsafe { LocalFree(list.cast()) };
    Some(args)
}

fn described(pid: u32, entry: &Entry) -> ForegroundProcess {
    ForegroundProcess {
        pid,
        name: entry.name.clone(),
        argv0: None,
        argv: argv(pid),
    }
}

pub(super) fn members(child_pid: u32, pgid: u32) -> Vec<ForegroundProcess> {
    let all = snapshot();
    // The pane's program alone is its group; what it started is not in it.
    let pids = if pgid == child_pid {
        vec![pgid]
    } else {
        walk(pgid, &children(&all))
    };
    pids.into_iter()
        .filter_map(|pid| Some(described(pid, all.get(&pid)?)))
        .collect()
}

pub(super) fn process(pid: u32) -> Option<(ForegroundProcess, u32)> {
    let all = snapshot();
    let entry = all.get(&pid)?;
    Some((described(pid, entry), entry.parent))
}

pub(super) fn leader_name(pgid: u32) -> Option<String> {
    snapshot().remove(&pgid).map(|entry| entry.name)
}

/// Windows does not let one process read another's folder.
pub(super) fn cwd(_pid: u32) -> Option<PathBuf> {
    None
}

pub(super) fn descendants(root: u32) -> Vec<u32> {
    walk(root, &children(&snapshot()))
}

pub(super) fn listening(pids: &[u32]) -> Vec<Listener> {
    /// Table rows, in 32-bit fields.
    const V4_ROW: usize = 6;
    const V6_ROW: usize = 14;
    let wanted: HashSet<u32> = pids.iter().copied().collect();
    if wanted.is_empty() {
        return Vec::new();
    }
    let all = snapshot();
    let listener = |address: IpAddr, port: u32, pid: u32| {
        wanted.contains(&pid).then(|| Listener {
            port: table_port(port),
            address,
            pid,
            program: all.get(&pid).map_or_else(String::new, |e| e.name.clone()),
        })
    };
    let rows = |family: u16, size: usize| {
        let table = tcp_table(family, TCP_TABLE_OWNER_PID_LISTENER).unwrap_or_default();
        let count = table.first().copied().unwrap_or(0) as usize;
        table
            .get(1..)
            .unwrap_or_default()
            .chunks_exact(size)
            .take(count)
            .map(<[u32]>::to_vec)
            .collect::<Vec<_>>()
    };
    let v4 = rows(AF_INET, V4_ROW).into_iter().filter_map(|row| {
        let address = Ipv4Addr::from(row[1].to_ne_bytes());
        listener(IpAddr::V4(address), row[2], row[5])
    });
    let v6 = rows(AF_INET6, V6_ROW).into_iter().filter_map(|row| {
        let mut octets = [0u8; 16];
        for (slot, word) in octets.chunks_exact_mut(4).zip(&row[..4]) {
            slot.copy_from_slice(&word.to_ne_bytes());
        }
        listener(IpAddr::V6(Ipv6Addr::from(octets)), row[5], row[13])
    });
    v4.chain(v6).collect()
}

/// The pane's program above `pid`: the process whose parent is a keeper.
fn pane_program(pid: u32, all: &HashMap<u32, Entry>) -> Option<u32> {
    let mut at = pid;
    for _ in 0..TREE_LIMIT {
        let entry = all.get(&at)?;
        if all.get(&entry.parent).is_some_and(|p| p.name == KEEPER) {
            return Some(at);
        }
        at = entry.parent;
    }
    None
}

/// The program `root` started most recently, or `root` with none running.
fn newest_child(root: u32, under: &HashMap<u32, Vec<u32>>) -> u32 {
    under
        .get(&root)
        .into_iter()
        .flatten()
        .filter_map(|&pid| Some((started(pid)?.0, pid)))
        .max()
        .map_or(root, |(_, pid)| pid)
}

pub(super) fn job(pid: u32) -> Option<Job> {
    let (when, alive) = started(pid)?;
    let all = snapshot();
    let root = pane_program(pid, &all).unwrap_or(pid);
    // The ancestor directly under the pane's program.
    let mut group = pid;
    while group != root {
        match all.get(&group) {
            Some(entry) if entry.parent != root => group = entry.parent,
            _ => break,
        }
    }
    Some(Job {
        alive,
        group,
        front: newest_child(root, &children(&all)),
        terminal: u64::from(root),
        started: when,
    })
}

pub(super) fn epoch_ms(started: u64) -> Option<i64> {
    i64::try_from(started / 10_000)
        .ok()
        .map(|ms| ms - EPOCH_GAP_MS)
}
