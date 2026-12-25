//! The client's own state: what it shows and where focus is.
//! The daemon owns facts; this holds a copy of them plus presentation.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

use termada_proto::{
    Briefing, CommentId, CursorState, DiffScope, Event, LineRange, Model, PaneId, Row, ScreenFrame,
    Session, SessionId, Size, SplitDirection, Tab, TabId, TextMatch, TurnId, Unconnected,
    WorkspaceId,
};

use termada_config::{ConfigError, Loaded, PopupSize, SidebarCollapsed, Source, StoreKind};

use ratatui::layout::{Position, Rect};

use crate::card::{ChatFacts, GitAction};
use crate::copy::CopyState;
use crate::keymap::{Keymap, PrefixState};
use crate::layout::WidthClass;
use crate::menu::{DragSource, MenuTarget};
use crate::navigator::NavState;
use crate::panel::{Marks, Panel};
use crate::select::Selection;

mod state;
pub use state::*;

mod forms;
pub use forms::*;

mod overlay;
pub use overlay::*;

/// The most columns an agent's title takes as the name of the tab it is in.
pub const TAB_TOPIC_WIDTH: usize = 24;

/// One pane's screen as this client last drew it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PaneView {
    /// The pane's terminal size.
    pub size: Size,
    /// Rows, one per terminal row.
    pub rows: Vec<Row>,
    /// True when a row soft-wraps onto the following row.
    pub wrapped: Vec<bool>,
    pub cursor: Option<CursorState>,
    /// The program's window title.
    pub title: Option<String>,
    /// True when the program wants mouse events.
    pub mouse_tracking: bool,
    /// Lines above the bottom the view is scrolled.
    pub scroll_offset: u32,
    /// The exit code, once the program has exited.
    pub exited: Option<i32>,
    /// Lines of history above the screen.
    pub history: u32,
    /// True while the program shows the alternate screen.
    pub alt_screen: bool,
    /// That program is a chat, whose text can wrap.
    pub reflow_alt: bool,
    /// The Kitty graphics images on the screen.
    pub images: Vec<termada_proto::ImagePlacement>,
}

impl PaneView {
    /// Applies a frame from the daemon.
    pub fn apply(&mut self, frame: ScreenFrame) {
        if frame.full || self.size != frame.size {
            self.size = frame.size;
            self.rows = vec![Row::new(); usize::from(frame.size.rows)];
            self.wrapped = vec![false; usize::from(frame.size.rows)];
        }
        for (y, row) in frame.rows {
            if let Some(slot) = self.rows.get_mut(usize::from(y)) {
                *slot = row;
            }
        }
        self.wrapped.resize(usize::from(self.size.rows), false);
        self.wrapped.fill(false);
        for y in frame.wrapped_rows {
            if let Some(slot) = self.wrapped.get_mut(usize::from(y)) {
                *slot = true;
            }
        }
        self.cursor = Some(frame.cursor);
        self.title = frame.title;
        self.mouse_tracking = frame.mouse_tracking;
        self.scroll_offset = frame.scroll_offset;
        self.exited = frame.exited;
        self.history = frame.history;
        self.alt_screen = frame.alt_screen;
        self.reflow_alt = frame.reflow_alt;
        self.images = frame.images;
    }
}

/// Everything the client draws from.
#[derive(Debug, Clone, PartialEq)]
pub struct ClientView {
    /// The facts of every machine shown, merged.
    pub model: Model,
    /// Each workspace's machine, while more than one machine is shown.
    pub machine_of: HashMap<WorkspaceId, String>,
    /// Each paired machine's connection, by name; this window's own
    /// machine has none.
    pub machine_state: HashMap<String, MachineState>,
    /// Why each offline machine did not answer, by name.
    pub offline_why: HashMap<String, String>,
    /// Every machine this window shows, its own first.
    pub machines: Vec<KnownMachine>,
    /// This window runs on its own machine, so it can pair with others.
    pub can_add_machines: bool,
    /// What new chats run, as last picked; none until one is.
    pub agent: Option<crate::action::AgentKind>,
    /// The agents Termada can install or update on each machine, by
    /// machine name, as each last said.
    pub tools: BTreeMap<String, Vec<termada_proto::Tool>>,
    /// Why the last install of an agent on a machine failed, by machine and
    /// agent name, until one there works.
    pub install_failed: BTreeMap<(String, String), String>,
    /// The folders each machine's agents worked in lately, by machine
    /// name, newest first, as each last said.
    pub recent: BTreeMap<String, Vec<RecentFolder>>,
    /// New chat starts a project's chat in a new worktree of it, as last
    /// picked.
    pub new_worktree: bool,
    /// The tab line shows; off, each chat is its own screen.
    pub tab_bar: bool,
    /// Agents not connected to Termada, offered on the bell, by machine.
    pub offers: Vec<ConnectOffer>,
    /// Screens of panes this client has seen.
    pub screens: HashMap<PaneId, PaneView>,
    /// The workspace shown.
    pub workspace: Option<WorkspaceId>,
    /// The tab shown in each workspace.
    pub active_tab: HashMap<WorkspaceId, TabId>,
    /// The focused pane in each tab; change it with [`ClientView::set_focus`].
    pub focus: HashMap<TabId, PaneId>,
    /// The pane focused before the current one in each tab.
    pub last_focus: HashMap<TabId, PaneId>,
    /// True when only the focused pane is shown.
    pub zoomed: bool,
    /// The machine values `[ui] tab_bar_right` asked for, and what the
    /// machine of the shown tab said, in order.
    pub tab_status: Option<(Vec<termada_proto::StatusItem>, Vec<Option<String>>)>,
    /// The popup floating over its tab's panes, out of their layout.
    pub floating: Option<Floating>,
    /// True when the sidebar is shown where it fits; false shows the
    /// header and its switcher instead. Set it through [`Self::show_sidebar`].
    pub sidebar: bool,
    /// True when the window is wide enough for the sidebar.
    pub docks: bool,
    /// The layout drawn: the sidebar while it fits and is shown, else the
    /// header. Follows [`Self::docks`] and [`Self::sidebar`].
    pub width_class: WidthClass,
    /// Prefix and resize state.
    pub keys: PrefixState,
    /// A question or text field on the bottom line.
    pub prompt: Option<Prompt>,
    /// A list over the panes.
    pub overlay: Option<Overlay>,
    /// What the bar says while a machine is in trouble.
    pub banner: Option<Trouble>,
    /// The build notice at the sidebar's foot and in the phone's header.
    pub update: Option<UpdateNotice>,
    /// Machines being reached, in plain words for the status line when it
    /// has nothing else to say: `Connecting to worker…`. Not trouble.
    pub connecting: Option<String>,
    /// Panes whose machine is not connected, with how it stands: their
    /// screens are the last seen, drawn dimmed.
    pub stale: HashMap<PaneId, MachineState>,
    /// The home folder of the machine this client reaches over ssh, where
    /// a workspace opens when no pane gives a folder; `None` on this machine.
    pub remote_home: Option<PathBuf>,
    /// The last error, shown in red on the bottom line.
    pub message: Option<String>,
    /// The last notice that is not an error, shown plainly on the bottom
    /// line while no error is; set with [`ClientView::tell`].
    pub note: Option<String>,
    /// The last archive, unpin, or snooze, while it can still be undone.
    pub undo: Option<Undo>,
    /// The machine name shown once at the top of the sidebar.
    pub host: String,
    /// The navigator's sort, filter, search, folds, and cursor.
    pub nav: NavState,
    /// Copy mode, while it is on.
    pub copy: Option<CopyState>,
    /// A drag in progress.
    pub drag: Option<Drag>,
    /// Text selected with the mouse.
    pub selection: Option<Selection>,
    /// The text a key cleared, and its pane, for a plugin action chosen
    /// next from the palette or a menu; typing into a pane drops it.
    pub held_selection: Option<(PaneId, String)>,
    /// The last left click in a pane: where, and when (for double-clicks).
    pub last_click: Option<(PaneId, (u16, u16), i64)>,
    /// A press in a program that takes the mouse, held back until it is
    /// clear whether it is the program's click or the start of a
    /// selection.
    pub held_click: Option<(PaneId, termada_proto::MouseInput)>,
    /// What was just copied and when (Unix milliseconds), shown in a box
    /// at the bottom for [`TOAST_MS`].
    pub toast: Option<(String, i64)>,
    /// The sidebar width dragged to, which this window keeps; `None`
    /// uses `ui.sidebar_width`.
    pub sidebar_width: Option<u16>,
    /// True while the sidebar's edge is being dragged.
    pub resizing_sidebar: bool,
    /// The divider being dragged, the cell along its axis where the press
    /// was, and the ratio last sent.
    pub dragging_divider: Option<(crate::layout::Divider, u16, u16)>,
    /// The pane whose scrollbar thumb is held, the row within the thumb
    /// held, and the scroll offset last asked for.
    pub dragging_scrollbar: Option<(PaneId, u16, u32)>,
    /// The pane the mouse is over, whose border shows its buttons.
    pub hovered_pane: Option<PaneId>,
    /// When the sidebar's edge was last pressed (for double-clicks).
    pub edge_pressed_ms: Option<i64>,
    /// The last left press on a name outside the panes: where, and when
    /// (for double-clicks).
    pub last_press: Option<(Position, i64)>,
    /// The clock for snoozes and ages (Unix milliseconds), set by the app
    /// before each draw so drawing stays a pure function of the view.
    pub now_ms: i64,
    /// Each plugin view's newest state, by `plugin.view`.
    pub plugin_views: std::collections::BTreeMap<String, termada_proto::plugin_view::PluginView>,
    /// What `layout.toml` asks for.
    pub window_layout: termada_config::WindowLayout,
    /// The layout chosen on this machine and what its stacks show.
    pub layout_choice: termada_config::LayoutChoice,
    /// The window's width, which picks the layout.
    pub cols: u16,
    /// The time zone clock times are shown in.
    pub zone: jiff::tz::TimeZone,
    /// Keys to actions, from the config.
    pub keymap: Keymap,
    /// The config as last loaded without error.
    pub config: Loaded,
    /// Why the last config load failed, while it stays failed.
    pub config_error: Option<String>,
    /// True while the client takes mouse events from the host terminal.
    pub mouse_capture: bool,
    /// The shell custom commands run with.
    pub shell: String,
    /// Where the config was last read from.
    pub config_source: Option<Source>,
    /// The pane of the latest notice shown, for `OpenNotificationTarget`.
    pub last_notice: Option<PaneId>,
    /// Each tab's review panel, while it is open; the one shown is the
    /// current tab's.
    pub panels: HashMap<TabId, Panel>,
    /// What the chat card knows about each chat it has looked at.
    pub facts: HashMap<PaneId, ChatFacts>,
    /// The folds and viewed marks of each tab's closed review panel, for
    /// the next panel opened there while this window runs.
    pub marks: HashMap<TabId, Marks>,
    /// The review panel closed last and its tab, so opening it again shows
    /// its diff at once. Only one, since a diff can take megabytes.
    pub closed: Option<(TabId, Panel)>,
    /// Review panels lay changed lines side by side, in every tab.
    pub review_split: bool,
    /// A review panel with the keys covers the panes, however wide the
    /// window.
    pub review_full: bool,
    /// Review panels leave out their list of files.
    pub review_files_hidden: bool,
    /// Review panels wrap long lines of code as they do prose, instead of
    /// cutting them.
    pub review_wrap: bool,
    /// Review panels leave out changes that only touch whitespace.
    pub review_hide_whitespace: bool,
    /// Last merge method picked in the PR Preview merge chooser.
    pub last_pr_merge_method: Option<termada_proto::PrMergeMethod>,
    /// Review panels show every file open, rather than folded to its
    /// heading.
    pub review_all_open: bool,
    /// The share of the pane area, in thousandths, the review panel was
    /// dragged to take beside the panes; `None` takes the default.
    pub panel_share: Option<u16>,
    /// True while the review panel's edge is being dragged.
    pub resizing_panel: bool,
    /// Each shown agent pane's chat.
    pub chats: HashMap<PaneId, Chat>,
    /// The jump to a message under way.
    pub jump: Option<Jump>,
    /// The colours drawn: the terminal's own, or the theme `[theme]` names.
    pub palette: crate::theme::Palette,
    /// The host terminal has a light background.
    pub light_terminal: bool,
    /// This client runs on a Mac, so menus name its cmd keys.
    pub mac_keys: bool,
    /// The window runs under WSL.
    pub wsl: bool,
    /// The host terminal's own colours, once it reports them.
    pub host_colors: crate::theme::HostColors,
    /// Capabilities detected for the host terminal.
    pub term_caps: crate::term_caps::TermCaps,
}

/// A page of the review panel's scope menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopePage {
    /// Latest turn, Turn, All turns, Uncommitted, Changes vs base,
    /// Change base.
    Main,
    /// The session's turns, newest first.
    Turns,
    /// Follow the agent, its worktrees, then the workspace's other agents.
    Worktrees,
    /// `Automatic`, then the branches containing what was typed.
    Bases {
        /// What was typed.
        query: String,
        /// Every branch the daemon listed; `None` until it answers.
        branches: Option<Vec<String>>,
    },
}

/// An agent's chat, for the message strip beside its pane and the phone's chat
/// list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Chat {
    /// The messages you sent, oldest first, with the agent's replies.
    pub messages: Vec<termada_proto::ChatMessage>,
    /// Each message's [`crate::jumps::key`], for finding it on screen.
    pub keys: Vec<String>,
    /// The message whose bar the mouse is over.
    pub hover: Option<usize>,
    /// The message last seen at the top of the screen; `None` until one
    /// has shown, when the newest is the one being read.
    pub current: Option<usize>,
    /// When the messages were last asked for (Unix milliseconds).
    pub asked_ms: i64,
    /// An answer is awaited.
    pub waiting: bool,
}

/// Scrolling an agent's chat until one of your messages shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Jump {
    pub pane: PaneId,
    /// The message, by its place in the chat.
    pub target: usize,
    /// When it started (Unix milliseconds).
    pub started_ms: i64,
    /// Wheel steps sent so far.
    pub steps: u32,
    /// A hash of the screen when the last steps were sent, and when; the
    /// next steps wait for the screen to change.
    pub sent: Option<(u64, i64)>,
}

impl ClientView {
    /// A turn preview belongs to the pointer at its current position.
    pub(crate) fn clear_turn_preview(&mut self) {
        for chat in self.chats.values_mut() {
            chat.hover = None;
        }
    }

    /// Notes whether the window is wide enough for the sidebar.
    pub fn set_docks(&mut self, docks: bool) {
        self.docks = docks;
        self.relayout();
    }

    /// Shows or hides the sidebar; hidden, the header and its switcher
    /// take its place.
    pub fn show_sidebar(&mut self, shown: bool) {
        self.sidebar = shown;
        self.relayout();
    }

    fn relayout(&mut self) {
        let hidden = self.config.config.ui.sidebar_collapsed_mode == SidebarCollapsed::Hidden;
        // Hidden with nothing in its place, the sidebar leaves the panes
        // and the tab line the whole width.
        self.width_class = if self.docks && (self.sidebar || hidden) {
            WidthClass::Docked
        } else {
            WidthClass::Phone
        };
    }

    /// A view of `model` in width class `class`.
    pub fn new(model: Model, class: WidthClass, host: String) -> Self {
        let mut view = Self {
            model,
            machine_of: HashMap::new(),
            machine_state: HashMap::new(),
            offline_why: HashMap::new(),
            machines: Vec::new(),
            can_add_machines: false,
            agent: None,
            tools: BTreeMap::new(),
            install_failed: BTreeMap::new(),
            recent: BTreeMap::new(),
            new_worktree: false,
            tab_bar: false,
            offers: Vec::new(),
            screens: HashMap::new(),
            workspace: None,
            active_tab: HashMap::new(),
            focus: HashMap::new(),
            zoomed: false,
            tab_status: None,
            floating: None,
            sidebar: true,
            docks: class == WidthClass::Docked,
            width_class: class,
            keys: PrefixState::Normal,
            prompt: None,
            overlay: None,
            banner: None,
            update: None,
            connecting: None,
            stale: HashMap::new(),
            remote_home: None,
            message: None,
            note: None,
            undo: None,
            host,
            nav: NavState::default(),
            copy: None,
            drag: None,
            selection: None,
            held_selection: None,
            last_click: None,
            held_click: None,
            toast: None,
            sidebar_width: None,
            resizing_sidebar: false,
            dragging_divider: None,
            dragging_scrollbar: None,
            hovered_pane: None,
            edge_pressed_ms: None,
            last_press: None,
            now_ms: 0,
            plugin_views: Default::default(),
            window_layout: Default::default(),
            layout_choice: Default::default(),
            cols: 0,
            zone: jiff::tz::TimeZone::system(),
            keymap: Keymap::defaults(),
            config: Loaded::default(),
            palette: crate::theme::matching(crate::theme::HostColors::default()),
            light_terminal: false,
            mac_keys: false,
            wsl: false,
            host_colors: crate::theme::HostColors::default(),
            term_caps: crate::term_caps::TermCaps::default(),
            config_error: None,
            mouse_capture: true,
            last_focus: HashMap::new(),
            shell: "/bin/sh".into(),
            config_source: None,
            last_notice: None,
            panels: HashMap::new(),
            facts: HashMap::new(),
            marks: HashMap::new(),
            closed: None,
            review_split: false,
            review_full: false,
            review_files_hidden: false,
            review_wrap: true,
            review_hide_whitespace: false,
            last_pr_merge_method: None,
            review_all_open: false,
            panel_share: None,
            resizing_panel: false,
            chats: HashMap::new(),
            jump: None,
        };
        view.nav.sort = crate::navigator::start_sort(&view.config.config.ui);
        view.repair();
        view
    }

    /// Shows `text` on the bottom line as a notice, not an error, in place
    /// of whatever line was there.
    pub fn tell(&mut self, text: impl Into<String>) {
        self.note = Some(text.into());
        self.message = None;
    }

    /// Shows `model`, which `event` (if any) just changed.
    pub fn set_model(&mut self, model: Model, event: Option<&Event>) {
        let closes_focused = matches!(
            event,
            Some(Event::PaneClosed { pane }) if self.focused() == Some(*pane)
        );
        self.model = model;
        if let Some(Event::PaneClosed { pane }) = event {
            self.screens.remove(pane);
            if self.floating.is_some_and(|f| f.pane == *pane) {
                self.floating = None;
            }
        }
        if closes_focused {
            // A closed zoomed pane gives the layout back.
            self.zoomed = false;
        }
        self.repair();
    }

    /// Points workspace, tab, and focus at things that exist.
    pub fn repair(&mut self) {
        let model = &self.model;
        if self
            .workspace
            .is_none_or(|w| !model.workspaces.contains_key(&w))
        {
            self.workspace = model.workspace_order.first().copied();
        }
        self.active_tab
            .retain(|w, t| model.workspaces.contains_key(w) && model.tabs.contains_key(t));
        for ws in model.workspaces.values() {
            if let Some(first) = ws.tabs.first() {
                self.active_tab.entry(ws.id).or_insert(*first);
            }
        }
        self.focus
            .retain(|t, p| model.tabs.get(t).is_some_and(|tab| tab.layout.contains(*p)));
        self.last_focus
            .retain(|t, p| model.tabs.get(t).is_some_and(|tab| tab.layout.contains(*p)));
        // Focus lost to a close goes back to the pane focused before it.
        for tab in model.tabs.values() {
            if let Some(first) = tab.layout.panes().first() {
                let back = self.last_focus.get(&tab.id).copied().unwrap_or(*first);
                self.focus.entry(tab.id).or_insert(back);
            }
        }
        // A panel goes with its tab, or with the pane it reviews.
        self.panels.retain(|tab, p| {
            model
                .panes
                .get(&p.pane)
                .is_some_and(|pane| pane.tab == *tab)
        });
        self.marks.retain(|tab, _| model.tabs.contains_key(tab));
        self.closed
            .take_if(|(_, p)| !model.panes.contains_key(&p.pane));
        let live: HashSet<PaneId> = model.panes.keys().copied().collect();
        self.screens.retain(|p, _| live.contains(p));
        self.chats.retain(|p, _| live.contains(p));
    }

    /// The tab shown.
    pub fn tab(&self) -> Option<&Tab> {
        let ws = self.workspace?;
        self.model.tabs.get(self.active_tab.get(&ws)?)
    }

    /// The focused pane.
    pub fn focused(&self) -> Option<PaneId> {
        self.focus.get(&self.tab()?.id).copied()
    }

    /// The tab shown's ID.
    pub fn tab_id(&self) -> Option<TabId> {
        self.tab().map(|t| t.id)
    }

    /// The current tab's review panel.
    pub fn panel(&self) -> Option<&Panel> {
        self.panels.get(&self.tab_id()?)
    }

    /// The current tab's review panel, to change. Where the rest of the
    /// view is needed meanwhile, borrow only the panels:
    /// `view.tab_id().and_then(|t| view.panels.get_mut(&t))`.
    pub fn panel_mut(&mut self) -> Option<&mut Panel> {
        let tab = self.tab_id()?;
        self.panels.get_mut(&tab)
    }

    /// The panel reviewing `pane`, in whichever tab, for its answers.
    pub fn panel_on(&mut self, pane: PaneId) -> Option<&mut Panel> {
        self.panels.values_mut().find(|p| p.pane == pane)
    }

    /// Opens `panel` in the current tab, or closes the current tab's panel
    /// with `None`. The tab keeps the folds and viewed marks of the panel
    /// that goes, and the panel that comes takes them.
    pub fn set_panel(&mut self, panel: Option<Panel>) {
        let Some(tab) = self.tab_id() else {
            return;
        };
        if let Some(mut old) = self.panels.remove(&tab) {
            self.marks.insert(tab, old.take_marks());
            self.closed = Some((tab, old));
        }
        if let Some(mut panel) = panel {
            let same = |(at, closed): &mut (TabId, Panel)| {
                *at == tab
                    && (closed.pane, closed.scope, &closed.place)
                        == (panel.pane, panel.scope, &panel.place)
            };
            if let Some((_, closed)) = self.closed.take_if(same) {
                panel.resume(closed);
            }
            if let Some(marks) = self.marks.remove(&tab) {
                panel.give_marks(marks);
            }
            self.panels.insert(tab, panel);
        }
    }

    /// The focused pane's session.
    pub fn focused_session(&self) -> Option<&Session> {
        self.model.session_in(self.focused()?)
    }

    /// Shows `pane`, switching workspace and tab as needed.
    pub fn reveal(&mut self, pane: PaneId) {
        let Some(tab) = self.model.panes.get(&pane).map(|p| p.tab) else {
            return;
        };
        let Some(ws) = self.model.tabs.get(&tab).map(|t| t.workspace) else {
            return;
        };
        if self.focused() != Some(pane) {
            self.zoomed = false;
        }
        self.workspace = Some(ws);
        self.active_tab.insert(ws, tab);
        self.set_focus(tab, pane);
    }

    /// Focuses `pane` in `tab`, remembering the pane it replaces.
    pub fn set_focus(&mut self, tab: TabId, pane: PaneId) {
        if let Some(old) = self.focus.insert(tab, pane)
            && old != pane
        {
            self.last_focus.insert(tab, old);
        }
    }

    /// Effective icon set for this window, resolving `Icons::Auto` using the
    /// host terminal's capabilities.
    pub fn effective_icons(&self) -> termada_config::Icons {
        match self.config.config.ui.icons {
            termada_config::Icons::Auto => {
                if self.term_caps.nerd_icons {
                    termada_config::Icons::Nerd
                } else {
                    termada_config::Icons::Plain
                }
            }
            other => other,
        }
    }

    /// Sets the host terminal's capabilities and updates colours and hints.
    pub fn set_term_caps(&mut self, caps: crate::term_caps::TermCaps) {
        self.term_caps = caps;
        self.mac_keys = caps.mac_cmd_keys;
        self.palette = crate::theme::palette_for(
            &self.config.config.theme,
            self.host_colors,
            self.light_terminal,
            caps.color_depth,
        );
    }

    /// Takes the host terminal's colours and draws with them.
    pub fn set_host_colors(&mut self, host: crate::theme::HostColors) {
        self.host_colors = host;
        self.palette = crate::theme::palette_for(
            &self.config.config.theme,
            host,
            self.light_terminal,
            self.term_caps.color_depth,
        );
    }

    /// Takes a freshly loaded config, or keeps the current one and says why
    /// the new one failed. Returns the notices to show once.
    pub fn set_config(
        &mut self,
        loaded: Result<Loaded, ConfigError>,
        source: &Source,
    ) -> Vec<String> {
        self.config_source = Some(source.clone());
        let applied = loaded.and_then(|loaded| {
            let keymap = Keymap::from_config(&loaded.config.keys, source.file())?;
            Ok((loaded, keymap))
        });
        match applied {
            Ok((loaded, keymap)) => {
                let notices = loaded
                    .warnings
                    .iter()
                    .chain(keymap.warnings())
                    .cloned()
                    .chain(crate::theme::warnings(&loaded.config.theme))
                    .collect();
                self.mouse_capture = loaded.config.ui.mouse_capture;
                // A changed `agent_panel_sort` picks the order again.
                if loaded.config.ui.agent_panel_sort != self.config.config.ui.agent_panel_sort {
                    self.nav.sort = crate::navigator::start_sort(&loaded.config.ui);
                }
                self.palette = crate::theme::palette_for(
                    &loaded.config.theme,
                    self.host_colors,
                    self.light_terminal,
                    self.term_caps.color_depth,
                );
                self.config = loaded;
                self.keymap = keymap;
                self.config_error = None;
                notices
            }
            Err(err) => {
                let text = err.to_string();
                self.config_error = Some(text.clone());
                vec![format!("{text} Then reload with prefix R.")]
            }
        }
    }

    /// Shows `tab` in its workspace.
    pub fn show_tab(&mut self, tab: TabId) {
        if let Some(ws) = self.model.tabs.get(&tab).map(|t| t.workspace) {
            self.workspace = Some(ws);
            self.active_tab.insert(ws, tab);
            self.zoomed = false;
        }
    }

    /// Shows `ws` at its current tab.
    pub fn show_workspace(&mut self, ws: WorkspaceId) {
        if self.model.workspaces.contains_key(&ws) {
            self.workspace = Some(ws);
            self.zoomed = false;
        }
    }

    /// The tabs of the shown workspace, in order.
    pub fn tabs(&self) -> Vec<&Tab> {
        self.workspace
            .and_then(|w| self.model.workspaces.get(&w))
            .map(|ws| {
                ws.tabs
                    .iter()
                    .filter_map(|t| self.model.tabs.get(t))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// A tab's label: [`Self::tab_name`], else its place among its
    /// workspace's tabs, from 1.
    pub fn tab_label(&self, tab: &Tab) -> String {
        self.tab_name(tab).unwrap_or_else(|| {
            self.model
                .workspaces
                .get(&tab.workspace)
                .and_then(|ws| ws.tabs.iter().position(|t| *t == tab.id))
                .map_or_else(|| "1".to_owned(), |i| (i + 1).to_string())
        })
    }

    /// A tab's name; a tab nobody named takes the title of the first agent
    /// in it, cut to [`TAB_TOPIC_WIDTH`], so it reads as the work in it.
    pub fn tab_name(&self, tab: &Tab) -> Option<String> {
        tab.label.clone().or_else(|| {
            tab.layout.panes().into_iter().find_map(|pane| {
                let session = self.model.session_in(pane)?;
                session.agent.as_ref()?;
                let title = crate::navigator::title(self, pane, session);
                Some(crate::draw::truncate(&title, TAB_TOPIC_WIDTH))
            })
        })
    }

    /// The host window's title from the `window_title` setting, or `None`
    /// when the setting is empty and the title is left alone.
    pub fn window_title(&self) -> Option<String> {
        let template = &self.config.config.ui.window_title;
        if template.is_empty() {
            return None;
        }
        let focused = self.focused();
        let workspace = self
            .workspace
            .and_then(|w| self.model.workspaces.get(&w))
            .map(|w| w.label.clone())
            .unwrap_or_default();
        let tab = self.tab().map(|t| self.tab_label(t)).unwrap_or_default();
        let pane = focused.map(|p| self.pane_label(p)).unwrap_or_default();
        // As the sidebar names it.
        let name = focused
            .map(|p| match self.model.session_in(p) {
                Some(s) => crate::navigator::title(self, p, s),
                None => self.pane_label(p),
            })
            .unwrap_or_default();
        // Who needs you, first, so a host tab out of sight still says so.
        let needs = match crate::navigator::filter_counts(self, self.now_ms)[1] {
            0 => String::new(),
            n => format!("● {n} · "),
        };
        let terminal_title = focused
            .and_then(|p| self.screens.get(&p)?.title.clone())
            .unwrap_or_default();
        Some(
            template
                .replace("{hostname}", &self.host)
                .replace("{workspace}", &workspace)
                .replace("{tab}", &tab)
                .replace("{pane}", &pane)
                .replace("{terminal_title}", &terminal_title)
                .replace("{needs}", &needs)
                .replace("{name}", &name),
        )
    }

    /// The label shown for a pane: its name, the agent, the title, or its folder.
    pub fn pane_label(&self, pane: PaneId) -> String {
        let Some(p) = self.model.panes.get(&pane) else {
            return String::new();
        };
        if let Some(label) = &p.label {
            return label.clone();
        }
        let session = self.model.sessions.get(&p.session);
        if let Some(agent) = session.and_then(|s| s.agent.clone()) {
            return agent;
        }
        if let Some(title) = self
            .screens
            .get(&pane)
            .and_then(|s| s.title.clone())
            .or_else(|| session.and_then(|s| s.title.clone()))
        {
            return title;
        }
        p.cwd
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| p.cwd.display().to_string())
    }
}
