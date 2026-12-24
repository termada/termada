//! The commands running in a chat: what its agent, or its shell, started
//! and left running, such as a dev server, with the ports they listen on
//! and whether those serve a web page. Reads `/proc` or runs `lsof` and
//! connects to the ports, so callers keep it off the core.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use termada_agents::process::{self, Listener, TreeProcess};
use termada_proto::{
    CommandError, Model, PaneId, PaneStatus, Port, ProcessesReply, RunningProcess, WebPage,
};

/// A command younger than this is left out: an agent runs many short ones,
/// such as a search or `git status`, that would only flicker by.
const SETTLED_MS: i64 = 3_000;

/// How long a port's answer is trusted before it is asked again.
const PAGE_TTL: Duration = Duration::from_secs(15);

/// How long a port has to answer.
const PAGE_TIMEOUT: Duration = Duration::from_secs(1);

/// The most of an answer read, enough for the head of any page.
const PAGE_BYTES: usize = 64 * 1024;

/// The processes under a pane's program, by ID and by parent.
struct Tree {
    root: u32,
    all: Vec<TreeProcess>,
    children: HashMap<u32, Vec<u32>>,
}

impl Tree {
    /// The tree under `pane`'s program; `Ok(None)` when it is not running.
    fn of(model: &Model, pane: PaneId) -> Result<Option<Self>, CommandError> {
        let p = model
            .panes
            .get(&pane)
            .ok_or_else(|| CommandError::not_found("pane", pane))?;
        let PaneStatus::Running { child_pid } = p.status else {
            return Ok(None);
        };
        let all = process::tree(child_pid);
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        for t in &all {
            let parent_known = all.iter().any(|o| o.process.pid == t.parent);
            if t.process.pid != child_pid && parent_known {
                children.entry(t.parent).or_default().push(t.process.pid);
            }
        }
        Ok(Some(Self {
            root: child_pid,
            all,
            children,
        }))
    }

    fn get(&self, pid: u32) -> Option<&TreeProcess> {
        self.all.iter().find(|t| t.process.pid == pid)
    }

    fn kids(&self, pid: u32) -> &[u32] {
        self.children.get(&pid).map_or(&[], Vec::as_slice)
    }

    /// `pid` and everything under it, parents before children.
    fn under(&self, pid: u32) -> Vec<u32> {
        let mut under = vec![pid];
        let mut at = 0;
        while let Some(&next) = under.get(at) {
            under.extend(self.kids(next));
            at += 1;
        }
        under
    }

    /// The commands to list: what the agent started, and what the
    /// processes above it in the pane started beside it; with no agent,
    /// what the pane's shell started, or the pane's own program when it
    /// is no shell.
    fn tops(&self, agent: Option<u32>) -> Vec<u32> {
        let Some(agent) = agent.filter(|a| self.get(*a).is_some()) else {
            return match self.get(self.root) {
                Some(t) if !process::is_shell(&t.process.name) => vec![self.root],
                _ => self.kids(self.root).to_vec(),
            };
        };
        let mut chain = vec![agent];
        while let Some(&last) = chain.last() {
            match self.get(last) {
                Some(t) if last != self.root && self.get(t.parent).is_some() => {
                    chain.push(t.parent);
                }
                _ => break,
            }
        }
        chain
            .iter()
            .flat_map(|&pid| self.kids(pid).iter().copied())
            .filter(|pid| !chain.contains(pid))
            .collect()
    }

    /// `top` as a row: named by the first process under it that is not a
    /// shell running one other command, with every port under it.
    fn running(&self, top: &TreeProcess, listeners: &[Listener]) -> RunningProcess {
        let mut shown = top;
        while process::is_shell(&shown.process.name) {
            match self.kids(shown.process.pid) {
                [only] => match self.get(*only) {
                    Some(next) => shown = next,
                    None => break,
                },
                _ => break,
            }
        }
        let under = self.under(top.process.pid);
        let ports = listeners
            .iter()
            .filter(|l| under.contains(&l.pid))
            .map(|l| Port {
                port: l.port,
                address: l.address.to_string(),
                pid: l.pid,
                program: l.program.clone(),
                page: page(l.pid, l.address, l.port),
            })
            .collect();
        RunningProcess {
            pid: top.process.pid,
            program: shown.process.name.clone(),
            command: command(shown),
            started_ms: top.started_ms,
            ports,
        }
    }
}

/// The commands running in `pane`: the processes its agent (`agent`) or
/// its shell started, oldest first, each with its own ports and those of
/// everything it started.
pub fn processes(
    model: &Model,
    pane: PaneId,
    agent: Option<u32>,
    now_ms: i64,
) -> Result<ProcessesReply, CommandError> {
    let Some(tree) = Tree::of(model, pane)? else {
        return Ok(ProcessesReply {
            processes: Vec::new(),
            problem: Some("the pane's program is not running".into()),
        });
    };
    let pids: Vec<u32> = tree.all.iter().map(|t| t.process.pid).collect();
    let listeners = process::listening(&pids);
    let mut out: Vec<RunningProcess> = tree
        .tops(agent)
        .into_iter()
        .filter_map(|top| tree.get(top))
        .filter(|t| t.started_ms.is_none_or(|at| now_ms - at >= SETTLED_MS))
        .map(|t| tree.running(t, &listeners))
        .collect();
    out.sort_by_key(|r| (r.started_ms, r.pid));
    Ok(ProcessesReply {
        processes: out,
        problem: None,
    })
}

/// How long after its agent a process may start and still be taken for one
/// of the agent's own helpers, such as an MCP server.
const HELPER_START_MS: i64 = 60_000;

/// A command in `pane` that ending `agent` would cut off. Helpers start
/// with their agent and serve only it; anything started later, or listening
/// on a port, is work. `None` when nothing is.
pub fn left_running(model: &Model, pane: PaneId, agent: u32) -> Option<String> {
    let tree = Tree::of(model, pane).ok()??;
    let agent_started = tree.get(agent)?.started_ms;
    let pids: Vec<u32> = tree.all.iter().map(|t| t.process.pid).collect();
    let listeners = process::listening(&pids);
    tree.tops(Some(agent))
        .into_iter()
        .flat_map(|top| tree.under(top))
        .filter_map(|pid| tree.get(pid))
        .find(|t| {
            let helper = t
                .started_ms
                .zip(agent_started)
                .is_some_and(|(at, agent)| at - agent < HELPER_START_MS);
            !helper || listeners.iter().any(|l| l.pid == t.process.pid)
        })
        .map(command)
}

/// Stops the command `pid` that `pane` lists now, and everything it
/// started, children first.
pub fn stop(model: &Model, pane: PaneId, agent: Option<u32>, pid: u32) -> Result<(), CommandError> {
    let invalid = |reason: String| CommandError::Invalid { reason };
    let tree = Tree::of(model, pane)?
        .ok_or_else(|| invalid("the pane's program is not running".into()))?;
    if !tree.tops(agent).contains(&pid) {
        return Err(invalid(format!(
            "process {pid} is not one of this chat's commands now"
        )));
    }
    for process in tree.under(pid).iter().rev() {
        // It may have ended already.
        let _ = termada_support::process::end(*process, termada_support::process::Ending::Ask);
    }
    Ok(())
}

/// The address `port` listens on in `pane`, everything under its program
/// included; an error says why there is none.
pub fn listening_on(model: &Model, pane: PaneId, port: u16) -> Result<IpAddr, String> {
    let p = model
        .panes
        .get(&pane)
        .ok_or_else(|| CommandError::not_found("pane", pane).to_string())?;
    let PaneStatus::Running { child_pid } = p.status else {
        return Err("the pane's program is not running".into());
    };
    process::listening(&process::descendants(child_pid))
        .into_iter()
        .find(|l| l.port == port)
        .map(|l| l.address)
        .ok_or_else(|| format!("the pane does not listen on port {port} now"))
}

/// Where to reach a server listening on `address`: itself, or loopback for
/// one listening on every address.
pub fn reach(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    }
}

/// A process's command line, its program by name rather than full path.
fn command(t: &TreeProcess) -> String {
    match t.process.argv.as_deref() {
        Some([program, rest @ ..]) => {
            let name = program.rsplit('/').next().unwrap_or(program);
            std::iter::once(name)
                .chain(rest.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(" ")
        }
        _ => t.process.name.clone(),
    }
}

/// What a port answered, by process and port, and when it was asked.
type Answers = HashMap<(u32, u16), (Instant, Option<WebPage>)>;

/// Answers by port, kept for [`PAGE_TTL`].
static PAGES: LazyLock<Mutex<Answers>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// The page `pid` serves on `port`, from the cache while it is fresh.
fn page(pid: u32, address: IpAddr, port: u16) -> Option<WebPage> {
    let key = (pid, port);
    if let Ok(cache) = PAGES.lock()
        && let Some((at, page)) = cache.get(&key)
        && at.elapsed() < PAGE_TTL
    {
        return page.clone();
    }
    let found = ask_page(address, port);
    if let Ok(mut cache) = PAGES.lock() {
        cache.retain(|_, (at, _)| at.elapsed() < PAGE_TTL);
        cache.insert(key, (Instant::now(), found.clone()));
    }
    found
}

/// Asks `GET /` of the port: a web page answers with a redirect, or with
/// success and HTML. Anything else, or no answer within [`PAGE_TIMEOUT`],
/// is no page.
fn ask_page(address: IpAddr, port: u16) -> Option<WebPage> {
    let host = reach(address);
    let deadline = Instant::now() + PAGE_TIMEOUT;
    let mut stream = TcpStream::connect_timeout(&SocketAddr::new(host, port), PAGE_TIMEOUT).ok()?;
    stream.set_write_timeout(Some(PAGE_TIMEOUT)).ok()?;
    let request = format!(
        "GET / HTTP/1.1\r\nHost: localhost:{port}\r\nAccept: text/html\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).ok()?;
    let mut answer = Vec::new();
    let mut chunk = [0u8; 8192];
    while answer.len() < PAGE_BYTES {
        let left = deadline.checked_duration_since(Instant::now())?;
        stream.set_read_timeout(Some(left)).ok()?;
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => answer.extend_from_slice(&chunk[..n]),
        }
        if title_end(&answer).is_some() {
            break;
        }
    }
    read_page(&String::from_utf8_lossy(&answer))
}

/// Where `</title` starts in `bytes`, once the page's title has arrived.
fn title_end(bytes: &[u8]) -> Option<usize> {
    bytes
        .windows(7)
        .position(|w| w.eq_ignore_ascii_case(b"</title"))
}

/// Reads an HTTP answer: a page when it redirects, or succeeds with HTML.
fn read_page(answer: &str) -> Option<WebPage> {
    let (head, body) = answer.split_once("\r\n\r\n").unwrap_or((answer, ""));
    let mut lines = head.lines();
    let status: u16 = lines
        .next()?
        .strip_prefix("HTTP/")?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()?;
    let header = |name: &str| {
        head.lines().skip(1).find_map(|l| {
            let (key, value) = l.split_once(':')?;
            key.trim()
                .eq_ignore_ascii_case(name)
                .then(|| value.trim().to_ascii_lowercase())
        })
    };
    if (300..400).contains(&status) && header("location").is_some() {
        return Some(WebPage { title: None });
    }
    let html = header("content-type").is_some_and(|t| {
        let kind = t.split(';').next().unwrap_or("").trim().to_owned();
        kind == "text/html" || kind == "application/xhtml+xml"
    });
    ((200..300).contains(&status) && status != 204 && status != 205 && html)
        .then(|| WebPage { title: title(body) })
}

/// The text of a page's `<title>`, its spaces collapsed and the common
/// entities read.
fn title(body: &str) -> Option<String> {
    let lower = body.to_ascii_lowercase();
    let open = lower.find("<title")?;
    let start = open + lower[open..].find('>')? + 1;
    let end = start + lower[start..].find("</title")?;
    let text = body[start..end]
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then_some(text)
}
