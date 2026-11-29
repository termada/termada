//! Cloning a repository for Add project, and telling whether two
//! checkouts are of one repository.

use std::ffi::OsStr;
use std::path::Path;

use crate::git::worktree::{GitError, git, git_with};

/// SSH without prompts: a passphrase or host key question would land on
/// the terminal the client draws on, and nobody would see it.
const BATCH_SSH: &str = "ssh -o BatchMode=yes";

/// Clones `url` into `dest`, which must not exist or be empty. Git never
/// prompts: a clone that needs credentials it cannot find fails at once.
/// The error is one line, such as `fatal: repository ... not found`.
pub fn clone(url: &str, dest: &Path) -> Result<(), GitError> {
    let Some(dest_str) = dest.to_str() else {
        return Err(GitError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is not a UTF-8 path", dest.display()),
        )));
    };
    let existed = dest.exists();
    // A command the user set for SSH is kept; it may already be quiet.
    let ssh = std::env::var_os("GIT_SSH_COMMAND").unwrap_or_else(|| BATCH_SSH.into());
    let env: [(&str, &OsStr); 1] = [("GIT_SSH_COMMAND", &ssh)];
    let args = ["clone", "--quiet", "--", url, dest_str];
    let result = git_with(Path::new("/"), &args, &env, None).and_then(|outcome| {
        outcome.map(|_| ()).map_err(|said| GitError::Git {
            command: "clone".into(),
            message: first_error(&said).to_owned(),
        })
    });
    if result.is_err() && !existed {
        // Remove an empty destination folder left behind when cloning fails.
        let _ = std::fs::remove_dir(dest);
    }
    result
}

/// The URL `dir`'s repository fetches from: its `origin`, else its first
/// remote, without a password written into it; `None` outside a
/// repository or without one.
pub fn remote_url(dir: &Path) -> Option<String> {
    let read = |args: &[&str]| {
        git(dir, args)
            .ok()?
            .ok()
            .map(|out| out.trim().to_owned())
            .filter(|out| !out.is_empty())
    };
    read(&["config", "--get", "remote.origin.url"])
        .or_else(|| {
            let first = read(&["remote"])?.lines().next()?.to_owned();
            read(&["config", "--get", &format!("remote.{first}.url")])
        })
        .map(|url| without_password(&url))
}

/// `url` with any `user:password@` in it cut to `user@`.
fn without_password(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    match authority.rsplit_once('@') {
        Some((user, host)) if user.contains(':') => {
            let user = user.split(':').next().unwrap_or_default();
            format!("{scheme}://{user}@{host}/{path}")
        }
        _ => url.to_owned(),
    }
}

/// What two URLs of one repository share, whichever way each reaches it:
/// `git@host:me/app.git`, `ssh://git@host/me/app`, and
/// `https://host/me/app.git` are all `host/me/app`.
pub fn remote_key(url: &str) -> String {
    let url = url.trim().trim_end_matches('/');
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let rest = match rest.split_once('@') {
        Some((user, after)) if !user.contains(['/', ':']) => after,
        _ => rest,
    };
    // `host:path` puts a colon where the others put a slash, and
    // `host:22/path` names a port.
    let rest = match rest.split_once(':') {
        Some((host, path)) if !host.contains('/') => {
            let path = path.trim_start_matches(|c: char| c.is_ascii_digit());
            format!("{host}/{}", path.trim_start_matches('/'))
        }
        _ => rest.to_owned(),
    };
    let rest = rest.strip_suffix(".git").unwrap_or(&rest);
    rest.to_lowercase()
}

/// The first line of what git said that is not a warning or a hint: a
/// `fatal:` line, or the line SSH printed before git's own, which says
/// more (`ssh: connect to host … Connection refused`).
fn first_error(said: &str) -> &str {
    said.lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("warning:") && !l.starts_with("hint:"))
        .unwrap_or(said)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use super::*;
    use crate::git::testing::repo;

    #[test]
    fn clone_copies_a_repository() {
        let source = repo();
        let into = tempfile::tempdir().unwrap();
        let dest = into.path().join("copy");
        clone(source.path().to_str().unwrap(), &dest).unwrap();
        assert_eq!(
            std::fs::read_to_string(dest.join("README")).unwrap(),
            "hello\n"
        );
    }

    #[test]
    fn clone_into_an_existing_folder_fails() {
        let source = repo();
        let dest = tempfile::tempdir().unwrap();
        std::fs::write(dest.path().join("keep"), "mine").unwrap();
        match clone(source.path().to_str().unwrap(), dest.path()) {
            Err(GitError::Git { message, .. }) => {
                assert!(message.starts_with("fatal:"), "{message}");
                assert!(message.contains("already exists"), "{message}");
                assert!(!message.contains('\n'), "{message}");
            }
            other => panic!("a git error was expected, got {other:?}"),
        }
        assert_eq!(
            std::fs::read_to_string(dest.path().join("keep")).unwrap(),
            "mine"
        );
    }

    #[test]
    fn failed_clone_leaves_no_empty_destination_folder() {
        let into = tempfile::tempdir().unwrap();
        let dest = into.path().join("missing-repo");
        let err = clone(into.path().join("does-not-exist").to_str().unwrap(), &dest);
        assert!(err.is_err());
        assert!(!dest.exists(), "failed clone left {}", dest.display());
    }

    #[test]
    fn the_error_is_the_line_that_says_why() {
        let ssh = "ssh: connect to host example.com port 22: Connection refused\r\n\
                   fatal: Could not read from remote repository.\n\n\
                   Please make sure you have the correct access rights\n";
        assert_eq!(
            first_error(ssh),
            "ssh: connect to host example.com port 22: Connection refused"
        );
        let warned = "warning: redirecting to https://example.com/b.git/\n\
                      fatal: repository 'https://example.com/b.git/' not found\n";
        assert_eq!(
            first_error(warned),
            "fatal: repository 'https://example.com/b.git/' not found"
        );
    }
}
