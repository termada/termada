//! Transparent CLI shim dispatched via `argv[0]` when Termada symlinks
//! `<data>/shims/gh -> termada` onto a pane's `PATH`.
//!
//! Every command other than a non-interactive `gh pr create` inside a Termada
//! pane uses a direct OS `exec()` into the real `gh` binary with the shim
//! folder stripped from `PATH` — zero pipes, zero TTY interference, and zero
//! extra process overhead.

#[cfg(unix)]
use std::ffi::{OsStr, OsString};
#[cfg(unix)]
use std::io::{IsTerminal, Read, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::os::unix::process::{CommandExt, ExitStatusExt};
#[cfg(unix)]
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::{Command, ExitStatus, Stdio};

/// Maximum stdout bytes buffered when teeing `gh pr create`.
#[cfg(unix)]
const CAPTURE_LIMIT: usize = 64 * 1024;

/// If this process was invoked as a shimmed CLI (`gh`), executes the real CLI
/// and returns its exit code. Returns `None` for normal `termada` invocations.
#[cfg(unix)]
pub fn maybe_run() -> Option<i32> {
    let mut all = std::env::args_os();
    let arg0 = all.next()?;
    if Path::new(&arg0).file_name().and_then(OsStr::to_str) != Some("gh") {
        return None;
    }
    let args: Vec<OsString> = all.collect();
    let path_env = std::env::var_os("PATH").unwrap_or_default();
    let shim_dir = std::env::var_os(termada_core::SHIM_DIR_VAR).map(PathBuf::from);
    let self_real = std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::canonicalize(p).ok());
    let arg0_dir = Path::new(&arg0)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf);

    let Some((real_gh, clean_path)) = resolve_real(
        "gh",
        &path_env,
        shim_dir.as_deref(),
        arg0_dir.as_deref(),
        self_real.as_deref(),
    ) else {
        eprintln!("gh: command not found");
        return Some(127);
    };

    let capture = crate::report::has_pane_target()
        && should_capture(
            &args,
            std::io::stdout().is_terminal(),
            std::io::stdin().is_terminal(),
        );
    if !capture {
        let err = Command::new(&real_gh)
            .args(&args)
            .env("PATH", &clean_path)
            .exec();
        eprintln!("gh: {err}");
        return Some(126);
    }

    Some(run_and_capture(&real_gh, &args, &clean_path))
}

#[cfg(not(unix))]
pub fn maybe_run() -> Option<i32> {
    None
}

/// Runs `gh pr create`, teeing stdout byte-for-byte while capturing the created
/// pull request URL to report to the owning pane on exit code 0.
#[cfg(unix)]
fn run_and_capture(real_gh: &Path, args: &[OsString], clean_path: &OsStr) -> i32 {
    let mut child = match Command::new(real_gh)
        .args(args)
        .env("PATH", clean_path)
        .stdin(Stdio::inherit())
        .stderr(Stdio::inherit())
        .stdout(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(err) => {
            eprintln!("gh: {err}");
            return 126;
        }
    };

    let mut captured = Vec::new();
    if let Some(mut child_out) = child.stdout.take() {
        let mut out = std::io::stdout().lock();
        let mut buf = [0u8; 4096];
        loop {
            match child_out.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let chunk = &buf[..n];
                    let _ = out.write_all(chunk);
                    let _ = out.flush();
                    let room = CAPTURE_LIMIT.saturating_sub(captured.len());
                    if room > 0 {
                        captured.extend_from_slice(&chunk[..n.min(room)]);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    }

    let status = match child.wait() {
        Ok(status) => status,
        Err(err) => {
            eprintln!("gh: {err}");
            return 1;
        }
    };

    if status.success() {
        let text = String::from_utf8_lossy(&captured);
        for pr in termada_proto::parse_github_pr_urls(&text, 0) {
            crate::report::report_pr(pr.url);
        }
    }

    exit_code(&status)
}

#[cfg(unix)]
fn exit_code(status: &ExitStatus) -> i32 {
    status
        .code()
        .or_else(|| status.signal().map(|s| 128 + s))
        .unwrap_or(1)
}

/// Finds the real `name` executable on `path_env` while stripping `shim_dir`
/// and `arg0_dir` from the returned `PATH` and skipping any path resolving to
/// `self_real`.
#[cfg(unix)]
fn resolve_real(
    name: &str,
    path_env: &OsStr,
    shim_dir: Option<&Path>,
    arg0_dir: Option<&Path>,
    self_real: Option<&Path>,
) -> Option<(PathBuf, OsString)> {
    let shim_real = shim_dir.and_then(|d| std::fs::canonicalize(d).ok());
    let arg0_real = arg0_dir.and_then(|d| std::fs::canonicalize(d).ok());
    let is_shim = |dir: &Path| -> bool {
        if shim_dir.is_some_and(|s| s == dir) || arg0_dir.is_some_and(|a| a == dir) {
            return true;
        }
        if let Ok(canon) = std::fs::canonicalize(dir)
            && (shim_real.as_deref() == Some(canon.as_path())
                || arg0_real.as_deref() == Some(canon.as_path()))
        {
            return true;
        }
        false
    };

    let mut clean_dirs = Vec::new();
    let mut found = None;
    for dir in std::env::split_paths(path_env) {
        if is_shim(&dir) {
            continue;
        }
        if found.is_none() {
            let candidate = dir.join(name);
            let exec = std::fs::metadata(&candidate)
                .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0));
            let same_as_self = self_real
                .is_some_and(|me| std::fs::canonicalize(&candidate).ok().as_deref() == Some(me));
            if exec && !same_as_self {
                found = Some(candidate);
            }
        }
        clean_dirs.push(dir);
    }
    let real = found?;
    let clean_path = std::env::join_paths(clean_dirs).unwrap_or_default();
    Some((real, clean_path))
}

/// True when `args` is a `gh pr create` call that should tee stdout instead of
/// `exec()`ing directly. Bare interactive TTY calls (`gh pr create` with no
/// non-interactive flags) `exec()` directly so prompts keep a raw TTY.
#[cfg(unix)]
fn should_capture(args: &[OsString], stdout_is_tty: bool, stdin_is_tty: bool) -> bool {
    if !is_pr_create(args) {
        return false;
    }
    if !stdout_is_tty || !stdin_is_tty {
        return true;
    }
    args.iter().any(|arg| {
        let Some(s) = arg.to_str() else {
            return false;
        };
        matches!(
            s,
            "-t" | "--title" | "-f" | "--fill" | "--fill-first" | "--fill-verbose" | "-w" | "--web"
        ) || s.starts_with("--title=")
    })
}

/// True when `args` invokes `gh pr create` (not help).
#[cfg(unix)]
fn is_pr_create(args: &[OsString]) -> bool {
    if args.first().and_then(|a| a.to_str()) != Some("pr") {
        return false;
    }
    if args
        .iter()
        .any(|a| matches!(a.to_str(), Some("-h" | "--help")))
    {
        return false;
    }
    let mut iter = args.iter().skip(1);
    while let Some(arg) = iter.next() {
        let Some(s) = arg.to_str() else {
            return false;
        };
        if s == "-R" || s == "--repo" {
            let _ = iter.next();
            continue;
        }
        if s.starts_with('-') {
            continue;
        }
        return s == "create";
    }
    false
}

#[cfg(all(test, unix))]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn os(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn recognizes_pr_create_and_skips_other_subcommands() {
        assert!(is_pr_create(&os(&["pr", "create", "--fill"])));
        assert!(is_pr_create(&os(&[
            "pr", "-R", "acme/app", "create", "--title", "Fix"
        ])));
        assert!(!is_pr_create(&os(&["pr", "create", "--help"])));
        assert!(!is_pr_create(&os(&["pr", "view", "12"])));
        assert!(!is_pr_create(&os(&["pr", "merge", "12"])));
        assert!(!is_pr_create(&os(&["api", "graphql"])));
        assert!(!is_pr_create(&os(&["auth", "status"])));
    }

    #[test]
    fn bare_tty_pr_create_execs_directly_while_scripted_and_flagged_capture() {
        assert!(!should_capture(&os(&["pr", "create"]), true, true));
        assert!(should_capture(
            &os(&["pr", "create", "--title", "Fix"]),
            true,
            true
        ));
        assert!(should_capture(&os(&["pr", "create", "--fill"]), true, true));
        assert!(should_capture(&os(&["pr", "create"]), false, false));
        assert!(!should_capture(&os(&["pr", "view"]), false, false));
    }

    #[test]
    fn resolve_real_strips_shim_dir_and_avoids_self_loop() {
        let tmp = tempfile::tempdir().unwrap();
        let shim_dir = tmp.path().join("shims");
        let real_dir = tmp.path().join("bin");
        std::fs::create_dir_all(&shim_dir).unwrap();
        std::fs::create_dir_all(&real_dir).unwrap();

        let fake_self = tmp.path().join("termada");
        std::fs::write(&fake_self, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&fake_self, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink(&fake_self, shim_dir.join("gh")).unwrap();

        let real_gh = real_dir.join("gh");
        std::fs::write(&real_gh, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&real_gh, std::fs::Permissions::from_mode(0o755)).unwrap();

        let path = std::env::join_paths([&shim_dir, &real_dir]).unwrap();
        let self_canon = std::fs::canonicalize(&fake_self).unwrap();
        let (found, clean) = resolve_real(
            "gh",
            &path,
            Some(&shim_dir),
            Some(&shim_dir),
            Some(&self_canon),
        )
        .unwrap();
        assert_eq!(found, real_gh);
        let remaining: Vec<PathBuf> = std::env::split_paths(&clean).collect();
        assert_eq!(remaining, vec![real_dir]);
    }
}
