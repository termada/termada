//! Who is asking: the pane a command runs in. Adapted from Herdr (Copyright Herdr contributors, Apache-2.0; see NOTICE); changed to read
//! Termada's variable as well and to drop saved-machine routing, which
//! `termada --machine` does instead.

/// The pane this command runs in, from the variable panes are given.
pub(super) fn caller_pane_id() -> Option<String> {
    std::env::var("TERMADA_PANE_ID")
        .ok()
        .filter(|value| !value.trim().is_empty())
}

/// Requests always go to this machine's socket.
pub(super) fn is_remote() -> bool {
    false
}

/// Whether `path` is absolute where the request runs.
pub(super) fn remote_path_is_absolute(path: &str) -> bool {
    std::path::Path::new(path).is_absolute()
}
