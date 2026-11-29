//! `plugin` commands that go to the API socket. Adapted from Herdr (Copyright Herdr contributors, Apache-2.0; see NOTICE); changed to leave
//! install, update, uninstall and config-dir to the caller, to find
//! config folders under the host's root, and to show git URL sources.

use super::projection::{self, ParseError};
use crate::schema::{
    InstalledPluginInfo, Method, PluginListParams, PluginSourceKind, Request, ResponseResult,
    SuccessResponse,
};

pub(crate) mod bindings;

pub(crate) fn command() -> clap::Command {
    bindings::command()
}

/// The `plugin` commands the caller carries out itself.
pub const LOCAL: &[&str] = &[
    "new",
    "check",
    "install",
    "update",
    "uninstall",
    "config-dir",
];

pub(super) fn run_plugin_command(args: &[String]) -> std::io::Result<i32> {
    let (method, json) = match projection::parse(
        command().bin_name(format!("{} plugin", super::program())),
        args,
        bindings::from_matches,
    ) {
        Ok(parsed) => parsed,
        Err(ParseError::Io(error)) => return Err(error),
        Err(ParseError::Usage(message)) => {
            eprintln!("{message}");
            return Ok(2);
        }
        Err(ParseError::Clap(error)) => return super::print_clap_error(&error),
    };
    match method {
        Method::PluginList(params) => plugin_list(params, json),
        method => super::print_response(&super::send_request(&Request {
            id: "cli:plugin".into(),
            method,
        })?),
    }
}

fn plugin_list(params: PluginListParams, json: bool) -> std::io::Result<i32> {
    let response = super::send_request(&Request {
        id: "cli:plugin".into(),
        method: Method::PluginList(params),
    })?;
    if json {
        return super::print_response(&response);
    }
    print_plugin_list_human(&response)
}

fn print_plugin_list_human(response: &serde_json::Value) -> std::io::Result<i32> {
    if response.get("error").is_some() {
        return super::print_response(response);
    }
    let parsed: SuccessResponse =
        serde_json::from_value(response.clone()).map_err(std::io::Error::other)?;
    let ResponseResult::PluginList { plugins } = parsed.result else {
        return super::print_response(response);
    };
    if plugins.is_empty() {
        println!("No plugins installed.");
        return Ok(0);
    }
    println!(
        "{} plugin{} installed:",
        plugins.len(),
        if plugins.len() == 1 { "" } else { "s" }
    );
    for plugin in plugins {
        let enabled = if plugin.enabled {
            "enabled"
        } else {
            "disabled"
        };
        let warning = if plugin.warnings.is_empty() {
            String::new()
        } else {
            format!("; {} warning(s)", plugin.warnings.len())
        };
        println!(
            "- {} ({}) {} [{}{}]",
            plugin.plugin_id,
            plugin.name,
            enabled,
            source_display(&plugin),
            warning
        );
        println!(
            "  config: {}",
            super::plugin_config_dir(&plugin.plugin_id).display()
        );
        for warning in plugin.warnings {
            println!("  warning: {warning}");
        }
    }
    Ok(0)
}

/// Where a plugin came from, as `list` shows it.
pub fn source_display(plugin: &InstalledPluginInfo) -> String {
    let reference = || {
        plugin
            .source
            .requested_ref
            .as_deref()
            .or(plugin.source.resolved_commit.as_deref())
            .unwrap_or("unknown")
    };
    match plugin.source.kind {
        PluginSourceKind::Github => {
            let owner = plugin.source.owner.as_deref().unwrap_or("unknown");
            let repo = plugin.source.repo.as_deref().unwrap_or("unknown");
            let subdir = plugin
                .source
                .subdir
                .as_deref()
                .map(|subdir| format!("/{subdir}"))
                .unwrap_or_default();
            format!("github:{owner}/{repo}{subdir}@{}", reference())
        }
        PluginSourceKind::Git => {
            let url = plugin.source.url.as_deref().unwrap_or("unknown");
            format!("git:{url}@{}", reference())
        }
        PluginSourceKind::Local => format!("local:{}", plugin.plugin_root),
    }
}
