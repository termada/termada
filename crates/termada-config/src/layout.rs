//! `layout.toml`, beside the config file: named arrangements of plugin
//! views around the panes, and the choice among them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The smallest size a dock can ask for.
const MIN_DOCK: u16 = 1;
/// The arrangement at the top of `layout.toml`.
pub const DEFAULT_LAYOUT: &str = "default";
/// Termada's own window, whatever `layout.toml` says.
pub const BUILT_IN_LAYOUT: &str = "built-in";

/// An edge of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

/// A plugin view along one edge.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dock {
    /// `plugin.view`.
    pub view: String,
    pub side: Side,
    /// Columns at the left or right, rows at the top or bottom.
    pub size: u16,
    /// Shown only in windows at least this many columns wide.
    #[serde(default)]
    pub min_width: u16,
}

/// A region of an `arrange` tree. A size is columns inside `columns` and
/// rows inside `rows`; regions without one share what is left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    /// Termada's sidebar, tabs and panes.
    Main,
    View {
        view: String,
        size: Option<u16>,
    },
    Rows {
        items: Vec<Node>,
        size: Option<u16>,
    },
    Columns {
        items: Vec<Node>,
        size: Option<u16>,
    },
    /// Views sharing one region, one shown at a time.
    Stack {
        views: Vec<String>,
        size: Option<u16>,
    },
}

impl Node {
    /// The size it asks for.
    pub fn size(&self) -> Option<u16> {
        match self {
            Self::Main => None,
            Self::View { size, .. }
            | Self::Rows { size, .. }
            | Self::Columns { size, .. }
            | Self::Stack { size, .. } => *size,
        }
    }

    fn mains(&self) -> usize {
        match self {
            Self::Main => 1,
            Self::Rows { items, .. } | Self::Columns { items, .. } => {
                items.iter().map(Self::mains).sum()
            }
            Self::View { .. } | Self::Stack { .. } => 0,
        }
    }
}

/// One way to arrange the window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Arrangement {
    /// The `plugin.view` drawn in the sidebar's place.
    pub sidebar: Option<String>,
    /// The `plugin.view` drawn in the tab bar's place.
    pub tabs: Option<String>,
    /// The `plugin.view` kept on a status row.
    pub status: Option<String>,
    pub docks: Vec<Dock>,
    pub arrange: Option<Node>,
}

static BUILT_IN: Arrangement = Arrangement {
    sidebar: None,
    tabs: None,
    status: None,
    docks: Vec::new(),
    arrange: None,
};

/// An arrangement from a `[[layout]]` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedLayout {
    pub name: String,
    /// With a width set, it applies by itself in windows at least this wide.
    pub min_width: u16,
    pub arrangement: Arrangement,
}

/// What `layout.toml` asks for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WindowLayout {
    pub base: Arrangement,
    pub layouts: Vec<NamedLayout>,
}

impl WindowLayout {
    /// The layout in force in a window `width` columns wide: the one
    /// `chosen` while it fits, else the widest that applies by itself.
    pub fn active_name<'a>(&'a self, chosen: Option<&str>, width: u16) -> &'a str {
        let fitting = || self.layouts.iter().filter(|l| l.min_width <= width);
        match chosen {
            Some(BUILT_IN_LAYOUT) => BUILT_IN_LAYOUT,
            Some(DEFAULT_LAYOUT) => DEFAULT_LAYOUT,
            Some(name) if fitting().any(|l| l.name == name) => fitting()
                .find(|l| l.name == name)
                .map_or(DEFAULT_LAYOUT, |l| l.name.as_str()),
            _ => fitting()
                .filter(|l| l.min_width > 0)
                .max_by_key(|l| l.min_width)
                .map_or(DEFAULT_LAYOUT, |l| l.name.as_str()),
        }
    }

    /// The arrangement in force in a window `width` columns wide.
    pub fn arrangement(&self, chosen: Option<&str>, width: u16) -> &Arrangement {
        match self.active_name(chosen, width) {
            BUILT_IN_LAYOUT => &BUILT_IN,
            DEFAULT_LAYOUT => &self.base,
            name => self
                .layouts
                .iter()
                .find(|l| l.name == name)
                .map_or(&self.base, |l| &l.arrangement),
        }
    }

    /// The layouts a window `width` columns wide can switch between.
    pub fn names(&self, width: u16) -> Vec<&str> {
        std::iter::once(DEFAULT_LAYOUT)
            .chain(
                self.layouts
                    .iter()
                    .filter(|l| l.min_width <= width)
                    .map(|l| l.name.as_str()),
            )
            .chain(std::iter::once(BUILT_IN_LAYOUT))
            .collect()
    }
}

/// The layout chosen on this machine and the view each stack shows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutChoice {
    #[serde(default)]
    pub layout: Option<String>,
    #[serde(default)]
    pub stacks: BTreeMap<String, usize>,
}

/// Where the layout file lives.
pub fn layout_path() -> Option<PathBuf> {
    crate::config_path()?
        .parent()
        .map(|d| d.join("layout.toml"))
}

/// Where the layout choice lives.
pub fn layout_choice_path() -> Option<PathBuf> {
    crate::dirs().map(|d| d.state.join("layout-choice.toml"))
}

/// The choice at `path`; no file is no choice.
pub fn load_layout_choice(path: &Path) -> Result<LayoutChoice, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(LayoutChoice::default()),
        Err(e) => Err(e.to_string()),
    }
}

/// Writes `choice` to `path`.
pub fn save_layout_choice(path: &Path, choice: &LayoutChoice) -> Result<(), String> {
    let text = toml::to_string(choice).map_err(|e| e.to_string())?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, text).map_err(|e| e.to_string())
}

fn view_name(name: &str) -> Result<(), String> {
    match name.rsplit_once('.') {
        Some((plugin, view)) if !plugin.is_empty() && !view.is_empty() => Ok(()),
        _ => Err(format!("{name:?} is not a view: write plugin.view")),
    }
}

fn node_size(text: &str) -> Result<(Option<u16>, &str), String> {
    let text = text.trim_start();
    let Some(rest) = text.strip_prefix(':') else {
        return Ok((None, text));
    };
    let rest = rest.trim_start();
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    let size: u16 = rest[..end]
        .parse()
        .map_err(|_| format!("{:?} is not a size", &rest[..end]))?;
    if size < MIN_DOCK {
        return Err("a region's size must be at least 1".into());
    }
    Ok((Some(size), &rest[end..]))
}

fn node_list(mut text: &str) -> Result<(Vec<Node>, &str), String> {
    let mut items = Vec::new();
    loop {
        let (item, rest) = node(text)?;
        items.push(item);
        let rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix(',') {
            text = after;
        } else if let Some(after) = rest.strip_prefix(')') {
            return Ok((items, after));
        } else {
            return Err("expected , or ) in arrange".into());
        }
    }
}

fn node(text: &str) -> Result<(Node, &str), String> {
    let text = text.trim_start();
    let end = text
        .find(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '-' | '_')))
        .unwrap_or(text.len());
    let (word, rest) = text.split_at(end);
    if word.is_empty() {
        return Err("expected a region in arrange".into());
    }
    if let Some(inner) = rest.trim_start().strip_prefix('(') {
        let (items, rest) = node_list(inner)?;
        let (size, rest) = node_size(rest)?;
        let group = match word {
            "rows" => Node::Rows { items, size },
            "columns" => Node::Columns { items, size },
            "stack" => {
                let views = items
                    .into_iter()
                    .map(|item| match item {
                        Node::View { view, size: None } => Ok(view),
                        _ => Err("a stack holds plain views".to_owned()),
                    })
                    .collect::<Result<_, _>>()?;
                Node::Stack { views, size }
            }
            other => return Err(format!("{other:?} is not rows, columns or stack")),
        };
        return Ok((group, rest));
    }
    if word == "main" {
        return Ok((Node::Main, rest));
    }
    view_name(word)?;
    let (size, rest) = node_size(rest)?;
    Ok((
        Node::View {
            view: word.to_owned(),
            size,
        },
        rest,
    ))
}

/// Reads an `arrange` value, such as
/// `columns(a.nav:30, rows(main, b.log:8), stack(c.x, d.y):40)`.
pub fn parse_arrange(text: &str) -> Result<Node, String> {
    let (root, rest) = node(text)?;
    if !rest.trim().is_empty() {
        return Err(format!("unexpected {:?} in arrange", rest.trim()));
    }
    if root.mains() != 1 {
        return Err("arrange must hold main exactly once".into());
    }
    Ok(root)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawArrangement {
    #[serde(default)]
    sidebar: Option<String>,
    #[serde(default)]
    tabs: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default, rename = "dock")]
    docks: Vec<Dock>,
    #[serde(default)]
    arrange: Option<String>,
}

fn arrangement(table: toml::Table) -> Result<Arrangement, String> {
    let raw: RawArrangement = toml::Value::Table(table)
        .try_into()
        .map_err(|e: toml::de::Error| e.to_string())?;
    for name in [&raw.sidebar, &raw.tabs, &raw.status].into_iter().flatten() {
        view_name(name)?;
    }
    for dock in &raw.docks {
        view_name(&dock.view)?;
        if dock.size < MIN_DOCK {
            return Err(format!("the dock for {} has no size", dock.view));
        }
    }
    Ok(Arrangement {
        sidebar: raw.sidebar,
        tabs: raw.tabs,
        status: raw.status,
        docks: raw.docks,
        arrange: raw.arrange.as_deref().map(parse_arrange).transpose()?,
    })
}

fn named_layout(value: toml::Value) -> Result<NamedLayout, String> {
    let toml::Value::Table(mut table) = value else {
        return Err("write each layout as [[layout]]".into());
    };
    let name = match table.remove("name") {
        Some(toml::Value::String(name)) => name,
        _ => return Err("a [[layout]] needs a name".into()),
    };
    if name == DEFAULT_LAYOUT || name == BUILT_IN_LAYOUT {
        return Err(format!("{name:?} is a reserved layout name"));
    }
    let min_width = match table.remove("min_width") {
        None => 0,
        Some(toml::Value::Integer(n)) => {
            u16::try_from(n).map_err(|_| format!("layout {name}: min_width is out of range"))?
        }
        Some(_) => return Err(format!("layout {name}: min_width must be a number")),
    };
    let arrangement = arrangement(table).map_err(|e| format!("layout {name}: {e}"))?;
    Ok(NamedLayout {
        name,
        min_width,
        arrangement,
    })
}

/// Reads and checks the text of a layout file.
pub fn parse_layout(text: &str) -> Result<WindowLayout, String> {
    let mut table: toml::Table = text.parse().map_err(|e: toml::de::Error| e.to_string())?;
    let named = match table.remove("layout") {
        None => Vec::new(),
        Some(toml::Value::Array(items)) => items,
        Some(_) => return Err("write each layout as [[layout]]".into()),
    };
    let base = arrangement(table)?;
    let layouts = named
        .into_iter()
        .map(named_layout)
        .collect::<Result<Vec<_>, _>>()?;
    let mut names: Vec<&str> = layouts.iter().map(|l| l.name.as_str()).collect();
    names.sort_unstable();
    if let Some(pair) = names.windows(2).find(|pair| pair[0] == pair[1]) {
        return Err(format!("two layouts are named {}", pair[0]));
    }
    Ok(WindowLayout { base, layouts })
}

/// The layout at `path`; no file is the default layout.
pub fn load_layout(path: &Path) -> Result<WindowLayout, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse_layout(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(WindowLayout::default()),
        Err(e) => Err(e.to_string()),
    }
}
