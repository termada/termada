//! Custom key commands (`[[keys.command]]`), project actions
//! (`[[projects."…".actions]]`), and editing a pane's history.

use std::path::{Path, PathBuf};

use termada_config::{CommandKind, ProjectAction};
use termada_proto::{Command, PaneId, SplitDirection, WorkspaceId};

use super::{After, Effect, SpawnSpec, focused_cwd};
use crate::view::ClientView;

/// One command to run for the focused pane.
struct Run {
    /// The shell command line.
    command: String,
    /// Where it runs.
    kind: CommandKind,
    /// What the status line calls it if it fails.
    label: String,
    /// Variables it gets beyond the origin's IDs.
    env: Vec<(String, String)>,
    /// Where it starts: the focused pane's folder when none.
    cwd: Option<PathBuf>,
}

/// Runs custom command `index` for the focused pane.
pub(super) fn run_command(view: &mut ClientView, index: u16) -> Vec<Effect> {
    let Some(entry) = view.config.config.keys.command.get(usize::from(index)) else {
        return Vec::new();
    };
    let run = Run {
        command: entry.command.clone(),
        kind: entry.kind,
        label: entry
            .description
            .clone()
            .unwrap_or_else(|| entry.command.clone()),
        env: Vec::new(),
        cwd: None,
    };
    run_for_focused(view, run)
}

/// The actions of project `workspace`, from `[projects]` by its main
/// checkout's folder, with that folder; none for a project on another
/// machine, which this machine's config does not describe.
pub(crate) fn project_actions(
    view: &ClientView,
    workspace: WorkspaceId,
) -> (PathBuf, &[ProjectAction]) {
    let main = crate::projects::is_here(view, workspace)
        .then(|| view.model.git.get(&workspace)?.main.clone())
        .flatten();
    let actions = main
        .as_deref()
        .and_then(|m| view.config.config.project(m))
        .map_or(&[][..], |p| p.actions.as_slice());
    (main.unwrap_or_default(), actions)
}

/// Runs the shown project's action `index` in the project's folder, with
/// `TERMADA_ROOT_PATH` set to its main checkout and `TERMADA_PORT` to the
/// first of its folder's ten ports.
pub(super) fn run_project_action(view: &mut ClientView, index: u16) -> Vec<Effect> {
    let Some(workspace) = view.workspace else {
        return Vec::new();
    };
    let Some(cwd) = view.model.workspaces.get(&workspace).map(|w| w.cwd.clone()) else {
        return Vec::new();
    };
    let (main, actions) = project_actions(view, workspace);
    let Some(action) = actions.get(usize::from(index)) else {
        return Vec::new();
    };
    let run = Run {
        command: action.command.clone(),
        kind: action.kind,
        label: action.name.clone(),
        env: vec![
            ("TERMADA_ROOT_PATH".to_owned(), main.display().to_string()),
            (
                "TERMADA_PORT".to_owned(),
                termada_review::git::port_block(Path::new(&cwd)).to_string(),
            ),
        ],
        cwd: Some(cwd),
    };
    run_for_focused(view, run)
}

/// Runs `run` for the focused pane: detached for `shell`, in a temporary
/// pane beside it for `pane`, or in a temporary pane floating over the
/// tab for `popup`.
fn run_for_focused(view: &mut ClientView, run: Run) -> Vec<Effect> {
    let (Some(origin), Some(workspace)) = (view.focused(), view.workspace) else {
        return Vec::new();
    };
    let env: Vec<(String, String)> = [
        ("TERMADA_PANE_ID".to_owned(), origin.to_string()),
        ("TERMADA_WORKSPACE_ID".to_owned(), workspace.to_string()),
    ]
    .into_iter()
    .chain(run.env)
    .collect();
    let shell = [view.shell.clone(), "-c".into(), run.command.clone()];
    let after = match run.kind {
        CommandKind::Shell => {
            return vec![Effect::Spawn(SpawnSpec {
                command: run.command,
                env,
                cwd: run.cwd.unwrap_or_else(|| focused_cwd(view)),
                label: run.label,
            })];
        }
        CommandKind::Pane => After::Reveal,
        CommandKind::Popup { width, height } => After::RevealFloating(width, height),
        CommandKind::PluginAction => {
            return match crate::plugin_actions::named(view, &run.command) {
                Ok(index) => super::dispatch_plugin_action(view, index),
                Err(why) => {
                    view.message = Some(why);
                    Vec::new()
                }
            };
        }
    };
    // `env` sets the origin's IDs over the new pane's own.
    let argv = std::iter::once("env".to_owned())
        .chain(env.into_iter().map(|(k, v)| format!("{k}={v}")))
        .chain(shell)
        .collect();
    vec![split_in(origin, run.cwd, argv, after)]
}

/// A temporary pane beside `pane` running `argv`.
pub fn temporary_split(pane: PaneId, argv: Vec<String>, after: After) -> Effect {
    split_in(pane, None, argv, after)
}

/// A temporary pane beside `pane` running `argv` in `cwd`, else in the
/// folder a new pane there gets.
fn split_in(pane: PaneId, cwd: Option<PathBuf>, argv: Vec<String>, after: After) -> Effect {
    Effect::Command(
        Command::PaneSplit {
            pane,
            direction: SplitDirection::SideBySide,
            cwd,
            argv,
            temporary: true,
        },
        after,
    )
}

/// `editor`, or else the pane's own `$VISUAL`, `$EDITOR`, or `vi`, on
/// `file`, at `line` when given, in a temporary pane beside `pane`.
pub fn edit_file(
    pane: PaneId,
    editor: Option<String>,
    file: PathBuf,
    line: Option<u32>,
    after: After,
) -> Effect {
    // No editor named here (a client on another machine names none): the
    // pane's own environment chooses.
    let editor = editor.unwrap_or_else(|| "${VISUAL:-${EDITOR:-vi}}".into());
    let at = line.map(|l| format!(" +{l}")).unwrap_or_default();
    // Through the shell, so an editor set with flags (`code -w`) works.
    let argv = vec![
        "sh".into(),
        "-c".into(),
        format!("{editor}{at} \"$0\""),
        file.display().to_string(),
    ];
    temporary_split(pane, argv, after)
}
