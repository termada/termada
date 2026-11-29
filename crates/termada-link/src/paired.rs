//! The machines this device paired with, as `termada machine pair` keeps
//! them in `<state>/link/machines.json`, and how to reach one.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::LinkError;
use crate::store::Reach;

/// A machine this device paired with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Machine {
    /// Its name.
    pub name: String,
    /// Its stable ID.
    pub machine_id: String,
    /// Its key fingerprint, pinned.
    pub fingerprint: String,
    /// Where it answered.
    pub addresses: Vec<SocketAddr>,
    /// The user its ssh fallback logs in as.
    pub user: String,
    /// It lets this device look only.
    pub view: bool,
    /// It took this device's ssh key for the fallback.
    pub ssh: bool,
    /// When it paired (Unix milliseconds).
    pub paired_ms: i64,
}

/// The file's shape.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Machines {
    pub machines: Vec<Machine>,
}

/// The file the machines are kept in, under the state folder.
pub fn machines_file(state: &Path) -> PathBuf {
    state.join("link/machines.json")
}

/// This device's key folder, under the data folder.
pub fn identity_dir(data: &Path) -> PathBuf {
    data.join("link")
}

/// This device's ssh key for the link's fallback, made on first pairing.
pub fn ssh_key(data: &Path) -> PathBuf {
    identity_dir(data).join("ssh/id_ed25519")
}

/// The paired machines' ssh host keys, each under `termada-<name>`.
pub fn known_hosts(state: &Path) -> PathBuf {
    state.join("link/known_hosts")
}

/// The machines this device paired with; none when the file is missing.
pub fn load(state: &Path) -> Result<Vec<Machine>, LinkError> {
    let file = machines_file(state);
    match std::fs::read(&file) {
        Ok(bytes) => serde_json::from_slice::<Machines>(&bytes)
            .map(|m| m.machines)
            .map_err(|e| LinkError::Setup(format!("{} is damaged: {e}", file.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(source) => Err(LinkError::Io {
            what: "cannot read",
            path: file,
            source,
        }),
    }
}

/// Whether a machine with another ID is kept as `name`.
pub fn name_taken(known: &[Machine], name: &str, machine_id: &str) -> bool {
    known
        .iter()
        .any(|m| m.name == name && m.machine_id != machine_id)
}

/// Keeps `machine` among the machines this device paired with, in place
/// of the entry with its ID. A name another machine holds is refused.
pub fn keep(state: &Path, machine: Machine) -> Result<(), LinkError> {
    let known = load(state)?;
    if name_taken(&known, &machine.name, &machine.machine_id) {
        return Err(LinkError::Pairing(format!(
            "another machine is already paired as {}",
            machine.name
        )));
    }
    let mut machines: Vec<Machine> = known
        .into_iter()
        .filter(|m| m.machine_id != machine.machine_id)
        .collect();
    machines.push(machine);
    save(state, machines)
}

/// Writes the machines, whole or not at all, readable by this user only.
pub fn save(state: &Path, machines: Vec<Machine>) -> Result<(), LinkError> {
    let file = machines_file(state);
    let text = serde_json::to_vec_pretty(&Machines { machines }).map_err(LinkError::setup)?;
    let io = |what, source| LinkError::Io {
        what,
        path: file.clone(),
        source,
    };
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| io("cannot create the folder of", e))?;
    }
    termada_support::fs::write_private(&file, &text).map_err(|e| io("cannot write", e))
}

/// How to reach the paired machine `name` from this device.
pub fn reach(data: &Path, state: &Path, name: &str) -> Result<Reach, String> {
    let machine = load(state)
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|m| m.name == name)
        .ok_or_else(|| {
            format!("no machine named {name} is paired from here; see `termada machine list`")
        })?;
    if machine.view {
        return Err(format!(
            "{name} lets this device look only; pair with it again with full access to keep archives there"
        ));
    }
    Ok(Reach {
        name: machine.name,
        fingerprint: machine.fingerprint,
        addresses: machine.addresses,
        identity: identity_dir(data),
    })
}
