//! Who a local connection speaks for, for scoped control: the pane its
//! process runs in, found from the `termada keeper` above it, or the
//! plugin whose command started it. The rule itself is
//! `domain::scope`.

use std::collections::HashMap;
use std::path::Path;
use std::str::FromStr;
use std::sync::{Mutex, OnceLock};

use termada_proto::scope::{Caller, ScopeRoot};
use termada_proto::{Model, PaneId};

use crate::Paths;

/// A caller scoped control knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Identity {
    /// A process in this pane.
    Pane(PaneId),
    /// A command of this plugin, or a process it started.
    Plugin(String),
}

/// The plugin commands running now, by process ID.
fn plugin_commands() -> &'static Mutex<HashMap<u32, String>> {
    static COMMANDS: OnceLock<Mutex<HashMap<u32, String>>> = OnceLock::new();
    COMMANDS.get_or_init(Mutex::default)
}

/// Records that process `pid` runs a command of plugin `id`, until
/// [`plugin_ended`].
pub fn plugin_started(pid: u32, id: &str) {
    if let Ok(mut commands) = plugin_commands().lock() {
        commands.insert(pid, id.to_owned());
    }
}

/// Forgets process `pid`'s plugin command, which has ended.
pub fn plugin_ended(pid: u32) {
    if let Ok(mut commands) = plugin_commands().lock() {
        commands.remove(&pid);
    }
}

/// Whom a connection from process `peer` speaks for. The daemon's own
/// connections speak for whom their hello's `acting_for` names, and for
/// no one without it; any other process for itself. Reads the process
/// table, so it blocks.
pub fn identify(paths: &Paths, peer: u32, acting_for: Option<&Caller>) -> Option<Identity> {
    if peer == std::process::id() {
        return match acting_for? {
            Caller::Process(pid) => of_process(paths, *pid),
            Caller::Plugin(id) => Some(Identity::Plugin(id.clone())),
        };
    }
    of_process(paths, peer)
}

/// The nearest of the plugin command and this daemon's pane that `pid`
/// runs under.
fn of_process(paths: &Paths, pid: u32) -> Option<Identity> {
    let plugin = |pid: u32| {
        plugin_commands()
            .lock()
            .ok()?
            .get(&pid)
            .cloned()
            .map(Identity::Plugin)
    };
    if let Some(found) = plugin(pid) {
        return Some(found);
    }
    let own = paths.daemon_sock();
    termada_agents::ancestors(pid).iter().find_map(|process| {
        plugin(process.pid).or_else(|| {
            let (pane, keeper) = termada_agents::keeper_of(std::slice::from_ref(process))?;
            let ours = Paths::daemon_sock_of_keeper(Path::new(&keeper)).is_some_and(|s| s == own);
            ours.then(|| PaneId::from_str(&pane).ok().map(Identity::Pane))
                .flatten()
        })
    })
}

/// The scopes `identity` is in, as the model stands.
pub fn scopes(model: &Model, identity: &Identity) -> Vec<ScopeRoot> {
    match identity {
        Identity::Pane(pane) => crate::domain::scope::scopes_in(model, *pane),
        Identity::Plugin(id) => crate::domain::scope::scopes_of_plugin(model, id),
    }
}
