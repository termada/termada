//! The Plugins page's keys. Turning a plugin on or off is a command; what
//! fetches, asks or prints (install, update, remove, the log) runs
//! `termada plugin` on the machine in a pane floating over the tab, so it
//! shows what a plugin will run and asks first, as on the command line.

use termada_proto::{Command, KeyCode, KeyInput, KeyKind, PaneId};

use super::{After, Effect, custom::temporary_split};
use crate::plugins_page::{self, Act};
use crate::view::{Browse, ClientView, Confirmed, Overlay, PluginsAt, PluginsPage, Prompt};

/// Opens the page on the plugin list.
pub(super) fn open(view: &mut ClientView) {
    view.overlay = Some(Overlay::Plugins(Box::new(PluginsPage {
        at: PluginsAt::List,
        cursor: 0,
        browse: Browse::NotAsked,
    })));
}

/// A key on the page: arrows move, `Enter` chooses, `Esc` goes back to
/// the list and from there closes.
pub(super) fn key(view: &mut ClientView, mut page: PluginsPage, key: &KeyInput) -> Vec<Effect> {
    if key.kind == KeyKind::Release {
        view.overlay = Some(Overlay::Plugins(Box::new(page)));
        return Vec::new();
    }
    let rows = plugins_page::rows(view, &page);
    match key.code {
        KeyCode::Esc => {
            match &page.at {
                PluginsAt::List => {
                    view.overlay = None;
                    return Vec::new();
                }
                PluginsAt::Plugin(id) => {
                    // Back on the plugin's own row, under Browse's.
                    page.cursor = view
                        .model
                        .plugins
                        .keys()
                        .position(|k| k == id)
                        .map_or(0, |i| i + 1);
                }
                PluginsAt::Browse => page.cursor = 0,
            }
            page.at = PluginsAt::List;
        }
        KeyCode::Up | KeyCode::Char('k') => page.cursor = page.cursor.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => {
            page.cursor = (page.cursor + 1).min(rows.len().saturating_sub(1));
        }
        KeyCode::Enter => {
            if let Some(row) = rows.into_iter().nth(page.cursor) {
                return choose(view, page, row.act);
            }
        }
        _ => {}
    }
    view.overlay = Some(Overlay::Plugins(Box::new(page)));
    Vec::new()
}

/// Does what row `act` says.
fn choose(view: &mut ClientView, mut page: PluginsPage, act: Act) -> Vec<Effect> {
    let stay = |view: &mut ClientView, page: PluginsPage| {
        view.overlay = Some(Overlay::Plugins(Box::new(page)));
    };
    match act {
        Act::Browse => {
            page.at = PluginsAt::Browse;
            page.cursor = 0;
            // A failed search is asked again; a found one is kept.
            let ask = matches!(page.browse, Browse::NotAsked | Browse::Failed(_));
            if ask {
                page.browse = Browse::Asking;
            }
            stay(view, page);
            return if ask {
                vec![Effect::BrowsePlugins]
            } else {
                Vec::new()
            };
        }
        Act::Open(id) => {
            page.at = PluginsAt::Plugin(id);
            page.cursor = 0;
            stay(view, page);
        }
        Act::Turn(id, enabled) => {
            stay(view, page);
            return vec![Effect::Command(
                Command::PluginEnable { id, enabled },
                After::Nothing,
            )];
        }
        Act::Remove(id) => {
            let Some(pane) = origin(view) else {
                return Vec::new();
            };
            let name = view
                .model
                .plugins
                .get(&id)
                .map_or_else(|| id.clone(), |p| p.name.clone());
            view.overlay = None;
            view.prompt = Some(Prompt::Confirm {
                question: format!("remove plugin {name}? Its config stays."),
                on_yes: Confirmed::RemovePlugin { id, pane },
            });
        }
        Act::Update(id) => return run(view, &["update", &id]),
        Act::Log(id) => return run(view, &["log", "--plugin", &id]),
        Act::Install(repo) => return run(view, &["install", &repo]),
        Act::Config(id) => {
            let Some(pane) = origin(view) else {
                return Vec::new();
            };
            view.overlay = None;
            // A shell in the folder, made if missing, closed when it ends.
            let script = "d=$(\"$TERMADA_BIN_PATH\" plugin config-dir \"$0\") && mkdir -p \"$d\" && cd \"$d\" && exec \"${SHELL:-sh}\"";
            return vec![temporary_split(
                pane,
                vec!["sh".into(), "-c".into(), script.into(), id],
                After::Reveal,
            )];
        }
    }
    Vec::new()
}

/// The pane the page's panes open beside: the focused one.
fn origin(view: &mut ClientView) -> Option<PaneId> {
    let pane = view.focused();
    if pane.is_none() {
        view.message = Some("open a pane first; the plugin's pane opens beside it".into());
    }
    pane
}

/// Runs `termada plugin <args>` in a pane floating over the tab, closing
/// the page; the pane stays until Enter so what it printed can be read.
fn run(view: &mut ClientView, args: &[&str]) -> Vec<Effect> {
    let Some(pane) = origin(view) else {
        return Vec::new();
    };
    view.overlay = None;
    vec![plugin_pane(pane, args)]
}

/// A pane beside `pane` running `termada plugin <args>` on the machine,
/// floating over the tab, that waits for Enter once it ends.
pub(super) fn plugin_pane(pane: PaneId, args: &[&str]) -> Effect {
    let script =
        "\"$TERMADA_BIN_PATH\" plugin \"$@\"; printf '\\n%s' 'Press Enter to close.'; read _";
    let argv = ["sh", "-c", script, "termada-plugin"]
        .into_iter()
        .chain(args.iter().copied())
        .map(str::to_owned)
        .collect();
    // Wide and tall, so a preview of what a plugin runs reads unwrapped.
    let most = Some(termada_proto::PopupSize::Percent(90));
    temporary_split(pane, argv, After::RevealFloating(most, most))
}

/// Keeps what Browse found, if the page is still open.
pub fn browsed(
    view: &mut ClientView,
    found: Result<Vec<termada_proto::plugin::PluginListing>, String>,
) {
    if let Some(Overlay::Plugins(page)) = &mut view.overlay {
        page.browse = match found {
            Ok(found) => Browse::Found(found),
            Err(why) => Browse::Failed(why),
        };
    }
}
