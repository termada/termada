// Adapted from Herdr's `src/cli/notification.rs` (Copyright Herdr contributors,
// Apache-2.0; see NOTICE). Changes: tests removed, and usage lines name the program it runs as.

#[path = "notification_bindings.rs"]
mod bindings;

pub(crate) use bindings::command;

pub(super) fn run_notification_command(args: &[String]) -> std::io::Result<i32> {
    super::run_json_request(bindings::request(args))
}
