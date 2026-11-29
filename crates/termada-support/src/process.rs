//! Facts about this machine's processes, and ending them, on every system.

use std::io;
use std::process::Command;

/// How firmly to end a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// As closing its terminal would.
    Hangup,
    /// A request it may handle.
    Ask,
    /// At once, with no say in it.
    Force,
}

/// The steps that end a program, gentlest first.
#[cfg(unix)]
pub const ENDINGS: &[Ending] = &[Ending::Hangup, Ending::Ask, Ending::Force];
/// Windows can only end another process outright.
#[cfg(windows)]
pub const ENDINGS: &[Ending] = &[Ending::Force];

/// The user this process runs as.
#[cfg(unix)]
pub fn own_user() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// Ends the process `pid` the way `how` says.
#[cfg(unix)]
pub fn end(pid: u32, how: Ending) -> io::Result<()> {
    use rustix::process::{Pid, kill_process};
    let target = i32::try_from(pid)
        .ok()
        .and_then(Pid::from_raw)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, format!("no process {pid}")))?;
    kill_process(target, signal(how)).map_err(io::Error::from)
}

#[cfg(unix)]
fn signal(how: Ending) -> rustix::process::Signal {
    use rustix::process::Signal;
    match how {
        Ending::Hangup => Signal::HUP,
        Ending::Ask => Signal::TERM,
        Ending::Force => Signal::KILL,
    }
}

/// Ends the process group led by `pid`, as [`detach`] starts one, the way
/// `how` says: the process and every program it started.
#[cfg(unix)]
pub fn end_group(pid: u32, how: Ending) -> io::Result<()> {
    use rustix::process::{Pid, kill_process_group};
    let target = i32::try_from(pid)
        .ok()
        .and_then(Pid::from_raw)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, format!("no process {pid}")))?;
    kill_process_group(target, signal(how)).map_err(io::Error::from)
}

/// Ends the process `pid` and every program it started, which taskkill
/// finds while `pid` still runs; `pid` alone when taskkill cannot.
#[cfg(windows)]
pub fn end_group(pid: u32, how: Ending) -> io::Result<()> {
    let tree = std::process::Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    match tree {
        Ok(status) if status.success() => Ok(()),
        _ => end(pid, how),
    }
}

/// Ends the process `pid`. Windows has only the forced way.
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn end(pid: u32, _how: Ending) -> io::Result<()> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    // SAFETY: opening a process by ID has no memory effects.
    let process = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
    if process.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `process` is open, and is closed once below.
    let ended = unsafe { TerminateProcess(process, 1) };
    let failure = (ended == 0).then(io::Error::last_os_error);
    // SAFETY: as above.
    unsafe { CloseHandle(process) };
    failure.map_or(Ok(()), Err)
}

/// Stops child processes inheriting this process's standard handles unless
/// they ask for them. Windows hands a child every inheritable handle, so a
/// daemon started by a piped command would hold the pipe open and its reader
/// would never finish.
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn keep_standard_handles() {
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: both calls take any handle value and fail on an invalid one.
        unsafe { SetHandleInformation(GetStdHandle(which), HANDLE_FLAG_INHERIT, 0) };
    }
}

/// Makes `command` run apart from this process's group, so a signal or
/// console event for this one does not reach it.
pub fn detach(command: &mut Command) -> &mut Command {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0)
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP)
    }
}

/// Runs `command` in this process's place. Returns only why it could not
/// start.
#[cfg(unix)]
pub fn replace(command: &mut Command) -> io::Error {
    use std::os::unix::process::CommandExt;
    command.exec()
}

/// Windows has no `exec`, so this waits for `command` and passes on its
/// exit code.
#[cfg(windows)]
pub fn replace(command: &mut Command) -> io::Error {
    match command.status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(e) => e,
    }
}

/// A command running `script` through `shell` with `flag`.
#[cfg(unix)]
pub fn shell_command(shell: &str, flag: &str, script: &str) -> Command {
    let mut command = Command::new(shell);
    command.arg(flag).arg(script);
    command
}

/// A command running `script` through `cmd.exe`, whatever the shell.
#[cfg(windows)]
pub fn shell_command(_shell: &str, _flag: &str, script: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let mut command = Command::new("cmd");
    // `cmd.exe` has its own quoting rules.
    command.arg("/C").raw_arg(script);
    command
}

/// The system, its version where it has a simple one, and the processor.
#[cfg(unix)]
pub fn platform() -> String {
    let uname = rustix::system::uname();
    format!(
        "{} {} {}",
        uname.sysname().to_string_lossy(),
        uname.release().to_string_lossy(),
        uname.machine().to_string_lossy()
    )
}

#[cfg(windows)]
pub fn platform() -> String {
    format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
}

/// Keeps `command` from opening a console window of its own, which a
/// program started by the windowless daemon would on Windows.
pub fn without_window(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    command
}

/// Makes `command` outlive this terminal. On Unix the service calls `setsid`
/// itself.
pub fn as_service(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS};
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    command
}

/// This machine's name, as the system holds it.
#[cfg(unix)]
pub fn node_name() -> Option<String> {
    rustix::system::uname()
        .nodename()
        .to_str()
        .ok()
        .map(str::to_owned)
}

#[cfg(windows)]
pub fn node_name() -> Option<String> {
    std::env::var("COMPUTERNAME").ok()
}

/// This boot's identity.
#[cfg(target_os = "linux")]
pub fn boot_id() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// This boot's identity: the boot time.
#[cfg(target_os = "macos")]
pub fn boot_id() -> Option<String> {
    let out = Command::new("/usr/sbin/sysctl")
        .args(["-n", "kern.boottime"])
        .output()
        .ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    // `{ sec = 1700000000, usec = 123456 } Mon Nov 14 ...`: the braces hold it.
    text.split('}')
        .next()
        .map(|s| s.trim_start_matches('{').trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// This boot's identity: the boot time the kernel recorded.
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn boot_id() -> Option<String> {
    use windows_sys::Wdk::System::SystemInformation::{
        NtQuerySystemInformation, SystemTimeOfDayInformation,
    };
    use windows_sys::Win32::System::WindowsProgramming::SYSTEM_TIMEOFDAY_INFORMATION;
    let mut info = SYSTEM_TIMEOFDAY_INFORMATION::default();
    let size = u32::try_from(size_of::<SYSTEM_TIMEOFDAY_INFORMATION>()).ok()?;
    // SAFETY: `info` is live and `size` is its size.
    let status = unsafe {
        NtQuerySystemInformation(
            SystemTimeOfDayInformation,
            (&raw mut info).cast(),
            size,
            std::ptr::null_mut(),
        )
    };
    if status < 0 {
        return None;
    }
    // The structure's first eight bytes are the boot time.
    let boot = i64::from_le_bytes(info.Reserved1[..8].try_into().ok()?);
    (boot != 0).then(|| boot.to_string())
}

/// The system's table of TCP connections of the kind `class` for `family`,
/// as 32-bit fields: a row count, then the rows.
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn tcp_table(family: u16, class: i32) -> Option<Vec<u32>> {
    use windows_sys::Win32::NetworkManagement::IpHelper::GetExtendedTcpTable;
    let mut bytes = 0u32;
    // The table can grow between asking its size and reading it.
    for _ in 0..4 {
        let mut table = vec![0u32; (bytes as usize).div_ceil(4).max(1)];
        // SAFETY: `table` holds at least `bytes` bytes and is 4-aligned, as
        // the table's fields need.
        let status = unsafe {
            GetExtendedTcpTable(
                table.as_mut_ptr().cast(),
                &raw mut bytes,
                0,
                u32::from(family),
                class,
                0,
            )
        };
        if status == 0 {
            return Some(table);
        }
    }
    None
}

/// A port as [`tcp_table`] holds it: network byte order in the low bytes.
#[cfg(windows)]
pub fn table_port(field: u32) -> u16 {
    let [high, low, ..] = field.to_ne_bytes();
    u16::from_be_bytes([high, low])
}
