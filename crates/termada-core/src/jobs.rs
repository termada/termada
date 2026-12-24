//! Machine work clients ask for (`ClientMsg::Run`): git worktrees, clones,
//! files a pane names, the config file, and custom shell commands. It runs
//! here because the client may be on another machine without these files.

use std::path::{Path, PathBuf};

use termada_proto::{Command, CommandId, Job, JobDone};

use crate::hub::Hub;

/// What an agent that takes a chat over is told when the user picked it from
/// a menu, with no words of their own.
const HANDOFF_BRIEF: &str = "The user handed this chat to you. Once you have taken it over, \
    carry on with what they last asked for. If that is finished, say where things stand and wait.";

/// Makes a worktree of the repository `dir` is in, as
/// [`termada_review::git::create`] does, in `[worktrees] directory` with the files
/// `[worktrees] copy` names, then runs the project's setup there when
/// `[projects]` gives it one. Blocks for as long as the setup runs.
pub fn make_worktree(
    config: &termada_config::Config,
    dir: &Path,
    branch: Option<&str>,
    base: Option<&str>,
    path: Option<&Path>,
) -> Result<termada_review::git::Created, String> {
    let folder = config
        .worktrees
        .folder()
        .ok_or_else(|| "HOME is not set, so [worktrees] directory cannot be found".to_owned())?;
    let copy = &config.worktrees.copy;
    let made = termada_review::git::create(dir, &folder, branch, base, path, copy)
        .map_err(|e| e.to_string())?;
    if let Some(setup) = config.project(&made.main).and_then(|p| p.setup.as_deref()) {
        termada_review::git::set_up(&made, setup).map_err(|e| e.to_string())?;
    }
    Ok(made)
}

/// Does `job` and says what came of it. Slow work runs on a blocking
/// thread; the caller runs this on its own task.
pub async fn run(hub: Hub, job: Job) -> Result<JobDone, String> {
    match job {
        Job::WorktreeNew { workspace, branch } => {
            let cwd = workspace_cwd(&hub, workspace).await?;
            let config = crate::panes::settings();
            crate::blocking(move || {
                let made = make_worktree(&config, &cwd, branch.as_deref(), None, None)?;
                Ok(JobDone::Open {
                    label: Some(termada_review::git::branch_slug(&made.branch)),
                    path: made.path,
                    copied: made.copied,
                })
            })
            .await
        }
        Job::WorktreeRemove { workspace, force } => {
            let cwd = workspace_cwd(&hub, workspace).await?;
            let removal =
                crate::blocking(
                    move || match termada_review::git::check_removable(&cwd, force) {
                        Err(termada_review::git::GitError::Dirty(path)) => Err(format!(
                            "{} has changes; remove with --force from the CLI \
                     (termada worktree remove {workspace} --force)",
                            path.display()
                        )),
                        other => other.map_err(|e| e.to_string()),
                    },
                )
                .await?;
            hub.core
                .execute(CommandId::new(), Command::WorkspaceClose { id: workspace })
                .await
                .map_err(|e| e.to_string())?;
            crate::blocking(move || {
                termada_review::git::remove(&removal.main, &removal.top, force)
                    .map(|()| JobDone::Notice(format!("removed {}", removal.top.display())))
                    .map_err(|e| e.to_string())
            })
            .await
        }
        Job::Clone { url, dest } => {
            crate::blocking(move || {
                // A copy of the same repository already there opens as it is.
                let same = dest.join(".git").exists()
                    && termada_review::git::remote_url(&dest).is_some_and(|there| {
                        termada_review::git::remote_key(&there)
                            == termada_review::git::remote_key(&url)
                    });
                if same {
                    return Ok(JobDone::Open {
                        path: dest,
                        label: None,
                        copied: 0,
                    });
                }
                match termada_review::git::clone(&url, &dest) {
                    Ok(()) => Ok(JobDone::Open {
                        path: dest,
                        label: None,
                        copied: 0,
                    }),
                    // Git's own line says why; the subcommand adds nothing.
                    Err(termada_review::git::GitError::Git { message, .. }) => {
                        Err(format!("cannot clone {url}: {message}"))
                    }
                    Err(e) => Err(format!("cannot clone {url}: {e}")),
                }
            })
            .await
        }
        Job::SaveText { pane, text } => {
            let file = hub
                .paths
                .state
                .join("scrollback")
                .join(format!("{pane}.txt"));
            crate::blocking(move || {
                crate::pane_actor::write_private(&file, &text)
                    .map(|()| JobDone::File(file.clone()))
                    .map_err(|e| format!("cannot save {}: {e}", file.display()))
            })
            .await
        }
        Job::ResolveFile { pane, path } => {
            let model = hub.store.model().await.map_err(|e| e.to_string())?;
            let cwd = model
                .panes
                .get(&pane)
                .map(|p| p.cwd.clone())
                .ok_or_else(|| format!("no pane {pane}"))?;
            let file = resolve(&path, &cwd, std::env::var_os("HOME").map(PathBuf::from));
            if file.is_file() {
                Ok(JobDone::File(file))
            } else {
                Err(format!("no file {}", file.display()))
            }
        }
        Job::ConfigFile => crate::blocking(config_file).await,
        Job::PluginAction(run) => {
            let socket = hub.paths.api_sock();
            crate::blocking(move || plugin_action(&socket, &run)).await
        }
        Job::Rules { check } => {
            if check {
                hub.catalog.check().await?;
            }
            Ok(JobDone::Rules(hub.catalog.report()))
        }
        Job::Invite { view } => hub.link.invite(view).await,
        Job::Tools { latest } => crate::tools::status(&hub.installs, latest).await,
        Job::PluginListings => crate::blocking(crate::plugin_listings::find).await,
        Job::ToolInstall { agent } => crate::tools::install(&hub.installs, agent).await,
        Job::ToolUpdate { agents } => crate::tools::update(hub, agents).await,
        Job::UpdateCheck => {
            let binary = hub.binary.clone();
            let released = hub.releases.newer();
            crate::blocking(move || Ok(binary.check(released))).await
        }
        Job::Status { items, env, cwd } => {
            Ok(JobDone::Status(hub.statuses.values(&items, &env, cwd)))
        }
        Job::InstallPart(part) => {
            let binary = hub.binary.clone();
            crate::blocking(move || binary.receive(part)).await
        }
        Job::ReadBuild { offset } => {
            let binary = hub.binary.clone();
            crate::blocking(move || binary.read_piece(offset)).await
        }
        Job::PrMerge {
            pane,
            url,
            method,
            auto,
            expected_head_oid,
        } => {
            let cwd = pane_cwd(&hub, pane).await;
            let url_action = url.clone();
            let notice = crate::blocking(move || {
                crate::pull_request::merge_pull_request(
                    &cwd,
                    &url_action,
                    method,
                    auto,
                    expected_head_oid.as_deref(),
                    std::ffi::OsStr::new("gh"),
                    std::time::Duration::from_secs(30),
                )
            })
            .await?;
            refresh_tracked_pr(&hub, pane, url).await;
            Ok(JobDone::Notice(notice))
        }
        Job::PrAction { pane, url, action } => {
            let cwd = pane_cwd(&hub, pane).await;
            let url_action = url.clone();
            let notice = crate::blocking(move || {
                crate::pull_request::run_pr_action(
                    &cwd,
                    &url_action,
                    action,
                    std::ffi::OsStr::new("gh"),
                    std::time::Duration::from_secs(30),
                )
            })
            .await?;
            refresh_tracked_pr(&hub, pane, url).await;
            Ok(JobDone::Notice(notice))
        }
        Job::PrRerun { pane, target } => {
            let url = target.url.clone();
            let notice =
                crate::blocking(move || crate::pull_request::checks::rerun(&target)).await?;
            refresh_tracked_pr(&hub, pane, url).await;
            Ok(JobDone::Notice(notice))
        }
        Job::Update => {
            let binary = hub.binary.clone();
            let log = hub.paths.logs.join("daemon.log");
            crate::blocking(move || binary.update(&log)).await
        }
        Job::Unconnected => {
            let (data, binary) = (hub.paths.data.clone(), hub.binary.clone());
            crate::blocking(move || {
                crate::connect_offer::offers(&data, binary.path()).map(JobDone::Unconnected)
            })
            .await
        }
        Job::Connect { agents } => {
            let binary = hub.binary.clone();
            crate::blocking(move || crate::connect_offer::connect(binary.path(), &agents)).await
        }
        Job::Triage { pane } => {
            let binary = hub.binary.clone();
            crate::blocking(move || {
                let said = crate::run_cli(binary.path(), "triage", &[pane.to_string()], Vec::new())
                    .map_err(|why| format!("triage did not start: {why}"))?;
                let started = said
                    .lines()
                    .find(|l| l.starts_with("Started"))
                    .or_else(|| said.lines().find(|l| l.starts_with("Could not")))
                    .unwrap_or("Wrote the triage facts; `termada triage` says more");
                Ok(JobDone::Notice(started.to_owned()))
            })
            .await
        }
        Job::Handoff { pane, agent } => {
            let model = hub.store.model().await.map_err(|e| e.to_string())?;
            let pid = hub.panes.get(pane).and_then(|handle| handle.agent_pid());
            let binary = hub.binary.clone();
            crate::blocking(move || {
                // The agent's own environment says where it keeps its chats.
                let read = pid.and_then(termada_agents::environ);
                let env = crate::restart::agent_env(read, model.session_in(pane));
                let args = [
                    "handoff".to_owned(),
                    agent,
                    format!("--brief={HANDOFF_BRIEF}"),
                    format!("--pane={pane}"),
                ];
                crate::run_cli(binary.path(), "agent", &args, env.unwrap_or_default())
            })
            .await?;
            let model = hub.store.model().await.map_err(|e| e.to_string())?;
            model
                .session_in(pane)
                .and_then(|source| model.handoff_from(source))
                .and_then(|offer| model.sessions.get(&offer.to))
                .map(|receiver| JobDone::Handed(receiver.pane))
                .ok_or_else(|| "the chat changed while it was handed off; try again".to_owned())
        }
        Job::NotNow { agents } => {
            let (data, binary) = (hub.paths.data.clone(), hub.binary.clone());
            crate::blocking(move || crate::connect_offer::not_now(&data, binary.path(), &agents))
                .await
        }
        Job::PutAttachment { pane, name, bytes } => {
            let model = hub.store.model().await.map_err(|e| e.to_string())?;
            let session = model
                .panes
                .get(&pane)
                .map(|p| p.session)
                .ok_or_else(|| format!("no pane {pane}"))?;
            let data = hub.paths.data.clone();
            crate::blocking(move || {
                crate::attachments::put(&data, session, &name, &bytes).map(JobDone::File)
            })
            .await
        }
        Job::Folders { dir } => {
            let at = absolute(&dir)?;
            crate::blocking(move || Ok(folders(dir, &at))).await
        }
        Job::MakeFolder { path } => {
            let at = absolute(&path)?;
            crate::blocking(move || {
                std::fs::create_dir_all(&at)
                    .map(|()| JobDone::Open {
                        path: at.clone(),
                        label: None,
                        copied: 0,
                    })
                    .map_err(|e| format!("cannot make {}: {e}", at.display()))
            })
            .await
        }
        Job::NewProject { path } => {
            let at = absolute(&path)?;
            crate::blocking(move || new_project(&at)).await
        }
        Job::Spawn { cwd, command, env } => {
            let shell = std::env::var("SHELL")
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "/bin/sh".into());
            crate::blocking(move || {
                let status = termada_support::process::shell_command(&shell, "-c", &command)
                    .envs(env)
                    .current_dir(&cwd)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
                match status {
                    Ok(s) if s.success() => Ok(JobDone::Ran),
                    Ok(s) => Err(match s.code() {
                        Some(code) => format!("exited with code {code}"),
                        None => "ended by a signal".into(),
                    }),
                    Err(e) => Err(format!("did not start: {e}")),
                }
            })
            .await
        }
    }
}

/// `path` as a pane printed it: `~` is `home`, a relative path is from `cwd`.
fn resolve(path: &Path, cwd: &Path, home: Option<PathBuf>) -> PathBuf {
    match (path.strip_prefix("~"), home) {
        (Ok(rest), Some(home)) => home.join(rest),
        _ => cwd.join(path),
    }
}

/// `path` from a client, which names it from another machine: `~` is this
/// machine's home; anything else must be absolute.
fn absolute(path: &Path) -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match (path.strip_prefix("~"), home) {
        (Ok(rest), Some(home)) => Ok(home.join(rest)),
        _ if path.is_absolute() => Ok(path.to_path_buf()),
        _ => Err(format!(
            "{} is not a full path: start it with / or ~",
            path.display()
        )),
    }
}

/// The folders in `at`, which a client named `dir`: hidden ones too, so a
/// client can offer them once a dot is typed.
fn folders(dir: PathBuf, at: &Path) -> JobDone {
    let entries = match std::fs::read_dir(at) {
        Ok(entries) => entries,
        Err(e) => {
            let missing = e.kind() == std::io::ErrorKind::NotFound || !at.is_dir();
            return JobDone::Folders {
                dir,
                names: Vec::new(),
                missing,
                repos: Vec::new(),
                unreadable: (!missing).then(|| e.to_string()),
            };
        }
    };
    let mut names: Vec<String> = entries
        .flatten()
        // `metadata` follows links, so a link to a folder counts.
        .filter(|e| std::fs::metadata(e.path()).is_ok_and(|m| m.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.truncate(termada_proto::FOLDERS_LIMIT);
    let repos = names.iter().filter_map(|name| repo(at, name)).collect();
    JobDone::Folders {
        dir,
        names,
        missing: false,
        repos,
        unreadable: None,
    }
}

/// Makes the new folder `at` with a git repository in it.
fn new_project(at: &Path) -> Result<JobDone, String> {
    if at.exists() {
        return Err(format!("{} is there already", at.display()));
    }
    std::fs::create_dir_all(at).map_err(|e| format!("cannot make {}: {e}", at.display()))?;
    let out = std::process::Command::new("git")
        .arg("init")
        .arg("--quiet")
        .arg(at)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("made {}, but git did not start: {e}", at.display()))?;
    if !out.status.success() {
        return Err(format!(
            "made {}, but git init failed: {}",
            at.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(JobDone::Open {
        path: at.to_path_buf(),
        label: None,
        copied: 0,
    })
}

/// Folder `name` in `at` as a git repository, read from its git files
/// rather than by running git, which would take too long for a listing.
fn repo(at: &Path, name: &str) -> Option<termada_proto::Repo> {
    let folder = at.join(name);
    let dot = folder.join(".git");
    let git_dir = if dot.is_dir() {
        dot
    } else {
        // A linked worktree's `.git` is a file naming its git folder.
        let text = std::fs::read_to_string(&dot).ok()?;
        folder.join(text.strip_prefix("gitdir:")?.trim())
    };
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let changed_ms = ["index", "HEAD"]
        .iter()
        .filter_map(|file| std::fs::metadata(git_dir.join(file)).ok()?.modified().ok())
        .max()
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|since| i64::try_from(since.as_millis()).ok());
    Some(termada_proto::Repo {
        name: name.to_owned(),
        branch: head
            .trim()
            .strip_prefix("ref: refs/heads/")
            .map(str::to_owned),
        changed_ms,
    })
}

/// This machine's config file, ready to edit; a missing file is created empty.
fn config_file() -> Result<JobDone, String> {
    let source = termada_config::source()
        .ok_or_else(|| "cannot find the config folder: set HOME or TERMADA_HOME".to_owned())?;
    let path = source.termada().to_path_buf();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    Ok(JobDone::File(path))
}

async fn pane_cwd(hub: &Hub, pane: termada_proto::PaneId) -> PathBuf {
    hub.store
        .model()
        .await
        .ok()
        .and_then(|m| m.panes.get(&pane).map(|p| p.cwd.clone()))
        .unwrap_or_else(std::env::temp_dir)
}

async fn refresh_tracked_pr(hub: &Hub, pane: termada_proto::PaneId, url: String) {
    if let Ok(pr) = crate::blocking(move || {
        crate::pull_request::refresh_by_url(
            &url,
            std::ffi::OsStr::new("gh"),
            std::time::Duration::from_secs(15),
        )
    })
    .await
    {
        let _ = hub
            .core
            .execute(CommandId::new(), Command::SessionReportPr { pane, pr })
            .await;
    }
}

async fn workspace_cwd(
    hub: &Hub,
    workspace: termada_proto::WorkspaceId,
) -> Result<PathBuf, String> {
    let model = hub.store.model().await.map_err(|e| e.to_string())?;
    model
        .workspaces
        .get(&workspace)
        .map(|w| w.cwd.clone())
        .ok_or_else(|| format!("no workspace {workspace}"))
}

/// Asks this daemon's API to run a plugin action, as a script would, so a
/// window's request takes the same path as every other: the API finds the
/// action, fills in the context, and runs it.
fn plugin_action(socket: &Path, run: &termada_proto::plugin::ActionRun) -> Result<JobDone, String> {
    use std::io::{BufRead, BufReader, Write};
    let request = serde_json::json!({
        "id": "window:plugin-action",
        "method": "plugin.action.invoke",
        "params": {
            "plugin_id": run.plugin,
            "action_id": run.action,
            "context": {
                "focused_pane_id": run.pane.map(|p| p.to_string()),
                "selected_text": run.selected_text,
                "clicked_url": run.clicked_url,
                "link_handler_id": run.link_handler,
                "invocation_source": run.source,
            },
        },
    });
    let unreachable = |e: std::io::Error| format!("plugins are not answering: {e}");
    let mut stream = termada_support::local::connect(socket).map_err(unreachable)?;
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .map_err(unreachable)?;
    writeln!(stream, "{request}").map_err(unreachable)?;
    let mut reply = String::new();
    BufReader::new(stream)
        .read_line(&mut reply)
        .map_err(unreachable)?;
    let reply: serde_json::Value = serde_json::from_str(&reply)
        .map_err(|e| format!("plugins answered with something else: {e}"))?;
    match reply.pointer("/error/message").and_then(|m| m.as_str()) {
        Some(message) => Err(message.to_owned()),
        None => Ok(JobDone::Ran),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn a_new_project_is_a_new_folder_with_a_git_repository() {
        let root = tempfile::tempdir().unwrap();
        let at = root.path().join("code/api");
        let made = new_project(&at).unwrap();
        assert!(matches!(made, JobDone::Open { ref path, .. } if *path == at));
        assert!(at.join(".git/HEAD").is_file());
        let again = new_project(&at).unwrap_err();
        assert!(again.contains("is there already"), "{again}");
    }

    #[test]
    fn a_listing_names_its_git_repositories_and_why_a_folder_cannot_be_read() {
        let root = tempfile::tempdir().unwrap();
        let at = root.path();
        std::fs::create_dir_all(at.join("api/.git")).unwrap();
        std::fs::write(at.join("api/.git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::create_dir_all(at.join("notes")).unwrap();
        let JobDone::Folders { names, repos, .. } = folders("~/code/".into(), at) else {
            panic!("not a listing");
        };
        assert_eq!(names, ["api", "notes"]);
        assert_eq!(repos.len(), 1);
        assert_eq!(
            (repos[0].name.as_str(), repos[0].branch.as_deref()),
            ("api", Some("main"))
        );
        assert!(repos[0].changed_ms.is_some());
        let gone = folders("~/gone/".into(), &at.join("gone"));
        assert!(matches!(
            gone,
            JobDone::Folders {
                missing: true,
                unreadable: None,
                ..
            }
        ));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let locked = at.join("locked");
            std::fs::create_dir(&locked).unwrap();
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
            let refused = std::fs::read_dir(&locked).is_err();
            let listed = folders("~/locked/".into(), &locked);
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
            if refused {
                assert!(
                    matches!(
                        &listed,
                        JobDone::Folders {
                            missing: false,
                            unreadable: Some(_),
                            ..
                        }
                    ),
                    "{listed:?}"
                );
            }
        }
    }
}
