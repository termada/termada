// Adapted from Herdr's `src/cli/notification_bindings.rs` (Copyright Herdr contributors,
// Apache-2.0; see NOTICE). Changes: tests removed, and usage lines name the program it runs as.

use clap::Command;

use crate::schema::common::NotificationShowProjection;
use crate::schema::{Method, Request};

use super::super::projection::{self, ParseError};

pub(crate) fn command() -> Command {
    Command::new("notification")
        .about("Show Termada notifications")
        .subcommand_required(true)
        .subcommand(
            projection::command("show", NotificationShowProjection::arguments())
                .about("Show a notification"),
        )
}

pub(crate) fn request(args: &[String]) -> Result<Request, ParseError> {
    // A bare `help` title historically asks for usage instead of showing a notification.
    // The title is a verbatim slot, so route through the help subcommand.
    let help_args;
    let args = match args {
        [show, title, ..] if show == "show" && title == "help" => {
            help_args = ["help".to_owned(), show.clone()];
            &help_args[..]
        }
        _ => args,
    };
    let bin = format!("{} notification", crate::cli::program());
    projection::parse(command().bin_name(bin), args, |matches| {
        let matches = matches
            .subcommand_matches("show")
            .ok_or_else(|| ParseError::Usage("missing notification show command".into()))?;
        Ok(Request {
            id: "cli:notification:show".into(),
            method: Method::NotificationShow(NotificationShowProjection::from_matches(matches)?),
        })
    })
}
