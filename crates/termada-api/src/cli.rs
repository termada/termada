// Adapted from Herdr's `src/cli.rs` (Copyright Herdr contributors,
// Apache-2.0; see NOTICE). Changes: only the API-backed commands are kept; the host program, its socket and plugin config folder are passed in.
//! The command line that turns arguments into API requests and prints the
//! replies, for `termada plugin …` and for plugins that run `herdr …`.
//! Adapted from Herdr (Copyright Herdr contributors, Apache-2.0; see NOTICE); changed to keep only the commands that send requests, to name
//! the program it runs as, and to take its socket and folders from the host.

use std::path::PathBuf;
use std::sync::OnceLock;

use crate::schema::{Method, Request};

pub(crate) mod agent;
mod api;
mod api_doc;
pub(crate) mod notification;
pub(crate) mod pane;
pub mod plugin;
pub(crate) mod projection;
mod server;
pub(crate) mod tab;
mod target;
mod workspace;
pub(crate) mod workspace_bindings;
pub(crate) mod worktree;

/// What the command line needs from the program it runs in.
#[derive(Debug, Clone)]
pub struct Host {
    /// The name it runs as, for usage lines (`termada`).
    pub program: &'static str,
    /// The API socket when no variable names one.
    pub socket: PathBuf,
    /// The folder holding each plugin's config folder.
    pub plugin_config_root: PathBuf,
}

static HOST: OnceLock<Host> = OnceLock::new();

/// Runs `args` (the command and its arguments, without the program name)
/// as the command line does, and returns its exit code; `None` when the
/// command is not one of these.
pub fn run(host: Host, args: &[String]) -> Option<std::io::Result<i32>> {
    let _ = HOST.set(host);
    let command = args.first()?.as_str();
    if args.len() == 1
        && let Some(group) = api_group(command)
    {
        eprintln!("{}", projection::group_commands(&group));
        return Some(Ok(2));
    }
    let rest = &args[1..];
    Some(match command {
        "api" => api::run_api_command(rest),
        "server" => server::run_server_command(rest),
        "workspace" => workspace::run_workspace_command(rest),
        "worktree" => worktree::run_worktree_command(rest),
        "tab" => tab::run_tab_command(rest),
        "notification" => notification::run_notification_command(rest),
        "agent" => agent::run_agent_command(rest),
        "pane" => pane::run_pane_command(rest),
        "plugin"
            if !rest
                .first()
                .is_some_and(|c| plugin::LOCAL.contains(&c.as_str())) =>
        {
            plugin::run_plugin_command(rest)
        }
        _ => return None,
    })
}

fn host() -> &'static Host {
    static NONE: OnceLock<Host> = OnceLock::new();
    HOST.get().unwrap_or_else(|| {
        NONE.get_or_init(|| Host {
            program: "termada",
            socket: PathBuf::new(),
            plugin_config_root: PathBuf::new(),
        })
    })
}

pub(crate) fn program() -> &'static str {
    host().program
}

/// The variable that names the API socket.
fn socket_variables() -> &'static [&'static str] {
    &["TERMADA_API_SOCKET"]
}

/// A plugin's config folder.
fn plugin_config_dir(plugin_id: &str) -> PathBuf {
    host().plugin_config_root.join(plugin_id)
}

/// API-backed command groups, which list their commands when run without one.
fn api_group(name: &str) -> Option<clap::Command> {
    Some(match name {
        "workspace" => workspace_bindings::command(),
        "worktree" => worktree::command(),
        "tab" => tab::command(),
        "notification" => notification::command(),
        "agent" => agent::command(),
        "pane" => pane::command(),
        "plugin" => plugin::command(),
        _ => return None,
    })
}

pub(crate) fn parse_token_assignment(raw: &str) -> Result<(String, Option<String>), String> {
    let Some((key, value)) = raw.split_once('=') else {
        return Err("token must use NAME=VALUE".into());
    };
    if key.is_empty() {
        return Err("token name must not be empty".into());
    }
    Ok((key.to_string(), Some(value.to_string())))
}

pub(crate) fn parse_env_assignment(raw: &str) -> Result<(String, String), String> {
    let Some((key, value)) = raw.split_once('=') else {
        return Err("env must use KEY=VALUE".into());
    };
    if key.is_empty() {
        return Err("env key must not be empty".into());
    }
    if key.contains('\0') || value.contains('\0') {
        return Err("env must not contain NUL bytes".into());
    }
    Ok((key.to_string(), value.to_string()))
}

pub(super) fn print_read_response(response: &serde_json::Value) -> std::io::Result<i32> {
    if response.get("error").is_some() {
        eprintln!("{response}");
        return Ok(1);
    }
    if let Some(text) = response["result"]["read"]["text"].as_str() {
        print!("{text}");
    }
    Ok(0)
}

pub(super) fn print_response(response: &serde_json::Value) -> std::io::Result<i32> {
    if response.get("error").is_some() {
        eprintln!("{response}");
        return Ok(1);
    }
    println!("{response}");
    Ok(0)
}

/// Sends a parsed request and prints its JSON response; parse failures never connect.
fn run_json_request(request: Result<Request, projection::ParseError>) -> std::io::Result<i32> {
    let request = match request {
        Ok(request) => request,
        Err(projection::ParseError::Usage(message)) => {
            eprintln!("{message}");
            return Ok(2);
        }
        Err(projection::ParseError::Io(error)) => return Err(error),
        Err(projection::ParseError::Clap(error)) => return print_clap_error(&error),
    };
    print_response(&send_request(&request)?)
}

/// Prints a Clap diagnostic or help page and returns its exit code.
pub(super) fn print_clap_error(error: &clap::Error) -> std::io::Result<i32> {
    error.print()?;
    Ok(error.exit_code())
}

pub(super) fn send_ok_request(method: Method) -> std::io::Result<i32> {
    let response = send_request(&Request {
        id: "cli:request".into(),
        method,
    })?;
    if response.get("error").is_some() {
        eprintln!("{response}");
        return Ok(1);
    }
    Ok(0)
}

pub(super) fn send_request(request: &Request) -> std::io::Result<serde_json::Value> {
    let socket = socket_variables()
        .iter()
        .find_map(std::env::var_os)
        .filter(|value| !value.is_empty())
        .map_or_else(|| host().socket.clone(), PathBuf::from);
    crate::client::request_value(&socket, request).map_err(|e| {
        std::io::Error::new(
            e.kind(),
            format!("no Termada daemon answers at {}: {e}", socket.display()),
        )
    })
}

pub(super) fn normalize_workspace_id(value: &str) -> String {
    value.to_string()
}

pub(super) fn normalize_tab_id(value: &str) -> String {
    value.to_string()
}

pub(super) fn normalize_pane_id(value: &str) -> String {
    value.to_string()
}

pub(super) fn parse_u32_flag(flag: &str, value: &str) -> std::io::Result<u32> {
    value
        .parse::<u32>()
        .map_err(|_| std::io::Error::other(format!("invalid value for {flag}: {value}")))
}

pub(super) fn parse_u64_flag(flag: &str, value: &str) -> std::io::Result<u64> {
    value
        .parse::<u64>()
        .map_err(|_| std::io::Error::other(format!("invalid value for {flag}: {value}")))
}

/// `~` and `~/rest` under the home folder; anything else as given.
pub(super) fn expand_tilde_path(path: &str) -> PathBuf {
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    match path.strip_prefix('~') {
        Some("") => home().unwrap_or_else(|| PathBuf::from(path)),
        Some(rest) if rest.starts_with('/') => home()
            .map(|home| home.join(&rest[1..]))
            .unwrap_or_else(|| PathBuf::from(path)),
        _ => PathBuf::from(path),
    }
}

/// A plugin folder named on the command line, made absolute.
pub(super) fn normalize_plugin_path_arg(value: &str) -> std::io::Result<String> {
    let path = expand_tilde_path(value);
    let absolute = if path.is_absolute() {
        path
    } else {
        std::env::current_dir()?.join(path)
    };
    Ok(absolute.display().to_string())
}
