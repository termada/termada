//! `termada plugin install`, `update` and `uninstall`: fetching a plugin
//! with git, showing what it will run, building it and registering it.
//!
//! Follows Herdr's `src/cli/plugin.rs` (Copyright Herdr contributors,
//! Apache-2.0; see NOTICE) in its arguments, preview and refusals. Changes:
//! any git URL or a repository on this machine may be the source, each
//! step prints as it runs, an update lists only the commands that changed
//! and asks only when one did, and Ctrl+C removes what was made.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context, anyhow, bail};
use clap::Parser;
use termada_api::manifest::{self, runs_here};
use termada_api::schema::{Method, PluginLinkParams, PluginUnlinkParams, plugin_hook_event_names};
use termada_core::Paths;
use termada_proto::plugin::{Plugin, PluginSourceInfo, PluginSourceKind};

use super::installs;
use crate::client::Client;

/// `termada plugin install`.
#[derive(Debug, Parser)]
#[command(
    name = "termada plugin install",
    about = "Install a plugin from GitHub, a git URL, or a git repository on this machine"
)]
pub(super) struct Install {
    /// `owner/repo`, `owner/repo/subdir`, a git URL, or the path of a git
    /// repository (starting with `/`, `.` or `~`).
    source: String,
    /// The branch, tag or commit to install; the default branch when left out.
    #[arg(long = "ref", value_name = "REF")]
    reference: Option<String>,
    /// Install without asking, once the preview is printed.
    #[arg(short, long)]
    yes: bool,
}

/// `termada plugin update`.
#[derive(Debug, Parser)]
#[command(
    name = "termada plugin update",
    about = "Update installed plugins to their source's latest commit"
)]
pub(super) struct Update {
    /// Plugin ids or sources; every installed plugin when left out.
    targets: Vec<String>,
    /// Update without asking, even when a command changed.
    #[arg(short, long)]
    yes: bool,
}

/// `termada plugin uninstall`.
#[derive(Debug, Parser)]
#[command(
    name = "termada plugin uninstall",
    about = "Remove a plugin; its config and state stay"
)]
pub(super) struct Uninstall {
    /// The plugin's id, or the source it was installed from.
    target: String,
}

/// Where a plugin is fetched from.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Source {
    /// A GitHub repository, perhaps a folder in it.
    Github {
        owner: String,
        repo: String,
        subdir: Option<String>,
    },
    /// Any other git repository.
    Git { url: String },
}

impl Source {
    /// Reads `text` as a URL, a path, or `owner/repo[/subdir]`.
    fn parse(text: &str) -> anyhow::Result<Self> {
        if text.contains("://") || text.starts_with("git@") {
            return Ok(Self::Git {
                url: text.to_owned(),
            });
        }
        if text.starts_with(['/', '.', '~']) {
            let path = match text.strip_prefix("~/") {
                Some(rest) => std::env::home_dir()
                    .ok_or_else(|| anyhow!("cannot find a home folder for {text}"))?
                    .join(rest),
                None => PathBuf::from(text),
            };
            let path = std::path::absolute(&path)?;
            if !path.join(".git").exists() {
                bail!(
                    "{} is not a git repository; link a plain folder with `termada plugin link`",
                    path.display()
                );
            }
            return Ok(Self::Git {
                url: format!("file://{}", path.display()),
            });
        }
        let parts: Vec<&str> = text.split('/').collect();
        let [owner, repo, rest @ ..] = parts.as_slice() else {
            bail!("name a source as owner/repo[/subdir], a git URL, or a path: {text:?}");
        };
        for (what, part) in [("owner", owner), ("repository", repo)] {
            let fits = !part.is_empty()
                && !matches!(*part, "." | "..")
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
            if !fits {
                bail!("{part:?} is not a GitHub {what} name");
            }
        }
        if rest
            .iter()
            .any(|p| p.is_empty() || matches!(*p, "." | "..") || p.contains(['\\', '\0']))
        {
            bail!("{text:?} names a folder that cannot be in a repository");
        }
        Ok(Self::Github {
            owner: (*owner).to_owned(),
            repo: (*repo).to_owned(),
            subdir: (!rest.is_empty()).then(|| rest.join("/")),
        })
    }

    /// Where `info` says an install came from; `None` for a linked folder.
    fn of(info: &PluginSourceInfo) -> Option<Self> {
        match info.kind {
            PluginSourceKind::Local => None,
            PluginSourceKind::Github => Some(Self::Github {
                owner: info.owner.clone()?,
                repo: info.repo.clone()?,
                subdir: info.subdir.clone(),
            }),
            PluginSourceKind::Git => Some(Self::Git {
                url: info.url.clone()?,
            }),
        }
    }

    fn url(&self) -> String {
        match self {
            Self::Github { owner, repo, .. } => format!("https://github.com/{owner}/{repo}.git"),
            Self::Git { url } => url.clone(),
        }
    }

    fn display(&self) -> String {
        match self {
            Self::Github {
                owner,
                repo,
                subdir: Some(subdir),
            } => format!("{owner}/{repo}/{subdir}"),
            Self::Github { owner, repo, .. } => format!("{owner}/{repo}"),
            Self::Git { url } => url.strip_prefix("file://").unwrap_or(url).to_owned(),
        }
    }

    /// The plugin's folder in a checkout of the repository at `checkout`.
    fn root(&self, checkout: &Path) -> PathBuf {
        match self {
            Self::Github {
                subdir: Some(subdir),
                ..
            } => checkout.join(subdir),
            _ => checkout.to_path_buf(),
        }
    }

    fn info(&self, reference: Option<String>, commit: String, install: &Path) -> PluginSourceInfo {
        let (kind, url, owner, repo, subdir) = match self {
            Self::Github {
                owner,
                repo,
                subdir,
            } => (
                PluginSourceKind::Github,
                None,
                Some(owner.clone()),
                Some(repo.clone()),
                subdir.clone(),
            ),
            Self::Git { url } => (PluginSourceKind::Git, Some(url.clone()), None, None, None),
        };
        PluginSourceInfo {
            kind,
            url,
            owner,
            repo,
            subdir,
            requested_ref: reference,
            resolved_commit: Some(commit),
            managed_path: Some(install.display().to_string()),
            installed_unix_ms: u64::try_from(termada_proto::now_ms()).ok(),
        }
    }
}

/// One install or update asked for.
#[derive(Debug)]
struct Wanted<'a> {
    source: &'a Source,
    reference: Option<String>,
    /// Go ahead without asking.
    yes: bool,
    /// The plugin an update replaces.
    existing: Option<&'a Plugin>,
}

/// What an install has made so far, removed when Ctrl+C cancels it.
#[derive(Debug, Clone, Default)]
struct Made(Arc<Mutex<Vec<PathBuf>>>);

impl Made {
    fn add(&self, dir: &Path) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(dir.to_path_buf());
    }

    /// Forgets `dir`: it is installed, or already removed.
    fn forget(&self, dir: &Path) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|d| d != dir);
    }

    /// Removes everything made, then ends the process, on Ctrl+C.
    fn remove_on_cancel(&self) {
        let made = self.clone();
        std::thread::spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            if runtime.block_on(tokio::signal::ctrl_c()).is_err() {
                return;
            }
            for dir in made.0.lock().unwrap_or_else(PoisonError::into_inner).iter() {
                let _ = installs::remove(dir);
            }
            eprintln!("\nCancelled; nothing was installed.");
            std::process::exit(130);
        });
    }
}

pub(super) fn install(paths: &Paths, args: Install) -> anyhow::Result<i32> {
    let source = Source::parse(&args.source)?;
    if !args.yes && !std::io::stdin().is_terminal() {
        eprintln!("installing a plugin asks first; pass --yes when nothing can answer");
        return Ok(2);
    }
    let made = Made::default();
    made.remove_on_cancel();
    let mut client = Client::connect(paths)?;
    let wanted = Wanted {
        source: &source,
        reference: args.reference,
        yes: args.yes,
        existing: None,
    };
    fetch_install(paths, &mut client, &made, &wanted)?;
    installs::sweep(paths, &mut client);
    Ok(0)
}

pub(super) fn update(paths: &Paths, args: Update) -> anyhow::Result<i32> {
    let mut client = Client::connect(paths)?;
    let model = client.model()?;
    let installed: Vec<&Plugin> = model
        .plugins
        .values()
        .filter(|p| p.source.kind != PluginSourceKind::Local)
        .collect();
    let chosen: Vec<&Plugin> = if args.targets.is_empty() {
        installed
    } else {
        let mut chosen = Vec::new();
        for target in &args.targets {
            let plugin = find(&model, target)?;
            if plugin.source.kind == PluginSourceKind::Local {
                bail!(
                    "{} is linked from {}; edit it there",
                    plugin.plugin_id,
                    plugin.plugin_root
                );
            }
            if !chosen
                .iter()
                .any(|p: &&Plugin| p.plugin_id == plugin.plugin_id)
            {
                chosen.push(plugin);
            }
        }
        chosen
    };
    if chosen.is_empty() {
        println!("No installed plugins; linked ones are edited where they are.");
        return Ok(0);
    }
    let made = Made::default();
    made.remove_on_cancel();
    let mut code = 0;
    for plugin in chosen {
        let Some(source) = Source::of(&plugin.source) else {
            eprintln!("{} has no source to update from", plugin.plugin_id);
            code = 1;
            continue;
        };
        let wanted = Wanted {
            source: &source,
            reference: plugin.source.requested_ref.clone(),
            yes: args.yes,
            existing: Some(plugin),
        };
        if let Err(e) = fetch_install(paths, &mut client, &made, &wanted) {
            eprintln!("{} not updated: {e:#}", plugin.plugin_id);
            code = 1;
        }
    }
    installs::sweep(paths, &mut client);
    Ok(code)
}

pub(super) fn uninstall(paths: &Paths, args: Uninstall) -> anyhow::Result<i32> {
    let mut client = Client::connect(paths)?;
    let id = find(&client.model()?, &args.target)?.plugin_id.clone();
    let lock = installs::lock(paths)?;
    super::api(
        paths,
        Method::PluginUnlink(PluginUnlinkParams {
            plugin_id: id.clone(),
        }),
    )?;
    drop(lock);
    installs::sweep(paths, &mut client);
    println!(
        "Uninstalled {id}. Its config stays in {}.",
        super::config_dir(&id)?.display()
    );
    Ok(0)
}

/// The plugin `target` names: by id, or by the source it came from.
fn find<'m>(model: &'m termada_proto::Model, target: &str) -> anyhow::Result<&'m Plugin> {
    if let Some(plugin) = model.plugins.get(target) {
        return Ok(plugin);
    }
    let source = Source::parse(target).ok();
    model
        .plugins
        .values()
        .find(|p| source.is_some() && Source::of(&p.source) == source)
        .ok_or_else(|| anyhow!("no plugin {target}; `termada plugin list` shows them"))
}

/// Fetches `source`, shows what it will run, asks, builds and registers
/// it, in place of `existing` when updating. Leaves nothing behind when it
/// fails or is declined.
fn fetch_install(
    paths: &Paths,
    client: &mut Client,
    made: &Made,
    wanted: &Wanted<'_>,
) -> anyhow::Result<()> {
    let (temporary, _held) = installs::temporary(paths)?;
    made.add(&temporary);
    let fetched = fetch(&temporary, wanted.source, wanted.reference.as_deref());
    let result = fetched.and_then(|commit| place(paths, client, made, wanted, &temporary, commit));
    // The checkout has moved into its install, or is not wanted.
    installs::remove(&temporary)?;
    made.forget(&temporary);
    result
}

/// Clones `source` at `reference` into `into`, printing git's progress, and
/// returns the commit.
fn fetch(into: &Path, source: &Source, reference: Option<&str>) -> anyhow::Result<String> {
    // A ref is never an option: `--upload-pack=<command>` would run the
    // command. Git reads no option past `--end-of-options` either.
    if let Some(reference) = reference.filter(|r| r.starts_with('-')) {
        bail!("{reference:?} is not a branch, tag or commit");
    }
    eprintln!("Fetching {}…", source.display());
    std::fs::create_dir_all(into)?;
    let url = source.url();
    git(into, &["init", "-q"])?;
    git(into, &["remote", "add", "--end-of-options", "origin", &url])?;
    git(
        into,
        &[
            "fetch",
            "--depth",
            "1",
            "--end-of-options",
            "origin",
            reference.unwrap_or("HEAD"),
        ],
    )
    .with_context(|| format!("cannot fetch {}", source.display()))?;
    git(into, &["checkout", "-q", "--detach", "FETCH_HEAD"])?;
    let out = git_command(into, &["rev-parse", "HEAD"])
        .stderr(Stdio::inherit())
        .output()?;
    let commit = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if !out.status.success() || commit.is_empty() {
        bail!("git did not say which commit it fetched");
    }
    eprintln!("Fetched commit {}.", short(&commit));
    Ok(commit)
}

/// Shows the fetched plugin in `checkout`, asks, then moves it into an
/// install of its own, builds and registers it.
fn place(
    paths: &Paths,
    client: &mut Client,
    made: &Made,
    wanted: &Wanted<'_>,
    checkout: &Path,
    commit: String,
) -> anyhow::Result<()> {
    let Wanted {
        source,
        reference,
        yes,
        existing,
    } = wanted;
    let (source, existing) = (*source, *existing);
    let enabled = existing.is_none_or(|p| p.enabled);
    let known = plugin_hook_event_names();
    let load = |root: &Path| manifest::load(root, enabled, &known).map_err(|e| anyhow!(e.message));
    let preview = load(&source.root(checkout))?;
    let id = preview.plugin_id.clone();
    if let Some(old) = existing {
        if id != old.plugin_id {
            bail!(
                "{} now holds plugin {id}, not {}",
                source.display(),
                old.plugin_id
            );
        }
        if old.source.resolved_commit.as_deref() == Some(commit.as_str()) {
            println!("{id} is up to date.");
            return Ok(());
        }
    }
    let _lock = installs::lock(paths)?;
    let model = client.model()?;
    let current = model.plugins.get(&id);
    if let Some(linked) = current.filter(|p| p.source.kind == PluginSourceKind::Local) {
        bail!(
            "plugin {id} is linked from {}; unlink it before installing",
            linked.plugin_root
        );
    }
    let ask = match existing {
        Some(old) => changes(old, &preview, &commit),
        None => {
            preview_of(&preview, source, reference.as_deref(), &commit, current);
            true
        }
    };
    let verb = if existing.is_some() {
        "Update"
    } else {
        "Install"
    };
    if ask && !*yes && !std::io::stdin().is_terminal() {
        bail!("{verb} {id} asks first, and nothing can answer; pass --yes");
    }
    if ask && !*yes && !confirm(&format!("{verb} {id}?"))? {
        eprintln!("{verb} declined; nothing changed.");
        return Ok(());
    }
    let install = installs::new_install(paths, &id)?;
    made.add(&install);
    std::fs::rename(checkout, &install)
        .with_context(|| format!("cannot move the checkout to {}", install.display()))?;
    let root = source.root(&install);
    let built = build(&preview, &root).and_then(|()| {
        let built = load(&root)?;
        let previewed = Plugin {
            plugin_root: built.plugin_root.clone(),
            manifest_path: built.manifest_path.clone(),
            ..preview.clone()
        };
        if built != previewed {
            bail!("a build step changed the manifest after the preview; nothing was installed");
        }
        Ok(())
    });
    if let Err(e) = built {
        installs::remove(&install)?;
        return Err(e);
    }
    super::make_dirs(paths, &id)?;
    // Forgotten first: a cancel while it registers leaves an unregistered
    // install, which the next sweep removes, never a registered one gone.
    made.forget(&install);
    super::api(
        paths,
        Method::PluginLink(PluginLinkParams {
            path: root.display().to_string(),
            enabled,
            source: Some(source.info(reference.clone(), commit.clone(), &install)),
        }),
    )
    .inspect_err(|_| {
        let _ = installs::remove(&install);
    })?;
    println!(
        "{} {id} from {} at {}.",
        if existing.is_some() {
            "Updated"
        } else {
            "Installed"
        },
        source.display(),
        short(&commit)
    );
    println!("Config: {}", super::config_dir(&id)?.display());
    Ok(())
}

/// Runs the build steps for this system in `root`, their output shown as
/// it comes, without the variables that would reach this daemon or pane.
fn build(plugin: &Plugin, root: &Path) -> anyhow::Result<()> {
    let steps: Vec<&[String]> = plugin
        .build
        .iter()
        .filter(|b| runs_here(&b.platforms, &plugin.platforms))
        .map(|b| b.command.as_slice())
        .collect();
    for (n, step) in steps.iter().enumerate() {
        eprintln!("Building ({}/{}): {}", n + 1, steps.len(), step.join(" "));
        let (program, args) = step
            .split_first()
            .ok_or_else(|| anyhow!("build step {} is empty", n + 1))?;
        let mut command = Command::new(program);
        command.args(args).current_dir(root).stdin(Stdio::null());
        for (name, _) in std::env::vars_os() {
            let text = name.to_string_lossy();
            if text.starts_with("TERMADA_") {
                command.env_remove(&name);
            }
        }
        let status = command
            .status()
            .with_context(|| format!("cannot run build step {}: {program}", n + 1))?;
        if !status.success() {
            bail!(
                "build step {} failed ({status}); nothing was installed",
                n + 1
            );
        }
    }
    Ok(())
}

/// Every command `plugin` runs, one line each, for the preview and for
/// what an update changes.
fn commands(plugin: &Plugin) -> Vec<String> {
    let line = |what: String, command: &[String]| format!("{what}: {}", command.join(" "));
    plugin
        .build
        .iter()
        .map(|b| line("build".into(), &b.command))
        .chain(
            plugin
                .startup
                .iter()
                .map(|s| line("startup".into(), &s.command)),
        )
        .chain(
            plugin
                .actions
                .iter()
                .map(|a| line(format!("action {}", a.id), &a.command)),
        )
        .chain(
            plugin
                .events
                .iter()
                .map(|e| line(format!("on {}", e.on), &e.command)),
        )
        .chain(
            plugin
                .panes
                .iter()
                .map(|p| line(format!("pane {}", p.id), &p.command)),
        )
        .collect()
}

fn preview_of(
    plugin: &Plugin,
    source: &Source,
    reference: Option<&str>,
    commit: &str,
    replaces: Option<&Plugin>,
) {
    eprintln!();
    eprintln!("{} {} ({})", plugin.name, plugin.version, plugin.plugin_id);
    if let Some(description) = &plugin.description {
        eprintln!("  {description}");
    }
    eprintln!("  from {} at {}", source.display(), short(commit));
    if let Some(reference) = reference {
        eprintln!("  ref {reference}");
    }
    if let Some(old) = replaces {
        eprintln!("  replaces the install at {}", old.plugin_root);
    }
    eprintln!("It runs, with your permissions:");
    for line in commands(plugin) {
        eprintln!("  {line}");
    }
    for warning in &plugin.warnings {
        eprintln!("  warning: {warning}");
    }
}

/// Prints what an update changes in the commands `old` runs; says whether
/// any did.
fn changes(old: &Plugin, new: &Plugin, commit: &str) -> bool {
    let (before, after) = (commands(old), commands(new));
    let gone: Vec<&String> = before.iter().filter(|c| !after.contains(c)).collect();
    let added: Vec<&String> = after.iter().filter(|c| !before.contains(c)).collect();
    eprintln!(
        "{} {} → {} at {}",
        new.plugin_id,
        old.version,
        new.version,
        short(commit)
    );
    if gone.is_empty() && added.is_empty() {
        eprintln!("  No command changed.");
        return false;
    }
    for line in gone {
        eprintln!("  - {line}");
    }
    for line in added {
        eprintln!("  + {line}");
    }
    true
}

fn short(commit: &str) -> &str {
    commit.get(..12).unwrap_or(commit)
}

fn confirm(question: &str) -> anyhow::Result<bool> {
    eprint!("{question} [y/N] ");
    std::io::stderr().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes" | "Yes" | "YES"))
}

/// Git in `dir`, never asking for a password.
fn git_command(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    command
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());
    command
}

/// Runs git in `dir`, its messages shown as they come.
fn git(dir: &Path, args: &[&str]) -> anyhow::Result<()> {
    let status = git_command(dir, args)
        .status()
        .context("cannot run git, which installing a plugin needs")?;
    if !status.success() {
        bail!("git {} failed ({status})", args.first().unwrap_or(&""));
    }
    Ok(())
}
