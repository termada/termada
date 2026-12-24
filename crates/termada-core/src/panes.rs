//! Starting panes and finding their threads: one keeper per pane holds the
//! PTY, and the daemon borrows a duplicate of its master.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use termada_agents::Environment;
use termada_config::{Config, ShellMode, TerminalConfig};
use termada_keeper::KeeperSpec;
use termada_proto::{InputEvent, Pane, PaneId, Size, TabId, WorkspaceId};
use tokio::sync::watch;

use crate::pane_actor::{
    self, ConnId, Facts, PaneCmd, PaneFiles, PaneHandle, Saved, Start, Viewport,
};
use crate::paths::Paths;
use crate::program_resume;

/// The size a pane starts at, before any client attaches.
pub const DEFAULT_SIZE: Size = Size { cols: 80, rows: 24 };

/// Running panes by ID. Runtime handles only; facts live in the store.
#[derive(Debug, Clone, Default)]
pub struct Panes(Arc<RwLock<Registry>>);

#[derive(Debug, Default)]
struct Registry {
    panes: HashMap<PaneId, Slot>,
    /// The user's terminal colours, last reported by a window.
    host_colors: Option<HostColors>,
}

/// A pane keeps its windows when its program changes. Closing the pane
/// drops the sender and ends every subscription to it.
#[derive(Debug, Default)]
struct Slot {
    program: watch::Sender<Option<PaneHandle>>,
    views: HashMap<ConnId, Viewport>,
    held: Vec<PaneCmd>,
}

/// A terminal's default text and background colours, `[r, g, b]`.
type HostColors = (Option<[u8; 3]>, Option<[u8; 3]>);

fn frame_path(paths: &Paths, pane: PaneId) -> PathBuf {
    paths.runtime.join(format!("{pane}.frame"))
}

impl Panes {
    /// Let the pane threads stop in parallel. A stuck pane must not
    /// prevent an upgrade, which allows ten seconds for daemon shutdown.
    pub(crate) async fn handoff(&self, paths: &Paths) {
        let mut pending = Vec::new();
        if let Ok(map) = self.0.read() {
            for (&pane, slot) in &map.panes {
                let Some(handle) = slot.program.borrow().clone() else {
                    continue;
                };
                let (done, wait) = tokio::sync::oneshot::channel();
                if handle.send(PaneCmd::Handoff {
                    path: frame_path(paths, pane),
                    done,
                }) {
                    pending.push(wait);
                }
            }
        }
        let wait = async {
            for task in pending {
                let _ = task.await;
            }
        };
        if tokio::time::timeout(std::time::Duration::from_secs(3), wait)
            .await
            .is_err()
        {
            tracing::warn!("some panes did not finish saving their screens before shutdown");
        }
    }

    /// The pane's handle, if its thread is running.
    pub fn get(&self, pane: PaneId) -> Option<PaneHandle> {
        self.0
            .read()
            .ok()?
            .panes
            .get(&pane)?
            .program
            .borrow()
            .clone()
    }

    /// Follow this pane through startup, restore and changes of program.
    pub(crate) fn watch(&self, pane: PaneId) -> Option<watch::Receiver<Option<PaneHandle>>> {
        let mut map = self.0.write().ok()?;
        Some(map.panes.entry(pane).or_default().program.subscribe())
    }

    /// Record a window's size before processing its next key. A window that
    /// leaves gives up its size even while the pane has no running program.
    pub(crate) fn set_view(&self, pane: PaneId, from: ConnId, view: Option<Viewport>) {
        let Ok(mut map) = self.0.write() else {
            return;
        };
        let Some(slot) = map.panes.get_mut(&pane) else {
            return;
        };
        let cmd = if let Some(view) = view {
            if slot.views.insert(from, view).is_some() {
                PaneCmd::ViewSize { from, view }
            } else {
                PaneCmd::Attach { from, view }
            }
        } else {
            if slot.views.remove(&from).is_none() {
                return;
            }
            // Keep what the window typed while the program was starting,
            // but a window that has left cannot give the program focus.
            slot.held.retain(|cmd| {
                !matches!(cmd, PaneCmd::Input { from: id, input: InputEvent::Focus(_) } if *id == from)
            });
            PaneCmd::Detach { from }
        };
        if let Some(handle) = slot.program.borrow().as_ref() {
            handle.send(cmd);
        }
    }

    /// Whether a window shows `pane` now.
    pub(crate) fn shown(&self, pane: PaneId) -> bool {
        self.0
            .read()
            .is_ok_and(|map| map.panes.get(&pane).is_some_and(|s| !s.views.is_empty()))
    }

    /// Sends `cmd` to the pane's thread, or holds it until the thread starts,
    /// so text sent right after a pane is created is not lost.
    pub(crate) fn send_or_hold(&self, pane: PaneId, cmd: PaneCmd) {
        let Ok(mut map) = self.0.write() else {
            return;
        };
        let slot = map.panes.entry(pane).or_default();
        match slot.program.borrow().as_ref() {
            Some(handle) => {
                handle.send(cmd);
            }
            None => slot.held.push(cmd),
        }
    }

    /// Gives every pane, and each one started later, the colours of the
    /// terminal a window runs in.
    pub(crate) fn set_host_colors(&self, text: Option<[u8; 3]>, background: Option<[u8; 3]>) {
        let Ok(mut map) = self.0.write() else {
            return;
        };
        if map.host_colors == Some((text, background)) {
            return;
        }
        map.host_colors = Some((text, background));
        for slot in map.panes.values() {
            if let Some(handle) = slot.program.borrow().as_ref() {
                handle.send(PaneCmd::HostColors { text, background });
            }
        }
    }

    pub(crate) fn insert(&self, pane: PaneId, handle: PaneHandle) {
        if let Ok(mut map) = self.0.write() {
            if let Some((text, background)) = map.host_colors {
                handle.send(PaneCmd::HostColors { text, background });
            }
            let slot = map.panes.entry(pane).or_default();
            for (&from, &view) in &slot.views {
                handle.send(PaneCmd::Attach { from, view });
            }
            for cmd in slot.held.drain(..) {
                handle.send(cmd);
            }
            slot.program.send_replace(Some(handle));
        }
    }

    /// Leave the windows attached for a retry, without replaying failed input.
    pub(crate) fn start_failed(&self, pane: PaneId) {
        if let Ok(mut map) = self.0.write()
            && let Some(slot) = map.panes.get_mut(&pane)
        {
            slot.held.clear();
            slot.program.send_replace(None);
        }
    }

    pub(crate) fn remove(&self, pane: PaneId) -> Option<PaneHandle> {
        let slot = self.0.write().ok()?.panes.remove(&pane)?;
        slot.program.borrow().clone()
    }
}

/// Everything a pane's program needs to know about where it runs.
#[derive(Debug, Clone)]
pub struct Launch {
    pub pane: Pane,
    /// Its workspace.
    pub workspace: WorkspaceId,
    /// Its tab.
    pub tab: TabId,
    /// The environment its program starts from, in place of the
    /// daemon's; see [`Carried`].
    pub env: Option<Environment>,
}

/// Environments handed from an ending program to the one starting in its
/// place, so a restarted agent keeps the account, keys and `PATH` it ran
/// with. Held in memory only, and never printed: values may be keys.
#[derive(Clone, Default)]
pub struct Carried(Arc<Mutex<HashMap<PaneId, Environment>>>);

impl Carried {
    /// Keeps `env` for the next program `pane` starts.
    pub fn keep(&self, pane: PaneId, env: Environment) {
        if let Ok(mut map) = self.0.lock() {
            map.insert(pane, env);
        }
    }

    /// The environment kept for `pane`, taken.
    pub fn take(&self, pane: PaneId) -> Option<Environment> {
        self.0.lock().ok()?.remove(&pane)
    }
}

impl fmt::Debug for Carried {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let panes: Vec<PaneId> = self
            .0
            .lock()
            .map(|map| map.keys().copied().collect())
            .unwrap_or_default();
        f.debug_tuple("Carried").field(&panes).finish()
    }
}

/// Panes whose program Termada is ending to start another in its place
/// (e.g. a restart), from just before it signals the program until the pane
/// starts again: their exit is not the program quitting.
#[derive(Clone, Debug, Default)]
pub struct Ending(Arc<Mutex<HashSet<PaneId>>>);

impl Ending {
    /// Notes that Termada is ending `pane`'s program.
    pub fn mark(&self, pane: PaneId) {
        if let Ok(mut set) = self.0.lock() {
            set.insert(pane);
        }
    }

    /// Notes that `pane` started again, or will not.
    pub fn clear(&self, pane: PaneId) {
        if let Ok(mut set) = self.0.lock() {
            set.remove(&pane);
        }
    }

    /// Whether Termada is ending `pane`'s program.
    pub fn has(&self, pane: PaneId) -> bool {
        self.0.lock().is_ok_and(|set| set.contains(&pane))
    }
}

/// The settings panes start with: the config file read now, so a change
/// applies to the next pane. A file that cannot be used is logged and the
/// defaults apply.
pub fn settings() -> Config {
    match termada_config::current() {
        Ok(loaded) => loaded.config,
        Err(e) => {
            tracing::warn!(error = %e, "config not used");
            Config::default()
        }
    }
}

/// The program a pane runs: its own argv, or the configured shell.
pub fn program(argv: &[String], terminal: &TerminalConfig) -> Vec<String> {
    if !argv.is_empty() {
        return argv.to_vec();
    }
    let shell = Some(terminal.default_shell.clone())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("SHELL").ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "/bin/sh".into());
    match terminal.shell_mode {
        // Windows shells have no login mode.
        ShellMode::Auto | ShellMode::Login if cfg!(unix) => vec![shell, "-l".into()],
        _ => vec![shell],
    }
}

/// The environment every pane gets.
fn environment(paths: &Paths, launch: &Launch, bin: &Path) -> Vec<(String, String)> {
    let machine = paths.machine_id().unwrap_or_else(|e| {
        tracing::warn!(error = %e, "no machine ID for the pane");
        String::new()
    });
    vec![
        ("TERMADA_MACHINE_ID".into(), machine),
        ("TERM".into(), ghostty_vt::TERM.into()),
        ("COLORTERM".into(), "truecolor".into()),
        ("TERMADA_ENV".into(), "1".into()),
        (
            "TERMADA_SOCKET_PATH".into(),
            paths.pane_sock().display().to_string(),
        ),
        ("TERMADA_PANE_ID".into(), launch.pane.id.to_string()),
        ("TERMADA_TAB_ID".into(), launch.tab.to_string()),
        ("TERMADA_WORKSPACE_ID".into(), launch.workspace.to_string()),
        ("TERMADA_BIN_PATH".into(), bin.display().to_string()),
    ]
}

/// Starts a keeper for the pane at `size`, adopts it, and starts the
/// pane's thread. Blocking: call from a blocking context.
pub fn start(
    paths: &Paths,
    bin: &Path,
    launch: &Launch,
    size: Size,
    facts: Facts,
    settings: &Config,
) -> io::Result<(PaneHandle, u32)> {
    let socket = paths.keeper_sock(launch.pane.id);
    let cwd = usable_cwd(&launch.pane.cwd);
    let base = base_env(launch);
    let mut env = environment(paths, launch, bin);
    env.extend(
        resume_token(paths, launch.pane.id, settings)
            .map(|t| (program_resume::TOKEN_VAR.into(), t)),
    );
    let shim = shim_env(paths, bin, &base, settings);
    let has_shim = shim.iter().any(|(k, _)| k == SHIM_DIR_VAR);
    env.extend(shim);
    let mut argv = program(&launch.pane.argv, &settings.terminal);
    if launch.pane.argv.is_empty() && has_shim {
        crate::shell_integration::wrap(paths, &mut argv, &base, &mut env);
    }
    let spec = KeeperSpec {
        pane: launch.pane.id.to_string(),
        socket: socket.clone(),
        cwd,
        argv,
        base_env: Some(base),
        env,
        cols: size.cols,
        rows: size.rows,
    };
    termada_keeper::spawn_detached(bin, &spec)?;
    adopt(
        &socket,
        launch.pane.id,
        Start::Fresh(size),
        facts,
        settings.advanced.scrollback_limit_bytes,
        saved(paths, launch.pane.id, settings),
        Some(files(paths, launch.pane.id, None)),
    )
}

/// Where `pane` keeps what its program set.
pub fn files(paths: &Paths, pane: PaneId, previous_daemon: Option<u32>) -> PaneFiles {
    PaneFiles {
        previous_daemon,
        modes: paths.pane_modes(pane),
        frame: frame_path(paths, pane),
        resume: paths.program_resume(pane),
        run: paths.resume_run(pane),
    }
}

/// A new token for `pane`'s program, kept with no command yet. `None`,
/// with the pane's earlier token and command deleted, when `[session]
/// resume_programs_on_restore` is off or programs may not resume here.
fn resume_token(paths: &Paths, pane: PaneId, settings: &Config) -> Option<String> {
    let path = paths.program_resume(pane);
    let offered = settings.session.resume_programs_on_restore && programs_may_resume();
    let made = offered.then(|| {
        program_resume::new_token().and_then(|token| {
            let kept = program_resume::Kept {
                token: token.clone(),
                record: None,
            };
            program_resume::write(&path, &kept).map(|()| token)
        })
    });
    match made {
        Some(Ok(token)) => return Some(token),
        Some(Err(e)) => tracing::warn!(%pane, error = %e, "no program resume for the pane"),
        None => {}
    }
    // An earlier program's command must not outlive it.
    if let Err(e) = std::fs::remove_file(&path)
        && e.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(%pane, error = %e, "program resume not deleted");
    }
    None
}

/// False for a daemon running as root, which would resume commands with
/// root's rights.
#[cfg(unix)]
fn programs_may_resume() -> bool {
    termada_support::process::own_user() != 0
}

/// Windows has no user IDs to resume a program's command as.
#[cfg(windows)]
fn programs_may_resume() -> bool {
    false
}

/// Where the pane's output is saved, or `None` with saving off, which
/// also deletes output saved before.
pub fn saved(paths: &Paths, pane: PaneId, settings: &Config) -> Option<Saved> {
    let path = paths.saved_output(pane);
    match settings.advanced.saved_output_lines {
        0 => {
            if let Err(e) = std::fs::remove_file(&path)
                && e.kind() != io::ErrorKind::NotFound
            {
                tracing::warn!(%pane, error = %e, "saved output not deleted");
            }
            None
        }
        lines => Some(Saved { path, lines }),
    }
}

/// Adopts the keeper listening on `socket` and starts the pane's thread.
pub fn adopt(
    socket: &Path,
    pane: PaneId,
    start: Start,
    facts: Facts,
    scrollback_bytes: usize,
    saved: Option<Saved>,
    files: Option<PaneFiles>,
) -> io::Result<(PaneHandle, u32)> {
    let (adopted, link) = termada_keeper::adopt(socket).inspect_err(|_| {
        // The keeper may have died while no daemon was running.
        if let Some(files) = &files {
            pane_actor::remove_kept(pane, &files.frame, "screen handoff");
        }
    })?;
    let child = adopted.child_pid;
    let handle = pane_actor::spawn(
        pane,
        adopted,
        link,
        start,
        facts,
        scrollback_bytes,
        saved,
        files,
    )?;
    Ok((handle, child))
}

/// Environment variable naming Termada's transparent CLI shim folder inside a
/// pane, used by the shim itself and `termada shell-init`.
pub const SHIM_DIR_VAR: &str = "TERMADA_SHIM_DIR";

/// The environment the pane's program starts from: the launching client's,
/// else the daemon's, without the variables naming the session either was
/// started from or the token of the terminal it runs in.
fn base_env(launch: &Launch) -> Environment {
    launch
        .env
        .clone()
        .unwrap_or_else(|| std::env::vars_os().collect())
        .into_iter()
        .filter(|(name, _)| {
            let name = name.to_string_lossy();
            !termada_agents::session_marker(&name)
                && name != program_resume::TOKEN_VAR
                && name != SHIM_DIR_VAR
                && !crate::shell_integration::INTERNAL_VARS.contains(&name.as_ref())
        })
        .collect()
}

/// Ensures the `gh` symlink shim exists when `[terminal] track_cli_prs` is
/// enabled and a real `gh` binary is on `PATH`, returning `PATH` and
/// `TERMADA_SHIM_DIR` overrides for the new pane.
#[cfg(unix)]
fn shim_env(
    paths: &Paths,
    bin: &Path,
    base: &Environment,
    settings: &Config,
) -> Vec<(String, String)> {
    let shims = paths.shims();
    let base_path = base
        .iter()
        .find(|(k, _)| k == "PATH")
        .map(|(_, v)| v.as_os_str());
    let cleaned_entries: Vec<PathBuf> = base_path
        .map(|p| {
            std::env::split_paths(p)
                .filter(|dir| dir != &shims)
                .collect()
        })
        .unwrap_or_default();
    let without_shim = || {
        if base_path.is_some_and(|p| std::env::split_paths(p).any(|d| d == shims))
            && let Ok(joined) = std::env::join_paths(&cleaned_entries)
            && let Ok(text) = joined.into_string()
        {
            return vec![("PATH".into(), text)];
        }
        Vec::new()
    };
    if !settings.terminal.track_cli_prs {
        let _ = std::fs::remove_file(shims.join("gh"));
        return without_shim();
    }
    let self_real = std::fs::canonicalize(bin).ok();
    let has_real_gh = cleaned_entries.iter().any(|dir| {
        let candidate = dir.join("gh");
        is_executable_file(&candidate)
            && self_real
                .as_ref()
                .is_none_or(|me| std::fs::canonicalize(&candidate).ok().as_ref() != Some(me))
    });
    if !has_real_gh {
        // This pane's PATH says nothing about the other panes using the link.
        return without_shim();
    }
    if let Err(e) = ensure_gh_symlink(&shims, bin) {
        tracing::warn!(error = %e, dir = %shims.display(), "gh shim not prepared");
        return Vec::new();
    }
    let mut entries = Vec::with_capacity(cleaned_entries.len() + 1);
    entries.push(shims.clone());
    entries.extend(cleaned_entries);
    let Ok(joined) = std::env::join_paths(entries) else {
        return Vec::new();
    };
    let (Ok(path_str), Some(shim_str)) = (joined.into_string(), shims.to_str()) else {
        return Vec::new();
    };
    vec![
        ("PATH".into(), path_str),
        (SHIM_DIR_VAR.into(), shim_str.to_owned()),
    ]
}

#[cfg(not(unix))]
fn shim_env(
    _paths: &Paths,
    _bin: &Path,
    _base: &Environment,
    _settings: &Config,
) -> Vec<(String, String)> {
    Vec::new()
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
}

#[cfg(unix)]
fn ensure_gh_symlink(shims: &Path, bin: &Path) -> io::Result<()> {
    use std::os::unix::fs::symlink;
    std::fs::create_dir_all(shims)?;
    let link = shims.join("gh");
    if std::fs::read_link(&link).ok().as_deref() == Some(bin) {
        return Ok(());
    }
    // Panes starting together share a daemon, but each must rename its own link.
    let tmp = shims.join(format!(".gh.{}.tmp", ulid::Ulid::new()));
    symlink(bin, &tmp)?;
    if let Err(e) = std::fs::rename(&tmp, &link) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// The pane's folder, or the home folder if it no longer exists.
fn usable_cwd(cwd: &Path) -> PathBuf {
    if cwd.is_dir() {
        return cwd.to_path_buf();
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|h| h.is_dir())
        .unwrap_or_else(|| PathBuf::from("/"))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_pane_without_gh_keeps_pr_tracking_in_other_panes() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let paths = Paths::under(dir.path());
        let bin = std::env::current_exe()?;
        let settings = Config::default();
        let tools = dir.path().join("tools");
        std::fs::create_dir(&tools)?;
        std::os::unix::fs::symlink("/bin/sh", tools.join("gh"))?;
        let first = vec![("PATH".into(), tools.into_os_string())];
        let env = shim_env(&paths, &bin, &first, &settings);
        assert!(env.iter().any(|(key, _)| key == SHIM_DIR_VAR));

        let second = vec![("PATH".into(), dir.path().as_os_str().to_owned())];
        assert!(shim_env(&paths, &bin, &second, &settings).is_empty());
        assert_eq!(std::fs::read_link(paths.shims().join("gh"))?, bin);
        Ok(())
    }

    #[test]
    fn a_departed_window_keeps_its_typing_and_loses_focus() -> Result<(), &'static str> {
        let panes = Panes::default();
        let pane = PaneId::new();
        let _window = panes.watch(pane).ok_or("pane registry unavailable")?;
        for from in [1, 2] {
            panes.set_view(
                pane,
                from,
                Some(Viewport {
                    size: DEFAULT_SIZE,
                    reflows_chats: true,
                }),
            );
        }
        let send = |from, input| panes.send_or_hold(pane, PaneCmd::Input { from, input });
        send(1, InputEvent::Focus(true));
        send(1, InputEvent::Paste("hello".into()));
        send(2, InputEvent::Focus(true));
        panes.set_view(pane, 1, None);

        let registry = panes.0.read().map_err(|_| "pane registry unavailable")?;
        let held = &registry.panes[&pane].held;
        assert!(
            matches!(
                held.as_slice(),
                [
                    PaneCmd::Input { from: 1, input: InputEvent::Paste(text) },
                    PaneCmd::Input { from: 2, input: InputEvent::Focus(true) }
                ] if text == "hello"
            ),
            "{held:?}"
        );
        Ok(())
    }

    #[test]
    fn shell_mode_decides_the_login_flag() {
        let zsh = |shell_mode| TerminalConfig {
            default_shell: "/bin/zsh".into(),
            shell_mode,
            ..TerminalConfig::default()
        };
        assert_eq!(program(&[], &zsh(ShellMode::NonLogin)), vec!["/bin/zsh"]);
        assert_eq!(program(&[], &zsh(ShellMode::Login)), vec!["/bin/zsh", "-l"]);
        assert_eq!(program(&[], &zsh(ShellMode::Auto)), vec!["/bin/zsh", "-l"]);
        let own = vec!["htop".to_owned()];
        assert_eq!(program(&own, &zsh(ShellMode::Login)), own);
    }
}
