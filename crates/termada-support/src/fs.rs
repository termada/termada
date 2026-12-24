//! Files Termada writes whole or not at all.
//!
//! Settings, records and keys are replaced through a new file beside them
//! that is renamed over the old one, so a crash or a full disk never
//! leaves one half written, and nobody else can read the new contents
//! before they are in place.
//!
//! Windows has no permission bits. Termada's folders there are under the
//! user's profile, whose access list already keeps other users out, and new
//! files take that list.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Writes `bytes` to `path` whole or not at all.
///
/// The new file is made beside it, readable only by its owner while it is
/// written, synced, given the old file's permissions (or `mode` when there
/// was none), then renamed over it. A symlink at `path` is followed, so a
/// file kept in a dotfiles folder stays linked. Nothing is left behind
/// when it fails.
pub fn write(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    swap(path, bytes, |old| old.unwrap_or(mode), |_| Ok(true)).map(drop)
}

/// [`write()`] for a file only its owner may read, whatever its
/// permissions were before: records, keys and secrets.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    swap(path, bytes, |_| 0o600, |_| Ok(true)).map(drop)
}

/// [`write()`], unless `path` no longer holds `was` (`None`: no file) when
/// the new file is ready; then nothing is written and it gives false. A
/// program that rewrites the file while it is edited keeps its change,
/// and the edit is made again on what it wrote.
pub fn write_if_unchanged(
    path: &Path,
    was: Option<&[u8]>,
    bytes: &[u8],
    mode: u32,
) -> io::Result<bool> {
    swap(
        path,
        bytes,
        |old| old.unwrap_or(mode),
        |path| match fs::read(path) {
            Ok(now) => Ok(Some(now.as_slice()) == was),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(was.is_none()),
            Err(e) => Err(e),
        },
    )
}

/// Writes `bytes` beside `path`, with the permissions `mode` gives for
/// the old file's (`None`: no file), and renames it over `path` when
/// `still` says to, just before.
fn swap(
    path: &Path,
    bytes: &[u8],
    mode: impl FnOnce(Option<u32>) -> u32,
    still: impl Fn(&Path) -> io::Result<bool>,
) -> io::Result<bool> {
    let path = match canonical(path) {
        Ok(real) => real,
        Err(e) if e.kind() == io::ErrorKind::NotFound => path.to_path_buf(),
        Err(e) => return Err(e),
    };
    let mode = mode(match fs::metadata(&path) {
        Ok(meta) => Some(mode_of(&meta)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    });
    let aside = aside(&path)?;
    let swapped = put(&aside, bytes, mode).and_then(|()| {
        if !still(&path)? {
            return Ok(false);
        }
        fs::rename(&aside, &path).map(|()| true)
    });
    if !matches!(swapped, Ok(true)) {
        let _ = fs::remove_file(&aside);
    }
    swapped
}

/// A name beside `path` that no other write uses.
fn aside(path: &Path) -> io::Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} names no file", path.display()),
        )
    })?;
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut aside = std::ffi::OsString::from(".");
    aside.push(name);
    aside.push(format!(".{}.{n}.tmp", std::process::id()));
    Ok(path.with_file_name(aside))
}

fn put(aside: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(aside)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    set_mode(&file, mode)
}

#[cfg(unix)]
fn mode_of(meta: &fs::Metadata) -> u32 {
    meta.permissions().mode() & 0o7777
}

#[cfg(not(unix))]
fn mode_of(_meta: &fs::Metadata) -> u32 {
    0
}

#[cfg(unix)]
fn set_mode(file: &fs::File, mode: u32) -> io::Result<()> {
    file.set_permissions(fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_file: &fs::File, _mode: u32) -> io::Result<()> {
    Ok(())
}

/// Makes the folder `path` for its owner alone; with `parents`, the folders
/// above it too, and a folder already there is fine.
pub fn create_private_dir(path: &Path, parents: bool) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(parents);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(path)
}

/// Keeps the folder `path` for its owner alone.
pub fn set_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return fs::set_permissions(path, fs::Permissions::from_mode(0o700));
    #[cfg(not(unix))]
    fs::metadata(path).map(drop)
}

/// Makes `options` create a file only its owner can read and write.
pub fn private_file(options: &mut fs::OpenOptions) -> &mut fs::OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

/// Makes `options` create a file that can be run.
pub fn executable_file(options: &mut fs::OpenOptions) -> &mut fs::OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o755);
    }
    options
}

/// Makes the existing file at `path` runnable.
pub fn set_executable(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return fs::set_permissions(path, fs::Permissions::from_mode(0o755));
    #[cfg(not(unix))]
    fs::metadata(path).map(drop)
}

/// Whether the file at `path` can be run.
pub fn is_executable(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.is_file() && meta.mode() & 0o111 != 0
    }
    #[cfg(windows)]
    meta.is_file()
}

/// A file's identity, which changes when the file is replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileId(u64, u64, i128);

/// The identity of the file at `path`.
pub fn file_id(path: &Path) -> Option<FileId> {
    let meta = fs::metadata(path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(FileId(meta.dev(), meta.ino(), i128::from(meta.mtime())))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        Some(FileId(
            meta.file_size(),
            meta.creation_time(),
            i128::from(meta.last_write_time()),
        ))
    }
}

/// Whether `a` and `b` are one folder, however each is spelled: through a
/// link, or where the folder is mounted twice.
pub fn same_folder(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let id = |path| fs::metadata(path).map(|meta| (meta.dev(), meta.ino()));
        matches!((id(a), id(b)), (Ok(a), Ok(b)) if a == b)
    }
    #[cfg(windows)]
    matches!((canonical(a), canonical(b)), (Ok(a), Ok(b)) if a == b)
}

/// The bytes this user can still write on the disk holding `dir`.
#[cfg(unix)]
pub fn free_bytes(dir: &Path) -> io::Result<u64> {
    let stat = rustix::fs::statvfs(dir)?;
    Ok(stat.f_bavail.saturating_mul(stat.f_frsize))
}

/// The bytes this user can still write on the disk holding `dir`.
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn free_bytes(dir: &Path) -> io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = dir
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut free = 0u64;
    // SAFETY: `wide` ends in NUL and `free` is written; the totals are not asked for.
    let done = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &raw mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if done == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(free)
}

/// Puts the file `new` at `installed`, which may be the running program.
#[cfg(unix)]
pub fn replace_running(new: &Path, installed: &Path) -> io::Result<()> {
    fs::rename(new, installed)
}

/// Puts the file `new` at `installed`, which may be the running program.
/// Windows refuses to replace a running file but allows moving it, so the
/// old one moves aside and is removed once nothing runs it.
#[cfg(windows)]
pub fn replace_running(new: &Path, installed: &Path) -> io::Result<()> {
    let aside = installed.with_extension("old");
    let aside = match fs::remove_file(&aside) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            installed.with_extension(format!("old-{}", std::process::id()))
        }
        _ => aside,
    };
    if installed.exists() {
        fs::rename(installed, &aside)?;
    }
    fs::rename(new, installed).inspect_err(|_| {
        let _ = fs::rename(&aside, installed);
    })
}

/// `path` with links resolved.
#[cfg(unix)]
pub fn canonical(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    fs::canonicalize(path)
}

/// `path` with links resolved, without the `\\?\` prefix unless its length
/// requires it.
#[cfg(windows)]
pub fn canonical(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    /// `MAX_PATH` without its NUL.
    const PLAIN_LIMIT: usize = 259;
    let real = fs::canonicalize(path)?;
    let plain = real.to_str().and_then(|text| {
        let short = match text.strip_prefix(r"\\?\UNC\") {
            Some(share) => format!(r"\\{share}"),
            None => text.strip_prefix(r"\\?\")?.to_owned(),
        };
        (short.len() <= PLAIN_LIMIT).then(|| PathBuf::from(short))
    });
    Ok(plain.unwrap_or(real))
}
