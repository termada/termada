//! Opening a pane's dev server, from the Processes tab or a link clicked in
//! the pane: on this machine at once; on a paired machine through a Termada
//! Link tunnel, so the browser here reaches it without the port being open
//! on the network.

use std::net::IpAddr;

use termada_proto::{PaneId, Port};

use super::App;
use crate::conn::{AppEvent, Target};
use crate::machines;

/// A page on a pane's machine's loopback: `scheme://localhost:port` and
/// the path, query and fragment after it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Page {
    scheme: String,
    port: u16,
    rest: String,
}

impl Page {
    /// The page `url` names when its host is the machine itself
    /// (`localhost`, a loopback or an all-addresses IP) over http or https.
    fn local(url: &str) -> Option<Self> {
        let (scheme, after) = url.split_once("://")?;
        let known = match scheme.to_ascii_lowercase().as_str() {
            "http" => 80,
            "https" => 443,
            _ => return None,
        };
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        let (authority, rest) = after.split_at(end);
        let (host, port) = match authority.strip_prefix('[') {
            Some(v6) => {
                let (host, tail) = v6.split_once(']')?;
                (host, tail.strip_prefix(':'))
            }
            None => match authority.rsplit_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (authority, None),
            },
        };
        let here = host.eq_ignore_ascii_case("localhost")
            || host
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified());
        let port = match port {
            Some(p) => p.parse().ok()?,
            None => known,
        };
        here.then(|| Self {
            scheme: scheme.to_owned(),
            port,
            rest: rest.to_owned(),
        })
    }

    /// The same page at `port` on this device's loopback.
    fn at(&self, port: u16) -> String {
        format!("{}://localhost:{port}{}", self.scheme, self.rest)
    }
}

impl App {
    /// Opens `port`, which a program in `pane` listens on, in this device's
    /// browser.
    pub(super) fn open_port(&mut self, pane: PaneId, port: Port) {
        if self.is_far(pane) {
            let page = Page {
                scheme: "http".into(),
                port: port.port,
                rest: String::new(),
            };
            return self.open_far(pane, page);
        }
        self.open_locally(&port.url());
    }

    /// Opens `url`, clicked in `pane`. A localhost page of another machine's
    /// pane is that machine's, so it opens through a tunnel.
    pub(super) fn open_link(&mut self, pane: PaneId, url: &str) {
        match Page::local(url) {
            Some(page) if self.is_far(pane) => self.open_far(pane, page),
            _ => self.open_locally(url),
        }
    }

    fn is_far(&self, pane: PaneId) -> bool {
        machines::of_pane(&self.machines, pane)
            .is_some_and(|at| self.machines[at].target.is_remote())
    }

    /// Opens `page` of `pane`'s machine here through a tunnel, or says why
    /// it cannot.
    fn open_far(&mut self, pane: PaneId, page: Page) {
        let Some(at) = machines::of_pane(&self.machines, pane) else {
            return;
        };
        let machine = &self.machines[at];
        let name = machine.name().to_owned();
        let Some(conn) = &machine.conn else {
            self.view.message = Some(format!("{name} is not connected"));
            return;
        };
        let Some(tunnels) = conn.tunnels().cloned() else {
            let host = match &machine.target {
                Target::Remote(remote) => remote.host.clone(),
                _ => name.clone(),
            };
            let p = page.port;
            self.view.message = Some(format!(
                "{name} is reached over ssh, so its ports open only over Termada Link; \
                 forward this one with `ssh -L {p}:localhost:{p} {host}`"
            ));
            return;
        };
        let tx = self.tx.clone();
        let started = std::thread::Builder::new()
            .name("forward".into())
            .spawn(move || {
                let result = tunnels.forward(pane, page.port);
                let _ = tx.send(AppEvent::Forwarded(
                    result.map(|local| page.at(local.port())),
                ));
            });
        if let Err(e) = started {
            self.view.message = Some(format!("cannot open the port: {e}"));
        }
    }

    /// A tunnel opened and `result` is the page to open here, or it could
    /// not.
    pub(super) fn forwarded(&mut self, result: Result<String, String>) {
        match result {
            Ok(url) => self.open_locally(&url),
            Err(why) => self.view.message = Some(format!("cannot open the port: {why}")),
        }
    }
}
