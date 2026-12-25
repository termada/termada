//! The `termada` binary: command-line parsing and dispatch.

mod agent;
mod api;
mod archive;
mod briefing;
mod client;
mod completions;
mod config;
mod connect;
mod customize;
mod doctor;
mod events;
mod gate;
mod help;
mod machine;
mod mcp;
mod plugins;
mod prompt;
mod report;
mod requests;
mod resume_program;
mod rules;
mod schedule;
mod script;
mod session;
mod setup;
mod shell_init;
mod shim;
mod skill;
mod storage;
mod triage;
mod turn;
mod update;
mod upgrade;
mod views;
mod worktree;

use std::path::PathBuf;

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};

/// Your coding agents and terminals, side by side, in any terminal.
#[derive(Debug, Parser)]
#[command(name = "termada", version = termada_proto::VERSION)]
struct Cli {
    #[command(subcommand)]
    command: Option<Cmd>,
    /// Open Termada on another machine: a paired one by name, or any ssh host.
    #[arg(long, value_name = "HOST", conflicts_with = "local")]
    remote: Option<String>,
    /// Open this machine's Termada, even if another was used last.
    #[arg(long)]
    local: bool,
    /// Reopen a closed window, by the ID it printed when it closed.
    #[arg(long, value_name = "ID", conflicts_with_all = ["remote", "local"])]
    resume: Option<String>,
    /// Run the command after it on another machine: a paired one by name,
    /// or any ssh host. Its daemon must be running there.
    #[arg(long, value_name = "MACHINE", conflicts_with_all = ["remote", "local", "resume"])]
    machine: Option<String>,
    /// Use a named session, with its own daemon, panes and history. Goes
    /// before everything else.
    #[arg(long, value_name = "NAME")]
    session: Option<String>,
}

impl Cmd {
    /// True for a command that works through the daemon alone, so
    /// `--machine` can send it to another machine's.
    fn goes_to_a_machine(&self) -> bool {
        matches!(
            self,
            Self::Workspace { .. }
                | Self::Pane { .. }
                | Self::Agent { .. }
                | Self::Tab { .. }
                | Self::Worktree { .. }
                | Self::Request { .. }
                | Self::Turn { .. }
                | Self::Briefing { .. }
                | Self::Notify { .. }
                | Self::Prompt(_)
                | Self::Events { .. }
        )
    }
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// Open Termada, as plain `termada` does.
    Attach {
        /// Show the window this view remembers (a restored terminal window
        /// runs this through `termada shell-init`).
        #[arg(long, value_name = "ID")]
        view: Option<String>,
    },
    /// Reopen, one terminal window each, the views that were showing when
    /// this device went down (`[client] terminal_command` opens them).
    #[command(hide = true)]
    Restore,
    /// Print the line for a shell's start file that returns a restored
    /// terminal window to its view: `eval "$(termada shell-init zsh)"`.
    #[command(hide = true)]
    ShellInit {
        /// The shell.
        shell: shell_init::Shell,
    },
    /// Run the daemon in the foreground (`termada` starts it when needed).
    #[command(hide = true)]
    Daemon,
    /// Join stdin and stdout to this machine's daemon, starting it if
    /// needed: what `termada --remote` runs here over ssh.
    #[command(hide = true)]
    Gate {
        /// The paired device this connection came from (set by its ssh
        /// key's forced command): it gets that device's access.
        #[arg(long, value_name = "FINGERPRINT")]
        link: Option<String>,
    },
    /// Pair this machine with your others.
    ///
    /// Pairs machines over Termada Link, and lists or takes back pairings.
    Machine {
        #[command(subcommand)]
        cmd: machine::MachineCmd,
    },
    /// List and open workspaces.
    Workspace {
        #[command(subcommand)]
        cmd: script::WorkspaceCmd,
    },
    /// Read and type into panes.
    ///
    /// Lists, reads, and types into panes; agents' hooks report here too.
    Pane {
        #[command(subcommand)]
        cmd: script::PaneCmd,
    },
    /// Find, read, prompt, and message agents.
    ///
    /// Finds agents by name, shows what they are doing, waits for them,
    /// prompts and messages them, and starts them.
    Agent {
        #[command(subcommand)]
        cmd: agent::AgentCmd,
    },
    /// Move and join tabs.
    Tab {
        #[command(subcommand)]
        cmd: script::TabCmd,
    },
    /// Open archived sessions.
    Archive {
        #[command(subcommand)]
        cmd: archive::ArchiveCmd,
    },
    /// Choose where archived sessions are kept.
    ///
    /// Adds, lists, tests, and removes the stores archived sessions go to.
    Storage {
        #[command(subcommand)]
        cmd: storage::StorageCmd,
    },
    /// See and change settings and keys.
    ///
    /// The same settings as the window's Settings page (prefix s), saved to
    /// the config file, which every window then loads again. A setting set
    /// back to its default leaves the file.
    Config {
        #[command(subcommand)]
        cmd: config::ConfigCmd,
    },
    /// List this machine's named sessions.
    Session {
        #[command(subcommand)]
        cmd: session::SessionCmd,
    },
    /// Make the customization folder and print where it is.
    Customize,
    /// Change what the tab bar's right side shows.
    Bar {
        #[command(subcommand)]
        cmd: customize::BarCmd,
    },
    /// List and switch the window's layouts.
    Layout {
        #[command(subcommand)]
        cmd: customize::LayoutCmd,
    },
    /// Print what the open window shows, as text.
    Shot,
    /// Open a git worktree as a workspace.
    Worktree {
        #[command(subcommand)]
        cmd: worktree::WorktreeCmd,
    },
    /// Close this window; everything keeps running.
    Detach,
    /// Print what changes, one JSON line each, until stopped.
    ///
    /// Each line has a `type` (such as `pane.agent_status_changed`,
    /// `turn.started`, `turn.finished`, `request.asked`, `request.answered`,
    /// `pr.updated`, or `comment.added`), the time, and the workspace, tab,
    /// pane, name, agent, turn, request, or pull request it concerns.
    Events {
        /// Only these kinds; every kind by default.
        #[arg(long = "type", value_name = "TYPE")]
        kinds: Vec<events::Kind>,
        /// Only the changes to this pane or agent.
        #[arg(long)]
        pane: Option<String>,
        /// Print JSON lines (always on; accepted for scripting consistency).
        #[arg(long)]
        json: bool,
    },
    /// Print a shell's completion script.
    ///
    /// For zsh, save `termada completions zsh` as `_termada` in a folder
    /// on `fpath`; for bash, add `eval "$(termada completions bash)"` to
    /// `~/.bashrc`; for fish, save `termada completions fish` as
    /// `~/.config/fish/completions/termada.fish`.
    #[command(visible_alias = "completion")]
    Completions {
        /// The shell.
        shell: clap_complete::Shell,
    },
    /// Show a notification in the window, as an agent's is shown.
    ///
    /// It follows `[ui.toast]` and `[ui.sound]`: a desktop notification,
    /// a line on the status bar, or nothing during quiet hours.
    Notify {
        /// The first line.
        title: String,
        /// The second line.
        #[arg(long)]
        body: Option<String>,
    },
    /// Show a native dialog in the attached Termada window and print the answer.
    ///
    /// Asks the user a yes/no confirmation (default), a line of text (`--text`),
    /// or a choice from a list (`--choice`) in the active window (desktop or
    /// 46-column phone). Prints plain text or `--json`. Exits 1 when cancelled
    /// (or when `--confirm` without `--json` answers no).
    Prompt(prompt::PromptArgs),
    /// Move running panes onto this build.
    ///
    /// Runs this machine's daemon from this binary, after installing a new
    /// Termada, without ending any pane.
    Upgrade,
    /// Install the latest Termada.
    ///
    /// Installs the latest release over this binary, once its signature and
    /// checksum check; then `termada upgrade` moves the daemon onto it.
    /// With `--fleet` it installs on this machine and every paired one, and
    /// moves each daemon onto it.
    Update {
        /// Update this machine and every paired one, and switch their daemons.
        #[arg(long)]
        fleet: bool,
        /// Install the binaries in this folder in place of the latest
        /// release, without a signature check.
        #[arg(long, value_name = "DIR", requires = "fleet")]
        from: Option<PathBuf>,
    },
    /// Answer what agents are asking.
    Request {
        #[command(subcommand)]
        cmd: requests::RequestCmd,
    },
    /// See what each agent turn changed.
    Turn {
        #[command(subcommand)]
        cmd: turn::TurnCmd,
    },
    /// Give agents prompts later, once or again and again.
    Schedule {
        #[command(subcommand)]
        cmd: schedule::ScheduleCmd,
    },
    /// What happened while you were away.
    ///
    /// What needs you, turns that finished or failed, agents that stopped,
    /// and changes per project, since you last looked.
    Briefing {
        /// Start this far back (`30m`, `2h`, `1d`) instead of where the
        /// last briefing closed in a client.
        #[arg(long, value_parser = briefing::since)]
        since: Option<i64>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Check that Termada is working.
    ///
    /// Checks the daemon, its sockets and folders, the agents' connections,
    /// where agents' detection rules come from, and each agent's pane: two
    /// agents on one conversation, an agent with no shell under it, one
    /// not saving its conversation, a conversation file gone. Each problem
    /// names the command that repairs it.
    Doctor {
        /// Print JSON.
        #[arg(long)]
        json: bool,
        /// Run the repairs that change nothing you did: giving agents that
        /// share a conversation their own, and putting a shell under agents
        /// without one. Each is refused while its agent is busy, or when it
        /// would lose a conversation; run it again once the agent is idle.
        #[arg(long, conflicts_with = "json")]
        fix: bool,
        /// Show what `--fix` would run, and change nothing.
        #[arg(long, conflicts_with_all = ["json", "fix"])]
        dry_run: bool,
    },
    /// Find out with an agent what went wrong with Termada, and put it
    /// right.
    ///
    /// Writes a playbook and the facts Termada knows, redacted for sharing,
    /// to a new folder, then starts an agent in a pane beside the trouble
    /// to work through them with you. It repairs nothing without your yes
    /// and writes its report to that folder, ready to file.
    Triage(triage::TriageArgs),
    /// Set up your terminal for Termada.
    Setup {
        #[command(subcommand)]
        cmd: setup::SetupCmd,
    },
    /// Connect your agents to Termada.
    ///
    /// Adds Termada's hooks and tools to each agent's own settings, so the
    /// agent reports its state, turns, and questions, and can see and
    /// message the other agents. With no agent named, connects every agent
    /// found on this machine. Run it again after an update to bring older
    /// connections up to date.
    Connect(connect::ConnectArgs),
    /// Take Termada out of your agents.
    ///
    /// Removes exactly what `termada connect` added, leaving each file as it
    /// was.
    Disconnect(connect::DisconnectArgs),
    /// Install, inspect, or remove the bundled Termada agent skill (`SKILL.md`).
    Skill {
        #[command(subcommand)]
        cmd: skill::SkillCmd,
    },
    /// Serve the tools that let an agent see, start, message and wait for
    /// other agents and run commands beside them, over MCP on stdin and
    /// stdout (started by an agent from its MCP settings).
    #[command(hide = true)]
    Mcp,
    /// Start a plugin pane's program (run in the pane; not for direct use).
    #[command(hide = true)]
    PluginPane {
        /// A variable for the program, as `NAME=VALUE`.
        #[arg(long = "set")]
        vars: Vec<String>,
        /// The program and its arguments.
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Start a pane's program again after a restart, as it reported (typed
    /// by the daemon; not for direct use).
    #[command(hide = true)]
    ResumeProgram {
        /// The file holding the command, deleted as it is read.
        file: PathBuf,
    },
    /// Hold one pane's terminal (started by the daemon; not for direct use).
    #[command(hide = true)]
    Keeper {
        /// The pane, for logs.
        #[arg(long)]
        pane: String,
        /// Where to listen for the daemon.
        #[arg(long)]
        socket: PathBuf,
        /// The program's working directory.
        #[arg(long)]
        cwd: PathBuf,
        /// Initial columns.
        #[arg(long)]
        cols: u16,
        /// Initial rows.
        #[arg(long)]
        rows: u16,
        /// The program and its arguments.
        #[arg(last = true, required = true)]
        argv: Vec<String>,
    },
}

/// Names the home folder, user and shell the way the rest of Termada reads
/// them. Runs first, before any thread exists.
#[cfg(windows)]
#[allow(unsafe_code)]
fn name_windows_environment() {
    use std::env::{set_var, var_os};
    let fill = |name: &str, value: Option<std::ffi::OsString>| {
        if var_os(name).is_none()
            && let Some(value) = value
        {
            // SAFETY: nothing else is running yet to read the environment.
            unsafe { set_var(name, value) };
        }
    };
    fill("HOME", var_os("USERPROFILE"));
    fill("USER", var_os("USERNAME"));
    fill("SHELL", Some("powershell.exe".into()));
}

/// Forgets the pane named by the environment when an agent's shared server
/// passed it on: that pane started the server, and is not where this runs.
#[allow(unsafe_code)]
fn forget_a_shared_servers_pane() {
    const PANE: &str = "TERMADA_PANE_ID";
    if std::env::var_os(PANE).is_some()
        && termada_agents::under_shared_server(&termada_agents::ancestors(std::process::id()))
    {
        // SAFETY: the process has only this thread so far.
        unsafe { std::env::remove_var(PANE) };
    }
}

fn main() -> anyhow::Result<()> {
    forget_a_shared_servers_pane();
    if let Some(code) = shim::maybe_run() {
        std::process::exit(code);
    }
    #[cfg(windows)]
    {
        name_windows_environment();
        termada_support::process::keep_standard_handles();
    }
    session::enter()?;
    session::check_environment()?;
    if let Some(code) = run_api_command() {
        std::process::exit(code?);
    }
    let mut command = help::grouped(Cli::command());
    let matches = command.get_matches_mut();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.format(&mut command).exit());
    session::refuse_late(cli.session.as_deref())?;
    if let Some(machine) = cli.machine {
        if !cli.command.as_ref().is_some_and(Cmd::goes_to_a_machine) {
            anyhow::bail!(
                "--machine works with the agent, pane, workspace, tab, worktree, request, turn, \
                 briefing, notify, prompt and events commands; `termada --remote {machine}` opens a window there"
            );
        }
        client::set_machine(machine);
    }
    match cli.command {
        Some(Cmd::Keeper {
            pane,
            socket,
            cwd,
            cols,
            rows,
            argv,
        }) => {
            // The environment the daemon set for the program is already ours.
            termada_keeper::run_keeper(termada_keeper::KeeperSpec {
                pane,
                socket,
                cwd,
                argv,
                base_env: None,
                env: Vec::new(),
                cols,
                rows,
            })
        }
        Some(Cmd::Daemon) => run_daemon(),
        Some(Cmd::ShellInit { shell }) => shell_init::run(shell),
        Some(Cmd::Restore) => views::restore(),
        Some(Cmd::Gate { link }) => gate::run(link),
        Some(Cmd::Machine { cmd }) => machine::run(cmd),
        Some(Cmd::Workspace { cmd }) => script::workspace(cmd),
        Some(Cmd::Pane { cmd }) => script::pane(cmd),
        Some(Cmd::Agent { cmd }) => agent::run(cmd),
        Some(Cmd::Mcp) => mcp::run(),
        Some(Cmd::PluginPane { vars, command }) => plugins::run::exec_pane(&vars, &command),
        Some(Cmd::ResumeProgram { file }) => resume_program::run(&file),
        Some(Cmd::Tab { cmd }) => script::tab(cmd),
        Some(Cmd::Worktree { cmd }) => worktree::run(cmd),
        Some(Cmd::Archive { cmd }) => archive::run(cmd),
        Some(Cmd::Storage { cmd }) => storage::run(cmd),
        Some(Cmd::Config { cmd }) => config::run(cmd),
        Some(Cmd::Session { cmd }) => session::run(cmd),
        Some(Cmd::Customize) => customize::customize(),
        Some(Cmd::Bar { cmd }) => customize::bar(cmd),
        Some(Cmd::Layout { cmd }) => customize::layout(cmd),
        Some(Cmd::Shot) => customize::shot(),
        Some(Cmd::Detach) => script::detach(),
        Some(Cmd::Notify { title, body }) => script::notify(title, body),
        Some(Cmd::Prompt(args)) => prompt::run(args),
        Some(Cmd::Events {
            kinds,
            pane,
            json: _,
        }) => events::run(kinds, pane),
        Some(Cmd::Completions { shell }) => {
            completions::print(shell, &<Cli as clap::CommandFactory>::command())
        }
        Some(Cmd::Upgrade) => upgrade::run(),
        Some(Cmd::Update { fleet: false, .. }) => update::run(),
        Some(Cmd::Update { fleet: true, from }) => update::fleet::run(from.as_deref()),
        Some(Cmd::Request { cmd }) => requests::run(cmd),
        Some(Cmd::Turn { cmd }) => turn::run(cmd),
        Some(Cmd::Schedule { cmd }) => schedule::run(cmd),
        Some(Cmd::Briefing { since, json }) => briefing::run(since, json),
        Some(Cmd::Doctor { json, fix, dry_run }) => doctor::doctor(json, fix, dry_run),
        Some(Cmd::Triage(args)) => triage::run(args),
        Some(Cmd::Connect(args)) => connect::connect(args),
        Some(Cmd::Disconnect(args)) => connect::disconnect(args),
        Some(Cmd::Skill { cmd }) => skill::run(cmd),
        Some(Cmd::Setup { cmd }) => setup::run(cmd),
        Some(Cmd::Attach { view: Some(id) }) => views::run(views::Start::View(id)),
        Some(Cmd::Attach { view: None }) | None => {
            views::run(match (cli.resume, cli.remote, cli.local) {
                (Some(id), _, _) => views::Start::View(id),
                (None, Some(host), _) => views::Start::Remote(host),
                (None, None, true) => views::Start::Local,
                (None, None, false) => views::Start::Plain,
            })
        }
    }
}

/// Where clients reach the daemon under `paths`, and how they start it.
fn endpoint(paths: &termada_core::Paths) -> anyhow::Result<termada_tui::Endpoint> {
    Ok(termada_tui::Endpoint {
        sock: paths.daemon_sock(),
        bin: std::env::current_exe()?,
        log: paths.logs.join("daemon.log"),
        active_client: paths.runtime.join("active-client"),
        last_machine: paths.state.join("last-machine"),
        data: paths.data.clone(),
        state: paths.state.clone(),
    })
}

/// How to reach `host`, or this machine's daemon when `None`.
fn target_for(paths: &termada_core::Paths, host: Option<String>) -> termada_tui::Target {
    match host {
        None => termada_tui::Target::Local,
        // A paired machine is reached over Termada Link.
        Some(host) if let Some(machine) = machine::target(paths, &host) => {
            termada_tui::Target::Link(machine)
        }
        Some(host) => {
            // This device's config says how to reach the machine.
            let program = termada_config::current()
                .ok()
                .and_then(|loaded| loaded.config.machines.get(&host).cloned())
                .and_then(|machine| machine.termada);
            termada_tui::Target::Remote(termada_tui::Remote {
                host,
                program,
                options: Vec::new(),
            })
        }
    }
}

/// The machines shown beside `target`: on this machine, every machine
/// paired from here.
fn others(
    paths: &termada_core::Paths,
    target: &termada_tui::Target,
) -> anyhow::Result<Vec<termada_tui::Target>> {
    Ok(match target {
        termada_tui::Target::Local => machine::targets(paths)?
            .into_iter()
            .map(termada_tui::Target::Link)
            .collect(),
        _ => Vec::new(),
    })
}

/// `termada api …` and `termada plugin …`: the API's own command line.
/// `None` for every other command.
fn run_api_command() -> Option<anyhow::Result<i32>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !matches!(args.first().map(String::as_str), Some("api" | "plugin")) {
        return None;
    }
    termada_keeper::end_on_closed_output();
    let paths = match termada_core::Paths::resolve() {
        Ok(paths) => paths,
        Err(e) => return Some(Err(e.into())),
    };
    let sub = args.get(1).map(String::as_str);
    // `log` reads as text for people; `--json` prints the API's JSON answer.
    let text_log = matches!(sub, Some("log" | "logs")) && !args.iter().any(|a| a == "--json");
    if args[0] == "plugin" && (sub.is_some_and(|c| plugins::cli::LOCAL.contains(&c)) || text_log) {
        return Some(plugins::cli::run(&paths, &args[1..]));
    }
    let log = args[0] == "plugin" && matches!(sub, Some("log" | "logs"));
    let args: Vec<String> = args
        .iter()
        .filter(|a| !(log && *a == "--json"))
        .cloned()
        .collect();
    // Other commands start the daemon when it is not running; these do too,
    // unless they only print help or the schema, or a plugin's variable
    // points them at a daemon already running.
    let offline = args
        .iter()
        .any(|a| matches!(a.as_str(), "-h" | "--help" | "help"))
        || matches!(
            args.get(1).map(String::as_str),
            Some("schema" | "list" | "describe")
        );
    let named = std::env::var_os("TERMADA_API_SOCKET").is_some();
    if !offline
        && !named
        && let Err(e) = client::Client::connect(&paths)
    {
        tracing::debug!(error = %e, "daemon not started for an API command");
    }
    let host = termada_api::cli::Host {
        program: "termada",
        socket: paths.api_sock(),
        plugin_config_root: termada_config::plugins_config_dir().unwrap_or_default(),
    };
    termada_api::cli::run(host, &args).map(|ran| ran.map_err(Into::into))
}

fn run_daemon() -> anyhow::Result<()> {
    // A daemon started by a client must outlive that client's terminal. This
    // fails harmlessly when run in the foreground as a group leader.
    let _ = termada_keeper::new_session();
    let level = match std::env::var("TERMADA_LOG").as_deref() {
        Ok("debug") => tracing::Level::DEBUG,
        Ok("trace") => tracing::Level::TRACE,
        Ok("warn") => tracing::Level::WARN,
        _ => tracing::Level::INFO,
    };
    tracing_subscriber::fmt()
        .with_max_level(level)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();
    #[cfg(target_os = "linux")]
    match termada_keeper::stay_in_memory() {
        Ok(true) => tracing::info!("the daemon stays out of swap"),
        Ok(false) => tracing::info!("the daemon may be swapped out: lingering is off"),
        Err(e) => tracing::info!(error = %e, "the daemon may be swapped out"),
    }
    let paths = termada_core::Paths::resolve()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("termada-daemon")
        .build()?;
    let api_paths = paths.clone();
    let ran = runtime.block_on(termada_core::run_daemon(paths, move |listener| {
        plugins::hooks::start(api_paths.clone());
        mcp::start_clock(api_paths.clone());
        api::serve(api_paths, listener);
    }));
    // Work still on a blocking thread must not hold the exit: an upgrade
    // waits for this process to end.
    runtime.shutdown_timeout(std::time::Duration::from_secs(2));
    ran?;
    Ok(())
}
