//! A Windows pseudo console and the program running in it.

use std::ffi::{OsStr, c_void};
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::{HANDLE, STILL_ACTIVE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Console::{
    COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, InitializeProcThreadAttributeList,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute,
    WaitForSingleObject,
};

/// A pseudo console with its program started.
pub(super) struct Console {
    console: HPCON,
    closed: AtomicBool,
    process: OwnedHandle,
    pid: u32,
}

// SAFETY: a pseudo console handle may be used from any thread, and `closed`
// makes sure it is closed once.
unsafe impl Send for Console {}
// SAFETY: as above; resizing and closing are safe to call concurrently.
unsafe impl Sync for Console {}

pub(super) struct Started {
    pub(super) console: Console,
    pub(super) input: File,
    pub(super) output: File,
}

impl Console {
    pub(super) fn start(cwd: &Path, argv: &[String], cols: u16, rows: u16) -> io::Result<Started> {
        let (input_read, input) = pipe()?;
        let (output, output_write) = pipe()?;
        let mut console: HPCON = 0;
        // SAFETY: both handles are open pipe ends and `console` is written.
        let result = unsafe {
            CreatePseudoConsole(
                coord(cols, rows),
                input_read.as_raw_handle(),
                output_write.as_raw_handle(),
                0,
                &raw mut console,
            )
        };
        if result < 0 {
            return Err(io::Error::from_raw_os_error(result));
        }
        // The console holds its own copies of these ends.
        drop((input_read, output_write));
        let (process, pid) = match spawn(console, cwd, argv) {
            Ok(started) => started,
            Err(e) => {
                // SAFETY: the console was created above and is not used again.
                unsafe { ClosePseudoConsole(console) };
                return Err(e);
            }
        };
        Ok(Started {
            console: Self {
                console,
                closed: AtomicBool::new(false),
                process,
                pid,
            },
            input: File::from(input),
            output: File::from(output),
        })
    }

    pub(super) fn pid(&self) -> u32 {
        self.pid
    }

    pub(super) fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
        if self.closed.load(Ordering::Acquire) {
            return Ok(());
        }
        // SAFETY: the console is open.
        let result = unsafe { ResizePseudoConsole(self.console, coord(cols, rows)) };
        if result < 0 {
            return Err(io::Error::from_raw_os_error(result));
        }
        Ok(())
    }

    /// Closes the console, which asks what runs in it to end and then ends
    /// its output. Safe to call more than once.
    pub(super) fn close(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            // SAFETY: `closed` makes this the only close of an open console.
            unsafe { ClosePseudoConsole(self.console) };
        }
    }

    pub(super) fn kill(&self) {
        // SAFETY: the process handle is open for the life of `self`.
        unsafe { TerminateProcess(self.process.as_raw_handle(), 1) };
    }

    pub(super) fn exit_code(&self) -> Option<i32> {
        let process = self.process.as_raw_handle();
        // SAFETY: the process handle is open for the life of `self`.
        if unsafe { WaitForSingleObject(process, 0) } != WAIT_OBJECT_0 {
            return None;
        }
        let mut code = 0u32;
        // SAFETY: as above, and `code` is written.
        if unsafe { GetExitCodeProcess(process, &raw mut code) } == 0
            || code == STILL_ACTIVE.cast_unsigned()
        {
            return None;
        }
        Some(code.cast_signed())
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        self.close();
    }
}

fn coord(cols: u16, rows: u16) -> COORD {
    COORD {
        X: i16::try_from(cols).unwrap_or(i16::MAX),
        Y: i16::try_from(rows).unwrap_or(i16::MAX),
    }
}

fn pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let mut read: HANDLE = null_mut();
    let mut write: HANDLE = null_mut();
    // SAFETY: both pointers are written on success.
    if unsafe { CreatePipe(&raw mut read, &raw mut write, null(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both handles are new and owned here alone.
    Ok(unsafe {
        (
            OwnedHandle::from_raw_handle(read),
            OwnedHandle::from_raw_handle(write),
        )
    })
}

fn spawn(console: HPCON, cwd: &Path, argv: &[String]) -> io::Result<(OwnedHandle, u32)> {
    let attributes = Attributes::for_console(console)?;
    // SAFETY: an all-zero STARTUPINFOEXW is valid; its fields are set below.
    let mut info: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    info.StartupInfo.cb = u32::try_from(size_of::<STARTUPINFOEXW>()).unwrap_or(u32::MAX);
    // No standard handles of the keeper's: the program must use the console.
    info.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    info.lpAttributeList = attributes.list();
    let mut command = wide(OsStr::new(&command_line(argv)));
    let cwd = wide(cwd.as_os_str());
    // SAFETY: an all-zero PROCESS_INFORMATION is valid and is written below.
    let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the strings are NUL-terminated and outlive the call, and
    // `info` holds a live attribute list.
    let created = unsafe {
        CreateProcessW(
            null(),
            command.as_mut_ptr(),
            null(),
            null(),
            0,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
            null(),
            cwd.as_ptr(),
            &raw const info.StartupInfo,
            &raw mut process,
        )
    };
    if created == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both handles are new and owned here alone.
    let (handle, thread) = unsafe {
        (
            OwnedHandle::from_raw_handle(process.hProcess),
            OwnedHandle::from_raw_handle(process.hThread),
        )
    };
    drop(thread);
    Ok((handle, process.dwProcessId))
}

/// The attribute list that attaches a new process to a console.
struct Attributes {
    buffer: Vec<u8>,
}

impl Attributes {
    fn for_console(console: HPCON) -> io::Result<Self> {
        let mut size = 0usize;
        // SAFETY: a null list asks only for the size, which this call is
        // documented to report by failing.
        unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &raw mut size) };
        let mut buffer = vec![0u8; size];
        let list: LPPROC_THREAD_ATTRIBUTE_LIST = buffer.as_mut_ptr().cast();
        // SAFETY: `list` has the size just reported.
        if unsafe { InitializeProcThreadAttributeList(list, 1, 0, &raw mut size) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let attributes = Self { buffer };
        // SAFETY: the list is initialized, and the attribute's value is the
        // console handle itself, passed as a pointer-sized value.
        let updated = unsafe {
            UpdateProcThreadAttribute(
                attributes.list(),
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                console as *const c_void,
                size_of::<HPCON>(),
                null_mut(),
                null(),
            )
        };
        if updated == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(attributes)
    }

    fn list(&self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.buffer.as_ptr().cast_mut().cast()
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: the list was initialized in `for_console`.
        unsafe { DeleteProcThreadAttributeList(self.list()) };
    }
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

/// `argv` as one command line, quoted the way Windows programs parse it.
fn command_line(argv: &[String]) -> String {
    argv.iter()
        .map(|arg| quoted(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

fn quoted(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '"']) {
        return arg.to_owned();
    }
    let mut out = String::from('"');
    let mut slashes = 0;
    for ch in arg.chars() {
        match ch {
            '\\' => slashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
                out.push('"');
                slashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', slashes));
                out.push(ch);
                slashes = 0;
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', slashes * 2));
    out.push('"');
    out
}
