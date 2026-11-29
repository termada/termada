//! Reading processes on macOS.

use std::net::IpAddr;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::{ForegroundProcess, Listener};

const PROC_PGRP_ONLY: u32 = 2;
const PROC_PPID_ONLY: u32 = 6;
/// Most processes `descendants` visits.
const TREE_SCAN_LIMIT: usize = 512;
/// How long `lsof` may run.
const LSOF_LIMIT: Duration = Duration::from_secs(5);

pub(super) fn members(_child_pid: u32, pgid: u32) -> Vec<ForegroundProcess> {
    group_pids(pgid)
        .into_iter()
        .filter_map(|pid| {
            let info = bsdinfo(pid)?;
            if info.pbi_pgid != pgid {
                return None;
            }
            describe(pid, &info)
        })
        .collect()
}

pub(super) fn process(pid: u32) -> Option<(ForegroundProcess, u32)> {
    let info = bsdinfo(pid)?;
    Some((describe(pid, &info)?, info.pbi_ppid))
}

fn describe(pid: u32, info: &libc::proc_bsdinfo) -> Option<ForegroundProcess> {
    let buf = procargs2(pid);
    Some(ForegroundProcess {
        pid,
        name: comm(info)?,
        argv0: buf.as_deref().and_then(argv0_name),
        argv: buf.as_deref().and_then(argv),
    })
}

pub(super) fn leader_name(pgid: u32) -> Option<String> {
    let info = bsdinfo(pgid)?;
    (info.pbi_pgid == pgid).then(|| comm(&info)).flatten()
}

pub(super) fn cwd(pid: u32) -> Option<std::path::PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    // SAFETY: proc_vnodepathinfo is plain old data; zeroed is a valid value.
    let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    let size = libc::c_int::try_from(std::mem::size_of::<libc::proc_vnodepathinfo>()).ok()?;
    // SAFETY: `info` is `size` bytes and lives for the call.
    let got = unsafe {
        libc::proc_pidinfo(
            libc::c_int::try_from(pid).ok()?,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            (&raw mut info).cast(),
            size,
        )
    };
    if got != size {
        return None;
    }
    let path: Vec<u8> = info
        .pvi_cdir
        .vip_path
        .iter()
        .flatten()
        .take_while(|&&b| b != 0)
        .map(|&b| b as u8)
        .collect();
    (!path.is_empty()).then(|| std::ffi::OsString::from_vec(path).into())
}

pub(super) fn descendants(root: u32) -> Vec<u32> {
    let mut out = vec![root];
    let mut next = 0;
    while next < out.len() && out.len() < TREE_SCAN_LIMIT {
        let children = listed(PROC_PPID_ONLY, out[next]);
        out.extend(children.into_iter().filter(|c| *c != root));
        next += 1;
    }
    out.truncate(TREE_SCAN_LIMIT);
    out
}

/// Listening TCP sockets of `pids` from `lsof`'s field output: `p` the
/// pid, `c` the command, `n` the address and port.
pub(super) fn listening(pids: &[u32]) -> Vec<Listener> {
    if pids.is_empty() {
        return Vec::new();
    }
    let list: Vec<String> = pids.iter().map(u32::to_string).collect();
    let Some(out) = lsof(&list.join(",")) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    let (mut pid, mut program) = (0u32, String::new());
    for line in out.lines() {
        let (Some(tag), Some(rest)) = (line.get(..1), line.get(1..)) else {
            continue;
        };
        match tag {
            "p" => pid = rest.parse().unwrap_or(0),
            "c" => program = rest.to_owned(),
            "n" => {
                if let Some((host, port)) = rest.rsplit_once(':') {
                    let host = host.trim_start_matches('[').trim_end_matches(']');
                    let address = match host {
                        "*" => IpAddr::from([0u8, 0, 0, 0]),
                        _ => match host.parse() {
                            Ok(address) => address,
                            Err(_) => continue,
                        },
                    };
                    if let Ok(port) = port.parse() {
                        found.push(Listener {
                            port,
                            address,
                            pid,
                            program: program.clone(),
                        });
                    }
                }
            }
            _ => {}
        }
    }
    found
}

/// `lsof`'s field output for listening TCP sockets of the comma-joined
/// `pids`, killed after [`LSOF_LIMIT`].
fn lsof(pids: &str) -> Option<String> {
    let mut child = Command::new("lsof")
        .args([
            "-nP",
            "-a",
            "-iTCP",
            "-sTCP:LISTEN",
            "-p",
            pids,
            "-F",
            "pcn",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // Read while waiting, so a full pipe cannot stall lsof.
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = std::io::Read::read_to_string(&mut stdout, &mut text);
        text
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return reader.join().ok(),
            Ok(None) if start.elapsed() < LSOF_LIMIT => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

fn group_pids(pgid: u32) -> Vec<u32> {
    listed(PROC_PGRP_ONLY, pgid)
}

/// The pids `proc_listpids` gives for filter `kind` and its `arg`.
fn listed(kind: u32, arg: u32) -> Vec<u32> {
    let mut capacity = 16usize;
    for _ in 0..8 {
        let mut pids = vec![0 as libc::pid_t; capacity];
        let bytes = pids.len() * std::mem::size_of::<libc::pid_t>();
        let Ok(len) = libc::c_int::try_from(bytes) else {
            return Vec::new();
        };
        // SAFETY: the buffer is `bytes` long and owned for the call.
        let got = unsafe { libc::proc_listpids(kind, arg, pids.as_mut_ptr().cast(), len) };
        let Ok(got) = usize::try_from(got) else {
            return Vec::new();
        };
        if got == 0 {
            return Vec::new();
        }
        if got < bytes {
            return pids
                .into_iter()
                .take(got / std::mem::size_of::<libc::pid_t>())
                .filter_map(|p| u32::try_from(p).ok().filter(|p| *p > 0))
                .collect();
        }
        capacity = capacity.saturating_mul(2);
    }
    Vec::new()
}

pub(super) fn job(pid: u32) -> Option<super::Job> {
    let info = bsdinfo(pid)?;
    Some(super::Job {
        alive: info.pbi_status != libc::SZOMB,
        group: info.pbi_pgid,
        front: info.e_tpgid,
        terminal: u64::from(info.e_tdev),
        started: info
            .pbi_start_tvsec
            .saturating_mul(1_000_000)
            .saturating_add(info.pbi_start_tvusec),
    })
}

/// The user process `pid` runs as.
pub(super) fn user(pid: u32) -> Option<u32> {
    bsdinfo(pid).map(|info| info.pbi_uid)
}

/// A start in microseconds since the epoch, as milliseconds.
pub(super) fn epoch_ms(micros: u64) -> Option<i64> {
    i64::try_from(micros / 1000).ok()
}

fn bsdinfo(pid: u32) -> Option<libc::proc_bsdinfo> {
    // SAFETY: proc_bsdinfo is plain old data; zeroed is a valid value.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = libc::c_int::try_from(std::mem::size_of::<libc::proc_bsdinfo>()).ok()?;
    // SAFETY: `info` is `size` bytes and lives for the call.
    let got = unsafe {
        libc::proc_pidinfo(
            libc::c_int::try_from(pid).ok()?,
            libc::PROC_PIDTBSDINFO,
            0,
            (&raw mut info).cast(),
            size,
        )
    };
    (got == size).then_some(info)
}

fn comm(info: &libc::proc_bsdinfo) -> Option<String> {
    let bytes: Vec<u8> = info
        .pbi_comm
        .iter()
        .take_while(|&&b| b != 0)
        .map(|&b| b as u8)
        .collect();
    (!bytes.is_empty()).then(|| String::from_utf8_lossy(&bytes).into_owned())
}

/// `sysctl(KERN_PROCARGS2)`: argc, exec path, padding, argv, environment.
fn procargs2(pid: u32) -> Option<Vec<u8>> {
    let mut mib = [
        libc::CTL_KERN,
        libc::KERN_PROCARGS2,
        libc::c_int::try_from(pid).ok()?,
    ];
    let mut size: libc::size_t = 0;
    // SAFETY: a null buffer asks for the size only.
    let ret = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            std::ptr::null_mut(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if ret != 0 || size == 0 {
        return None;
    }
    let mut buf = vec![0u8; size];
    // SAFETY: `buf` is `size` bytes and lives for the call.
    let ret = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            buf.as_mut_ptr().cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if ret != 0 {
        return None;
    }
    buf.truncate(size);
    Some(buf)
}

/// `argc`, and the strings from `argv[0]` on: the arguments, then the
/// environment up to an empty string.
fn strings(buf: &[u8]) -> Option<(usize, std::slice::Split<'_, u8, impl FnMut(&u8) -> bool>)> {
    let argc = usize::try_from(i32::from_ne_bytes(buf.get(..4)?.try_into().ok()?)).ok()?;
    let rest = buf.get(4..)?;
    let exec_end = rest.iter().position(|&b| b == 0)?;
    let start = exec_end + rest[exec_end..].iter().take_while(|&&b| b == 0).count();
    Some((argc, rest.get(start..)?.split(|&b| b == 0)))
}

fn argv(buf: &[u8]) -> Option<Vec<String>> {
    let (argc, strings) = strings(buf)?;
    let parts: Vec<String> = strings
        .take(argc)
        .map(|p| String::from_utf8_lossy(p).into_owned())
        .collect();
    (parts.len() == argc && argc > 0).then_some(parts)
}

pub(super) fn environ(pid: u32) -> Option<Vec<u8>> {
    let buf = procargs2(pid)?;
    let (argc, strings) = strings(&buf)?;
    let vars: Vec<&[u8]> = strings.skip(argc).take_while(|v| !v.is_empty()).collect();
    Some(vars.join(&0))
}

/// `argv[0]`'s basename without a login shell's leading dash: it shows
/// runtime titles such as a Node program setting `process.title`.
fn argv0_name(buf: &[u8]) -> Option<String> {
    let first = argv(buf)?.into_iter().next()?;
    let base = first.rsplit('/').next()?.trim_start_matches('-');
    (!base.is_empty()).then(|| base.to_owned())
}
