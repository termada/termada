//! Which agent runs in a pane, and what it is doing.
//!
//! Adapted from Herdr's `src/detect/mod.rs` and `src/pane/agent_detection.rs`
//! (Copyright Herdr contributors, Apache-2.0; see NOTICE). Changes: agents are
//! named by their manifest label instead of an enum, and the Windows wrapper
//! and Hermes installer recognisers are left out.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, PoisonError, RwLock};
use std::time::{Duration, Instant};

use termada_proto::{AgentState, KeyInput, RequestKind};

use crate::identity::{BUNDLED, identities, identity};
use crate::manifest::{Detection, Input, Manifest};
use crate::process::{ForegroundJob, ForegroundProcess};
use crate::prompts::PromptSpec;

/// An agent, by its canonical label (`claude`, `codex`, ...).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AgentId(&'static str);

impl AgentId {
    /// The canonical label.
    pub fn as_str(self) -> &'static str {
        self.0
    }
}

impl std::fmt::Display for AgentId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

/// Every known agent label, in catalog order.
pub fn all_agents() -> impl Iterator<Item = AgentId> {
    BUNDLED.iter().map(|(label, _)| AgentId(label))
}

/// The agent with this canonical label.
pub fn agent(label: &str) -> Option<AgentId> {
    all_agents().find(|a| a.0 == label)
}

/// The agent a person named with `label`, or why there is none.
pub fn known_agent(label: &str) -> Result<AgentId, String> {
    agent(label).ok_or_else(|| {
        format!("{label} is not an agent Termada knows; `termada agent rules` names them")
    })
}

/// The command that starts `agent` at a shell prompt. Adapted from Herdr's
/// `src/detect/mod.rs` (`interactive_agent_executable`; Copyright Herdr
/// contributors, Apache-2.0; see NOTICE).
pub fn executable(agent: AgentId) -> &'static str {
    identity(agent.0)
        .and_then(|i| i.agent.command.as_deref())
        .unwrap_or(agent.0)
}

/// The agent's name in messages, such as "Claude Code": its connector's,
/// else its manifest's, else its id.
pub fn name(agent: &str) -> String {
    if let Some(name) = crate::install::display_name(agent) {
        return name.to_owned();
    }
    in_use()
        .iter()
        .find(|u| u.agent.as_str() == agent)
        .and_then(|u| u.manifest.as_ref()?.name().map(str::to_owned))
        .unwrap_or_else(|| agent.to_owned())
}

/// Variables agents set for the commands they run.
pub fn session_env() -> Arc<BTreeSet<String>> {
    SESSION_ENV
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// The bundled manifests always count: a local manifest that left a marker
/// out would make its agent take itself for a child session.
fn session_env_with(agents: &[InUse]) -> BTreeSet<String> {
    identities()
        .flat_map(|(_, i)| i.session_env.iter().cloned())
        .chain(
            agents
                .iter()
                .filter_map(|u| u.manifest.as_ref())
                .flat_map(|m| m.session_env().iter().cloned()),
        )
        .collect()
}

/// The bundled manifest source for an agent.
pub fn manifest_source(agent: AgentId) -> &'static str {
    BUNDLED
        .iter()
        .find(|(label, _)| *label == agent.0)
        .map_or("", |(_, source)| source)
}

/// The agent an executable name (or path) belongs to, case-insensitively.
pub fn agent_named(name: &str) -> Option<AgentId> {
    let name = lookup_name(name);
    let base = basename(&name);
    identities()
        .find(|(id, i)| *id == base || i.aliases.iter().any(|a| a == base))
        .map(|(id, _)| AgentId(id))
        .or_else(|| muse_versioned_binary(base).then_some(AgentId("muse")))
}

/// Muse's launcher execs `muse-bin-<version>`; a digit must follow the prefix.
fn muse_versioned_binary(name: &str) -> bool {
    name.strip_prefix("muse-bin-")
        .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
}

/// Where an agent's detection rules come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// Built into this Termada.
    BuiltIn,
    /// The signed catalog, newer than the built-in rules.
    Catalog,
    /// A local `manifests/<agent>.toml`.
    File(PathBuf),
}

/// The rules one agent is detected by now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RulesInUse {
    pub agent: AgentId,
    /// The manifest's version, if it has a manifest with one.
    pub version: Option<String>,
    /// Where they come from.
    pub source: Source,
}

#[derive(Debug)]
struct InUse {
    agent: AgentId,
    manifest: Option<Manifest>,
    source: Source,
}

static IN_USE: LazyLock<RwLock<Arc<Vec<InUse>>>> =
    LazyLock::new(|| RwLock::new(Arc::new(choose(None, Vec::new(), &mut Vec::new()))));

static SESSION_ENV: LazyLock<RwLock<Arc<BTreeSet<String>>>> =
    LazyLock::new(|| RwLock::new(Arc::new(session_env_with(&[]))));

fn in_use() -> Arc<Vec<InUse>> {
    IN_USE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// The manifests to detect by: per agent, a local `<local>/<agent>.toml`,
/// else its `catalog` manifest when that is newer than the built-in one,
/// else the built-in one.
fn choose(
    local: Option<&Path>,
    mut catalog: Vec<(AgentId, Manifest)>,
    warnings: &mut Vec<String>,
) -> Vec<InUse> {
    all_agents()
        .map(|a| {
            if let Some((m, path)) = local.and_then(|dir| local_manifest(dir, a, warnings)) {
                return InUse {
                    agent: a,
                    manifest: Some(m),
                    source: Source::File(path),
                };
            }
            let built_in = Manifest::parse(manifest_source(a)).ok();
            let offered = catalog
                .iter()
                .position(|(c, _)| *c == a)
                .map(|i| catalog.swap_remove(i).1);
            let built_version = built_in.as_ref().and_then(Manifest::version);
            match offered {
                Some(m)
                    if m.version().is_some_and(|v| {
                        built_version.is_none_or(|b| crate::catalog::newer(v, b))
                    }) =>
                {
                    InUse {
                        agent: a,
                        manifest: Some(m),
                        source: Source::Catalog,
                    }
                }
                _ => InUse {
                    agent: a,
                    manifest: built_in,
                    source: Source::BuiltIn,
                },
            }
        })
        .collect()
}

/// `<dir>/<agent>.toml`, when it is a usable manifest for that agent.
fn local_manifest(
    dir: &Path,
    a: AgentId,
    warnings: &mut Vec<String>,
) -> Option<(Manifest, PathBuf)> {
    let path = dir.join(format!("{a}.toml"));
    let text = std::fs::read_to_string(&path).ok()?;
    match Manifest::parse(&text) {
        Ok(m) if m.id() == a.as_str() => Some((m, path)),
        Ok(m) => {
            warnings.push(format!(
                "{}: its id is {:?}, not {a:?}; keeping the built-in manifest",
                path.display(),
                m.id()
            ));
            None
        }
        Err(e) => {
            warnings.push(format!(
                "{}: {e}; keeping the built-in manifest",
                path.display()
            ));
            None
        }
    }
}

/// Detects by these manifests from now on: per agent, a local
/// `<local>/<agent>.toml`, else its `catalog` manifest when newer than the
/// built-in one, else the built-in one. Returns a warning for each local
/// file that was not used. Safe to call again at any time.
pub fn use_manifests(local: Option<&Path>, catalog: Vec<(AgentId, Manifest)>) -> Vec<String> {
    let mut warnings = Vec::new();
    if let Some(dir) = local
        && let Ok(entries) = std::fs::read_dir(dir)
    {
        for entry in entries.flatten() {
            let path = entry.path();
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            if path.extension().is_some_and(|e| e == "toml") && agent(stem).is_none() {
                warnings.push(format!(
                    "{}: no agent is named {stem:?}; the file is ignored",
                    path.display()
                ));
            }
        }
    }
    let next = Arc::new(choose(local, catalog, &mut warnings));
    *SESSION_ENV.write().unwrap_or_else(PoisonError::into_inner) =
        Arc::new(session_env_with(&next));
    *IN_USE.write().unwrap_or_else(PoisonError::into_inner) = next;
    warnings
}

/// The rules each agent is detected by now.
pub fn rules_in_use() -> Vec<RulesInUse> {
    in_use()
        .iter()
        .map(|u| RulesInUse {
            agent: u.agent,
            version: u
                .manifest
                .as_ref()
                .and_then(Manifest::version)
                .map(str::to_owned),
            source: u.source.clone(),
        })
        .collect()
}

/// The prompt an agent's manifest gives for answering `kind` by keys.
pub fn prompt_for(agent: &str, kind: RequestKind) -> Option<PromptSpec> {
    in_use()
        .iter()
        .find(|u| u.agent.as_str() == agent)
        .and_then(|u| u.manifest.as_ref())
        .and_then(|m| m.prompt(kind).cloned())
}

/// Every agent, in catalog order, with how its manifest says it is
/// installed; an agent without a recipe is found but never installed.
pub fn tool_recipes() -> Vec<(AgentId, crate::tools::Recipe)> {
    in_use()
        .iter()
        .map(|u| {
            let recipe = u.manifest.as_ref().and_then(|m| m.tool()).cloned();
            (u.agent, recipe.unwrap_or_default())
        })
        .collect()
}

/// The key that cycles an agent's permission mode, if its manifest names one.
pub fn mode_key(agent: &str) -> Option<KeyInput> {
    in_use()
        .iter()
        .find(|u| u.agent.as_str() == agent)
        .and_then(|u| u.manifest.as_ref())
        .and_then(|m| m.mode_key().cloned())
}

/// Reads an agent's state off its screen. An agent without a manifest, or
/// whose screen matches no rule, is idle.
pub fn detect(agent: AgentId, input: Input<'_>) -> Detection {
    in_use()
        .iter()
        .find(|u| u.agent == agent)
        .and_then(|u| u.manifest.as_ref())
        .map_or_else(Detection::idle_fallback, |m| m.evaluate(input))
}

/// How `agent`'s rules in use read `input`, rule by rule: what
/// `termada agent explain` prints.
pub fn explain(agent: AgentId, input: Input<'_>) -> termada_proto::Explain {
    let in_use = in_use();
    let using = in_use.iter().find(|u| u.agent == agent);
    let manifest = using.and_then(|u| u.manifest.as_ref());
    let detection = manifest.map_or_else(Detection::idle_fallback, |m| m.evaluate(input));
    let fallback_reason = detection.rule_id.is_none().then(|| {
        if manifest.is_some_and(Manifest::has_rules) {
            "no rule matched, so a known agent reads as idle".to_owned()
        } else {
            "no screen rules; its hooks report its state".to_owned()
        }
    });
    termada_proto::Explain {
        agent: agent.as_str().to_owned(),
        state: detection.state,
        source: using
            .filter(|u| u.manifest.is_some())
            .map(|u| match &u.source {
                Source::BuiltIn => "built in".to_owned(),
                Source::Catalog => "catalog".to_owned(),
                Source::File(path) => path.display().to_string(),
            }),
        version: manifest.and_then(|m| m.version().map(str::to_owned)),
        matched: detection.rule_id,
        skip_state_update: detection.skip_state_update,
        visible_idle: detection.visible_idle,
        visible_blocker: detection.visible_blocker,
        visible_working: detection.visible_working,
        fallback_reason,
        rules: manifest.map(|m| m.explain(input)).unwrap_or_default(),
    }
}

/// The agent running in a foreground job: the group leader if it is one,
/// otherwise the member whose name most clearly names an agent.
pub fn agent_for(job: &ForegroundJob) -> Option<AgentId> {
    agent_process(job).map(|(agent, _)| agent)
}

/// The agent running in a foreground job, as [`agent_for`] finds it, and
/// the process that is it.
pub fn agent_process(job: &ForegroundJob) -> Option<(AgentId, &ForegroundProcess)> {
    if let Some(leader) = job.leader()
        && let Some(agent) = identify(leader)
    {
        return Some((agent, leader));
    }
    let mut best: Option<(u8, AgentId, &ForegroundProcess)> = None;
    for process in &job.processes {
        let Some(agent) = identify(process) else {
            continue;
        };
        let score = priority(process, &effective_name(process));
        if best.is_none_or(|(s, _, _)| s < score) {
            best = Some((score, agent, process));
        }
    }
    best.map(|(_, agent, process)| (agent, process))
}

/// The agent whose hook this process runs in `pane`: the nearest of
/// `ancestors` (nearest first) that is an agent, below the pane's keeper.
/// An agent can run hooks it reads from another agent's settings (Grok and
/// Cursor run Claude Code's), so the hook's own name is not enough. Nothing
/// when the hook does not run inside the pane: an agent outside it, such as
/// one whose shell runs a test, did not run the hook.
pub fn caller_agent(ancestors: &[ForegroundProcess], pane: &str) -> Option<AgentId> {
    let keeper = ancestors.iter().position(|p| keeps(p, pane))?;
    ancestors[..keeper].iter().find_map(identify)
}

/// The pane and socket of the nearest `termada keeper --pane <pane>
/// --socket <path>` among `ancestors`: the pane a process runs in, and the
/// socket beside its daemon's.
pub fn keeper_of(ancestors: &[ForegroundProcess]) -> Option<(String, std::path::PathBuf)> {
    ancestors.iter().find_map(|process| {
        let argv = process.argv.as_deref()?;
        if argv.get(1).map(String::as_str) != Some("keeper") {
            return None;
        }
        let value = |flag: &str| {
            let at = argv.iter().position(|a| a == flag)?;
            argv.get(at + 1).cloned()
        };
        Some((value("--pane")?, value("--socket")?.into()))
    })
}

/// Whether `ancestors` hold Codex's shared server (`codex app-server`) and
/// no pane. It outlives the pane that started it, whose environment it keeps,
/// and runs the hooks and commands of conversations in other panes.
pub fn under_shared_server(ancestors: &[ForegroundProcess]) -> bool {
    keeper_of(ancestors).is_none()
        && ancestors
            .iter()
            .filter_map(|p| p.argv.as_deref())
            .any(|argv| argv.iter().skip(1).any(|a| a == "app-server"))
}

/// Whether `process` is the keeper of `pane`: `termada keeper --pane <pane>`.
fn keeps(process: &ForegroundProcess, pane: &str) -> bool {
    process
        .argv
        .as_deref()
        .and_then(|argv| argv.get(1..4))
        .is_some_and(|args| args[0] == "keeper" && args[1] == "--pane" && args[2] == pane)
}

fn identify(process: &ForegroundProcess) -> Option<AgentId> {
    let agent = agent_named(&effective_name(process))?;
    ((agent.0 != "letta" || interactive_letta(process)) && has_needed_arg(agent, process))
        .then_some(agent)
}

/// False when `agent`'s manifest names the first arguments that make the
/// program the agent, and this run has another. Unreadable arguments count.
fn has_needed_arg(agent: AgentId, process: &ForegroundProcess) -> bool {
    let in_use = in_use();
    let Some(needed) = in_use
        .iter()
        .find(|u| u.agent == agent)
        .and_then(|u| u.manifest.as_ref())
        .map(Manifest::needs_arg)
        .filter(|needed| !needed.is_empty())
    else {
        return true;
    };
    let Some(argv) = process.argv.as_deref() else {
        return true;
    };
    let program = argv
        .iter()
        .position(|a| agent_named(a) == Some(agent))
        .unwrap_or(0);
    argv.iter()
        .skip(program + 1)
        .find(|a| !a.starts_with('-'))
        .is_some_and(|a| needed.contains(a))
}

/// Why `agent` would not be the agent if started with `args`, for a program
/// that is also a server or a one-shot tool.
pub fn start_refusal(agent: &str, args: &[String]) -> Option<String> {
    let in_use = in_use();
    let needed = in_use
        .iter()
        .find(|u| u.agent.as_str() == agent)?
        .manifest
        .as_ref()?
        .needs_arg();
    let given = args.iter().find(|a| !a.starts_with('-'));
    (!needed.is_empty() && !given.is_some_and(|a| needed.contains(a))).then(|| {
        format!(
            "{agent} is an agent only when started with {}: add `-- {} ...`",
            needed.join(" or "),
            needed[0]
        )
    })
}

/// The name Node 24 gives its main thread.
const NODE_MAIN_THREAD: &str = "MainThread";

/// The name that identifies a process: an agent script run by a runtime or
/// shell wins over the runtime's own name.
fn effective_name(process: &ForegroundProcess) -> String {
    let effective = process.argv0.as_deref().unwrap_or(&process.name);
    let lower = effective.to_lowercase();
    let argv = process.argv.as_deref();
    if generic_runtime_or_shell(&lower)
        && let Some(wrapped) = wrapped_agent(&lower, argv)
    {
        return wrapped;
    }
    if agent_named(effective).is_some() {
        return effective.to_owned();
    }
    // Node 24 names its main thread `MainThread`, and Linux reports that as
    // the process name: any agent script it runs is the agent.
    if let Some(runtime) = argv.and_then(<[String]>::first)
        && matches!(lookup_name(basename(runtime)).as_str(), "node" | "bun")
        && let Some(wrapped) = wrapped_agent(runtime, argv)
        && (effective == NODE_MAIN_THREAD
            || agent_named(&wrapped)
                .and_then(|a| identity(a.0))
                .is_some_and(|i| i.agent.runs_on_node))
    {
        return wrapped;
    }
    argv.and_then(<[String]>::first)
        .and_then(|a| agent_from_path(a))
        .or_else(|| {
            process
                .cmdline()
                .and_then(|c| c.split_whitespace().next().and_then(agent_from_path))
        })
        .unwrap_or_else(|| effective.to_owned())
}

fn wrapped_agent(runtime: &str, argv: Option<&[String]>) -> Option<String> {
    let argv = argv?;
    match lookup_name(basename(runtime)).as_str() {
        "node" => cursor_bundled_node(argv)
            .or_else(|| script_arg_agent(argv, &["-e", "--eval", "-p", "--print"], &[])),
        "bun" => script_arg_agent(argv, &["-e", "--eval", "-p", "--print"], &[]),
        name if python_runtime(name) => {
            hermes_installer(argv).or_else(|| script_arg_agent(argv, &["-c"], &["-m"]))
        }
        "sh" | "bash" | "zsh" | "fish" => script_arg_agent(argv, &["-c"], &[]),
        _ => None,
    }
}

/// Hermes run by its Python installer: `python -I -c <bootstrap>`, where
/// the bootstrap is the installer's own, short or with its update repair,
/// and only the install root varies. Its helper modes are not the agent.
/// Adapted from Herdr's `src/detect/mod.rs` (Copyright Herdr contributors,
/// Apache-2.0; see NOTICE).
fn hermes_installer(argv: &[String]) -> Option<String> {
    let [_, isolation, command, code, args @ ..] = argv else {
        return None;
    };
    if isolation != "-I"
        || command != "-c"
        || args
            .first()
            .is_some_and(|a| matches!(a.as_str(), "--run-module" | "--print-runtime-command"))
    {
        return None;
    }
    let code = code.strip_prefix("import os, re, sys\n")?;
    let (expanded, code) = if code.starts_with("import ") {
        (true, code.split_once('\n')?.1)
    } else {
        (false, code)
    };
    let rest = code.strip_prefix(HERMES_INSTALLER_PREFIX)?;
    let (root, rest) = rest.split_once("')\n")?;
    if root.is_empty() || root.contains(['\'', '\\', '\n', '\r']) {
        return None;
    }
    let hermes = if expanded {
        // The update repair before the entry point changes on its own.
        rest.ends_with(HERMES_INSTALLER_ENTRY)
            && rest
                .lines()
                .any(|l| matches!(l, "import hermes_bootstrap" | "    import hermes_bootstrap"))
    } else {
        rest.strip_prefix(HERMES_INSTALLER_MIDDLE)
            .and_then(|r| r.strip_prefix(root))
            == Some(HERMES_INSTALLER_SUFFIX)
    };
    hermes.then(|| "hermes".to_owned())
}

const HERMES_INSTALLER_ENTRY: &str = r"from hermes_cli.main import main
sys.argv[0] = re.sub(r'(-script\.pyw|\.exe)?$', '', sys.argv[0])
sys.exit(main())
";

const HERMES_INSTALLER_PREFIX: &str = "os.environ.pop('PYTHONHOME', None)
os.environ.pop('PYTHONPATH', None)
sys.path.insert(0, '";

const HERMES_INSTALLER_MIDDLE: &str =
    "if sys.argv[1:2] == ['--print-runtime-command']: sys.dont_write_bytecode = True
from hermes_constants import get_default_hermes_root
os.environ['HERMES_HOME'] = os.environ.get('HERMES_HOME') or str(get_default_hermes_root())
if sys.argv[1:2] == ['--print-runtime-command']:
    from pathlib import Path
    from hermes_cli._launchers import print_runtime_command
    print_runtime_command(Path('";

const HERMES_INSTALLER_SUFFIX: &str = r"'), sys.argv[2:])
    sys.exit(0)
import hermes_bootstrap
if sys.argv[1:2] == ['--run-module']:
    import runpy
    if len(sys.argv) < 3: sys.exit('hermes: --run-module needs a module')
    module = sys.argv.pop(2)
    del sys.argv[1]
    runpy.run_module(module, run_name='__main__', alter_sys=True)
    sys.exit(0)
from hermes_cli.main import main
sys.argv[0] = re.sub(r'(-script\.pyw|\.exe)?$', '', sys.argv[0])
sys.exit(main())
";

/// Cursor ships its own Node: `<pkg>/versions/<v>/node index.js`.
fn cursor_bundled_node(argv: &[String]) -> Option<String> {
    let (runtime_dir, runtime) = parent_and_basename(argv.first()?)?;
    let (script_dir, script) = parent_and_basename(argv.get(1)?)?;
    if !matches!(runtime.to_lowercase().as_str(), "node" | "node.exe")
        || !script.eq_ignore_ascii_case("index.js")
        || !runtime_dir.eq_ignore_ascii_case(script_dir)
    {
        return None;
    }
    let mut tail = runtime_dir.rsplit('/').filter(|c| !c.is_empty());
    let (Some(version), Some(versions), Some(package)) = (tail.next(), tail.next(), tail.next())
    else {
        return None;
    };
    (package.eq_ignore_ascii_case("cursor-agent")
        && versions.eq_ignore_ascii_case("versions")
        && !version.trim().is_empty())
    .then(|| "cursor".to_owned())
}

fn parent_and_basename(path: &str) -> Option<(&str, &str)> {
    let split = path.rfind('/')?;
    Some((path[..split].trim_end_matches('/'), &path[split + 1..]))
}

/// The agent named by the first script argument, skipping options; `None`
/// when the program evaluates code or runs a module instead.
fn script_arg_agent(argv: &[String], eval_flags: &[&str], module_flags: &[&str]) -> Option<String> {
    let mut args = argv.iter().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--" {
            return args.next().and_then(|t| agent_from_path(t));
        }
        if flag_matches(arg, eval_flags) || flag_matches(arg, module_flags) {
            return None;
        }
        if arg.starts_with('-') {
            if option_takes_value(arg) {
                args.next();
            }
            continue;
        }
        return agent_from_path(arg);
    }
    None
}

fn flag_matches(arg: &str, flags: &[&str]) -> bool {
    flags.iter().any(|flag| {
        arg == *flag
            || (!flag.starts_with("--") && arg.starts_with(flag) && arg.len() > flag.len())
            || (flag.starts_with("--")
                && arg.strip_prefix(flag).is_some_and(|r| r.starts_with('=')))
    })
}

fn option_takes_value(arg: &str) -> bool {
    matches!(
        arg,
        "-r" | "--require"
            | "--loader"
            | "--import"
            | "--experimental-loader"
            | "--inspect-port"
            | "-W"
            | "-X"
            | "-S"
            | "-L"
            | "-o"
    )
}

/// The canonical label for a path token: by basename, by a known package
/// layout, or by where a symlink points.
fn agent_from_path(token: &str) -> Option<String> {
    let trimmed = token.trim_matches(['"', '\'']);
    if trimmed.is_empty() || trimmed.starts_with('-') {
        return None;
    }
    agent_named(basename(trimmed))
        .map(|a| a.0.to_owned())
        .or_else(|| known_package_path(trimmed))
        .or_else(|| resolved_path(trimmed))
}

fn known_package_path(path: &str) -> Option<String> {
    let parts = path_names(path);
    identities()
        .find(|(_, i)| {
            i.agent
                .package_paths
                .iter()
                .any(|p| parts.ends_with(&path_names(p)))
        })
        .map(|(id, _)| id.to_owned())
}

fn path_names(path: &str) -> Vec<String> {
    path.split('/')
        .filter(|c| !c.is_empty())
        .map(lookup_name)
        .collect()
}

fn resolved_path(token: &str) -> Option<String> {
    let path = std::path::Path::new(token);
    if path.components().count() < 2 {
        return None;
    }
    let resolved = termada_support::fs::canonical(path).ok()?;
    agent_named(resolved.file_name()?.to_str()?)
        .map(|a| a.0.to_owned())
        .or_else(|| known_package_path(resolved.to_str()?))
}

/// Letta also runs as a one-shot tool; only its interactive mode is an agent.
fn interactive_letta(process: &ForegroundProcess) -> bool {
    let argv = match process.argv.as_deref() {
        Some(argv) => argv,
        None => return true,
    };
    let entry = letta_entrypoint(argv);
    let cli_args = entry.map_or(argv, |i| &argv[i + 1..]);
    if cli_args.iter().any(|arg| {
        let option = arg.split_once('=').map_or(arg.as_str(), |(name, _)| name);
        matches!(
            option,
            "-p" | "--print"
                | "--prompt"
                | "--json"
                | "--stream-json"
                | "--run"
                | "--disable-memory-guard"
                | "--output-format"
                | "--input-format"
                | "--include-partial-messages"
                | "--from-agent"
                | "--environment"
                | "--env"
                | "--pre-load-skills"
                | "--tags"
                | "--ephemeral"
                | "--stateless"
                | "--max-turns"
                | "--memfs-startup"
                | "-h"
                | "--help"
                | "-v"
                | "--version"
                | "--info"
                | "--update"
                | "--upgrade"
        )
    }) {
        return false;
    }
    first_arg_after_backend(cli_args).is_none_or(|arg| arg.starts_with('-'))
}

fn letta_entrypoint(argv: &[String]) -> Option<usize> {
    let is_letta = |arg: &str| agent_from_path(arg).as_deref() == Some("letta");
    if argv.first().is_some_and(|a| is_letta(a)) {
        return Some(0);
    }
    let runtime = lookup_name(basename(argv.first()?));
    if !matches!(runtime.as_str(), "node" | "bun") {
        return None;
    }
    let mut i = 1;
    while let Some(arg) = argv.get(i) {
        if arg == "--" {
            return argv
                .get(i + 1)
                .is_some_and(|a| is_letta(a))
                .then_some(i + 1);
        }
        if flag_matches(arg, &["-e", "--eval", "-p", "--print"]) {
            return None;
        }
        if arg.starts_with('-') {
            i += if option_takes_value(arg) { 2 } else { 1 };
            continue;
        }
        return is_letta(arg).then_some(i);
    }
    None
}

fn first_arg_after_backend(args: &[String]) -> Option<&str> {
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == "--backend" {
            args.next();
            continue;
        }
        if arg.starts_with("--backend=") {
            continue;
        }
        return Some(arg);
    }
    None
}

/// Lowercase, trimmed, without a script or executable suffix.
fn lookup_name(name: &str) -> String {
    let mut name = name.trim().to_lowercase();
    for suffix in [".exe", ".cmd", ".bat", ".ps1", ".js"] {
        if let Some(stripped) = name.strip_suffix(suffix) {
            name = stripped.to_owned();
            break;
        }
    }
    name
}

fn basename(path: &str) -> &str {
    path.rsplit('/').find(|c| !c.is_empty()).unwrap_or(path)
}

/// A name taken from a wrapper outranks a plain agent binary, which outranks
/// a runtime or shell.
fn priority(process: &ForegroundProcess, name: &str) -> u8 {
    let lower = name.to_lowercase();
    if lower != process.name.to_lowercase() {
        3
    } else if !generic_runtime_or_shell(&lower) {
        2
    } else {
        1
    }
}

fn generic_runtime_or_shell(name: &str) -> bool {
    let name = lookup_name(basename(name));
    python_runtime(&name)
        || matches!(
            name.as_str(),
            "sh" | "bash" | "zsh" | "fish" | "tmux" | "node" | "bun"
        )
}

fn python_runtime(name: &str) -> bool {
    name == "python"
        || name.strip_prefix("python").is_some_and(|v| {
            !v.is_empty()
                && v.split('.')
                    .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
        })
}

/// How long a change to idle may be held back waiting for agreement.
const IDLE_HOLD_CAP: Duration = Duration::from_millis(700);
/// Further idle readings that confirm the change before the cap.
const IDLE_HOLD_CONFIRMATIONS: u8 = 3;

/// Waits out a repaint before publishing plain idle or dismissing a dialog.
/// A single frame with just a spinning title cannot settle a request.
#[derive(Debug, Default)]
pub struct IdleHold {
    started: Option<Instant>,
    confirmations: u8,
}

impl IdleHold {
    /// True while a change is held back waiting for agreement.
    pub fn pending(&self) -> bool {
        self.started.is_some()
    }

    /// Whether to hold back publishing `next` after `previous`.
    pub fn hold(
        &mut self,
        previous: AgentState,
        next: &Detection,
        agent_changed: bool,
        now: Instant,
    ) -> bool {
        let plain_idle_after_work =
            previous == AgentState::Working && next.state == AgentState::Idle && !next.visible_idle;
        let dialog_gone = previous == AgentState::Blocked
            && matches!(next.state, AgentState::Idle | AgentState::Working);
        if agent_changed || next.visible_blocker || !(plain_idle_after_work || dialog_gone) {
            *self = Self::default();
            return false;
        }
        let Some(started) = self.started else {
            self.started = Some(now);
            self.confirmations = 0;
            return true;
        };
        self.confirmations = self.confirmations.saturating_add(1);
        if now.duration_since(started) >= IDLE_HOLD_CAP
            || self.confirmations >= IDLE_HOLD_CONFIRMATIONS
        {
            *self = Self::default();
            return false;
        }
        true
    }
}
