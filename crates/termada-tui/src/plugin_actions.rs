//! Plugin actions in the window: which the palette, the pane menu, keys and
//! link clicks offer, and the request that runs one on the pane's machine.
//! Pure.

use termada_proto::PaneId;
use termada_proto::plugin::{ActionRun, Plugin, PluginActionContext, PluginManifestAction};

use crate::view::ClientView;

/// Where an action was chosen, as plugins read it in
/// `invocation_source`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The command palette.
    Palette,
    /// A pane's menu.
    PaneMenu,
    /// A `[[keys.command]]` binding.
    Key,
    /// A link click a handler took.
    Link,
    /// A click in a plugin's view.
    View,
}

impl Source {
    fn name(self) -> &'static str {
        match self {
            Self::Palette => "command_palette",
            Self::PaneMenu => "pane_menu",
            Self::Key => "keybinding",
            Self::Link => "link_click",
            Self::View => "plugin_view",
        }
    }
}

/// One action an enabled plugin offers.
#[derive(Debug, Clone, Copy)]
pub struct Offered<'m> {
    /// Its plugin.
    pub plugin: &'m Plugin,
    pub action: &'m PluginManifestAction,
}

impl Offered<'_> {
    /// Whether it is offered in `context`; an action that names no
    /// contexts is offered everywhere but for a selection.
    pub fn offered_in(&self, context: PluginActionContext) -> bool {
        if self.action.contexts.is_empty() {
            return context != PluginActionContext::Selection;
        }
        self.action.contexts.contains(&context)
    }
}

/// Every action of the focused machine's enabled plugins, by plugin id and
/// then action id; [`crate::action::Action::PluginAction`] numbers them.
pub fn offered(view: &ClientView) -> Vec<Offered<'_>> {
    view.model
        .plugins
        .values()
        .filter(|p| p.enabled)
        .flat_map(|plugin| {
            plugin
                .actions
                .iter()
                .map(move |action| Offered { plugin, action })
        })
        .collect()
}

/// The action a `[[keys.command]]` names: `plugin.action`, or an action id
/// only one plugin has. Action ids hold no `.`, so the last one splits.
pub fn named(view: &ClientView, name: &str) -> Result<u16, String> {
    let all = offered(view);
    let qualified = name.rsplit_once('.').and_then(|(plugin, action)| {
        all.iter()
            .position(|o| o.plugin.plugin_id == plugin && o.action.id == action)
    });
    let index = match qualified {
        Some(i) => i,
        None => {
            let mut bare = all.iter().enumerate().filter(|(_, o)| o.action.id == name);
            match (bare.next(), bare.next()) {
                (Some((i, _)), None) => i,
                (None, _) => return Err(format!("no enabled plugin has an action {name}")),
                (Some((_, a)), Some((_, b))) => {
                    return Err(format!(
                        "plugins {} and {} both have an action {name}; write {}.{name}",
                        a.plugin.plugin_id, b.plugin.plugin_id, a.plugin.plugin_id
                    ));
                }
            }
        }
    };
    u16::try_from(index).map_err(|_| format!("too many plugin actions to run {name}"))
}

/// The text selected in a pane: copy mode's, else the mouse's, else what
/// was selected when the key that opened the palette or menu cleared it.
pub fn selected_text(view: &ClientView) -> Option<(PaneId, String)> {
    let copy = view
        .copy
        .as_ref()
        .filter(|c| c.anchor.is_some())
        .map(|c| (c.pane, c.selection()));
    let mouse = || {
        let sel = view.selection.filter(|s| !s.dragging)?;
        let screen = view.screens.get(&sel.pane)?;
        Some((sel.pane, crate::select::text(screen, &sel)))
    };
    copy.or_else(mouse)
        .or_else(|| view.held_selection.clone())
        .filter(|(_, text)| !text.is_empty())
}

/// The request that runs offered action `index` for the focused pane, or
/// `None` when it is gone.
pub fn run(view: &ClientView, index: u16, source: Source) -> Option<ActionRun> {
    let offered = offered(view);
    let chosen = offered.get(usize::from(index))?;
    let pane = view.focused();
    let selected = selected_text(view)
        .filter(|(p, _)| Some(*p) == pane)
        .map(|(_, text)| text);
    Some(ActionRun {
        plugin: chosen.plugin.plugin_id.clone(),
        action: chosen.action.id.clone(),
        pane,
        selected_text: selected,
        clicked_url: None,
        link_handler: None,
        source: source.name().to_owned(),
    })
}

/// The request for the first enabled link handler whose pattern matches
/// `url`, in plugin order and then manifest order, for a click in `pane`.
pub fn link(model: &termada_proto::Model, pane: PaneId, url: &str) -> Option<ActionRun> {
    model
        .plugins
        .values()
        .filter(|p| p.enabled)
        .flat_map(|p| p.link_handlers.iter().map(move |h| (p, h)))
        .find(|(_, h)| regex::Regex::new(&h.pattern).is_ok_and(|re| re.is_match(url)))
        .map(|(plugin, handler)| ActionRun {
            plugin: plugin.plugin_id.clone(),
            action: handler.action.clone(),
            pane: Some(pane),
            selected_text: None,
            clicked_url: Some(url.to_owned()),
            link_handler: Some(handler.id.clone()),
            source: Source::Link.name().to_owned(),
        })
}
