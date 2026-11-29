// Adapted from Herdr's `src/cli/worktree.rs` (Copyright Herdr contributors,
// Apache-2.0; see NOTICE). Changes: tests removed, and usage lines name the program it runs as.

#[path = "worktree_bindings.rs"]
pub(crate) mod bindings;

pub(crate) use bindings::command;

pub(super) fn run_worktree_command(args: &[String]) -> std::io::Result<i32> {
    super::run_json_request(bindings::request(args))
}

fn normalize_path_arg(value: &str) -> std::io::Result<String> {
    if super::target::is_remote() {
        if super::target::remote_path_is_absolute(value) || value == "~" || value.starts_with("~/")
        {
            return Ok(value.to_owned());
        }
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "remote worktree paths must be absolute or start with ~/",
        ));
    }
    let path = super::expand_tilde_path(value);
    let absolute = if path.is_absolute() {
        path
    } else {
        std::env::current_dir()?.join(path)
    };
    Ok(absolute.display().to_string())
}
