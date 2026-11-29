//! The folders plugins are installed into, and when an old one may go.
//!
//! Each install of plugin `id` gets a folder of its own,
//! `<data>/plugins/<id>/<n>/`, named by the time it was made and never
//! reused, beside a lease file `<n>.in-use`. Every command run from an
//! install gets that file as its stdin, with a shared lock on it; the lock
//! lasts as long as the command or anything it started still holds its
//! stdin. An install that is no longer registered goes once nothing holds
//! its lease and no pane runs from it. A fetch in progress holds the lease
//! of its temporary folder, `<data>/plugins/.tmp-<pid>-<n>/`, for the same
//! reason.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use termada_core::Paths;
use termada_proto::Model;
use termada_proto::plugin::Plugin;

use crate::client::Client;

/// The prefix of a fetch's temporary folder.
const TEMPORARY: &str = ".tmp-";

/// Where every plugin's folders are.
fn root(paths: &Paths) -> PathBuf {
    paths.data.join("plugins")
}

/// The lease file beside install or temporary folder `dir`.
pub(crate) fn lease_path(dir: &Path) -> PathBuf {
    let mut name = dir.file_name().unwrap_or_default().to_os_string();
    name.push(".in-use");
    dir.with_file_name(name)
}

/// A new temporary folder for a fetch, held by the lease returned with it
/// until the lease drops.
pub(crate) fn temporary(paths: &Paths) -> anyhow::Result<(PathBuf, File)> {
    let dir = root(paths).join(format!(
        "{TEMPORARY}{}-{}",
        std::process::id(),
        termada_proto::now_ms()
    ));
    let lease = create_lease(&dir)?;
    lease.lock()?;
    Ok((dir, lease))
}

/// A new install folder's path for plugin `id`, with its lease file made.
/// The folder itself is made by moving a fetched checkout to it.
pub(crate) fn new_install(paths: &Paths, id: &str) -> anyhow::Result<PathBuf> {
    let dir = super::data_dir(paths, id).join(termada_proto::now_ms().to_string());
    create_lease(&dir)?;
    Ok(dir)
}

fn create_lease(dir: &Path) -> anyhow::Result<File> {
    let lease = lease_path(dir);
    if let Some(parent) = lease.parent() {
        std::fs::create_dir_all(parent)?;
    }
    OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .open(&lease)
        .map_err(|e| anyhow::anyhow!("cannot make {}: {e}", lease.display()))
}

/// The stdin for a command run from `plugin`: its install's lease, held
/// shared, so the install stays while the command runs. A linked plugin's
/// commands, and any whose lease cannot be held, read nothing.
pub(crate) fn stdin_for(plugin: &Plugin) -> Stdio {
    let Some(dir) = plugin.source.managed_path.as_deref() else {
        return Stdio::null();
    };
    let held = File::open(lease_path(Path::new(dir))).and_then(|lease| {
        lease.lock_shared()?;
        Ok(lease)
    });
    match held {
        Ok(lease) => Stdio::from(lease),
        Err(e) => {
            tracing::warn!(plugin = %plugin.plugin_id, error = %e, "plugin install not held while its command runs");
            Stdio::null()
        }
    }
}

/// Removes `dir` and its lease, the lease last so nothing takes it while
/// the folder goes, then the plugin's folder if that leaves it empty. A
/// folder that is already gone is no error.
pub(crate) fn remove(dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    match std::fs::remove_file(lease_path(dir)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let install = !dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with(TEMPORARY));
    if let Some(plugin) = dir.parent().filter(|_| install) {
        // Fails, as it should, while the plugin keeps state or installs.
        let _ = std::fs::remove_dir(plugin);
    }
    Ok(())
}

/// Holds the lock every install, update and uninstall takes, so two never
/// overlap.
pub(crate) fn lock(paths: &Paths) -> anyhow::Result<File> {
    let dir = root(paths);
    std::fs::create_dir_all(&dir)?;
    let held = File::open(&dir)?;
    held.lock()?;
    Ok(held)
}

/// Whether a process still holds `dir`'s lease. No lease file: nobody can.
fn leased(dir: &Path) -> bool {
    let Ok(lease) = File::open(lease_path(dir)) else {
        return false;
    };
    matches!(lease.try_lock(), Err(TryLockError::WouldBlock))
}

/// Whether a pane runs from `dir`: started there, or given its path, as a
/// plugin pane is given its plugin's root.
fn pane_in(model: &Model, dir: &Path) -> bool {
    let canonical = termada_support::fs::canonical(dir).ok();
    let runs_from = |dir: &Path| {
        let text = dir.to_string_lossy();
        model
            .panes
            .values()
            .any(|p| p.cwd.starts_with(dir) || p.argv.iter().any(|a| a.contains(text.as_ref())))
    };
    runs_from(dir) || canonical.is_some_and(|c| runs_from(&c))
}

/// Removes every install no plugin is registered from, and every fetch's
/// temporary folder, that nothing runs from any more. Logs what it cannot
/// remove and goes on. Skipped while an install holds the lock: it sweeps
/// when it ends. Reads the registry once it holds the lock, so an install
/// registered just before is kept.
pub(crate) fn sweep(paths: &Paths, client: &mut Client) {
    let Ok(held) = File::open(root(paths)) else {
        return;
    };
    if held.try_lock().is_err() {
        return;
    }
    let model = match client.model() {
        Ok(model) => model,
        Err(e) => {
            tracing::warn!(error = %e, "old plugin installs not swept");
            return;
        }
    };
    let model = &model;
    let Ok(entries) = std::fs::read_dir(root(paths)) else {
        return;
    };
    let current: Vec<PathBuf> = model
        .plugins
        .values()
        .filter_map(|p| p.source.managed_path.as_deref().map(PathBuf::from))
        .collect();
    let folders = |dir: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.path())
            .collect()
    };
    let numbered = |p: &PathBuf| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    let temporary = |p: &PathBuf| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(TEMPORARY))
    };
    let plugin_dirs: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .collect();
    let old = plugin_dirs.iter().filter(|p| temporary(p)).cloned().chain(
        plugin_dirs
            .iter()
            .filter(|p| !temporary(p))
            .flat_map(|p| folders(p))
            .filter(|p| numbered(p) && !current.contains(p)),
    );
    for dir in old {
        if leased(&dir) || pane_in(model, &dir) {
            continue;
        }
        if let Err(e) = remove(&dir) {
            tracing::warn!(dir = %dir.display(), error = %e, "old plugin install not removed");
        }
    }
}
