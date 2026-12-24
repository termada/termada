//! Colours and state marks. A Herdr `[theme]` carries over unchanged.
//!
//! Adapted from Herdr 0.9.3 (`src/app/state.rs`, `src/client/shell.rs`,
//! `src/config/theme.rs`; Apache-2.0). Changed: the themes are one table,
//! and the states come from Termada's attention ranks.

use ratatui::style::Color;
use termada_config::{StatusIndicators, ThemeConfig};
use termada_proto::attention::{Attention, rank};
use termada_proto::{AgentState, PendingKind, Session};

/// Colours by role, as a `[theme]` names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    /// Highlights and the focused pane's border.
    pub accent: Color,
    /// The tab bar, the phone header, menus and cards.
    pub panel_bg: Color,
    /// The sidebar; `Reset` keeps the terminal's background.
    pub sidebar_bg: Color,
    /// The shown workspace's and the focused agent's rows.
    pub active_row_bg: Color,
    /// The cursor row while the sidebar has the keys.
    pub selection_bg: Color,
    /// Tab chips and buttons.
    pub surface0: Color,
    /// A row being dragged.
    pub surface1: Color,
    /// Dividing lines.
    pub surface_dim: Color,
    /// Muted text: headings, buttons, unfocused borders.
    pub overlay0: Color,
    /// Slightly brighter muted text.
    pub overlay1: Color,
    /// Main text.
    pub text: Color,
    /// Workspace and agent names not focused.
    pub subtext0: Color,
    /// Plan ready, and the shown workspace's branch.
    pub mauve: Color,
    /// Done, and git's ahead count.
    pub green: Color,
    /// Connecting machines.
    pub yellow: Color,
    /// Failed, and errors.
    pub red: Color,
    /// Awaiting input, and links.
    pub blue: Color,
    /// Working.
    pub teal: Color,
    /// Needs approval or needs you.
    pub peach: Color,
}

impl Palette {
    /// Returns this palette with every colour quantized to `depth`.
    pub fn quantized(self, depth: crate::term_caps::ColorDepth) -> Self {
        let q = |c| crate::term_caps::quantize(c, depth);
        Self {
            accent: q(self.accent),
            panel_bg: q(self.panel_bg),
            sidebar_bg: q(self.sidebar_bg),
            active_row_bg: q(self.active_row_bg),
            selection_bg: q(self.selection_bg),
            surface0: q(self.surface0),
            surface1: q(self.surface1),
            surface_dim: q(self.surface_dim),
            overlay0: q(self.overlay0),
            overlay1: q(self.overlay1),
            text: q(self.text),
            subtext0: q(self.subtext0),
            mauve: q(self.mauve),
            green: q(self.green),
            yellow: q(self.yellow),
            red: q(self.red),
            blue: q(self.blue),
            teal: q(self.teal),
            peach: q(self.peach),
        }
    }
}

/// An agent's state as every view shows it, lowest priority first. A wait
/// for approval, a question, and a plan each read differently. Termada's
/// attention ranks decide the state, and the dot or symbol style draws
/// the mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Status {
    /// No agent, or nothing known.
    Unknown,
    /// Waiting for a prompt.
    Idle,
    /// At its prompt with shells it started still running; it is woken
    /// when they end.
    Background,
    /// Running.
    Working,
    /// Finished a turn nobody has looked at.
    Done,
    /// Its turn failed.
    Failed,
    /// Waiting on the user for something it did not name.
    NeedsYou,
    /// Waiting for its plan to be approved.
    Plan,
    /// Waiting for an answer to its question.
    Question,
    /// Waiting for permission to use a tool.
    Approval,
}

impl Status {
    /// True for the states that wait on the user.
    pub fn needs_you(self) -> bool {
        matches!(
            self,
            Self::NeedsYou | Self::Plan | Self::Question | Self::Approval
        )
    }
}

/// How long an agent reads as done after its last turn finished: a day,
/// seen or not, so the sidebar's Done and the bell's DONE keep it listed.
pub const FINISHED_KEPT_MS: i64 = 86_400_000;

/// A session's state: what it waits on when it needs the user, failed,
/// finished (unseen, or within [`FINISHED_KEPT_MS`]), working, or resting.
/// A pane with no agent state yet is unknown.
pub fn session_status(session: &Session, now_ms: i64) -> Status {
    match rank(session, now_ms) {
        Attention::NeedsYou => match session.pending.as_ref().map(|p| p.kind) {
            Some(PendingKind::Permission) => Status::Approval,
            Some(PendingKind::Question) => Status::Question,
            Some(PendingKind::Plan) => Status::Plan,
            Some(PendingKind::Other) | None => Status::NeedsYou,
        },
        Attention::Failed => Status::Failed,
        Attention::FinishedUnseen => Status::Done,
        Attention::Working => Status::Working,
        _ if session.activity == AgentState::Unknown => Status::Unknown,
        Attention::Idle
            if session
                .last_finished_ms
                .is_some_and(|at| now_ms.saturating_sub(at) < FINISHED_KEPT_MS) =>
        {
            Status::Done
        }
        // Shells may run for good, such as a dev server: the agent rests.
        Attention::Idle | Attention::Settled if session.busy_in_background() => Status::Background,
        Attention::Idle | Attention::Settled | Attention::Snoozed => Status::Idle,
    }
}

/// An agent's mark: a Nerd Font icon per state, else [`status_icon`].
pub fn agent_icon(
    status: Status,
    icons: termada_config::Icons,
    style: StatusIndicators,
) -> &'static str {
    if icons != termada_config::Icons::Nerd {
        return status_icon(status, style);
    }
    match status {
        Status::Approval => "\u{f132}",
        Status::Question => "\u{f059}",
        Status::Plan => "\u{f0ca}",
        Status::NeedsYou => "\u{f06a}",
        Status::Failed => "\u{f057}",
        Status::Working => "\u{f1ce}",
        Status::Background => "\u{f192}",
        Status::Done => "\u{f058}",
        Status::Idle => "\u{f10c}",
        Status::Unknown => "·",
    }
}

/// The mark before a branch name: GitHub's branch icon in a Nerd Font,
/// else `⎇`.
pub fn branch_icon(icons: termada_config::Icons) -> &'static str {
    match icons {
        termada_config::Icons::Nerd => "\u{f418}",
        termada_config::Icons::Auto | termada_config::Icons::Plain => "⎇",
    }
}

/// A state in one short word; nothing for an idle agent, whose row shows
/// only its age.
pub fn status_word(status: Status) -> &'static str {
    match status {
        Status::Approval => "Approval",
        Status::Question => "Input",
        Status::Plan => "Plan",
        Status::NeedsYou => "Needs you",
        Status::Failed => "Failed",
        Status::Working => "Working",
        Status::Background => "Background",
        Status::Done => "Done",
        Status::Idle | Status::Unknown => "",
    }
}

/// The word `session`'s row shows in `status`: the work its agent left
/// running in the background, counted, else [`status_word`].
pub fn state_word(session: &Session, status: Status) -> String {
    if session.asleep {
        return "Asleep".to_owned();
    }
    let count =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let shells = count(session.background_shells.into(), "shell", "shells");
    match status {
        Status::Background => shells,
        Status::Done if session.background_shells > 0 => format!("Done · {shells}"),
        Status::Working
            if session.activity != AgentState::Working && !session.subagents.is_empty() =>
        {
            count(session.subagents.len(), "subagent", "subagents")
        }
        other => status_word(other).to_owned(),
    }
}

/// The mark for `status`: a dot, or a symbol per state.
pub fn status_icon(status: Status, style: StatusIndicators) -> &'static str {
    match (style, status) {
        (_, Status::Idle) => "○",
        (_, Status::Unknown) => "·",
        (StatusIndicators::Dots, _) => "●",
        (StatusIndicators::Symbols, Status::Working) => "◐",
        (StatusIndicators::Symbols, Status::Background) => "◌",
        (StatusIndicators::Symbols, Status::Done) => "✓",
        (StatusIndicators::Symbols, Status::Failed) => "×",
        (StatusIndicators::Symbols, Status::Question) => "?",
        (StatusIndicators::Symbols, Status::Plan) => "≡",
        (StatusIndicators::Symbols, Status::NeedsYou | Status::Approval) => "!",
    }
}

/// What a state says in words.
pub fn status_text(status: Status) -> &'static str {
    match status {
        Status::Approval => "Needs approval",
        Status::Question => "Awaiting input",
        Status::Plan => "Plan ready",
        Status::NeedsYou => "Needs you",
        Status::Failed => "Failed",
        Status::Working => "Working",
        Status::Background => "Running in the background",
        Status::Done => "Completed",
        Status::Idle => "Idle",
        Status::Unknown => "Unknown",
    }
}

impl Palette {
    /// The colour of `status`'s mark.
    pub fn status(&self, status: Status) -> Color {
        match status {
            Status::Approval | Status::NeedsYou => self.peach,
            Status::Question => self.blue,
            Status::Plan => self.mauve,
            Status::Failed => self.red,
            Status::Working => self.teal,
            Status::Done => self.green,
            Status::Background | Status::Idle | Status::Unknown => self.overlay0,
        }
    }

    /// Text on an accent background: the panel colour, or the terminal's
    /// black where panels keep its background, since its gray is too
    /// light to read on its blue.
    pub fn on_accent(&self) -> Color {
        match self.panel_bg {
            Color::Reset => Color::Black,
            colour => colour,
        }
    }

    fn set(&mut self, role: &str, colour: Color) {
        let slot = match role {
            "accent" => &mut self.accent,
            "panel_bg" => &mut self.panel_bg,
            "sidebar_bg" => &mut self.sidebar_bg,
            "active_row_bg" => &mut self.active_row_bg,
            "selection_bg" => &mut self.selection_bg,
            "surface0" => &mut self.surface0,
            "surface1" => &mut self.surface1,
            "surface_dim" => &mut self.surface_dim,
            "overlay0" => &mut self.overlay0,
            "overlay1" => &mut self.overlay1,
            "text" => &mut self.text,
            "subtext0" => &mut self.subtext0,
            "mauve" => &mut self.mauve,
            "green" => &mut self.green,
            "yellow" => &mut self.yellow,
            "red" => &mut self.red,
            "blue" => &mut self.blue,
            "teal" => &mut self.teal,
            "peach" => &mut self.peach,
            _ => return,
        };
        *slot = colour;
    }
}

/// The palette drawn. With no theme named, it is built from the terminal's
/// own colours ([`matching`]); a named theme follows `[theme]`, its light
/// or dark side picked by the terminal's background, else by `light`.
/// `[theme.custom]` goes over either.
pub fn palette(theme: &ThemeConfig, host: HostColors, light: bool) -> Palette {
    palette_for(theme, host, light, crate::term_caps::ColorDepth::Truecolor)
}

/// Like [`palette`], tailored to `depth`: when a terminal does not report
/// `OSC 10/11` colours, 256-colour and truecolor terminals receive stepped
/// dark/light surface shades instead of flat `DarkGray`, and all colours are
/// quantized to `depth`.
pub fn palette_for(
    theme: &ThemeConfig,
    host: HostColors,
    light: bool,
    depth: crate::term_caps::ColorDepth,
) -> Palette {
    let light = host.light().unwrap_or(light);
    let matched = theme.name.is_none() && !theme.auto_switch;
    let mut palette = if matched {
        matching_for(host, light, depth)
    } else {
        let name = theme.chosen(light);
        THEMES
            .iter()
            .find(|(n, _)| *n == name)
            .map_or(THEMES[0].1, |(_, p)| *p)
    };
    let mode = match (theme.auto_switch || matched, light) {
        (false, _) => None,
        (true, false) => Some(&theme.custom_dark),
        (true, true) => Some(&theme.custom_light),
    };
    for (role, text) in theme.custom.iter().chain(mode.into_iter().flatten()) {
        if let Some(colour) = parse_colour(text) {
            palette.set(role, colour);
        }
    }
    palette.quantized(depth)
}

/// A line for each `[theme.custom]` colour that cannot be read, which
/// the palette leaves out.
pub fn warnings(theme: &ThemeConfig) -> Vec<String> {
    [
        ("theme.custom", &theme.custom),
        ("theme.custom.dark", &theme.custom_dark),
        ("theme.custom.light", &theme.custom_light),
    ]
    .into_iter()
    .flat_map(|(table, colours)| {
        colours
            .iter()
            .filter(|(_, text)| parse_colour(text).is_none())
            .map(move |(role, text)| {
                format!("{table}.{role}: {text:?} is not a colour; use #rrggbb, rgb(r, g, b) or a colour name")
            })
    })
    .collect()
}

/// A palette in the terminal's own colours. Marks and highlights use its
/// 16 colours by number, and text its default colour, so they change the
/// moment the terminal's theme does. Panels and muted text are its text
/// colour mixed into its background, once it has said what they are;
/// until then they use its grays.
pub fn matching(host: HostColors) -> Palette {
    matching_for(host, false, crate::term_caps::ColorDepth::Ansi16)
}

/// A palette in the terminal's own colours at `depth`. When `host` carries
/// both text and background RGB (from `OSC 10/11`), surfaces are mixed from
/// them identically to Ghostty. When a terminal does not report `OSC 10/11`
/// (such as Terminal.app, tmux, or mosh), 256-colour and truecolor terminals
/// get stepped dark or `light` grayscale layers instead of flat `DarkGray`.
pub fn matching_for(host: HostColors, light: bool, depth: crate::term_caps::ColorDepth) -> Palette {
    let light = host.light().unwrap_or(light);
    let ansi = Palette {
        accent: Color::Blue,
        panel_bg: Color::Reset,
        sidebar_bg: Color::Reset,
        active_row_bg: Color::DarkGray,
        selection_bg: Color::DarkGray,
        surface0: Color::DarkGray,
        surface1: Color::DarkGray,
        surface_dim: Color::DarkGray,
        overlay0: Color::Gray,
        overlay1: Color::White,
        text: Color::Reset,
        subtext0: Color::Gray,
        mauve: Color::Magenta,
        green: Color::Green,
        yellow: Color::Yellow,
        red: Color::LightRed,
        blue: Color::Blue,
        teal: Color::Cyan,
        peach: Color::Yellow,
    };
    // 256-colour terminals (macOS Terminal.app, tmux, mosh) often ship a very
    // dark ANSI 4 (`Color::Blue`, e.g. #0000cc) that makes dark `on_accent()`
    // text unreadable even when the terminal answers `OSC 10/11`. Pick
    // explicit high-contrast 256-colour semantic hues for them while keeping
    // truecolor terminals' own ANSI palette untouched.
    let base = if depth == crate::term_caps::ColorDepth::Indexed256 {
        if light {
            Palette {
                accent: Color::Indexed(26),
                mauve: Color::Indexed(92),
                green: Color::Indexed(28),
                yellow: Color::Indexed(136),
                red: Color::Indexed(160),
                blue: Color::Indexed(26),
                teal: Color::Indexed(30),
                peach: Color::Indexed(166),
                ..ansi
            }
        } else {
            Palette {
                accent: Color::Indexed(111),
                mauve: Color::Indexed(183),
                green: Color::Indexed(114),
                yellow: Color::Indexed(221),
                red: Color::Indexed(210),
                blue: Color::Indexed(111),
                teal: Color::Indexed(116),
                peach: Color::Indexed(215),
                ..ansi
            }
        }
    } else {
        ansi
    };
    if let (Some(text), Some(back)) = (host.text, host.background) {
        // `percent` of the way from the background to the text colour.
        let mix = |percent: u16| blend(back, text, percent);
        return Palette {
            panel_bg: mix(6),
            active_row_bg: mix(10),
            selection_bg: mix(18),
            surface0: mix(14),
            surface1: mix(24),
            surface_dim: mix(8),
            overlay0: mix(45),
            overlay1: mix(60),
            subtext0: mix(75),
            ..base
        };
    }
    if depth == crate::term_caps::ColorDepth::Ansi16 {
        return base;
    }
    if light {
        Palette {
            accent: Color::Indexed(26),
            panel_bg: Color::Indexed(254),
            active_row_bg: Color::Indexed(253),
            selection_bg: Color::Indexed(251),
            surface0: Color::Indexed(252),
            surface1: Color::Indexed(250),
            surface_dim: Color::Indexed(254),
            overlay0: Color::Indexed(243),
            overlay1: Color::Indexed(240),
            subtext0: Color::Indexed(238),
            mauve: Color::Indexed(92),
            green: Color::Indexed(28),
            yellow: Color::Indexed(136),
            red: Color::Indexed(160),
            blue: Color::Indexed(26),
            teal: Color::Indexed(30),
            peach: Color::Indexed(166),
            ..base
        }
    } else {
        Palette {
            accent: Color::Indexed(111),
            panel_bg: Color::Indexed(234),
            active_row_bg: Color::Indexed(236),
            selection_bg: Color::Indexed(238),
            surface0: Color::Indexed(237),
            surface1: Color::Indexed(239),
            surface_dim: Color::Indexed(235),
            overlay0: Color::Indexed(244),
            overlay1: Color::Indexed(248),
            subtext0: Color::Indexed(250),
            mauve: Color::Indexed(183),
            green: Color::Indexed(114),
            yellow: Color::Indexed(221),
            red: Color::Indexed(210),
            blue: Color::Indexed(111),
            teal: Color::Indexed(116),
            peach: Color::Indexed(215),
            ..base
        }
    }
}

/// The backgrounds a diff marks its lines with: added and removed rows,
/// and the words a changed line changed, in a stronger shade.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiffTints {
    /// An added row.
    pub added: Color,
    /// A removed row.
    pub removed: Color,
    /// The words an added row changed.
    pub added_words: Color,
    /// The words a removed row changed.
    pub removed_words: Color,
}

impl DiffTints {
    /// Returns these tints quantized to `depth`.
    pub fn quantized(self, depth: crate::term_caps::ColorDepth) -> Self {
        let q = |c| crate::term_caps::quantize(c, depth);
        Self {
            added: q(self.added),
            removed: q(self.removed),
            added_words: q(self.added_words),
            removed_words: q(self.removed_words),
        }
    }
}

/// Green and red mixed into the terminal's background, so the rows read on
/// any theme. Until the terminal has said what its background is, or over
/// a link that does not pass the question on, they are mixed into a
/// typical dark or `light` one.
pub fn diff_tints(host: HostColors, light: bool) -> DiffTints {
    const GREEN: (u8, u8, u8) = (46, 160, 67);
    const RED: (u8, u8, u8) = (248, 81, 73);
    let light = host.light().unwrap_or(light);
    let back = host
        .background
        .unwrap_or(if light { (250, 250, 250) } else { (26, 27, 38) });
    let (row, words) = if light { (16, 34) } else { (20, 42) };
    DiffTints {
        added: blend(back, GREEN, row),
        removed: blend(back, RED, row),
        added_words: blend(back, GREEN, words),
        removed_words: blend(back, RED, words),
    }
}

/// `percent` of the way from `back` to `over`.
fn blend(back: (u8, u8, u8), over: (u8, u8, u8), percent: u16) -> Color {
    let part = |b: u8, o: u8| {
        let (b, o) = (u16::from(b), u16::from(o));
        let mixed = if o >= b {
            b + (o - b) * percent / 100
        } else {
            b - (b - o) * percent / 100
        };
        u8::try_from(mixed).unwrap_or(u8::MAX)
    };
    Color::Rgb(
        part(back.0, over.0),
        part(back.1, over.1),
        part(back.2, over.2),
    )
}

/// The host terminal's text and background colours, as it reports them
/// when asked; `None` until it answers, and always over a link that does
/// not pass the question on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HostColors {
    /// The default text colour.
    pub text: Option<(u8, u8, u8)>,
    /// The default background colour.
    pub background: Option<(u8, u8, u8)>,
}

impl HostColors {
    /// Whether the background is light, once known.
    pub fn light(&self) -> Option<bool> {
        self.background.map(|(r, g, b)| {
            u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114 >= 128_000
        })
    }

    /// `self` with one colour from a terminal's answer to [`QUERY`], such
    /// as `11;rgb:1212/1212/1212`; `None` when it is not one.
    pub fn with_reply(self, reply: &str) -> Option<Self> {
        let (which, value) = reply.split_once(';')?;
        let colour = reply_colour(value)?;
        match which {
            "10" => Some(Self {
                text: Some(colour),
                ..self
            }),
            "11" => Some(Self {
                background: Some(colour),
                ..self
            }),
            _ => None,
        }
    }
}

/// Asks the terminal for its text (OSC 10) and background (OSC 11)
/// colours.
pub const QUERY: &[u8] = b"\x1b]10;?\x1b\\\x1b]11;?\x1b\\";

/// A colour as terminals answer: `rgb:r/g/b` with one to four hex digits
/// each, or `#rgb` with as many.
fn reply_colour(value: &str) -> Option<(u8, u8, u8)> {
    let part = |digits: &str| {
        if digits.is_empty() || digits.len() > 4 {
            return None;
        }
        let value = u32::from_str_radix(digits, 16).ok()?;
        let max = (1u32 << (digits.len() * 4)) - 1;
        u8::try_from((value * 255 + max / 2) / max).ok()
    };
    if let Some(rgb) = value.strip_prefix("rgb:") {
        let parts: Vec<&str> = rgb.split('/').collect();
        return match parts[..] {
            [r, g, b] => Some((part(r)?, part(g)?, part(b)?)),
            _ => None,
        };
    }
    let hex = value.strip_prefix('#')?;
    let n = hex.len() / 3;
    if n == 0 || hex.len() != n * 3 || !hex.is_ascii() {
        return None;
    }
    Some((
        part(&hex[..n])?,
        part(&hex[n..2 * n])?,
        part(&hex[2 * n..])?,
    ))
}

/// Whether the terminal says its background is light: `COLORFGBG`'s last
/// field is 7 or 15 on a light background.
pub fn light_terminal(colorfgbg: Option<&str>) -> bool {
    colorfgbg
        .and_then(|v| v.rsplit(';').next())
        .is_some_and(|bg| matches!(bg.trim(), "7" | "15"))
}

/// A colour as Herdr writes one: `#rrggbb`, `#rgb`, `rgb(r, g, b)`, a
/// colour name, or `reset`.
pub fn parse_colour(text: &str) -> Option<Color> {
    let text = text.trim().to_lowercase();
    let hex = |s: &str| u8::from_str_radix(s, 16).ok();
    if let Some(h) = text.strip_prefix('#') {
        if !h.is_ascii() {
            return None;
        }
        return match h.len() {
            6 => Some(Color::Rgb(hex(&h[0..2])?, hex(&h[2..4])?, hex(&h[4..6])?)),
            3 => {
                let d = |i: usize| hex(&h[i..=i]).map(|v| v * 17);
                Some(Color::Rgb(d(0)?, d(1)?, d(2)?))
            }
            _ => None,
        };
    }
    if let Some(inner) = text.strip_prefix("rgb(").and_then(|s| s.strip_suffix(')')) {
        let parts: Vec<u8> = inner
            .split(',')
            .map(|p| p.trim().parse().ok())
            .collect::<Option<_>>()?;
        return match parts[..] {
            [r, g, b] => Some(Color::Rgb(r, g, b)),
            _ => None,
        };
    }
    Some(match text.as_str() {
        "reset" | "default" | "none" | "transparent" => Color::Reset,
        "black" => Color::Black,
        "red" => Color::Red,
        "green" => Color::Green,
        "yellow" => Color::Yellow,
        "blue" => Color::Blue,
        "magenta" => Color::Magenta,
        "cyan" => Color::Cyan,
        "gray" | "grey" => Color::Gray,
        "darkgray" | "darkgrey" | "dark-gray" | "dark-grey" => Color::DarkGray,
        "lightred" | "light-red" => Color::LightRed,
        "lightgreen" | "light-green" => Color::LightGreen,
        "lightyellow" | "light-yellow" => Color::LightYellow,
        "lightblue" | "light-blue" => Color::LightBlue,
        "lightmagenta" | "light-magenta" => Color::LightMagenta,
        "lightcyan" | "light-cyan" => Color::LightCyan,
        "white" => Color::White,
        _ => return None,
    })
}

/// The built-in themes; the first is the default.
pub const THEMES: [(&str, Palette); 18] = [
    (
        "catppuccin",
        Palette {
            accent: Color::Rgb(137, 180, 250),
            panel_bg: Color::Rgb(24, 24, 37),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(30, 30, 46),
            selection_bg: Color::Rgb(49, 50, 68),
            surface0: Color::Rgb(49, 50, 68),
            surface1: Color::Rgb(69, 71, 90),
            surface_dim: Color::Rgb(30, 30, 46),
            overlay0: Color::Rgb(108, 112, 134),
            overlay1: Color::Rgb(127, 132, 156),
            text: Color::Rgb(205, 214, 244),
            subtext0: Color::Rgb(166, 173, 200),
            mauve: Color::Rgb(203, 166, 247),
            green: Color::Rgb(166, 227, 161),
            yellow: Color::Rgb(249, 226, 175),
            red: Color::Rgb(243, 139, 168),
            blue: Color::Rgb(137, 180, 250),
            teal: Color::Rgb(148, 226, 213),
            peach: Color::Rgb(250, 179, 135),
        },
    ),
    (
        "catppuccin-latte",
        Palette {
            accent: Color::Rgb(30, 102, 245),
            panel_bg: Color::Rgb(239, 241, 245),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(230, 233, 239),
            selection_bg: Color::Rgb(189, 208, 245),
            surface0: Color::Rgb(204, 208, 218),
            surface1: Color::Rgb(188, 192, 204),
            surface_dim: Color::Rgb(230, 233, 239),
            overlay0: Color::Rgb(156, 160, 176),
            overlay1: Color::Rgb(140, 143, 161),
            text: Color::Rgb(76, 79, 105),
            subtext0: Color::Rgb(108, 111, 133),
            mauve: Color::Rgb(136, 57, 239),
            green: Color::Rgb(64, 160, 43),
            yellow: Color::Rgb(223, 142, 29),
            red: Color::Rgb(210, 15, 57),
            blue: Color::Rgb(30, 102, 245),
            teal: Color::Rgb(23, 146, 153),
            peach: Color::Rgb(254, 100, 11),
        },
    ),
    (
        "terminal",
        Palette {
            accent: Color::Blue,
            panel_bg: Color::Reset,
            sidebar_bg: Color::Reset,
            active_row_bg: Color::DarkGray,
            selection_bg: Color::Reset,
            surface0: Color::Reset,
            surface1: Color::DarkGray,
            surface_dim: Color::DarkGray,
            overlay0: Color::Gray,
            overlay1: Color::White,
            text: Color::Reset,
            subtext0: Color::Gray,
            mauve: Color::Gray,
            green: Color::Green,
            yellow: Color::Yellow,
            red: Color::LightRed,
            blue: Color::Blue,
            teal: Color::Cyan,
            peach: Color::Yellow,
        },
    ),
    (
        "tokyo-night",
        Palette {
            accent: Color::Rgb(122, 162, 247),
            panel_bg: Color::Rgb(26, 27, 38),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(35, 38, 54),
            selection_bg: Color::Rgb(45, 54, 80),
            surface0: Color::Rgb(36, 40, 59),
            surface1: Color::Rgb(65, 72, 104),
            surface_dim: Color::Rgb(26, 27, 38),
            overlay0: Color::Rgb(86, 95, 137),
            overlay1: Color::Rgb(105, 113, 150),
            text: Color::Rgb(192, 202, 245),
            subtext0: Color::Rgb(169, 177, 214),
            mauve: Color::Rgb(187, 154, 247),
            green: Color::Rgb(158, 206, 106),
            yellow: Color::Rgb(224, 175, 104),
            red: Color::Rgb(247, 118, 142),
            blue: Color::Rgb(122, 162, 247),
            teal: Color::Rgb(125, 207, 255),
            peach: Color::Rgb(255, 158, 100),
        },
    ),
    (
        "tokyo-night-day",
        Palette {
            accent: Color::Rgb(46, 125, 233),
            panel_bg: Color::Rgb(225, 226, 231),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(210, 211, 218),
            selection_bg: Color::Rgb(182, 202, 231),
            surface0: Color::Rgb(196, 200, 218),
            surface1: Color::Rgb(168, 174, 203),
            surface_dim: Color::Rgb(210, 211, 218),
            overlay0: Color::Rgb(137, 144, 179),
            overlay1: Color::Rgb(104, 112, 154),
            text: Color::Rgb(55, 96, 191),
            subtext0: Color::Rgb(97, 114, 176),
            mauve: Color::Rgb(120, 71, 189),
            green: Color::Rgb(88, 117, 57),
            yellow: Color::Rgb(140, 108, 62),
            red: Color::Rgb(245, 42, 101),
            blue: Color::Rgb(46, 125, 233),
            teal: Color::Rgb(17, 140, 116),
            peach: Color::Rgb(177, 92, 0),
        },
    ),
    (
        "dracula",
        Palette {
            accent: Color::Rgb(189, 147, 249),
            panel_bg: Color::Rgb(40, 42, 54),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(55, 60, 82),
            selection_bg: Color::Rgb(70, 63, 93),
            surface0: Color::Rgb(68, 71, 90),
            surface1: Color::Rgb(98, 114, 164),
            surface_dim: Color::Rgb(40, 42, 54),
            overlay0: Color::Rgb(98, 114, 164),
            overlay1: Color::Rgb(130, 140, 180),
            text: Color::Rgb(248, 248, 242),
            subtext0: Color::Rgb(210, 210, 220),
            mauve: Color::Rgb(255, 121, 198),
            green: Color::Rgb(80, 250, 123),
            yellow: Color::Rgb(241, 250, 140),
            red: Color::Rgb(255, 85, 85),
            blue: Color::Rgb(139, 233, 253),
            teal: Color::Rgb(139, 233, 253),
            peach: Color::Rgb(255, 184, 108),
        },
    ),
    (
        "nord",
        Palette {
            accent: Color::Rgb(136, 192, 208),
            panel_bg: Color::Rgb(46, 52, 64),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(67, 76, 94),
            selection_bg: Color::Rgb(64, 80, 93),
            surface0: Color::Rgb(59, 66, 82),
            surface1: Color::Rgb(67, 76, 94),
            surface_dim: Color::Rgb(46, 52, 64),
            overlay0: Color::Rgb(76, 86, 106),
            overlay1: Color::Rgb(100, 110, 130),
            text: Color::Rgb(236, 239, 244),
            subtext0: Color::Rgb(216, 222, 233),
            mauve: Color::Rgb(180, 142, 173),
            green: Color::Rgb(163, 190, 140),
            yellow: Color::Rgb(235, 203, 139),
            red: Color::Rgb(191, 97, 106),
            blue: Color::Rgb(129, 161, 193),
            teal: Color::Rgb(143, 188, 187),
            peach: Color::Rgb(208, 135, 112),
        },
    ),
    (
        "gruvbox",
        Palette {
            accent: Color::Rgb(215, 153, 33),
            panel_bg: Color::Rgb(40, 40, 40),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(50, 49, 48),
            selection_bg: Color::Rgb(75, 63, 39),
            surface0: Color::Rgb(60, 56, 54),
            surface1: Color::Rgb(80, 73, 69),
            surface_dim: Color::Rgb(40, 40, 40),
            overlay0: Color::Rgb(146, 131, 116),
            overlay1: Color::Rgb(168, 153, 132),
            text: Color::Rgb(235, 219, 178),
            subtext0: Color::Rgb(213, 196, 161),
            mauve: Color::Rgb(211, 134, 155),
            green: Color::Rgb(184, 187, 38),
            yellow: Color::Rgb(250, 189, 47),
            red: Color::Rgb(251, 73, 52),
            blue: Color::Rgb(131, 165, 152),
            teal: Color::Rgb(142, 192, 124),
            peach: Color::Rgb(254, 128, 25),
        },
    ),
    (
        "gruvbox-light",
        Palette {
            accent: Color::Rgb(7, 102, 120),
            panel_bg: Color::Rgb(251, 241, 199),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(242, 229, 188),
            selection_bg: Color::Rgb(235, 219, 178),
            surface0: Color::Rgb(235, 219, 178),
            surface1: Color::Rgb(213, 196, 161),
            surface_dim: Color::Rgb(242, 229, 188),
            overlay0: Color::Rgb(146, 131, 116),
            overlay1: Color::Rgb(124, 111, 100),
            text: Color::Rgb(60, 56, 54),
            subtext0: Color::Rgb(80, 73, 69),
            mauve: Color::Rgb(143, 63, 113),
            green: Color::Rgb(121, 116, 14),
            yellow: Color::Rgb(181, 118, 20),
            red: Color::Rgb(157, 0, 6),
            blue: Color::Rgb(7, 102, 120),
            teal: Color::Rgb(66, 123, 88),
            peach: Color::Rgb(175, 58, 3),
        },
    ),
    (
        "one-dark",
        Palette {
            accent: Color::Rgb(97, 175, 239),
            panel_bg: Color::Rgb(40, 44, 52),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(49, 54, 64),
            selection_bg: Color::Rgb(51, 70, 89),
            surface0: Color::Rgb(44, 49, 58),
            surface1: Color::Rgb(62, 68, 81),
            surface_dim: Color::Rgb(40, 44, 52),
            overlay0: Color::Rgb(92, 99, 112),
            overlay1: Color::Rgb(115, 122, 135),
            text: Color::Rgb(171, 178, 191),
            subtext0: Color::Rgb(150, 156, 168),
            mauve: Color::Rgb(198, 120, 221),
            green: Color::Rgb(152, 195, 121),
            yellow: Color::Rgb(229, 192, 123),
            red: Color::Rgb(224, 108, 117),
            blue: Color::Rgb(97, 175, 239),
            teal: Color::Rgb(86, 182, 194),
            peach: Color::Rgb(209, 154, 102),
        },
    ),
    (
        "one-light",
        Palette {
            accent: Color::Rgb(64, 120, 242),
            panel_bg: Color::Rgb(250, 250, 250),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(216, 219, 226),
            selection_bg: Color::Rgb(205, 219, 248),
            surface0: Color::Rgb(240, 240, 241),
            surface1: Color::Rgb(229, 229, 230),
            surface_dim: Color::Rgb(245, 245, 246),
            overlay0: Color::Rgb(160, 161, 167),
            overlay1: Color::Rgb(104, 107, 119),
            text: Color::Rgb(56, 58, 66),
            subtext0: Color::Rgb(104, 107, 119),
            mauve: Color::Rgb(166, 38, 164),
            green: Color::Rgb(80, 161, 79),
            yellow: Color::Rgb(193, 132, 1),
            red: Color::Rgb(228, 86, 73),
            blue: Color::Rgb(64, 120, 242),
            teal: Color::Rgb(1, 132, 188),
            peach: Color::Rgb(152, 104, 1),
        },
    ),
    (
        "solarized",
        Palette {
            accent: Color::Rgb(38, 139, 210),
            panel_bg: Color::Rgb(0, 43, 54),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(22, 75, 87),
            selection_bg: Color::Rgb(8, 62, 85),
            surface0: Color::Rgb(7, 54, 66),
            surface1: Color::Rgb(88, 110, 117),
            surface_dim: Color::Rgb(0, 43, 54),
            overlay0: Color::Rgb(88, 110, 117),
            overlay1: Color::Rgb(101, 123, 131),
            text: Color::Rgb(147, 161, 161),
            subtext0: Color::Rgb(131, 148, 150),
            mauve: Color::Rgb(211, 54, 130),
            green: Color::Rgb(133, 153, 0),
            yellow: Color::Rgb(181, 137, 0),
            red: Color::Rgb(220, 50, 47),
            blue: Color::Rgb(38, 139, 210),
            teal: Color::Rgb(42, 161, 152),
            peach: Color::Rgb(203, 75, 22),
        },
    ),
    (
        "solarized-light",
        Palette {
            accent: Color::Rgb(38, 139, 210),
            panel_bg: Color::Rgb(253, 246, 227),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(238, 232, 213),
            selection_bg: Color::Rgb(201, 220, 223),
            surface0: Color::Rgb(238, 232, 213),
            surface1: Color::Rgb(147, 161, 161),
            surface_dim: Color::Rgb(238, 232, 213),
            overlay0: Color::Rgb(147, 161, 161),
            overlay1: Color::Rgb(88, 110, 117),
            text: Color::Rgb(101, 123, 131),
            subtext0: Color::Rgb(131, 148, 150),
            mauve: Color::Rgb(211, 54, 130),
            green: Color::Rgb(133, 153, 0),
            yellow: Color::Rgb(181, 137, 0),
            red: Color::Rgb(220, 50, 47),
            blue: Color::Rgb(38, 139, 210),
            teal: Color::Rgb(42, 161, 152),
            peach: Color::Rgb(203, 75, 22),
        },
    ),
    (
        "kanagawa",
        Palette {
            accent: Color::Rgb(126, 156, 216),
            panel_bg: Color::Rgb(31, 31, 40),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(54, 54, 70),
            selection_bg: Color::Rgb(50, 56, 75),
            surface0: Color::Rgb(42, 42, 55),
            surface1: Color::Rgb(54, 54, 70),
            surface_dim: Color::Rgb(31, 31, 40),
            overlay0: Color::Rgb(114, 113, 105),
            overlay1: Color::Rgb(135, 134, 125),
            text: Color::Rgb(220, 215, 186),
            subtext0: Color::Rgb(200, 195, 170),
            mauve: Color::Rgb(149, 127, 184),
            green: Color::Rgb(118, 148, 106),
            yellow: Color::Rgb(192, 163, 110),
            red: Color::Rgb(195, 64, 67),
            blue: Color::Rgb(126, 156, 216),
            teal: Color::Rgb(127, 180, 202),
            peach: Color::Rgb(255, 160, 102),
        },
    ),
    (
        "kanagawa-lotus",
        Palette {
            accent: Color::Rgb(77, 105, 155),
            panel_bg: Color::Rgb(242, 236, 188),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(213, 206, 163),
            selection_bg: Color::Rgb(220, 213, 172),
            surface0: Color::Rgb(220, 213, 172),
            surface1: Color::Rgb(201, 203, 209),
            surface_dim: Color::Rgb(213, 206, 163),
            overlay0: Color::Rgb(160, 156, 172),
            overlay1: Color::Rgb(138, 137, 128),
            text: Color::Rgb(84, 84, 100),
            subtext0: Color::Rgb(67, 67, 108),
            mauve: Color::Rgb(98, 76, 131),
            green: Color::Rgb(111, 137, 78),
            yellow: Color::Rgb(119, 113, 63),
            red: Color::Rgb(200, 64, 83),
            blue: Color::Rgb(77, 105, 155),
            teal: Color::Rgb(78, 140, 162),
            peach: Color::Rgb(204, 109, 0),
        },
    ),
    (
        "rose-pine",
        Palette {
            accent: Color::Rgb(196, 167, 231),
            panel_bg: Color::Rgb(25, 23, 36),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(38, 35, 58),
            selection_bg: Color::Rgb(59, 52, 75),
            surface0: Color::Rgb(31, 29, 46),
            surface1: Color::Rgb(38, 35, 58),
            surface_dim: Color::Rgb(38, 35, 58),
            overlay0: Color::Rgb(110, 106, 134),
            overlay1: Color::Rgb(144, 140, 170),
            text: Color::Rgb(224, 222, 244),
            subtext0: Color::Rgb(200, 197, 220),
            mauve: Color::Rgb(196, 167, 231),
            green: Color::Rgb(49, 116, 143),
            yellow: Color::Rgb(246, 193, 119),
            red: Color::Rgb(235, 111, 146),
            blue: Color::Rgb(49, 116, 143),
            teal: Color::Rgb(156, 207, 216),
            peach: Color::Rgb(234, 154, 151),
        },
    ),
    (
        "rose-pine-dawn",
        Palette {
            accent: Color::Rgb(144, 122, 169),
            panel_bg: Color::Rgb(250, 244, 237),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(227, 217, 207),
            selection_bg: Color::Rgb(242, 233, 225),
            surface0: Color::Rgb(242, 233, 225),
            surface1: Color::Rgb(255, 250, 243),
            surface_dim: Color::Rgb(242, 233, 225),
            overlay0: Color::Rgb(152, 147, 165),
            overlay1: Color::Rgb(121, 117, 147),
            text: Color::Rgb(70, 66, 97),
            subtext0: Color::Rgb(121, 117, 147),
            mauve: Color::Rgb(144, 122, 169),
            green: Color::Rgb(40, 105, 131),
            yellow: Color::Rgb(234, 157, 52),
            red: Color::Rgb(180, 99, 122),
            blue: Color::Rgb(40, 105, 131),
            teal: Color::Rgb(86, 148, 159),
            peach: Color::Rgb(215, 130, 126),
        },
    ),
    (
        "vesper",
        Palette {
            accent: Color::Rgb(255, 199, 153),
            panel_bg: Color::Rgb(26, 26, 26),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(16, 16, 16),
            selection_bg: Color::Rgb(35, 35, 35),
            surface0: Color::Rgb(35, 35, 35),
            surface1: Color::Rgb(40, 40, 40),
            surface_dim: Color::Rgb(16, 16, 16),
            overlay0: Color::Rgb(92, 92, 92),
            overlay1: Color::Rgb(126, 126, 126),
            text: Color::Rgb(255, 255, 255),
            subtext0: Color::Rgb(160, 160, 160),
            mauve: Color::Rgb(255, 209, 168),
            green: Color::Rgb(153, 255, 228),
            yellow: Color::Rgb(255, 199, 153),
            red: Color::Rgb(255, 128, 128),
            blue: Color::Rgb(176, 176, 176),
            teal: Color::Rgb(102, 221, 204),
            peach: Color::Rgb(255, 199, 153),
        },
    ),
];

#[cfg(test)]
mod tests {
    use super::parse_colour;

    #[test]
    fn a_colour_with_a_non_ascii_character_is_refused() {
        assert_eq!(parse_colour("#aé123"), None);
        assert_eq!(parse_colour("#é1"), None);
    }
}
