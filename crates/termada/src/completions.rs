//! `termada completions`: shell completion scripts.
//!
//! The copy of the command line that scripts are built from is adapted from
//! Herdr's `src/cli/completion.rs` (`completion_command`; Copyright Herdr
//! contributors, Apache-2.0; see NOTICE). Changed: split by command and
//! argument.

use std::io::Write;

use clap::{Arg, Command};
use clap_complete::Shell;

/// Prints `shell`'s completion script for `source`, the full command line,
/// not yet built.
pub fn print(shell: Shell, source: &Command) -> anyhow::Result<()> {
    let mut script = Vec::new();
    clap_complete::generate(shell, &mut shown(source), "termada", &mut script);
    // A closed pipe, as from `| head`, is the reader's choice.
    match std::io::stdout().lock().write_all(&script) {
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        written => Ok(written?),
    }
}

/// `source`, not yet built, without its hidden commands, arguments and
/// values, which the generators would offer. Only for completing: it keeps
/// no relations between arguments, which parsing needs and completing does
/// not. Building it adds clap's own help and version.
fn shown(source: &Command) -> Command {
    let mut command = Command::new(source.get_name().to_owned())
        .visible_aliases(source.get_visible_aliases().map(str::to_owned));
    if let Some(about) = source.get_about() {
        command = command.about(about.clone());
    }
    if let Some(version) = source.get_version() {
        command = command.version(version.to_owned());
    }
    for given in source.get_arguments().filter(|a| !a.is_hide_set()) {
        command = command.arg(shown_arg(given));
    }
    command.subcommands(
        source
            .get_subcommands()
            .filter(|c| !c.is_hide_set())
            .map(shown),
    )
}

fn shown_arg(given: &Arg) -> Arg {
    let mut arg = Arg::new(given.get_id().clone())
        .action(given.get_action().clone())
        .value_hint(given.get_value_hint());
    if let Some(long) = given.get_long() {
        arg = arg.long(long.to_owned());
    }
    if let Some(short) = given.get_short() {
        arg = arg.short(short);
    }
    if let Some(aliases) = given.get_visible_aliases() {
        arg = arg.visible_aliases(aliases.into_iter().map(str::to_owned));
    }
    if let Some(help) = given.get_help() {
        arg = arg.help(help.clone());
    }
    if let Some(names) = given.get_value_names() {
        arg = arg.value_names(names.iter().cloned());
    }
    if let Some(arity) = given.get_num_args() {
        arg = arg.num_args(arity);
    }
    if let Some(index) = given.get_index() {
        arg = arg.index(index);
    }
    if let Some(values) = given.get_value_parser().possible_values() {
        arg = arg.value_parser(clap::builder::PossibleValuesParser::new(
            values.filter(|v| !v.is_hide_set()),
        ));
    }
    arg
}
