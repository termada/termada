// Adapted from Herdr's `src/api/schema/agents.rs`, `src/app/agent_view.rs`
// and `src/agent_view_eval.rs` (Copyright Herdr contributors, Apache-2.0;
// see NOTICE). Changes: the types live in the model so every window shows
// the same view; ids need no scope, since Termada's are unique on every
// machine; an entry is a plain struct the window fills; tests removed.

//! A plugin's view of the agents list: which agents it shows and in what
//! order, set over the API and kept in the model.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

const MAX_FILTER_DEPTH: usize = 8;
const MAX_FILTER_NODES: usize = 64;
const MAX_FILTER_VALUES: usize = 32;
const MAX_SORT_FIELDS: usize = 8;
const MAX_SOURCE_CHARS: usize = 120;
const MAX_LABEL_CHARS: usize = 32;

/// A view of the agents list, as `agent.view.set` gives it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[schemars(rename = "AgentViewSetParams")]
pub struct AgentView {
    /// Who set it, such as `plugin:radar`; clearing names it.
    pub source: String,
    /// What the list's heading shows while the view is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The agents shown; all of them when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<AgentViewFilter>,
    /// Their order, first key first; the list's own order when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sort: Vec<AgentViewSort>,
}

/// Which agents a view shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum AgentViewFilter {
    /// Every one of `filters` matches.
    All {
        /// The filters.
        filters: Vec<AgentViewFilter>,
    },
    /// At least one of `filters` matches.
    Any {
        /// The filters.
        filters: Vec<AgentViewFilter>,
    },
    /// `filter` does not match.
    Not {
        /// The filter.
        filter: Box<AgentViewFilter>,
    },
    /// `field` is `value`.
    Eq {
        /// The field.
        field: AgentViewField,
        /// The value.
        value: AgentViewValue,
    },
    /// `field` is one of `values`.
    In {
        /// The field.
        field: AgentViewField,
        /// The values.
        values: Vec<AgentViewValue>,
    },
    /// `field` has a value.
    Exists {
        /// The field.
        field: AgentViewField,
    },
}

/// What a filter looks at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum AgentViewField {
    /// A field every agent has.
    Builtin(AgentViewBuiltinField),
    /// A metadata token reported for the agent.
    Token {
        /// The token's name.
        token: String,
    },
}

/// A field every agent has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentViewBuiltinField {
    /// `idle`, `working`, `blocked`, `done` or `unknown`.
    Status,
    /// Its workspace's id.
    WorkspaceId,
    /// Its tab's id.
    TabId,
    /// Its pane's id.
    PaneId,
    /// The agent's name, such as `claude`.
    Agent,
    /// False while it finished a turn nobody has looked at.
    Seen,
    /// When its state last changed.
    StateChangeSeq,
}

/// A value a filter compares a field with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum AgentViewValue {
    /// Text.
    String(String),
    /// True or false.
    Bool(bool),
    /// A number.
    Number(u64),
    /// What the window shows now.
    Context {
        /// Which of it.
        context: AgentViewContext,
    },
}

/// What the window shows now, for a filter's value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentViewContext {
    /// The workspace shown.
    CurrentWorkspaceId,
    /// The tab shown.
    CurrentTabId,
}

/// One key of a view's order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentViewSort {
    /// What it orders by.
    pub field: AgentViewSortField,
    /// Which way.
    #[serde(default)]
    pub order: AgentViewSortOrder,
}

/// What a view orders by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum AgentViewSortField {
    /// A field every agent has.
    Builtin(AgentViewBuiltinSortField),
    /// A metadata token reported for the agent.
    Token {
        /// The token's name.
        token: String,
    },
}

/// A field every agent has, to order by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentViewBuiltinSortField {
    /// Its workspace's place in the spaces list.
    WorkspaceOrder,
    /// Its tab's place in its workspace.
    TabOrder,
    /// Its pane's place in its workspace.
    PaneOrder,
    /// How much it wants the user, more being higher.
    Attention,
    /// Its status's name.
    Status,
    /// The agent's name.
    Agent,
    /// Whether its last turn was looked at.
    Seen,
    /// When its state last changed.
    StateChangeSeq,
}

/// Which way a view orders.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, Default,
)]
#[serde(rename_all = "snake_case")]
pub enum AgentViewSortOrder {
    /// Lowest first.
    #[default]
    Asc,
    /// Highest first.
    Desc,
}

/// One agent as a view sees it, filled by the window.
#[derive(Debug, Clone)]
pub struct Entry<'a> {
    /// `idle`, `working`, `blocked`, `done` or `unknown`.
    pub status: &'static str,
    /// Its workspace's id.
    pub workspace_id: String,
    /// Its tab's id.
    pub tab_id: String,
    /// Its pane's id.
    pub pane_id: String,
    /// The agent's name.
    pub agent: Option<&'a str>,
    /// False while it finished a turn nobody has looked at.
    pub seen: bool,
    /// When its state last changed.
    pub state_change_seq: u64,
    /// Its workspace's place in the spaces list, from 0.
    pub workspace_order: u64,
    /// Its tab's place in its workspace, from 1.
    pub tab_order: u64,
    /// Its pane's place in its workspace, from 1.
    pub pane_order: u64,
    /// How much it wants the user, more being higher.
    pub attention: u64,
    /// Its live metadata tokens.
    pub tokens: &'a crate::Tokens,
    /// Now, for which tokens are live.
    pub now_ms: i64,
}

impl Entry<'_> {
    fn token(&self, name: &str) -> Option<&str> {
        crate::token_value(self.tokens, name, self.now_ms)
    }
}

/// What the window shows, for a filter's context values.
#[derive(Debug, Clone, Default)]
pub struct Shown {
    /// The workspace shown.
    pub workspace_id: Option<String>,
    /// The tab shown.
    pub tab_id: Option<String>,
}

/// `view` with its source and label tidied, or why it cannot be set.
pub fn checked(view: AgentView) -> Result<AgentView, String> {
    let source = checked_source(&view.source)?;
    let label = view.label.as_deref().map(checked_label).transpose()?;
    let mut nodes = 0;
    if let Some(filter) = &view.filter {
        check_filter(filter, 1, &mut nodes)?;
    }
    if view.sort.len() > MAX_SORT_FIELDS {
        return Err(format!(
            "agent view sort may contain at most {MAX_SORT_FIELDS} fields"
        ));
    }
    for sort in &view.sort {
        if let AgentViewSortField::Token { token } = &sort.field {
            check_token(token)?;
        }
    }
    Ok(AgentView {
        source,
        label,
        ..view
    })
}

/// `source` trimmed, or why it is not a view's source.
pub fn checked_source(source: &str) -> Result<String, String> {
    let source = source.trim();
    if source.is_empty()
        || source.chars().count() > MAX_SOURCE_CHARS
        || !source
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, ':' | '.' | '_' | '-'))
    {
        return Err(format!(
            "agent view source must be non-empty, at most {MAX_SOURCE_CHARS} characters, and contain only ASCII letters, digits, colon, dot, underscore, or hyphen"
        ));
    }
    Ok(source.to_owned())
}

fn checked_label(label: &str) -> Result<String, String> {
    let label: String = label.trim().chars().filter(|ch| !ch.is_control()).collect();
    if label.is_empty() || label.chars().count() > MAX_LABEL_CHARS {
        return Err(format!(
            "agent view label must be non-empty and at most {MAX_LABEL_CHARS} characters"
        ));
    }
    Ok(label)
}

fn check_filter(filter: &AgentViewFilter, depth: usize, nodes: &mut usize) -> Result<(), String> {
    if depth > MAX_FILTER_DEPTH {
        return Err(format!(
            "agent view filter may be nested at most {MAX_FILTER_DEPTH} levels"
        ));
    }
    *nodes += 1;
    if *nodes > MAX_FILTER_NODES {
        return Err(format!(
            "agent view filter may contain at most {MAX_FILTER_NODES} nodes"
        ));
    }
    match filter {
        AgentViewFilter::All { filters } | AgentViewFilter::Any { filters } => {
            if filters.is_empty() {
                return Err("agent view all/any filters must not be empty".to_owned());
            }
            filters
                .iter()
                .try_for_each(|f| check_filter(f, depth + 1, nodes))
        }
        AgentViewFilter::Not { filter } => check_filter(filter, depth + 1, nodes),
        AgentViewFilter::Eq { field, value } => check_value(field, value),
        AgentViewFilter::In { field, values } => {
            if values.is_empty() || values.len() > MAX_FILTER_VALUES {
                return Err(format!(
                    "agent view in filters require 1 to {MAX_FILTER_VALUES} values"
                ));
            }
            values.iter().try_for_each(|v| check_value(field, v))
        }
        AgentViewFilter::Exists { field } => check_field(field),
    }
}

fn check_field(field: &AgentViewField) -> Result<(), String> {
    match field {
        AgentViewField::Token { token } => check_token(token),
        AgentViewField::Builtin(_) => Ok(()),
    }
}

fn check_value(field: &AgentViewField, value: &AgentViewValue) -> Result<(), String> {
    use AgentViewBuiltinField as B;
    check_field(field)?;
    match (field, value) {
        (
            AgentViewField::Builtin(B::WorkspaceId),
            AgentViewValue::Context {
                context: AgentViewContext::CurrentWorkspaceId,
            },
        )
        | (
            AgentViewField::Builtin(B::TabId),
            AgentViewValue::Context {
                context: AgentViewContext::CurrentTabId,
            },
        )
        | (AgentViewField::Builtin(B::Seen), AgentViewValue::Bool(_))
        | (AgentViewField::Builtin(B::StateChangeSeq), AgentViewValue::Number(_)) => Ok(()),
        (_, AgentViewValue::Context { .. }) => {
            Err("agent view context type does not match the selected field".to_owned())
        }
        (AgentViewField::Builtin(B::Status), AgentViewValue::String(value))
            if !matches!(
                value.as_str(),
                "idle" | "working" | "blocked" | "done" | "unknown"
            ) =>
        {
            Err(format!("unknown agent status `{value}`"))
        }
        (
            AgentViewField::Builtin(B::Status | B::WorkspaceId | B::TabId | B::PaneId | B::Agent)
            | AgentViewField::Token { .. },
            AgentViewValue::String(_),
        ) => Ok(()),
        _ => Err("agent view value type does not match the selected field".to_owned()),
    }
}

fn check_token(token: &str) -> Result<(), String> {
    if token.is_empty()
        || token.len() > 32
        || !token
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
    {
        return Err(format!("invalid agent view token `{token}`"));
    }
    Ok(())
}

/// A field's value, compared within one kind.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Value<'a> {
    Text(&'a str),
    Bool(bool),
    Number(u64),
}

/// True when `entry` passes `filter`, with `shown` for its context values.
pub fn matches(shown: &Shown, entry: &Entry<'_>, filter: &AgentViewFilter) -> bool {
    match filter {
        AgentViewFilter::All { filters } => filters.iter().all(|f| matches(shown, entry, f)),
        AgentViewFilter::Any { filters } => filters.iter().any(|f| matches(shown, entry, f)),
        AgentViewFilter::Not { filter } => !matches(shown, entry, filter),
        AgentViewFilter::Eq { field, value } => field_value(entry, field) == operand(shown, value),
        AgentViewFilter::In { field, values } => {
            let actual = field_value(entry, field);
            values.iter().any(|v| actual == operand(shown, v))
        }
        AgentViewFilter::Exists { field } => field_value(entry, field).is_some(),
    }
}

/// How `left` and `right` compare under `sorts`, first key first. An agent
/// without a key's value comes after those with one, either way.
pub fn compare(left: &Entry<'_>, right: &Entry<'_>, sorts: &[AgentViewSort]) -> Ordering {
    sorts
        .iter()
        .map(|sort| {
            match (
                sort_value(left, &sort.field),
                sort_value(right, &sort.field),
            ) {
                (Some(l), Some(r)) => match sort.order {
                    AgentViewSortOrder::Asc => l.cmp(&r),
                    AgentViewSortOrder::Desc => r.cmp(&l),
                },
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            }
        })
        .find(|o| o.is_ne())
        .unwrap_or(Ordering::Equal)
}

fn field_value<'a>(entry: &'a Entry<'_>, field: &AgentViewField) -> Option<Value<'a>> {
    use AgentViewBuiltinField as B;
    match field {
        AgentViewField::Builtin(B::Status) => Some(Value::Text(entry.status)),
        AgentViewField::Builtin(B::WorkspaceId) => Some(Value::Text(&entry.workspace_id)),
        AgentViewField::Builtin(B::TabId) => Some(Value::Text(&entry.tab_id)),
        AgentViewField::Builtin(B::PaneId) => Some(Value::Text(&entry.pane_id)),
        AgentViewField::Builtin(B::Agent) => entry.agent.map(Value::Text),
        AgentViewField::Builtin(B::Seen) => Some(Value::Bool(entry.seen)),
        AgentViewField::Builtin(B::StateChangeSeq) => Some(Value::Number(entry.state_change_seq)),
        AgentViewField::Token { token } => entry.token(token).map(Value::Text),
    }
}

fn operand<'a>(shown: &'a Shown, value: &'a AgentViewValue) -> Option<Value<'a>> {
    match value {
        AgentViewValue::String(text) => Some(Value::Text(text)),
        AgentViewValue::Bool(b) => Some(Value::Bool(*b)),
        AgentViewValue::Number(n) => Some(Value::Number(*n)),
        AgentViewValue::Context { context } => match context {
            AgentViewContext::CurrentWorkspaceId => shown.workspace_id.as_deref(),
            AgentViewContext::CurrentTabId => shown.tab_id.as_deref(),
        }
        .map(Value::Text),
    }
}

fn sort_value<'a>(entry: &'a Entry<'_>, field: &AgentViewSortField) -> Option<Value<'a>> {
    use AgentViewBuiltinSortField as B;
    match field {
        AgentViewSortField::Token { token } => entry.token(token).map(Value::Text),
        AgentViewSortField::Builtin(field) => Some(match field {
            B::WorkspaceOrder => Value::Number(entry.workspace_order),
            B::TabOrder => Value::Number(entry.tab_order),
            B::PaneOrder => Value::Number(entry.pane_order),
            B::Attention => Value::Number(entry.attention),
            B::Status => Value::Text(entry.status),
            B::Agent => return entry.agent.map(Value::Text),
            B::Seen => Value::Bool(entry.seen),
            B::StateChangeSeq => Value::Number(entry.state_change_seq),
        }),
    }
}
