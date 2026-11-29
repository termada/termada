//! The other machines on this device's tailnet, as `tailscale status
//! --json` reports them: where pairing looks for a machine showing a code,
//! and what the client offers to add.

use std::collections::BTreeMap;
use std::net::IpAddr;

use serde::Deserialize;

/// A machine on the tailnet other than this one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    /// Its host name, such as `mac`.
    pub host_name: String,
    /// Its MagicDNS name without the final dot, such as
    /// `mac.example.ts.net`, when the tailnet gives names.
    pub dns_name: Option<String>,
    /// Its tailnet addresses.
    pub ips: Vec<IpAddr>,
    /// It is connected to the tailnet now.
    pub online: bool,
    /// Its system, in Tailscale's words: `linux`, `macOS`, `iOS`, …
    pub os: String,
}

impl Peer {
    /// The name ssh reaches it by: its MagicDNS name, else its first
    /// address, else its host name.
    pub fn ssh_host(&self) -> String {
        self.dns_name
            .clone()
            .or_else(|| self.ips.first().map(IpAddr::to_string))
            .unwrap_or_else(|| self.host_name.clone())
    }
}

/// Why the tailnet could not be read.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// `tailscale` could not be run.
    #[error("cannot run tailscale ({0})")]
    Run(std::io::Error),
    /// It ran and failed.
    #[error("tailscale status failed: {0}")]
    Failed(String),
    /// Its output was not what it prints.
    #[error("cannot read `tailscale status --json`: {0}")]
    Parse(serde_json::Error),
}

/// Every other machine on the tailnet, online or not, by host name.
pub fn peers() -> Result<Vec<Peer>, Error> {
    let out = std::process::Command::new("tailscale")
        .args(["status", "--json"])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(Error::Run)?;
    if !out.status.success() {
        return Err(Error::Failed(
            String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        ));
    }
    parse(&out.stdout)
}

/// The peers in `tailscale status --json` output.
fn parse(json: &[u8]) -> Result<Vec<Peer>, Error> {
    let status: Status = serde_json::from_slice(json).map_err(Error::Parse)?;
    let mut out: Vec<Peer> = status
        .peer
        .into_values()
        .map(|p| Peer {
            dns_name: Some(p.dns_name.trim_end_matches('.').to_owned()).filter(|n| !n.is_empty()),
            host_name: p.host_name,
            ips: p.ips,
            online: p.online,
            os: p.os,
        })
        .collect();
    out.sort_by(|a, b| a.host_name.cmp(&b.host_name));
    Ok(out)
}

/// The parts of `tailscale status --json` read here.
#[derive(Debug, Deserialize)]
struct Status {
    #[serde(rename = "Peer", default)]
    peer: BTreeMap<String, RawPeer>,
}

#[derive(Debug, Deserialize)]
struct RawPeer {
    #[serde(rename = "HostName")]
    host_name: String,
    #[serde(rename = "DNSName", default)]
    dns_name: String,
    #[serde(rename = "TailscaleIPs", default)]
    ips: Vec<IpAddr>,
    #[serde(rename = "Online", default)]
    online: bool,
    #[serde(rename = "OS", default)]
    os: String,
}
