// Adapted from Herdr's `src/cli/server.rs` (Copyright Herdr contributors,
// Apache-2.0; see NOTICE). Changes: only `reload-config` is kept, since
// Termada's daemon is started, stopped and updated by Termada itself, and
// usage lines name the program it runs as.

use crate::schema::{EmptyParams, Method, Request};

pub(super) fn run_server_command(args: &[String]) -> std::io::Result<i32> {
    match args.first().map(String::as_str) {
        Some("reload-config") => server_reload_config(&args[1..]),
        Some("help" | "--help" | "-h") => {
            print_server_help();
            Ok(0)
        }
        _ => {
            print_server_help();
            Ok(2)
        }
    }
}

fn server_reload_config(args: &[String]) -> std::io::Result<i32> {
    if !args.is_empty() {
        eprintln!("usage: {} server reload-config", super::program());
        return Ok(2);
    }
    super::print_response(&super::send_request(&Request {
        id: "cli:server:reload-config".into(),
        method: Method::ServerReloadConfig(EmptyParams::default()),
    })?)
}

fn print_server_help() {
    let program = super::program();
    eprintln!("{program} server commands:");
    eprintln!("  {program} server reload-config  reload config.toml in the running server");
}
