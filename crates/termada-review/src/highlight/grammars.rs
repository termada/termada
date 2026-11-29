//! The tree-sitter grammars and their highlight queries, each configured
//! once, on first use.

use std::sync::OnceLock;

use termada_proto::Tone;
use tree_sitter_highlight::HighlightConfiguration;

/// A language with a tree-sitter grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lang {
    Rust,
    TypeScript,
    Tsx,
    JavaScript,
    Python,
    Go,
    Swift,
    Json,
    Yaml,
    Toml,
    Bash,
    Sql,
    Html,
    Css,
    Markdown,
}

const LANGS: usize = 15;

/// Capture names the queries use, longest match wins, and their tones.
pub(crate) const CAPTURES: &[(&str, Tone)] = &[
    ("attribute", Tone::Attribute),
    ("boolean", Tone::Constant),
    ("comment", Tone::Comment),
    ("constant", Tone::Constant),
    ("constant.builtin", Tone::Constant),
    ("constant.numeric", Tone::Number),
    ("constructor", Tone::Type),
    ("escape", Tone::String),
    ("float", Tone::Number),
    ("function", Tone::Function),
    ("keyword", Tone::Keyword),
    ("keyword.operator", Tone::Operator),
    ("label", Tone::Keyword),
    ("markup.heading", Tone::Heading),
    ("markup.link", Tone::Link),
    ("markup.raw", Tone::String),
    ("module", Tone::Type),
    ("number", Tone::Number),
    ("operator", Tone::Operator),
    ("property", Tone::Property),
    ("punctuation", Tone::Punctuation),
    ("string", Tone::String),
    ("tag", Tone::Tag),
    ("text.literal", Tone::String),
    ("text.title", Tone::Heading),
    ("text.uri", Tone::Link),
    ("type", Tone::Type),
    ("variable.builtin", Tone::Keyword),
];

impl Lang {
    /// The language for a file extension, lower case.
    pub(crate) fn by_extension(ext: &str) -> Option<Self> {
        Some(match ext {
            "rs" => Self::Rust,
            "ts" | "mts" | "cts" => Self::TypeScript,
            "tsx" => Self::Tsx,
            "js" | "jsx" | "mjs" | "cjs" => Self::JavaScript,
            "py" | "pyi" => Self::Python,
            "go" => Self::Go,
            "swift" => Self::Swift,
            "json" => Self::Json,
            "yaml" | "yml" => Self::Yaml,
            "toml" => Self::Toml,
            "sh" | "bash" => Self::Bash,
            "sql" => Self::Sql,
            "html" | "htm" => Self::Html,
            "css" => Self::Css,
            "md" | "markdown" => Self::Markdown,
            _ => return None,
        })
    }

    /// The grammar's configuration, built on first use; `None` if its
    /// query does not build against this tree-sitter.
    pub(crate) fn config(self) -> Option<&'static HighlightConfiguration> {
        static CONFIGS: [OnceLock<Option<HighlightConfiguration>>; LANGS] =
            [const { OnceLock::new() }; LANGS];
        CONFIGS[self as usize].get_or_init(|| self.build()).as_ref()
    }

    fn build(self) -> Option<HighlightConfiguration> {
        use tree_sitter_javascript as js;
        let joined = |parts: &[&str]| parts.join("\n");
        let (language, name, query): (tree_sitter::Language, &str, String) = match self {
            Self::Rust => (
                tree_sitter_rust::LANGUAGE.into(),
                "rust",
                tree_sitter_rust::HIGHLIGHTS_QUERY.into(),
            ),
            // TypeScript's query extends JavaScript's.
            Self::TypeScript => (
                tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
                "typescript",
                joined(&[
                    tree_sitter_typescript::HIGHLIGHTS_QUERY,
                    js::HIGHLIGHT_QUERY,
                ]),
            ),
            Self::Tsx => (
                tree_sitter_typescript::LANGUAGE_TSX.into(),
                "tsx",
                joined(&[
                    tree_sitter_typescript::HIGHLIGHTS_QUERY,
                    js::JSX_HIGHLIGHT_QUERY,
                    js::HIGHLIGHT_QUERY,
                ]),
            ),
            Self::JavaScript => (
                js::LANGUAGE.into(),
                "javascript",
                joined(&[js::JSX_HIGHLIGHT_QUERY, js::HIGHLIGHT_QUERY]),
            ),
            Self::Python => (
                tree_sitter_python::LANGUAGE.into(),
                "python",
                tree_sitter_python::HIGHLIGHTS_QUERY.into(),
            ),
            Self::Go => (
                tree_sitter_go::LANGUAGE.into(),
                "go",
                tree_sitter_go::HIGHLIGHTS_QUERY.into(),
            ),
            Self::Swift => (
                tree_sitter_swift::LANGUAGE.into(),
                "swift",
                tree_sitter_swift::HIGHLIGHTS_QUERY.into(),
            ),
            Self::Json => (
                tree_sitter_json::LANGUAGE.into(),
                "json",
                tree_sitter_json::HIGHLIGHTS_QUERY.into(),
            ),
            Self::Yaml => (
                tree_sitter_yaml::LANGUAGE.into(),
                "yaml",
                tree_sitter_yaml::HIGHLIGHTS_QUERY.into(),
            ),
            Self::Toml => (
                tree_sitter_toml_ng::LANGUAGE.into(),
                "toml",
                tree_sitter_toml_ng::HIGHLIGHTS_QUERY.into(),
            ),
            Self::Bash => (
                tree_sitter_bash::LANGUAGE.into(),
                "bash",
                tree_sitter_bash::HIGHLIGHT_QUERY.into(),
            ),
            Self::Sql => (
                tree_sitter_sequel::LANGUAGE.into(),
                "sql",
                tree_sitter_sequel::HIGHLIGHTS_QUERY.into(),
            ),
            Self::Html => (
                tree_sitter_html::LANGUAGE.into(),
                "html",
                tree_sitter_html::HIGHLIGHTS_QUERY.into(),
            ),
            Self::Css => (
                tree_sitter_css::LANGUAGE.into(),
                "css",
                tree_sitter_css::HIGHLIGHTS_QUERY.into(),
            ),
            // The block grammar only: headings, lists, code blocks.
            Self::Markdown => (
                tree_sitter_md::LANGUAGE.into(),
                "markdown",
                tree_sitter_md::HIGHLIGHT_QUERY_BLOCK.into(),
            ),
        };
        let mut config = HighlightConfiguration::new(language, name, &query, "", "").ok()?;
        let names: Vec<&str> = CAPTURES.iter().map(|(n, _)| *n).collect();
        config.configure(&names);
        Some(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_query_builds() {
        let all = [
            Lang::Rust,
            Lang::TypeScript,
            Lang::Tsx,
            Lang::JavaScript,
            Lang::Python,
            Lang::Go,
            Lang::Swift,
            Lang::Json,
            Lang::Yaml,
            Lang::Toml,
            Lang::Bash,
            Lang::Sql,
            Lang::Html,
            Lang::Css,
            Lang::Markdown,
        ];
        assert_eq!(all.len(), LANGS);
        for lang in all {
            assert!(lang.config().is_some(), "{lang:?}");
        }
    }
}
