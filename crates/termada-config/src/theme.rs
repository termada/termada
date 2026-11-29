//! `[theme]`: which built-in palette draws the window, read the way Herdr
//! reads it so a Herdr config looks the same in Termada.
//!
//! Adapted from Herdr 0.9.3 (`src/config/theme.rs`, `src/app/mod.rs`;
//! Apache-2.0). Changed: read by Termada's config reader, with the custom
//! colours kept as text until drawn.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// `[theme]`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ThemeConfig {
    /// A built-in theme, or a file in the `themes` folder beside the
    /// config; `catppuccin` when unset.
    pub name: Option<String>,
    /// The built-in theme that `name`'s file builds on.
    pub base: Option<&'static str>,
    /// Follow the terminal's light or dark appearance.
    pub auto_switch: bool,
    /// The theme `auto_switch` uses on a dark terminal.
    pub dark_name: Option<String>,
    /// The theme `auto_switch` uses on a light terminal.
    pub light_name: Option<String>,
    /// `[theme.custom]`: colours by palette role, over the theme's.
    pub custom: BTreeMap<String, String>,
    /// `[theme.custom.dark]`: over `custom`, on a dark terminal.
    pub custom_dark: BTreeMap<String, String>,
    /// `[theme.custom.light]`: over `custom`, on a light terminal.
    pub custom_light: BTreeMap<String, String>,
}

/// The built-in themes, by the names a config gives them.
pub const THEME_NAMES: [&str; 18] = [
    "catppuccin",
    "catppuccin-latte",
    "terminal",
    "tokyo-night",
    "tokyo-night-day",
    "dracula",
    "nord",
    "gruvbox",
    "gruvbox-light",
    "one-dark",
    "one-light",
    "solarized",
    "solarized-light",
    "kanagawa",
    "kanagawa-lotus",
    "rose-pine",
    "rose-pine-dawn",
    "vesper",
];

/// The palette roles `[theme.custom]` may set.
pub const ROLES: [&str; 19] = [
    "accent",
    "panel_bg",
    "sidebar_bg",
    "active_row_bg",
    "selection_bg",
    "surface0",
    "surface1",
    "surface_dim",
    "overlay0",
    "overlay1",
    "text",
    "subtext0",
    "mauve",
    "green",
    "yellow",
    "red",
    "blue",
    "teal",
    "peach",
];

/// A theme's name as listed in [`THEME_NAMES`], from any spelling Herdr
/// takes (`Tokyo Night`, `tokyonight`, `latte`); `None` when unknown.
pub fn canonical_theme(name: &str) -> Option<&'static str> {
    let name = name.to_lowercase().replace([' ', '_'], "-");
    let found = match name.as_str() {
        "catppuccin-mocha" => "catppuccin",
        "latte" | "light" => "catppuccin-latte",
        "tokyonight" => "tokyo-night",
        "tokyo-day" | "tokyonight-day" => "tokyo-night-day",
        "gruvbox-dark" => "gruvbox",
        "onedark" => "one-dark",
        "onelight" => "one-light",
        "solarized-dark" => "solarized",
        "lotus" => "kanagawa-lotus",
        "rosepine" => "rose-pine",
        "rosepine-dawn" | "dawn" => "rose-pine-dawn",
        other => other,
    };
    THEME_NAMES.into_iter().find(|t| *t == found)
}

/// Where theme `name` lives as a file, beside the config at `config`.
/// `None` for a built-in theme, or a name that could leave the folder.
pub fn theme_file(config: &Path, name: &str) -> Option<PathBuf> {
    let plain = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    (plain && canonical_theme(name).is_none())
        .then(|| {
            config
                .parent()
                .map(|dir| dir.join("themes").join(format!("{name}.toml")))
        })
        .flatten()
}

/// The names of the theme files beside the config at `config`, sorted.
pub fn theme_files(config: &Path) -> Vec<String> {
    let Some(dir) = config.parent().map(|dir| dir.join("themes")) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let file = entry.path();
            let name = file.file_stem()?.to_str()?.to_owned();
            (file.extension()? == "toml" && theme_file(config, &name).is_some()).then_some(name)
        })
        .collect();
    names.sort();
    names
}

/// The dark and light themes of `name`'s family, the defaults for
/// `dark_name` and `light_name`.
pub fn theme_siblings(name: &str) -> (&'static str, &'static str) {
    let family = [
        ("catppuccin", "catppuccin-latte"),
        ("tokyo-night", "tokyo-night-day"),
        ("gruvbox", "gruvbox-light"),
        ("one-dark", "one-light"),
        ("solarized", "solarized-light"),
        ("kanagawa", "kanagawa-lotus"),
        ("rose-pine", "rose-pine-dawn"),
    ];
    let Some(name) = canonical_theme(name) else {
        return ("catppuccin", "catppuccin-latte");
    };
    family
        .into_iter()
        .find(|(dark, light)| *dark == name || *light == name)
        .unwrap_or((name, name))
}

impl ThemeConfig {
    /// The theme drawn: `name`, or with `auto_switch` the dark or light
    /// one; unknown names fall back to Catppuccin.
    pub fn chosen(&self, light: bool) -> &'static str {
        let manual = self.base.or(self.name.as_deref()).unwrap_or("catppuccin");
        let (dark, bright) = theme_siblings(manual);
        let (name, fallback) = match (self.auto_switch, light) {
            (false, _) => (manual, "catppuccin"),
            (true, false) => (self.dark_name.as_deref().unwrap_or(dark), "catppuccin"),
            (true, true) => (
                self.light_name.as_deref().unwrap_or(bright),
                "catppuccin-latte",
            ),
        };
        canonical_theme(name).unwrap_or(fallback)
    }
}
