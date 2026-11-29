//! Where a client connects.

use super::*;

/// Where the client finds and starts this machine's daemon, and keeps its
/// own files.
#[derive(Debug, Clone)]
pub struct Endpoint {
    /// The daemon socket.
    pub sock: PathBuf,
    /// The `termada` binary.
    pub bin: PathBuf,
    /// Where an autostarted daemon writes its log.
    pub log: PathBuf,
    /// Names the client the user last typed in, the one that notifies.
    pub active_client: PathBuf,
    /// Names the machine a plain `termada` attaches to: the one used last.
    pub last_machine: PathBuf,
    /// Termada's data folder, which holds this device's link key.
    pub data: PathBuf,
    /// Termada's state folder, which holds the machines paired from here.
    pub state: PathBuf,
}

impl Endpoint {
    /// Every machine paired from here, as targets.
    pub fn paired(&self) -> Result<Vec<LinkMachine>, termada_link::LinkError> {
        Ok(termada_link::paired::load(&self.state)?
            .iter()
            .map(|m| LinkMachine::of(m, &self.data, &self.state))
            .collect())
    }
}

/// Which machine's daemon a client talks to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// This machine.
    Local,
    /// Another machine, over ssh.
    Remote(Remote),
    /// A machine paired over Termada Link.
    Link(LinkMachine),
}

impl Target {
    /// The machine's name for people, as `--remote` takes it.
    pub fn name(&self) -> &str {
        match self {
            Self::Local => "this machine",
            Self::Remote(remote) => &remote.host,
            Self::Link(machine) => &machine.name,
        }
    }

    /// True for any machine but this one.
    pub fn is_remote(&self) -> bool {
        !matches!(self, Self::Local)
    }
}

/// A machine paired over Termada Link, as this device keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkMachine {
    /// Its name.
    pub name: String,
    /// Its key's fingerprint, pinned.
    pub fingerprint: String,
    /// Where it answers.
    pub addresses: Vec<SocketAddr>,
    /// This device's key folder (`data/link`).
    pub identity: PathBuf,
    /// How to reach it when UDP is blocked, if it took this device's ssh
    /// key.
    pub ssh: Option<LinkSsh>,
}

/// The ssh path to a paired machine: the link's own key, pinned host keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkSsh {
    /// The user the key logs in as.
    pub user: String,
    /// The private key.
    pub key: PathBuf,
    /// The machine's host keys, under `termada-<name>`.
    pub known_hosts: PathBuf,
}

impl LinkMachine {
    /// The machine `paired` keeps, reached with this device's key in
    /// `data` and the host keys in `state`.
    pub fn of(paired: &termada_link::paired::Machine, data: &Path, state: &Path) -> Self {
        Self {
            name: paired.name.clone(),
            fingerprint: paired.fingerprint.clone(),
            addresses: paired.addresses.clone(),
            identity: termada_link::paired::identity_dir(data),
            ssh: paired.ssh.then(|| LinkSsh {
                user: paired.user.clone(),
                key: termada_link::paired::ssh_key(data),
                known_hosts: termada_link::paired::known_hosts(state),
            }),
        }
    }

    /// The ssh fallback as a [`Remote`]: the key's forced command runs the
    /// gate, so the command sent does not matter.
    pub(super) fn fallback(&self) -> Option<Remote> {
        let ssh = self.ssh.as_ref()?;
        let address = self.addresses.first()?;
        Some(Remote {
            host: format!("{}@{}", ssh.user, address.ip()),
            program: Some("termada".into()),
            options: vec![
                "-i".into(),
                ssh.key.display().to_string(),
                "-o".into(),
                "IdentitiesOnly=yes".into(),
                "-o".into(),
                format!("UserKnownHostsFile={}", ssh.known_hosts.display()),
                "-o".into(),
                format!("HostKeyAlias=termada-{}", self.name),
                "-o".into(),
                "StrictHostKeyChecking=yes".into(),
            ],
        })
    }
}

/// Another machine, reached with the user's own ssh setup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    /// The ssh destination, such as a host alias from `~/.ssh/config`.
    pub host: String,
    /// The command that runs `termada` there (`[machines.<host>] termada`);
    /// `None` finds it on the `PATH` or in `~/.local/bin`.
    pub program: Option<String>,
    /// More ssh options, before the host.
    pub options: Vec<String>,
}

impl Remote {
    /// The command line ssh runs on the machine.
    pub fn command(&self) -> String {
        match &self.program {
            Some(program) => format!("{program} gate"),
            // ssh runs this with the login shell's `-c`, which may not read
            // the files that put ~/.local/bin on the PATH.
            None => "sh -c 'command -v termada >/dev/null 2>&1 && exec termada gate; \
                     exec \"$HOME/.local/bin/termada\" gate'"
                .into(),
        }
    }
}
