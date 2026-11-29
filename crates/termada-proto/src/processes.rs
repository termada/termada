//! The commands running in a chat, such as the dev server an agent
//! started, with the TCP ports they listen on and the web pages those
//! serve.

use std::net::IpAddr;

use serde::{Deserialize, Serialize};

/// The answer to `Query::Processes`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessesReply {
    /// The commands, oldest first.
    pub processes: Vec<RunningProcess>,
    /// Why there are none to look for, in words for the reader.
    pub problem: Option<String>,
}

/// A command running in a chat, with everything it started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunningProcess {
    /// Its process ID.
    pub pid: u32,
    /// Its short name.
    pub program: String,
    /// Its command line, arguments joined by spaces.
    pub command: String,
    /// When it started (Unix milliseconds), when the system says.
    pub started_ms: Option<i64>,
    /// The ports it, or anything it started, listens on, by port.
    pub ports: Vec<Port>,
}

impl RunningProcess {
    /// Its ports that serve a web page.
    pub fn pages(&self) -> impl Iterator<Item = &Port> {
        self.ports.iter().filter(|p| p.page.is_some())
    }
}

/// One listening port.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Port {
    pub port: u16,
    /// The address it is bound to, as the system prints it.
    pub address: String,
    /// The listening process.
    pub pid: u32,
    /// Its short name.
    pub program: String,
    /// The web page it serves at `/`, when it answers as one.
    pub page: Option<WebPage>,
}

/// A port that answers `GET /` with a web page or a redirect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebPage {
    /// The page's title, when it has one.
    pub title: Option<String>,
}

impl Port {
    /// The address to open it at: `localhost` for a loopback or
    /// all-addresses binding, otherwise the bound address.
    pub fn url(&self) -> String {
        let host = match self.address.parse::<IpAddr>() {
            Ok(ip) if ip.is_loopback() || ip.is_unspecified() => "localhost".to_owned(),
            Ok(IpAddr::V6(ip)) => format!("[{ip}]"),
            Ok(IpAddr::V4(ip)) => ip.to_string(),
            Err(_) => self.address.clone(),
        };
        format!("http://{host}:{}", self.port)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(address: &str) -> String {
        Port {
            port: 5173,
            address: address.into(),
            pid: 1,
            program: "node".into(),
            page: None,
        }
        .url()
    }

    #[test]
    fn preview_url_uses_localhost_for_wildcards() {
        for wildcard in ["0.0.0.0", "::", "127.0.0.1", "::1"] {
            assert_eq!(at(wildcard), "http://localhost:5173", "{wildcard}");
        }
        assert_eq!(at("192.168.1.4"), "http://192.168.1.4:5173");
        assert_eq!(at("fe80::1"), "http://[fe80::1]:5173");
    }
}
