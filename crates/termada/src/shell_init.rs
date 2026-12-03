//! `termada shell-init`: the line a shell runs at start so a terminal
//! window restored into a view's folder shows that view again. Ghostty
//! restores each window's working directory, which the client reports
//! as its view's folder.

use std::path::{Path, PathBuf};

use clap::ValueEnum;

/// The shells the line is written for.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Shell {
    /// zsh, for `~/.zshrc`.
    Zsh,
    /// bash, for `~/.bashrc`.
    Bash,
    /// fish, for `~/.config/fish/config.fish`.
    Fish,
}

/// Prints the line for `shell`.
pub fn run(shell: Shell) -> anyhow::Result<()> {
    let paths = termada_core::Paths::resolve()?;
    // A shell started in a view's folder knows it by its real path, which
    // differs where a link leads there (macOS's `/tmp` and `/var`).
    let views = real(&paths.state.join("views"));
    print!("{}", line(shell, &views.to_string_lossy()));
    Ok(())
}

/// `path` with the links in the part of it that exists resolved; the
/// rest, not made yet, as it is.
fn real(path: &Path) -> PathBuf {
    path.ancestors()
        .find_map(|known| {
            let rest = path.strip_prefix(known).ok()?;
            let real = termada_support::fs::canonical(known).ok()?;
            // Joining nothing would end the path in a slash.
            Some(if rest.as_os_str().is_empty() {
                real
            } else {
                real.join(rest)
            })
        })
        .unwrap_or_else(|| path.to_path_buf())
}

/// The line for `shell`: when the shell starts inside a folder of `views`,
/// it moves to the home folder and attaches that view, and keeps Termada's
/// CLI shim folder ahead of `PATH` inside panes after login profile setup.
fn line(shell: Shell, views: &str) -> String {
    let shim_var = termada_core::SHIM_DIR_VAR;
    match shell {
        Shell::Zsh | Shell::Bash => {
            let prefix = format!("'{}/'", views.replace('\'', r"'\''"));
            format!(
                "# Termada: a restored window shows its view again.\n\
                 case \"$PWD/\" in\n  \
                   {prefix}?*)\n    \
                     __termada_view=${{PWD#{prefix}}}\n    \
                     __termada_view=${{__termada_view%%/*}}\n    \
                     cd ~ && termada attach --view \"$__termada_view\"\n    \
                     unset __termada_view\n    \
                     ;;\n\
                 esac\n\
                 if [ -n \"${{{shim_var}:-}}\" ]; then\n  \
                   case \"$PATH\" in\n    \
                     \"${{{shim_var}}}\":*|\"${{{shim_var}}}\") ;;\n    \
                     *) PATH=\"${{{shim_var}}}:$PATH\" ;;\n  \
                   esac\n\
                 fi\n"
            )
        }
        Shell::Fish => {
            let prefix = format!("'{}/'", views.replace('\\', r"\\").replace('\'', r"\'"));
            format!(
                "# Termada: a restored window shows its view again.\n\
                 if string match -q -- {prefix}'?*' \"$PWD/\"\n    \
                   set -l __termada_view (string replace -- {prefix} '' \"$PWD\")\n    \
                   set __termada_view (string split -m1 / $__termada_view)[1]\n    \
                   cd ~; and termada attach --view $__termada_view\n\
                 end\n\
                 if set -q {shim_var}; and test -n \"${shim_var}\"\n    \
                   fish_add_path --prepend \"${shim_var}\"\n\
                 end\n"
            )
        }
    }
}
