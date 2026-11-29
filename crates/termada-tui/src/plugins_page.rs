//! What the Plugins page lists: the focused machine's plugins under a row
//! that opens Browse, one plugin's details and what can be done with it,
//! and the plugins on GitHub. Drawing and the keys share it. Pure.

use termada_proto::plugin::{Plugin, PluginSourceKind};

use crate::view::{Browse, ClientView, PluginsAt, PluginsPage};

/// What choosing a row does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    /// Show the plugins on GitHub.
    Browse,
    /// Show plugin `id`.
    Open(String),
    /// Turn plugin `id` on or off.
    Turn(String, bool),
    /// Update plugin `id` from where it was installed.
    Update(String),
    /// Show plugin `id`'s log.
    Log(String),
    /// Open a shell in plugin `id`'s config folder.
    Config(String),
    /// Uninstall plugin `id`, after a question.
    Remove(String),
    /// Install the plugin in GitHub repository `owner/repo`.
    Install(String),
}

/// One row: what it says, a note on the right, and what choosing it does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// What it says.
    pub label: String,
    /// Shown dim on the right.
    pub hint: String,
    /// What choosing it does.
    pub act: Act,
}

/// How a line above the rows is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Plain text.
    Plain,
    /// A note.
    Dim,
    /// Something that failed.
    Error,
}

/// The machine the page is about: the focused workspace's, else this
/// window's own.
pub fn machine(view: &ClientView) -> String {
    view.workspace
        .and_then(|w| view.machine_of.get(&w).cloned())
        .unwrap_or_else(|| view.host.clone())
}

/// The page's title.
pub fn title(view: &ClientView, page: &PluginsPage) -> String {
    match &page.at {
        PluginsAt::List => format!("Plugins on {}", machine(view)),
        PluginsAt::Plugin(id) => view
            .model
            .plugins
            .get(id)
            .map_or_else(|| id.clone(), |p| p.name.clone()),
        PluginsAt::Browse => "Plugins on GitHub".to_owned(),
    }
}

/// The rows of the page shown.
pub fn rows(view: &ClientView, page: &PluginsPage) -> Vec<Row> {
    match &page.at {
        PluginsAt::List => std::iter::once(Row {
            label: "Browse plugins on GitHub".to_owned(),
            hint: String::new(),
            act: Act::Browse,
        })
        .chain(view.model.plugins.values().map(|p| {
            Row {
                label: format!("{} {}", p.name, p.version),
                hint: [
                    (!p.enabled).then_some("off"),
                    view.model
                        .plugin_failures
                        .contains_key(&p.plugin_id)
                        .then_some("failed"),
                    Some(if p.source.kind == PluginSourceKind::Local {
                        "linked"
                    } else {
                        "installed"
                    }),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · "),
                act: Act::Open(p.plugin_id.clone()),
            }
        }))
        .collect(),
        PluginsAt::Plugin(id) => view
            .model
            .plugins
            .get(id)
            .map(plugin_rows)
            .unwrap_or_default(),
        PluginsAt::Browse => match &page.browse {
            Browse::Found(found) => found
                .iter()
                .map(|l| Row {
                    label: l.repo.clone(),
                    hint: [
                        installed(view, &l.repo).then(|| "installed".to_owned()),
                        Some(format!("★{}", l.stars)),
                    ]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" · "),
                    act: Act::Install(l.repo.clone()),
                })
                .collect(),
            Browse::NotAsked | Browse::Asking | Browse::Failed(_) => Vec::new(),
        },
    }
}

/// What can be done with plugin `p`: an update only for one installed from
/// a repository; one linked from a folder is edited there.
fn plugin_rows(p: &Plugin) -> Vec<Row> {
    let id = &p.plugin_id;
    let row = |label: &str, act: Act| Row {
        label: label.to_owned(),
        hint: String::new(),
        act,
    };
    let mut rows = vec![if p.enabled {
        row("Turn off", Act::Turn(id.clone(), false))
    } else {
        row("Turn on", Act::Turn(id.clone(), true))
    }];
    if p.source.kind != PluginSourceKind::Local {
        rows.push(row("Update", Act::Update(id.clone())));
    }
    rows.extend([
        row("Read its log", Act::Log(id.clone())),
        row("Open its config folder", Act::Config(id.clone())),
        row("Remove", Act::Remove(id.clone())),
    ]);
    rows
}

/// True when a plugin from GitHub repository `repo` is installed.
fn installed(view: &ClientView, repo: &str) -> bool {
    view.model.plugins.values().any(|p| {
        matches!((&p.source.owner, &p.source.repo), (Some(o), Some(r))
            if format!("{o}/{r}").eq_ignore_ascii_case(repo))
    })
}

/// The lines above the rows.
pub fn header(view: &ClientView, page: &PluginsPage) -> Vec<(String, Tone)> {
    match &page.at {
        PluginsAt::List if view.model.plugins.is_empty() => {
            vec![("No plugins yet.".to_owned(), Tone::Dim)]
        }
        PluginsAt::List => Vec::new(),
        PluginsAt::Plugin(id) => match view.model.plugins.get(id) {
            Some(p) => details(view, p),
            None => vec![("It was removed.".to_owned(), Tone::Dim)],
        },
        PluginsAt::Browse => match &page.browse {
            Browse::NotAsked | Browse::Asking => {
                vec![(
                    format!("Searching GitHub from {}…", machine(view)),
                    Tone::Dim,
                )]
            }
            Browse::Found(found) if found.is_empty() => {
                vec![("GitHub lists none.".to_owned(), Tone::Dim)]
            }
            Browse::Found(_) => vec![(
                "Enter shows what one runs and asks before installing it.".to_owned(),
                Tone::Dim,
            )],
            Browse::Failed(why) => vec![(why.clone(), Tone::Error)],
        },
    }
}

/// Plugin `p`'s version, source, machine, state, warnings and last
/// failure.
fn details(view: &ClientView, p: &Plugin) -> Vec<(String, Tone)> {
    let source = match (&p.source.owner, &p.source.repo, &p.source.url) {
        (Some(o), Some(r), _) => format!("from GitHub {o}/{r}"),
        (_, _, Some(url)) => format!("from {url}"),
        _ => format!("linked from {}", p.plugin_root),
    };
    let mut lines = vec![
        (format!("version {} {source}", p.version), Tone::Plain),
        (
            format!(
                "{} on {}",
                if p.enabled { "Runs" } else { "Turned off" },
                machine(view)
            ),
            Tone::Plain,
        ),
    ];
    if let Some(d) = &p.description {
        lines.push((d.clone(), Tone::Dim));
    }
    lines.extend(p.warnings.iter().map(|w| (w.clone(), Tone::Dim)));
    if let Some(f) = view.model.plugin_failures.get(&p.plugin_id) {
        let when = crate::navigator::ago(view.now_ms, f.at_ms);
        lines.push((format!("{} failed {when}: {}", f.what, f.why), Tone::Error));
    }
    lines
}

/// The description of the GitHub listing at `cursor`, on Browse.
pub fn description(page: &PluginsPage) -> Option<&str> {
    match (&page.at, &page.browse) {
        (PluginsAt::Browse, Browse::Found(found)) => found.get(page.cursor)?.description.as_deref(),
        _ => None,
    }
}
