//! What clients draw and what they send back: screen frames and input.
//!
//! Clients never parse PTY output. The daemon runs each pane's terminal
//! emulator and sends the resulting cells.

use serde::{Deserialize, Serialize};

use crate::ids::PaneId;

/// A grid size in cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Size {
    /// Columns.
    pub cols: u16,
    /// Rows.
    pub rows: u16,
}

/// A cell colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Color {
    /// The terminal's default foreground or background.
    #[default]
    Default,
    /// One of the 256 palette colours.
    Indexed(u8),
    /// A true colour.
    Rgb(u8, u8, u8),
}

/// Text attribute bits for [`Style::attrs`].
pub mod attr {
    /// Bold.
    pub const BOLD: u16 = 1;
    /// Italic.
    pub const ITALIC: u16 = 1 << 1;
    /// Single underline.
    pub const UNDERLINE: u16 = 1 << 2;
    /// Strikethrough.
    pub const STRIKETHROUGH: u16 = 1 << 3;
    /// Swap foreground and background.
    pub const INVERSE: u16 = 1 << 4;
    /// Faint (dim).
    pub const FAINT: u16 = 1 << 5;
    /// Blink.
    pub const BLINK: u16 = 1 << 6;
    /// Invisible.
    pub const INVISIBLE: u16 = 1 << 7;
    /// Double underline.
    pub const DOUBLE_UNDERLINE: u16 = 1 << 8;
    /// Curly underline.
    pub const CURLY_UNDERLINE: u16 = 1 << 9;
    /// Overline.
    pub const OVERLINE: u16 = 1 << 10;
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// How a cell is drawn. Field names are short because a full frame carries
/// one per cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Style {
    /// Foreground.
    #[serde(rename = "f", default, skip_serializing_if = "is_default")]
    pub fg: Color,
    /// Background.
    #[serde(rename = "b", default, skip_serializing_if = "is_default")]
    pub bg: Color,
    /// Bits from [`attr`].
    #[serde(rename = "a", default, skip_serializing_if = "is_default")]
    pub attrs: u16,
}

/// One cell. A wide character occupies its cell with `width: 2`, followed by
/// a spacer cell with `width: 0` and empty text.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Cell {
    /// The grapheme drawn here; empty for a blank or a wide-character spacer.
    #[serde(rename = "t", default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// 0 for a spacer, 1 for a normal cell, 2 for a wide character.
    #[serde(rename = "w", default = "one", skip_serializing_if = "is_one")]
    pub width: u8,
    /// How the cell is drawn.
    #[serde(rename = "s", default, skip_serializing_if = "is_default")]
    pub style: Style,
}

fn one() -> u8 {
    1
}

fn is_one(width: &u8) -> bool {
    *width == 1
}

impl Cell {
    /// A blank cell with the given style.
    pub fn blank(style: Style) -> Self {
        Self {
            text: String::new(),
            width: 1,
            style,
        }
    }
}

/// One screen row.
pub type Row = Vec<Cell>;

/// The text of `row` with one character per cell column (a wide
/// character's spacer adds nothing), and the column each character starts.
pub fn screen_row_text(row: &Row) -> (String, Vec<u16>) {
    let mut text = String::new();
    let mut starts = Vec::new();
    let mut col = 0u16;
    for cell in row.iter().filter(|c| c.width != 0) {
        let mut chars = cell.text.chars();
        text.push(chars.next().unwrap_or(' '));
        starts.push(col);
        col = col.saturating_add(u16::from(cell.width.max(1)));
    }
    (text, starts)
}

/// A link on a pane's view: an OSC 8 link the program set, or a URL in
/// its text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneLink {
    /// Where it goes.
    pub url: String,
    /// The row of the view it is on.
    pub row: u16,
    /// Its first column.
    pub start_col: u16,
    /// Its last column.
    pub end_col: u16,
    /// Lines the view was scrolled back from the bottom.
    pub scroll_offset: u32,
}

/// Cursor shapes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CursorShape {
    /// A block.
    #[default]
    Block,
    /// A vertical bar.
    Bar,
    /// An underline.
    Underline,
}

/// Where and how the cursor is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CursorState {
    /// Column.
    pub x: u16,
    /// Row.
    pub y: u16,
    /// Whether the cursor is shown.
    pub visible: bool,
    /// Shape.
    pub shape: CursorShape,
    /// Whether it blinks.
    pub blink: bool,
}

/// The visible screen of one pane, or the rows of it that changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenFrame {
    pub pane: PaneId,
    /// The pane's terminal size.
    pub size: Size,
    /// True when `rows` holds every row and the client should replace its copy.
    pub full: bool,
    /// Changed rows, by index.
    pub rows: Vec<(u16, Row)>,
    /// Row indices that soft-wrap onto the following row.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wrapped_rows: Vec<u16>,
    /// Cursor.
    pub cursor: CursorState,
    /// The title the program set, if any.
    pub title: Option<String>,
    /// Whether the program asked for mouse events.
    pub mouse_tracking: bool,
    /// Lines scrolled back from the bottom (0 when following output).
    pub scroll_offset: u32,
    /// The program's exit code once it ended.
    pub exited: Option<i32>,
    /// Lines of history above the screen; none on the alternate screen.
    #[serde(default)]
    pub history: u32,
    /// True while the program shows the alternate screen.
    #[serde(default)]
    pub alt_screen: bool,
    /// That program is a chat, whose text a narrower window can wrap.
    #[serde(default)]
    pub reflow_alt: bool,
    /// The Kitty graphics images on the screen, while `[terminal]
    /// kitty_graphics` is on; their pixels come by `Query::Image`.
    #[serde(default)]
    pub images: Vec<ImagePlacement>,
    /// This frame's number on a Termada Link connection; 0 on a stream,
    /// where frames arrive in order.
    #[serde(default)]
    pub number: u64,
    /// The acknowledged frame these rows are a diff against; 0 with `full`.
    #[serde(default)]
    pub base: u64,
}

/// Modifier key bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
pub struct Mods(pub u8);

impl Mods {
    /// No modifiers.
    pub const NONE: Self = Self(0);
    /// Shift.
    pub const SHIFT: Self = Self(1);
    /// Alt (Option).
    pub const ALT: Self = Self(1 << 1);
    /// Control.
    pub const CTRL: Self = Self(1 << 2);
    /// Super (Command).
    pub const SUPER: Self = Self(1 << 3);

    /// True when every bit of `other` is set.
    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// True when no modifier is set.
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// These modifiers without `other`.
    pub fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }
}

impl std::ops::BitOr for Mods {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

/// A key, independent of any terminal encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KeyCode {
    /// A character key, as the layout produced it.
    Char(char),
    /// Enter.
    Enter,
    /// Tab.
    Tab,
    /// Shift+Tab as reported by terminals without the kitty protocol.
    BackTab,
    /// Backspace.
    Backspace,
    /// Escape.
    Esc,
    /// Up arrow.
    Up,
    /// Down arrow.
    Down,
    /// Left arrow.
    Left,
    /// Right arrow.
    Right,
    /// Home.
    Home,
    /// End.
    End,
    /// Page up.
    PageUp,
    /// Page down.
    PageDown,
    /// Insert.
    Insert,
    /// Delete.
    Delete,
    /// A function key, 1 to 24.
    F(u8),
}

/// Press, repeat, or release.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
pub enum KeyKind {
    /// Pressed.
    #[default]
    Press,
    /// Auto-repeat.
    Repeat,
    /// Released (kitty protocol only).
    Release,
}

/// One key event from the user's terminal.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KeyInput {
    /// The key.
    pub code: KeyCode,
    /// Modifiers held.
    pub mods: Mods,
    /// Press, repeat, or release.
    pub kind: KeyKind,
    /// Text the key produced, when the host terminal reported it.
    pub text: Option<String>,
    /// The shifted character, when the host terminal reported it.
    pub shifted: Option<char>,
}

impl KeyInput {
    /// A key press with modifiers.
    pub fn new(code: KeyCode, mods: Mods) -> Self {
        Self {
            code,
            mods,
            kind: KeyKind::Press,
            text: None,
            shifted: None,
        }
    }

    /// A key press with no modifiers.
    pub fn press(code: KeyCode) -> Self {
        Self::new(code, Mods::NONE)
    }
}

impl std::str::FromStr for KeyInput {
    type Err = String;

    /// A key by name, tmux style: `a`, `Enter`, `C-c`, `M-x`, `S-Tab`, `F5`.
    /// Prefixes `C-`, `M-` (or `A-`), `S-`, and `D-` hold Control, Alt,
    /// Shift, and Super.
    fn from_str(name: &str) -> Result<Self, Self::Err> {
        let mut mods = Mods::NONE;
        let mut rest = name;
        while let Some((prefix, tail)) = rest.split_once('-')
            && !tail.is_empty()
        {
            mods = mods
                | match prefix {
                    "C" => Mods::CTRL,
                    "M" | "A" => Mods::ALT,
                    "S" => Mods::SHIFT,
                    "D" => Mods::SUPER,
                    _ => break,
                };
            rest = tail;
        }
        let code = match rest {
            "Enter" | "Return" => KeyCode::Enter,
            "Tab" => KeyCode::Tab,
            "BTab" | "BackTab" => KeyCode::BackTab,
            "BSpace" | "Backspace" => KeyCode::Backspace,
            "Escape" | "Esc" => KeyCode::Esc,
            "Space" => KeyCode::Char(' '),
            "Up" => KeyCode::Up,
            "Down" => KeyCode::Down,
            "Left" => KeyCode::Left,
            "Right" => KeyCode::Right,
            "Home" => KeyCode::Home,
            "End" => KeyCode::End,
            "PageUp" | "PgUp" | "PPage" => KeyCode::PageUp,
            "PageDown" | "PgDn" | "NPage" => KeyCode::PageDown,
            "Insert" | "IC" => KeyCode::Insert,
            "Delete" | "Del" | "DC" => KeyCode::Delete,
            other => {
                let mut chars = other.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) => KeyCode::Char(c),
                    _ => match other.strip_prefix('F').and_then(|n| n.parse::<u8>().ok()) {
                        Some(n @ 1..=24) => KeyCode::F(n),
                        _ => {
                            return Err(format!(
                                "unknown key {name:?}; use a character, a name such as Enter, \
                                 Tab, Escape, Up, or F5, with C-, M-, or S- for modifiers"
                            ));
                        }
                    },
                }
            }
        };
        Ok(Self::new(code, mods))
    }
}

/// Mouse buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseButton {
    /// Left.
    Left,
    /// Middle.
    Middle,
    /// Right.
    Right,
}

/// What the mouse did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseKind {
    /// Button pressed.
    Down(MouseButton),
    /// Button released.
    Up(MouseButton),
    /// Moved with a button held.
    Drag(MouseButton),
    /// Moved with no button held.
    Moved,
    /// Wheel up.
    ScrollUp,
    /// Wheel down.
    ScrollDown,
}

/// A mouse event at a position inside a pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MouseInput {
    /// What happened.
    pub kind: MouseKind,
    /// Column inside the pane.
    pub col: u16,
    /// Row inside the pane.
    pub row: u16,
    /// Modifiers held.
    pub mods: Mods,
}

/// Input for one pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputEvent {
    /// A key.
    Key(KeyInput),
    /// A mouse event.
    Mouse(MouseInput),
    /// Pasted text.
    Paste(String),
    /// The pane gained (true) or lost focus.
    Focus(bool),
}

/// A Kitty graphics image placed on a pane's screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ImagePlacement {
    /// The image's number in the pane.
    pub image: u32,
    /// The placement's number within the image.
    pub placement: u32,
    /// Changes whenever the image's pixels do.
    pub fingerprint: u64,
    /// Above the text from 0 up, below it under 0.
    pub z: i32,
    /// The screen column of its first cell; negative when it starts left
    /// of the screen.
    pub col: i32,
    /// The screen row of its first cell; negative when it starts above.
    pub row: i32,
    /// Columns it covers.
    pub cols: u32,
    /// Rows it covers.
    pub rows: u32,
    /// The part of the image shown, in its pixels: left, top, width and
    /// height.
    pub source: [u32; 4],
}

/// How an image's pixels are laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageFormat {
    /// Three bytes a pixel.
    Rgb,
    /// Four bytes a pixel.
    Rgba,
    /// A PNG file.
    Png,
}

/// One image's pixels, the answer to `Query::Image`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageData {
    /// Which version of the image these are.
    pub fingerprint: u64,
    /// The layout.
    pub format: ImageFormat,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// The pixels.
    #[serde(with = "serde_bytes")]
    pub data: Vec<u8>,
}
