//! What a plugin draws in the window: rows of styled text from its
//! command, drawn by whichever client shows them.

use serde::{Deserialize, Serialize};

/// The most rows a view keeps.
pub const MAX_ROWS: usize = 200;
/// The most spans a row keeps.
pub const MAX_SPANS: usize = 16;
/// The most characters a span keeps.
pub const MAX_TEXT: usize = 200;

/// A span's colour, from the window's theme.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tone {
    #[default]
    Plain,
    Muted,
    Accent,
    Good,
    Warn,
    Bad,
}

/// A run of text in one style.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewSpan {
    pub text: String,
    #[serde(default)]
    pub tone: Tone,
    #[serde(default)]
    pub bold: bool,
    /// The id of the plugin's action a click on this span runs.
    #[serde(default)]
    pub action: Option<String>,
}

/// One state of a plugin's view.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginView {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub rows: Vec<Vec<ViewSpan>>,
}
