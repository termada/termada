//! Launch-time automatic shell integration for `zsh`, `bash`, and `fish`.
//!
//! Keeps `$TERMADA_SHIM_DIR` ahead of `PATH` even when a user's shell config
//! runs tool managers (`mise`, `brew`, `asdf`, `direnv`, `nix`) that prepend
//! their own bin folders during startup or before every prompt — without
//! editing `~/.zshrc`, `~/.bashrc`, or `~/.config/fish/config.fish`.

#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::io;
#[cfg(unix)]
use std::path::{Path, PathBuf};

#[cfg(unix)]
use termada_agents::Environment;

#[cfg(unix)]
use crate::paths::Paths;

/// Internal bootstrap environment variables stripped when inheriting env into
/// a new pane so nested panes never see stale startup state.
pub(crate) const INTERNAL_VARS: [&str; 3] = [
    "TERMADA_ORIG_ZDOTDIR",
    "TERMADA_ZSH_DIR",
    "TERMADA_BASH_LOGIN",
];

#[cfg(unix)]
const ZSH_ENV: &str = r#"# Termada launch-time zsh bootstrap (never modifies user dotfiles).
if [ -n "${TERMADA_ORIG_ZDOTDIR:-}" ]; then
  export ZDOTDIR="$TERMADA_ORIG_ZDOTDIR"
else
  unset ZDOTDIR
fi
__termada_zdir="${ZDOTDIR:-$HOME}"
[ -r "$__termada_zdir/.zshenv" ] && source "$__termada_zdir/.zshenv"
unset __termada_zdir
if [[ -o interactive ]] && [ -n "${TERMADA_ZSH_DIR:-}" ]; then
  if [ "${ZDOTDIR:-}" = "${TERMADA_ORIG_ZDOTDIR:-}" ]; then
    export ZDOTDIR="$TERMADA_ZSH_DIR"
  else
    unset TERMADA_ZSH_DIR TERMADA_ORIG_ZDOTDIR
  fi
else
  unset TERMADA_ZSH_DIR TERMADA_ORIG_ZDOTDIR
fi
"#;

#[cfg(unix)]
const ZSH_PROFILE: &str = r#"# Termada launch-time zsh login bootstrap.
if [ -n "${TERMADA_ORIG_ZDOTDIR:-}" ]; then
  export ZDOTDIR="$TERMADA_ORIG_ZDOTDIR"
else
  unset ZDOTDIR
fi
__termada_zdir="${ZDOTDIR:-$HOME}"
[ -r "$__termada_zdir/.zprofile" ] && source "$__termada_zdir/.zprofile"
unset __termada_zdir
if [[ -o interactive ]] && [ -n "${TERMADA_ZSH_DIR:-}" ]; then
  export ZDOTDIR="$TERMADA_ZSH_DIR"
fi
"#;

#[cfg(unix)]
const ZSH_RC: &str = r#"# Termada launch-time zsh interactive bootstrap.
if [ -n "${TERMADA_ORIG_ZDOTDIR:-}" ]; then
  export ZDOTDIR="$TERMADA_ORIG_ZDOTDIR"
else
  unset ZDOTDIR
fi
__termada_zdir="${ZDOTDIR:-$HOME}"
[ -r "$__termada_zdir/.zshrc" ] && source "$__termada_zdir/.zshrc"
unset __termada_zdir
if [[ -o login ]] && [ -n "${TERMADA_ZSH_DIR:-}" ]; then
  export ZDOTDIR="$TERMADA_ZSH_DIR"
else
  unset TERMADA_ZSH_DIR TERMADA_ORIG_ZDOTDIR
fi

_termada_shim_path() {
  [ -n "${TERMADA_SHIM_DIR:-}" ] || return 0
  case "$PATH" in
    "${TERMADA_SHIM_DIR}":*|"${TERMADA_SHIM_DIR}") ;;
    *)
      local p=":$PATH:"
      p="${p//:${TERMADA_SHIM_DIR}:/:}"
      p="${p#:}"
      p="${p%:}"
      export PATH="${TERMADA_SHIM_DIR}${p:+:$p}"
      ;;
  esac
}
autoload -Uz add-zsh-hook
add-zsh-hook precmd _termada_shim_path
add-zsh-hook chpwd _termada_shim_path
_termada_shim_path
"#;

#[cfg(unix)]
const ZSH_LOGIN: &str = r#"# Termada launch-time zsh zlogin bootstrap.
if [ -n "${TERMADA_ORIG_ZDOTDIR:-}" ]; then
  export ZDOTDIR="$TERMADA_ORIG_ZDOTDIR"
else
  unset ZDOTDIR
fi
__termada_zdir="${ZDOTDIR:-$HOME}"
unset TERMADA_ZSH_DIR TERMADA_ORIG_ZDOTDIR
[ -r "$__termada_zdir/.zlogin" ] && source "$__termada_zdir/.zlogin"
unset __termada_zdir
if typeset -f _termada_shim_path >/dev/null 2>&1; then
  _termada_shim_path
fi
"#;

#[cfg(unix)]
const BASH_INIT: &str = r#"# Termada launch-time bash bootstrap (never modifies user dotfiles).
if [ "${TERMADA_BASH_LOGIN:-}" = "1" ]; then
  unset TERMADA_BASH_LOGIN
  [ -r /etc/profile ] && source /etc/profile
  if [ -r "$HOME/.bash_profile" ]; then
    source "$HOME/.bash_profile"
  elif [ -r "$HOME/.bash_login" ]; then
    source "$HOME/.bash_login"
  elif [ -r "$HOME/.profile" ]; then
    source "$HOME/.profile"
  fi
else
  unset TERMADA_BASH_LOGIN
  [ -r /etc/bash.bashrc ] && source /etc/bash.bashrc
  [ -r "$HOME/.bashrc" ] && source "$HOME/.bashrc"
fi

_termada_shim_path() {
  [ -n "${TERMADA_SHIM_DIR:-}" ] || return 0
  case "$PATH" in
    "${TERMADA_SHIM_DIR}":*|"${TERMADA_SHIM_DIR}") ;;
    *)
      local p=":$PATH:"
      p="${p//:${TERMADA_SHIM_DIR}:/:}"
      p="${p#:}"
      p="${p%:}"
      export PATH="${TERMADA_SHIM_DIR}${p:+:$p}"
      ;;
  esac
}

if [[ "$(declare -p PROMPT_COMMAND 2>/dev/null)" == "declare -a"* ]]; then
  PROMPT_COMMAND+=(_termada_shim_path)
elif [ -n "${PROMPT_COMMAND:-}" ]; then
  PROMPT_COMMAND="${PROMPT_COMMAND%;}; _termada_shim_path"
else
  PROMPT_COMMAND="_termada_shim_path"
fi
_termada_shim_path
"#;

#[cfg(unix)]
const FISH_CONF: &str = r#"# Termada launch-time fish bootstrap (never modifies user dotfiles).
function _termada_shim_path --on-event fish_prompt
    if set -q TERMADA_SHIM_DIR; and test -n "$TERMADA_SHIM_DIR"
        if test (count $PATH) -eq 0; or test "$PATH[1]" != "$TERMADA_SHIM_DIR"
            fish_add_path --prepend --move "$TERMADA_SHIM_DIR"
        end
    end
end
_termada_shim_path
"#;

/// Wraps a default shell launch (`argv` / `env`) so `$TERMADA_SHIM_DIR` stays
/// first on `PATH` across user rc files and prompt hooks. Non-matching shells
/// or write failures leave `argv` and `env` unchanged.
#[cfg(unix)]
pub(crate) fn wrap(
    paths: &Paths,
    argv: &mut Vec<String>,
    base: &Environment,
    env: &mut Vec<(String, String)>,
) {
    let Some(shell) = argv.first().cloned() else {
        return;
    };
    let Some(name) = Path::new(&shell).file_name().and_then(|n| n.to_str()) else {
        return;
    };
    let root = paths.shell_integration();
    let result = match name {
        "zsh" => wrap_zsh(&root, base, env),
        "bash" => wrap_bash(&root, argv, env),
        "fish" => wrap_fish(&root, base, env),
        _ => Ok(()),
    };
    if let Err(e) = result {
        tracing::warn!(error = %e, shell = %name, "shell integration not prepared");
    }
}

#[cfg(not(unix))]
pub(crate) fn wrap(
    _paths: &crate::paths::Paths,
    _argv: &mut Vec<String>,
    _base: &termada_agents::Environment,
    _env: &mut Vec<(String, String)>,
) {
}

#[cfg(unix)]
fn wrap_zsh(root: &Path, base: &Environment, env: &mut Vec<(String, String)>) -> io::Result<()> {
    let dir = root.join("zsh");
    ensure_file(&dir.join(".zshenv"), ZSH_ENV)?;
    ensure_file(&dir.join(".zprofile"), ZSH_PROFILE)?;
    ensure_file(&dir.join(".zshrc"), ZSH_RC)?;
    ensure_file(&dir.join(".zlogin"), ZSH_LOGIN)?;

    let Some(dir_str) = dir.to_str() else {
        return Ok(());
    };
    if let Some(orig) = env_value(base, "ZDOTDIR")
        && !orig.is_empty()
        && orig != dir_str
    {
        env.push(("TERMADA_ORIG_ZDOTDIR".into(), orig));
    }
    env.push(("TERMADA_ZSH_DIR".into(), dir_str.to_owned()));
    env.push(("ZDOTDIR".into(), dir_str.to_owned()));
    Ok(())
}

#[cfg(unix)]
fn wrap_bash(
    root: &Path,
    argv: &mut Vec<String>,
    env: &mut Vec<(String, String)>,
) -> io::Result<()> {
    let init = root.join("bash").join("init.sh");
    ensure_file(&init, BASH_INIT)?;
    let Some(init_str) = init.to_str() else {
        return Ok(());
    };
    let login = argv.iter().skip(1).any(|a| a == "-l" || a == "--login");
    let shell = argv[0].clone();
    *argv = vec![shell, "--rcfile".into(), init_str.to_owned(), "-i".into()];
    if login {
        env.push(("TERMADA_BASH_LOGIN".into(), "1".into()));
    }
    Ok(())
}

#[cfg(unix)]
fn wrap_fish(root: &Path, base: &Environment, env: &mut Vec<(String, String)>) -> io::Result<()> {
    let conf = root.join("fish").join("vendor_conf.d").join("termada.fish");
    ensure_file(&conf, FISH_CONF)?;
    let existing = env_value(base, "XDG_DATA_DIRS")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let mut entries: Vec<PathBuf> = std::env::split_paths(&existing)
        .filter(|p| p != root)
        .collect();
    entries.insert(0, root.to_path_buf());
    if let Ok(joined) = std::env::join_paths(entries)
        && let Ok(text) = joined.into_string()
    {
        env.push(("XDG_DATA_DIRS".into(), text));
    }
    Ok(())
}

#[cfg(unix)]
fn env_value(base: &Environment, key: &str) -> Option<String> {
    base.iter()
        .find(|(k, _)| k == key)
        .and_then(|(_, v)| v.to_str().map(ToOwned::to_owned))
}

/// Atomically writes `content` to `path` only when the file is missing or its
/// contents differ, so concurrent pane starts never observe a partial script.
#[cfg(unix)]
fn ensure_file(path: &Path, content: &str) -> io::Result<()> {
    if fs::read_to_string(path).is_ok_and(|cur| cur == content) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    fs::write(&tmp, content)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(all(test, unix))]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::ffi::OsString;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    use super::*;

    fn mk_exe(path: &Path) {
        fs::write(path, "#!/bin/sh\necho ok\n").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn bash_integration_keeps_shim_first_after_profile_and_prompt_command() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let shim_dir = tmp.path().join("shims");
        let tool_dir = tmp.path().join("mise-gh");
        let shell_root = tmp.path().join("shell");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&shim_dir).unwrap();
        fs::create_dir_all(&tool_dir).unwrap();
        mk_exe(&shim_dir.join("gh"));
        mk_exe(&tool_dir.join("gh"));

        // Simulate a user's .bash_profile that activates a tool manager
        // prepending its own `gh` both at startup and in PROMPT_COMMAND.
        fs::write(
            home.join(".bash_profile"),
            format!(
                "export USER_PROFILE_RAN=1\n\
                 _fake_mise() {{ export PATH=\"{}:$PATH\"; }}\n\
                 PROMPT_COMMAND=\"_fake_mise\"\n\
                 _fake_mise\n",
                tool_dir.display()
            ),
        )
        .unwrap();

        let mut argv = vec!["/bin/bash".into(), "-l".into()];
        let mut env = Vec::new();
        wrap_bash(&shell_root, &mut argv, &mut env).unwrap();
        assert_eq!(
            argv,
            vec![
                "/bin/bash".to_owned(),
                "--rcfile".to_owned(),
                shell_root
                    .join("bash/init.sh")
                    .to_string_lossy()
                    .into_owned(),
                "-i".to_owned(),
            ]
        );
        assert!(env.contains(&("TERMADA_BASH_LOGIN".into(), "1".into())));

        // Run init.sh + simulate a prompt cycle (PROMPT_COMMAND) + print results.
        let script = format!(
            "source '{}' && eval \"$PROMPT_COMMAND\" && printf '%s|%s|%s\\n' \"$USER_PROFILE_RAN\" \"$(command -v gh)\" \"$PATH\"",
            shell_root.join("bash/init.sh").display()
        );
        let out = Command::new("/bin/bash")
            .args(["-c", &script])
            .env_clear()
            .env("HOME", &home)
            .env("PATH", format!("{}:/usr/bin:/bin", shim_dir.display()))
            .env(crate::panes::SHIM_DIR_VAR, &shim_dir)
            .env("TERMADA_BASH_LOGIN", "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8(out.stdout).unwrap();
        let line = stdout.trim();
        let mut parts = line.splitn(3, '|');
        assert_eq!(
            parts.next(),
            Some("1"),
            "user .bash_profile must run: {line}"
        );
        assert_eq!(
            parts.next(),
            Some(shim_dir.join("gh").to_string_lossy().as_ref()),
            "shim must win after PROMPT_COMMAND: {line}"
        );
        let path_val = parts.next().unwrap_or_default();
        let occurrences = std::env::split_paths(path_val)
            .filter(|d| d == &shim_dir)
            .count();
        assert_eq!(
            occurrences, 1,
            "shim dir must appear once in PATH: {path_val}"
        );
    }

    #[test]
    fn zsh_integration_restores_zdotdir_and_keeps_shim_first_after_precmd() {
        let Ok(zsh) = which_zsh() else {
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let user_zdot = tmp.path().join("user-zsh");
        let shim_dir = tmp.path().join("shims");
        let tool_dir = tmp.path().join("mise-gh");
        let shell_root = tmp.path().join("shell");
        fs::create_dir_all(&user_zdot).unwrap();
        fs::create_dir_all(&shim_dir).unwrap();
        fs::create_dir_all(&tool_dir).unwrap();
        mk_exe(&shim_dir.join("gh"));
        mk_exe(&tool_dir.join("gh"));

        fs::write(
            user_zdot.join(".zshrc"),
            format!(
                "export USER_ZSHRC_RAN=1\n\
                 _fake_mise() {{ export PATH=\"{}:$PATH\"; }}\n\
                 autoload -Uz add-zsh-hook\n\
                 add-zsh-hook precmd _fake_mise\n\
                 _fake_mise\n",
                tool_dir.display()
            ),
        )
        .unwrap();

        let base: Environment = vec![
            (OsString::from("ZDOTDIR"), user_zdot.as_os_str().to_owned()),
            (OsString::from("PATH"), OsString::from("/usr/bin:/bin")),
        ];
        let mut env = Vec::new();
        wrap_zsh(&shell_root, &base, &mut env).unwrap();

        // Launch an interactive login zsh running a precmd cycle and reporting state.
        let mut cmd = Command::new(&zsh);
        cmd.args([
            "-l",
            "-i",
            "-c",
            "for f in $precmd_functions; do $f; done; printf 'RESULT:%s|%s|%s|%s\\n' \"$USER_ZSHRC_RAN\" \"$ZDOTDIR\" \"$(command -v gh)\" \"$PATH\"",
        ])
        .env_clear()
        .env("HOME", tmp.path())
        .env("PATH", format!("{}:/usr/bin:/bin", shim_dir.display()))
        .env(crate::panes::SHIM_DIR_VAR, &shim_dir);
        for (k, v) in &env {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8(out.stdout).unwrap();
        let line = stdout
            .lines()
            .find_map(|l| l.strip_prefix("RESULT:"))
            .unwrap_or_else(|| panic!("missing RESULT line in stdout:\n{stdout}"));
        let mut parts = line.splitn(4, '|');
        assert_eq!(parts.next(), Some("1"), "user .zshrc must run: {line}");
        assert_eq!(
            parts.next(),
            Some(user_zdot.to_string_lossy().as_ref()),
            "ZDOTDIR must be restored to user's original ZDOTDIR: {line}"
        );
        assert_eq!(
            parts.next(),
            Some(shim_dir.join("gh").to_string_lossy().as_ref()),
            "shim must win after precmd_functions: {line}"
        );
        let path_val = parts.next().unwrap_or_default();
        let occurrences = std::env::split_paths(path_val)
            .filter(|d| d == &shim_dir)
            .count();
        assert_eq!(
            occurrences, 1,
            "shim dir must appear once in PATH: {path_val}"
        );
    }

    #[test]
    fn fish_integration_prepends_shell_root_to_xdg_data_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let shell_root = tmp.path().join("shell");
        let base: Environment = Vec::new();
        let mut env = Vec::new();
        wrap_fish(&shell_root, &base, &mut env).unwrap();
        assert!(shell_root.join("fish/vendor_conf.d/termada.fish").is_file());
        let xdg = env
            .iter()
            .find(|(k, _)| k == "XDG_DATA_DIRS")
            .map(|(_, v)| v.as_str())
            .expect("XDG_DATA_DIRS should be set");
        let dirs: Vec<PathBuf> = std::env::split_paths(xdg).collect();
        assert_eq!(dirs[0], shell_root);
        assert!(dirs.contains(&PathBuf::from("/usr/share")));
    }

    fn which_zsh() -> Result<PathBuf, ()> {
        for candidate in ["/usr/bin/zsh", "/bin/zsh", "/opt/homebrew/bin/zsh"] {
            let p = PathBuf::from(candidate);
            if p.is_file() {
                return Ok(p);
            }
        }
        Err(())
    }
}
