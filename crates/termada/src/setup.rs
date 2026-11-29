//! `termada setup ghostty`: Ghostty stops using the cmd keys Termada binds,
//! so they reach Termada, and opens Termada in every new tab. The lines are
//! shown first and written only after a yes; run again after keys change,
//! it puts the current lines in place of the ones it added before.

use std::ffi::OsString;
use std::fs;
use std::io::{ErrorKind, IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::Context;
use clap::Subcommand;
use termada_tui::keymap::Keymap;

/// Sets up a terminal for Termada.
#[derive(Debug, Subcommand)]
pub enum SetupCmd {
    /// Let Termada's cmd keys through Ghostty and open Termada in every tab.
    Ghostty {
        /// Add the lines without asking.
        #[arg(long)]
        yes: bool,
    },
}

/// The first line Termada writes; a config holding it is already set up.
const MARKER: &str = "# Added by `termada setup ghostty`: Termada's cmd keys and command.";

pub fn run(cmd: SetupCmd) -> anyhow::Result<()> {
    match cmd {
        SetupCmd::Ghostty { yes } => ghostty(yes),
    }
}

fn ghostty(yes: bool) -> anyhow::Result<()> {
    let path = config_file(|name| std::env::var_os(name).filter(|v| !v.is_empty()))
        .context("cannot find Ghostty's config: neither XDG_CONFIG_HOME nor HOME is set")?;
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let exe = std::env::current_exe().context("cannot find this program's path")?;
    let lines = block(&keymap()?.ghostty_keys(), &exe);
    if let Some(updated) = replaced(&text, &lines) {
        if updated == text {
            println!("{} already has Termada's lines.", path.display());
            return Ok(());
        }
        println!(
            "The lines Termada added to {} become:\n\n{lines}",
            path.display()
        );
        if !confirmed(yes, "Change them? [y/N] ")? {
            return Ok(());
        }
        fs::write(&path, updated).with_context(|| format!("writing {}", path.display()))?;
        println!("Changed. Reload Ghostty's config or restart it.");
        return Ok(());
    }
    println!(
        "These lines go at the end of {}:\n\n{lines}",
        path.display()
    );
    if !confirmed(yes, "Add them? [y/N] ")? {
        return Ok(());
    }
    append(&path, &text, &lines)?;
    println!(
        "Added. Reload Ghostty's config or restart it; new tabs then open Termada and its cmd keys reach Termada."
    );
    Ok(())
}

/// The keys in use: the user's `[keys]` over the defaults.
fn keymap() -> anyhow::Result<Keymap> {
    let Some(source) = termada_config::source() else {
        return Ok(Keymap::defaults());
    };
    let loaded = termada_config::load_source(&source)?;
    Ok(Keymap::from_config(&loaded.config.keys, source.file())?)
}

/// Ghostty's config file: the first that exists of `config.ghostty` and
/// `config` in `$XDG_CONFIG_HOME/ghostty`, `~/.config/ghostty`, and a Mac's
/// `~/Library/Application Support/com.mitchellh.ghostty`; else `config` in
/// the first of those folders, which every Ghostty version reads.
fn config_file(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let home = env("HOME").map(PathBuf::from);
    let folders: Vec<PathBuf> = [
        env("XDG_CONFIG_HOME").map(|x| PathBuf::from(x).join("ghostty")),
        home.as_ref().map(|h| h.join(".config/ghostty")),
        home.as_ref()
            .map(|h| h.join("Library/Application Support/com.mitchellh.ghostty")),
    ]
    .into_iter()
    .flatten()
    .collect();
    folders
        .iter()
        .flat_map(|dir| [dir.join("config.ghostty"), dir.join("config")])
        .find(|file| file.is_file())
        .or_else(|| folders.first().map(|dir| dir.join("config")))
}

/// The marker, one `unbind` per key, then the command that opens Termada,
/// by its full path, since Ghostty started from the Dock has a short PATH.
fn block(keys: &[String], exe: &Path) -> String {
    let mut lines = vec![MARKER.to_string()];
    lines.extend(keys.iter().map(|key| format!("keybind = {key}=unbind")));
    lines.push(format!("command = {}", exe.display()));
    lines.join("\n") + "\n"
}

/// True after `--yes` or a yes to `question`; says so when nothing
/// changes.
fn confirmed(yes: bool, question: &str) -> anyhow::Result<bool> {
    if yes {
        return Ok(true);
    }
    if !std::io::stdin().is_terminal() {
        anyhow::bail!("nothing changed; run `termada setup ghostty --yes` to write them");
    }
    let answer = crate::storage::ask(question, false)?;
    let ok = matches!(answer.to_lowercase().as_str(), "y" | "yes");
    if !ok {
        println!("Nothing changed.");
    }
    Ok(ok)
}

/// `text` with the lines Termada added before, from [`MARKER`] through
/// their `command =` line, replaced by `lines`; `None` when it has none.
fn replaced(text: &str, lines: &str) -> Option<String> {
    let all: Vec<&str> = text.split_inclusive('\n').collect();
    let start = all.iter().position(|l| l.trim() == MARKER)?;
    let end = start
        + all[start..]
            .iter()
            .position(|l| l.trim_start().starts_with("command ="))?;
    Some(format!(
        "{}{lines}{}",
        all[..start].concat(),
        all[end + 1..].concat()
    ))
}

/// Adds `lines` after the file's own text, which stays as it is.
fn append(path: &Path, text: &str, lines: &str) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let gap = match text {
        "" => "",
        t if t.ends_with('\n') => "\n",
        _ => "\n\n",
    };
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    file.write_all(format!("{gap}{lines}").as_bytes())
        .with_context(|| format!("writing {}", path.display()))
}
