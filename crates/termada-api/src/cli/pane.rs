// Adapted from Herdr's `src/cli/pane.rs` (Copyright Herdr contributors,
// Apache-2.0; see NOTICE). Changes: tests removed, and usage lines name the program it runs as.

pub(crate) mod bindings;

use clap::ArgMatches;

use super::projection::ParseError;
use crate::schema::panes::{PaneMetadataProjection, PaneMoveProjection, PaneSwapProjection};
use crate::schema::{Method, PaneDirection, PaneMoveDestination};

pub(crate) fn command() -> clap::Command {
    bindings::command()
}

pub(super) fn run_pane_command(args: &[String]) -> std::io::Result<i32> {
    let Some(name) = args.first() else {
        command().print_help()?;
        println!();
        return Ok(2);
    };
    if matches!(name.as_str(), "help" | "--help" | "-h") {
        command().print_help()?;
        println!();
        return Ok(0);
    }
    let Some(leaf) = bindings::LEAVES.iter().find(|leaf| leaf.name == name) else {
        if let Err(error) = command().no_binary_name(true).try_get_matches_from(args) {
            return super::print_clap_error(&error);
        }
        return Ok(2);
    };
    let request = match leaf.request(&args[1..]) {
        Ok(request) => request,
        Err(ParseError::Io(error)) => return Err(error),
        Err(ParseError::Usage(message)) => {
            eprintln!("{message}");
            return Ok(2);
        }
        Err(ParseError::Clap(error)) => return super::print_clap_error(&error),
    };
    if matches!(leaf.output, bindings::Output::Quiet) {
        return super::send_ok_request(request.method);
    }
    let response = super::send_request(&request)?;
    match leaf.output {
        bindings::Output::Json => super::print_response(&response),
        bindings::Output::Read => super::print_read_response(&response),
        bindings::Output::Quiet => {
            if response.get("error").is_some() {
                super::print_response(&response)
            } else {
                Ok(0)
            }
        }
    }
}

fn last_index(matches: &ArgMatches, names: &[&str]) -> Option<usize> {
    names
        .iter()
        .filter_map(|name| {
            if matches.value_source(name) == Some(clap::parser::ValueSource::CommandLine) {
                matches
                    .indices_of(name)
                    .and_then(|mut indices| indices.next_back())
            } else {
                None
            }
        })
        .max()
}

fn caller_target(
    matches: &ArgMatches,
    pane: Option<String>,
    caller: Option<&str>,
    default_caller: bool,
    require_current_caller: bool,
) -> Result<Option<String>, ParseError> {
    let current = last_index(matches, &["current"]);
    let mut explicit = last_index(matches, &["pane"]);
    if matches.try_get_one::<String>("pane_id").is_ok() {
        explicit = explicit.max(last_index(matches, &["pane_id"]));
    }
    if current.is_some() && current > explicit {
        let caller = caller.map(super::normalize_pane_id);
        if require_current_caller && caller.is_none() {
            return Err(ParseError::Usage(
                "--current requires TERMADA_PANE_ID".into(),
            ));
        }
        return Ok(caller);
    }
    if current.is_none() && explicit.is_none() && default_caller {
        return Ok(caller.map(super::normalize_pane_id));
    }
    Ok(pane)
}

fn direction(value: &str) -> Result<PaneDirection, ParseError> {
    bindings::parse_choice(bindings::DIRECTIONS, "pane direction", value)
}

fn finite(name: &str, value: &str) -> Result<f32, ParseError> {
    value
        .parse::<f32>()
        .ok()
        .filter(|value| value.is_finite())
        .ok_or_else(|| ParseError::Usage(format!("invalid {name}: {value}")))
}

fn source(value: String) -> Result<String, ParseError> {
    let value = value.trim().to_owned();
    if value.is_empty() {
        return Err(ParseError::Usage("missing required --source".into()));
    }
    Ok(value)
}

fn swap(matches: &ArgMatches) -> Result<Method, ParseError> {
    let mut params = PaneSwapProjection::from_matches(matches)?;
    let directional = params.direction.is_some();
    let explicit = params.source_pane_id.is_some() || params.target_pane_id.is_some();
    if !((directional && !explicit)
        || (!directional
            && explicit
            && params.pane_id.is_none()
            && params.source_pane_id.is_some()
            && params.target_pane_id.is_some()))
    {
        return Err(ParseError::Usage(
            "provide a direction or both source and target panes".into(),
        ));
    }
    params.source_pane_id = params
        .source_pane_id
        .map(|value| super::normalize_pane_id(&value));
    params.target_pane_id = params
        .target_pane_id
        .map(|value| super::normalize_pane_id(&value));
    Ok(Method::PaneSwap(params))
}

fn move_pane(matches: &ArgMatches) -> Result<Method, ParseError> {
    let mut params = PaneMoveProjection::from_matches(matches)?;
    let text = |name| {
        matches
            .get_many::<String>(name)
            .and_then(|mut values| values.next_back())
            .cloned()
    };
    let ratio = text("ratio")
        .map(|value| finite("ratio", &value))
        .transpose()?;
    params.destination = if let Some(tab) = text("tab") {
        let split =
            text("split").ok_or_else(|| ParseError::Usage("missing required --split".into()))?;
        PaneMoveDestination::Tab {
            tab_id: super::normalize_tab_id(&tab),
            target_pane_id: text("target-pane").map(|value| super::normalize_pane_id(&value)),
            split: bindings::parse_choice(bindings::SPLITS, "split direction", &split)?,
            ratio,
        }
    } else if matches.get_flag("new-tab") {
        PaneMoveDestination::NewTab {
            workspace_id: text("workspace").map(|value| super::normalize_workspace_id(&value)),
            label: text("label"),
        }
    } else {
        PaneMoveDestination::NewWorkspace {
            label: text("label"),
            tab_label: text("tab-label"),
        }
    };
    Ok(Method::PaneMove(params))
}

fn metadata(matches: &ArgMatches) -> Result<Method, ParseError> {
    let mut params = PaneMetadataProjection::from_matches(matches)?;
    params.source = source(params.source)?;
    if params
        .applies_to_source
        .as_deref()
        .is_some_and(|value| value.trim().is_empty())
    {
        return Err(ParseError::Usage(
            "missing value for --applies-to-source".into(),
        ));
    }
    if params.title.is_none()
        && params.display_agent.is_none()
        && params.state_labels.is_empty()
        && params.tokens.is_empty()
        && !params.clear_title
        && !params.clear_display_agent
        && !params.clear_state_labels
    {
        return Err(ParseError::Usage(
            "missing metadata field to set or clear".into(),
        ));
    }
    Ok(Method::PaneReportMetadata(params))
}
