//! Installing and updating the agents themselves on the machine this runs
//! on.
//!
//! An agent's manifest may carry a recipe (`[tool]`): its npm package, its
//! mise tool, the vendor's install script, and the arguments that update it
//! in place. A recipe is names and one https address, never a command. The
//! engine knows each installer once, tells what installed an agent from
//! where its executable really lies, and runs every step through the user's
//! login shell, so it finds what their panes find. It never asks for root:
//! when npm's global folder is not the user's, an install goes under
//! `~/.local`.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;
use termada_proto::Tool;

use crate::detect::{AgentId, executable, tool_recipes};
use crate::resume::shell_command;

/// How long looking at the agents may take.
const PROBE_LIMIT: Duration = Duration::from_secs(120);
/// How long one install or update may take.
const STEP_LIMIT: Duration = Duration::from_secs(15 * 60);
/// What starts each line of the shell's answers.
pub(crate) const MARK: &str = "termada-tool";

/// How an agent is installed and updated, from its manifest.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Recipe {
    /// Its npm package, such as `@openai/codex`.
    pub npm: Option<String>,
    /// Its mise tool, such as `codex`.
    pub mise: Option<String>,
    /// The vendor's install script, run with bash.
    pub script: Option<String>,
    /// The arguments that have it update itself, such as `update`.
    pub self_update: Vec<String>,
}

/// A recipe as a manifest writes it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawRecipe {
    npm: Option<String>,
    mise: Option<String>,
    script: Option<String>,
    #[serde(default)]
    self_update: Vec<String>,
}

impl RawRecipe {
    /// The recipe, or which value it may not use.
    pub(crate) fn into_recipe(self) -> Result<Recipe, String> {
        let check = |field: &str, value: &str, ok: fn(&str) -> bool| {
            ok(value)
                .then_some(())
                .ok_or_else(|| format!("tool {field} {value:?} is not allowed"))
        };
        if let Some(v) = &self.npm {
            check("npm", v, npm_package)?;
        }
        if let Some(v) = &self.mise {
            check("mise", v, mise_tool)?;
        }
        if let Some(v) = &self.script {
            check("script", v, https_url)?;
        }
        for v in &self.self_update {
            check("self_update", v, word)?;
        }
        Ok(Recipe {
            npm: self.npm,
            mise: self.mise,
            script: self.script,
            self_update: self.self_update,
        })
    }
}

fn chars_in(value: &str, max: usize, extra: &[u8]) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || extra.contains(&b))
}

/// An npm package name: `name` or `@scope/name`, lower case.
fn npm_package(value: &str) -> bool {
    let name = value
        .strip_prefix('@')
        .and_then(|rest| rest.split_once('/'))
        .map_or(
            value,
            |(scope, name)| if scope.is_empty() { "" } else { name },
        );
    chars_in(value, 214, b"@/-._~")
        && value == value.to_lowercase()
        && !name.is_empty()
        && !name.contains(['/', '@'])
        && !value.starts_with(['.', '-', '_'])
}

/// A mise tool, such as `codex` or `npm:@openai/codex`.
fn mise_tool(value: &str) -> bool {
    chars_in(value, 128, b"-._:/@") && !value.starts_with('-')
}

/// A word that needs no quoting, such as `update` or `--yes`.
fn word(value: &str) -> bool {
    chars_in(value, 64, b"-._=")
}

/// An https address without spaces or quotes.
fn https_url(value: &str) -> bool {
    value
        .strip_prefix("https://")
        .is_some_and(|rest| chars_in(rest, 512, b"-._~/:%?=&+") && !rest.starts_with(['/', '.']))
}

/// What installed an agent, told by where its executable really lies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Owner {
    /// npm, into this prefix.
    Npm(PathBuf),
    /// mise, as this tool.
    Mise(String),
    /// Homebrew, as this formula or cask.
    Brew(String),
    /// uv, as this tool.
    Uv(String),
    /// Its own installer, which it updates itself with.
    Itself,
}

impl Owner {
    /// Its name for people.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Npm(_) => "npm",
            Self::Mise(_) => "mise",
            Self::Brew(_) => "Homebrew",
            Self::Uv(_) => "uv",
            Self::Itself => "its own updater",
        }
    }
}

/// What installed the agent at `real`, its executable's real path; `None`
/// when that cannot be told.
pub fn owner(real: &Path, recipe: &Recipe) -> Option<Owner> {
    let text = real.to_str()?;
    if let Some((prefix, _)) = text.split_once("/lib/node_modules/") {
        return Some(Owner::Npm(PathBuf::from(prefix)));
    }
    let folder = |marker: &str| {
        let (_, rest) = text.split_once(marker)?;
        rest.split('/')
            .next()
            .filter(|name| word(name))
            .map(str::to_owned)
    };
    if let Some(dir) = folder("/mise/installs/") {
        return Some(Owner::Mise(mise_name(&dir, recipe)));
    }
    if let Some(name) = folder("/Cellar/").or_else(|| folder("/Caskroom/")) {
        return Some(Owner::Brew(name));
    }
    if let Some(name) = folder("/uv/tools/") {
        return Some(Owner::Uv(name));
    }
    (!recipe.self_update.is_empty()).then_some(Owner::Itself)
}

/// The tool `mise upgrade` takes for its install folder `dir`: mise keeps
/// `npm:@scope/name` in `npm-scope-name`.
fn mise_name(dir: &str, recipe: &Recipe) -> String {
    match &recipe.npm {
        Some(package)
            if dir == format!("npm-{}", package.trim_start_matches('@').replace('/', "-")) =>
        {
            format!("npm:{package}")
        }
        _ => dir.to_owned(),
    }
}

/// What the machine offers to install with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Installers {
    /// npm's global folder, when npm is there.
    npm: Option<PathBuf>,
    /// The user may write into that folder.
    npm_writable: bool,
    mise: bool,
    curl: bool,
    bash: bool,
}

/// One agent as the machine has it.
#[derive(Debug, Clone)]
struct Here {
    agent: AgentId,
    recipe: Recipe,
    /// Its executable's real path, when it is installed.
    path: Option<PathBuf>,
    version: Option<String>,
    owner: Option<Owner>,
    latest: Option<String>,
}

impl Here {
    fn tool(&self, installers: &Installers) -> Tool {
        let plan = self
            .path
            .is_none()
            .then(|| install_plan(&self.recipe, installers));
        Tool {
            agent: self.agent.as_str().to_owned(),
            name: name(self.agent),
            installed: self.path.is_some(),
            version: self.version.clone(),
            by: self.owner.as_ref().map(|o| o.label().to_owned()),
            latest: self.latest.clone(),
            can_install: matches!(plan, Some(Ok(_))),
            can_update: self.path.is_some() && self.update_line().is_ok(),
            how: plan
                .as_ref()
                .and_then(|p| p.as_ref().ok())
                .map(|(how, _)| (*how).to_owned()),
            why_not: plan.and_then(Result::err),
            installing: false,
        }
    }

    fn update_line(&self) -> Result<String, String> {
        let unknown = || {
            format!(
                "{} at {} was installed in a way Termada does not know; update it the way it \
                 was installed",
                name(self.agent),
                self.path.as_deref().unwrap_or(Path::new("?")).display()
            )
        };
        let words: Vec<String> = match self.owner.as_ref().ok_or_else(unknown)? {
            Owner::Npm(prefix) => {
                let package = self.recipe.npm.as_ref().ok_or_else(unknown)?;
                let prefix = prefix.to_str().ok_or_else(unknown)?;
                [
                    "npm",
                    "install",
                    "-g",
                    "--prefix",
                    prefix,
                    &format!("{package}@latest"),
                ]
                .map(str::to_owned)
                .into()
            }
            Owner::Mise(tool) => vec!["mise".into(), "upgrade".into(), tool.clone()],
            Owner::Brew(name) => vec!["brew".into(), "upgrade".into(), name.clone()],
            Owner::Uv(name) => vec!["uv".into(), "tool".into(), "upgrade".into(), name.clone()],
            Owner::Itself => std::iter::once(executable(self.agent).to_owned())
                .chain(self.recipe.self_update.iter().cloned())
                .collect(),
        };
        Ok(shell_command(&words))
    }

    /// The line that prints the newest version on offer, for installers
    /// that can tell.
    fn latest_line(&self) -> Option<String> {
        let words: Vec<String> = match self.owner.as_ref()? {
            Owner::Npm(_) => ["npm", "view", self.recipe.npm.as_deref()?, "version"]
                .map(str::to_owned)
                .into(),
            Owner::Mise(tool) => vec!["mise".into(), "latest".into(), tool.clone()],
            _ => return None,
        };
        Some(shell_command(&words))
    }
}

/// The agent's name for people, such as "Claude Code".
pub fn name(agent: AgentId) -> String {
    crate::detect::name(agent.as_str())
}

/// What installs an agent with `recipe` here and the line that does it,
/// or what it needs: the vendor's script, else mise, else npm, into
/// `~/.local` when npm's global folder is not the user's.
fn install_plan(
    recipe: &Recipe,
    installers: &Installers,
) -> Result<(&'static str, String), String> {
    if let Some(url) = recipe
        .script
        .as_ref()
        .filter(|_| installers.curl && installers.bash)
    {
        return Ok((
            "script",
            format!(
                "curl -fsSL {} | bash",
                shell_command(std::slice::from_ref(url))
            ),
        ));
    }
    if let Some(tool) = recipe.mise.as_ref().filter(|_| installers.mise) {
        return Ok((
            "mise",
            shell_command(&["mise".into(), "use".into(), "-g".into(), tool.clone()]),
        ));
    }
    if let Some(package) = recipe.npm.as_ref().filter(|_| installers.npm.is_some()) {
        let package = shell_command(std::slice::from_ref(package));
        return Ok((
            "npm",
            if installers.npm_writable {
                format!("npm install -g {package}")
            } else {
                format!("npm install -g --prefix \"$HOME/.local\" {package}")
            },
        ));
    }
    let mut needs = Vec::new();
    if recipe.script.is_some() {
        needs.push("curl and bash");
    }
    if recipe.mise.is_some() {
        needs.push("mise");
    }
    if recipe.npm.is_some() {
        needs.push("npm (Node.js)");
    }
    Err(match needs.as_slice() {
        [] => "Termada has no way to install it".to_owned(),
        [one] => format!("installing it needs {one} on this machine"),
        [rest @ .., last] => format!(
            "installing it needs {} or {last} on this machine",
            rest.join(", ")
        ),
    })
}

/// The shell script that names the installers here and, for each agent,
/// its executable's real path and what `--version` says.
fn probe_script(agents: &[(AgentId, Recipe)]) -> String {
    let mut script = format!(
        "m={MARK}\n\
         for c in mise curl bash; do command -v \"$c\" >/dev/null 2>&1 && printf '%s\\thave\\t%s\\n' \"$m\" \"$c\"; done\n\
         if command -v npm >/dev/null 2>&1; then\n\
         p=$(npm prefix -g </dev/null 2>/dev/null)\n\
         if [ -n \"$p\" ]; then printf '%s\\tnpm\\t%s\\n' \"$m\" \"$p\"; if [ -w \"$p/lib/node_modules\" ] || {{ [ ! -e \"$p/lib/node_modules\" ] && [ -w \"$p\" ]; }}; then printf '%s\\tnpmw\\n' \"$m\"; fi; fi\n\
         fi\n\
         f() {{ c=$(command -v \"$2\" 2>/dev/null) || return 0; case $c in /*) ;; *) return 0 ;; esac\n\
         r=$(realpath \"$c\" 2>/dev/null || readlink -f \"$c\" 2>/dev/null || printf '%s' \"$c\")\n\
         v=$(\"$c\" --version </dev/null 2>&1 | head -n 3 | tr '\\t\\n' '  ')\n\
         printf '%s\\tagent\\t%s\\t%s\\t%s\\n' \"$m\" \"$1\" \"$r\" \"$v\"; }}\n"
    );
    for (agent, _) in agents {
        script.push_str(&format!("f {} {}\n", agent.as_str(), executable(*agent)));
    }
    script
}

/// What a probe printed: the installers, and each agent found with its
/// path and version line.
fn parse_probe(out: &str) -> (Installers, HashMap<String, (PathBuf, String)>) {
    let mut installers = Installers::default();
    let mut found = HashMap::new();
    for line in out.lines() {
        let mut parts = line.split('\t');
        if parts.next() != Some(MARK) {
            continue;
        }
        match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some("have"), Some("mise"), ..) => installers.mise = true,
            (Some("have"), Some("curl"), ..) => installers.curl = true,
            (Some("have"), Some("bash"), ..) => installers.bash = true,
            (Some("npm"), Some(prefix), ..) => installers.npm = Some(PathBuf::from(prefix)),
            (Some("npmw"), ..) => installers.npm_writable = true,
            (Some("agent"), Some(agent), Some(path), said) => {
                found.insert(
                    agent.to_owned(),
                    (PathBuf::from(path), said.unwrap_or("").to_owned()),
                );
            }
            _ => {}
        }
    }
    (installers, found)
}

/// The first dotted version in what a program said, such as `2.1.325`.
fn version_in(said: &str) -> Option<String> {
    said.split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .map(|word| word.trim_matches('.'))
        .find(|word| word.contains('.') && word.split('.').all(|part| !part.is_empty()))
        .map(str::to_owned)
}

/// Runs `script` with `/bin/sh` from the user's login shell `shell`, for
/// at most `limit`; what it printed, or why it failed.
pub(crate) fn run(shell: &Path, script: &str, limit: Duration) -> Result<String, String> {
    let mut child = Command::new(shell)
        .args(["-l", "-i", "-c", "exec /bin/sh -s"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", shell.display()))?;
    let fed = child
        .stdin
        .take()
        .map(|mut stdin| stdin.write_all(script.as_bytes()));
    if let Some(Err(e)) = fed {
        let _ = child.kill();
        return Err(format!("cannot hand the shell its script: {e}"));
    }
    let read = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut pipe) = pipe {
                let mut bytes = Vec::new();
                let _ = pipe.read_to_end(&mut bytes);
                text = String::from_utf8_lossy(&bytes).into_owned();
            }
            text
        })
    };
    let out = read(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let err = read(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(match limit.as_secs() {
                    s if s < 120 => format!("it took longer than {s} seconds"),
                    s => format!("it took longer than {} minutes", s / 60),
                });
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(format!("cannot wait for the shell: {e}")),
        }
    };
    let out = out.join().unwrap_or_default();
    let err = err.join().unwrap_or_default();
    if status.success() {
        return Ok(out);
    }
    let said = last_line(&out)
        .or_else(|| last_line(&err))
        .unwrap_or("it failed");
    Err(said.to_owned())
}

/// The last line of `text` with words in it, without Termada's marks.
fn last_line(text: &str) -> Option<&str> {
    text.lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with(MARK))
}

/// Every agent that is here or that Termada knows how to install, as it
/// is here.
fn look(shell: &Path, latest: bool) -> Result<(Installers, Vec<Here>), String> {
    let recipes = tool_recipes();
    let out = run(shell, &probe_script(&recipes), PROBE_LIMIT)?;
    let (installers, found) = parse_probe(&out);
    let mut here: Vec<Here> = recipes
        .into_iter()
        .map(|(agent, recipe)| {
            let (path, said) = found
                .get(agent.as_str())
                .map_or((None, None), |(p, s)| (Some(p.clone()), Some(s.as_str())));
            let owner = path.as_deref().and_then(|p| owner(p, &recipe));
            Here {
                agent,
                version: said.and_then(version_in),
                path,
                owner,
                recipe,
                latest: None,
            }
        })
        .filter(|h| h.path.is_some() || h.recipe != Recipe::default())
        .collect();
    if latest {
        let script: String = here
            .iter()
            .filter_map(|h| {
                let line = h.latest_line()?;
                Some(format!(
                    "printf '%s\\tlatest\\t%s\\t%s\\n' {MARK} {} \"$({line} </dev/null 2>/dev/null | tail -n 1)\"\n",
                    h.agent.as_str()
                ))
            })
            .collect();
        if !script.is_empty() {
            let out = run(shell, &script, PROBE_LIMIT)?;
            for line in out.lines() {
                let mut parts = line.split('\t');
                if let (Some(MARK), Some("latest"), Some(agent), Some(said)) =
                    (parts.next(), parts.next(), parts.next(), parts.next())
                    && let Some(h) = here.iter_mut().find(|h| h.agent.as_str() == agent)
                {
                    h.latest = version_in(said);
                }
            }
        }
    }
    Ok((installers, here))
}

/// Each agent on this machine or that Termada can install, as it is here;
/// with `latest`, the newest version on offer too. `shell` is the user's
/// login shell.
pub fn status(shell: &Path, latest: bool) -> Result<Vec<Tool>, String> {
    let (installers, here) = look(shell, latest)?;
    Ok(here.iter().map(|h| h.tool(&installers)).collect())
}

/// How long finding one command may take.
const FOUND_LIMIT: Duration = Duration::from_secs(10);

/// Whether the user's login shell `shell` finds the command `executable`;
/// `None` when the shell cannot say.
pub fn found(shell: &Path, executable: &str) -> Option<bool> {
    let script = format!(
        "if command -v {} >/dev/null 2>&1; then echo {MARK} yes; else echo {MARK} no; fi\n",
        shell_command(&[executable.to_owned()])
    );
    let out = run(shell, &script, FOUND_LIMIT).ok()?;
    out.lines()
        .filter_map(|l| l.strip_prefix(MARK))
        .map(str::trim)
        .find_map(|said| match said {
            "yes" => Some(true),
            "no" => Some(false),
            _ => None,
        })
}

/// Installs `agent` here; says what came of it.
pub fn install(shell: &Path, agent: AgentId) -> Result<String, String> {
    let (installers, here) = look(shell, false)?;
    let it = here
        .iter()
        .find(|h| h.agent == agent)
        .ok_or_else(|| format!("Termada does not know how to install {}", name(agent)))?;
    if it.path.is_some() {
        return Ok(format!("{} is installed already", name(agent)));
    }
    let (_, line) = install_plan(&it.recipe, &installers)
        .map_err(|why| format!("cannot install {}: {why}", name(agent)))?;
    step(shell, &line).map_err(|why| format!("installing {} failed: {why}", name(agent)))?;
    let (_, after) = look(shell, false)?;
    match after.iter().find(|h| h.agent == agent) {
        Some(h) if h.path.is_some() => Ok(format!(
            "Installed {}{}",
            name(agent),
            h.version
                .as_ref()
                .map(|v| format!(" {v}"))
                .unwrap_or_default()
        )),
        _ => Err(format!(
            "installed {}, but the login shell does not find `{}`; add ~/.local/bin to PATH",
            name(agent),
            executable(agent)
        )),
    }
}

/// One agent updated here: its version before and after.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Updated {
    pub agent: AgentId,
    /// Its version before.
    pub from: Option<String>,
    /// Its version now.
    pub to: Option<String>,
}

/// Updates `agents` here, each the way it was installed, or with none,
/// every one a newer version is on offer for. The agents updated, and why
/// any could not be.
pub fn update(shell: &Path, agents: &[AgentId]) -> Result<(Vec<Updated>, Vec<String>), String> {
    let (installers, here) = look(shell, agents.is_empty())?;
    let chosen: Vec<&Here> = if agents.is_empty() {
        here.iter()
            .filter(|h| h.tool(&installers).behind())
            .collect()
    } else {
        agents
            .iter()
            .map(|a| {
                here.iter()
                    .find(|h| h.agent == *a)
                    .ok_or_else(|| format!("Termada does not know how to update {}", name(*a)))
            })
            .collect::<Result<_, _>>()?
    };
    let mut failed = Vec::new();
    let mut ran = Vec::new();
    for it in chosen {
        if it.path.is_none() {
            failed.push(format!("{} is not installed", name(it.agent)));
            continue;
        }
        match it.update_line().and_then(|line| step(shell, &line)) {
            Ok(()) => ran.push(it),
            Err(why) => failed.push(format!("updating {} failed: {why}", name(it.agent))),
        }
    }
    if ran.is_empty() {
        return Ok((Vec::new(), failed));
    }
    let (_, after) = look(shell, false)?;
    let updated = ran
        .into_iter()
        .map(|before| Updated {
            agent: before.agent,
            from: before.version.clone(),
            to: after
                .iter()
                .find(|h| h.agent == before.agent)
                .and_then(|h| h.version.clone()),
        })
        .collect();
    Ok((updated, failed))
}

/// Runs one install or update line with no input; why it failed.
fn step(shell: &Path, line: &str) -> Result<(), String> {
    let script = format!(
        "{{ {line}\n}} </dev/null 2>&1\ns=$?\nprintf '%s\\texit\\t%s\\n' {MARK} \"$s\"\nexit \"$s\"\n"
    );
    run(shell, &script, STEP_LIMIT).map(|_| ())
}
