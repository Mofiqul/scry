//! Syntax highlighting with tree-sitter (spec: "View inline and side-by-side diffs … with syntax
//! and word-level highlights"). Whole files are highlighted (so multi-line strings and comments
//! are right), then split into per-line spans matching `FileDiff`'s lines.

use std::ops::Range;
use std::path::Path;
use std::sync::OnceLock;

use tree_sitter::Language;
use tree_sitter_highlight::{HighlightConfiguration, HighlightEvent, Highlighter};

/// The token kinds the theme colors (VS Code's Dark+/Light+ scopes, simplified).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Token {
    Keyword,
    /// Control flow (`if`, `return`, `loop`…), purple in VS Code.
    Control,
    String,
    Escape,
    Comment,
    Function,
    Type,
    Number,
    Constant,
    Variable,
    /// `self`, `this`.
    VariableBuiltin,
    Property,
    Operator,
    Punctuation,
    Tag,
    Attribute,
    Label,
}

/// Highlight spans for each line: byte ranges within the line (without its line ending).
pub type LineSpans = Vec<Vec<(Range<usize>, Token)>>;

/// Capture names we recognize, with their token. tree-sitter-highlight matches the longest
/// prefix, so `function.method.call` lands on `function.method`.
const CAPTURES: &[(&str, Token)] = &[
    ("attribute", Token::Attribute),
    ("boolean", Token::Constant),
    ("character", Token::String),
    ("comment", Token::Comment),
    ("conditional", Token::Control),
    ("constant", Token::Constant),
    ("constant.builtin", Token::Constant),
    ("constructor", Token::Type),
    ("escape", Token::Escape),
    ("float", Token::Number),
    ("function", Token::Function),
    ("function.builtin", Token::Function),
    ("function.macro", Token::Function),
    ("function.method", Token::Function),
    ("keyword", Token::Keyword),
    ("keyword.control", Token::Control),
    ("keyword.return", Token::Control),
    ("keyword.conditional", Token::Control),
    ("keyword.repeat", Token::Control),
    ("label", Token::Label),
    ("method", Token::Function),
    ("module", Token::Type),
    ("namespace", Token::Type),
    ("number", Token::Number),
    ("operator", Token::Operator),
    ("property", Token::Property),
    ("punctuation", Token::Punctuation),
    ("repeat", Token::Control),
    ("string", Token::String),
    ("string.escape", Token::Escape),
    ("string.special", Token::String),
    ("tag", Token::Tag),
    // Markdown (tree-sitter-md): headings, code, links, list markers / `#` / `>`.
    ("text.title", Token::Constant),
    ("text.literal", Token::String),
    ("text.uri", Token::String),
    ("text.reference", Token::Function),
    ("punctuation.special", Token::Type),
    ("type", Token::Type),
    ("type.builtin", Token::Type),
    ("variable", Token::Variable),
    ("variable.builtin", Token::VariableBuiltin),
    ("variable.parameter", Token::Variable),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lang {
    Rust,
    JavaScript,
    TypeScript,
    Tsx,
    Python,
    Go,
    Json,
    Toml,
    Yaml,
    Bash,
    Css,
    Html,
    C,
    Markdown,
    /// Markdown's inline grammar, only reached by injection from `Markdown`.
    MarkdownInline,
}

const ALL: [Lang; 15] = [
    Lang::Rust, Lang::JavaScript, Lang::TypeScript, Lang::Tsx, Lang::Python, Lang::Go, Lang::Json,
    Lang::Toml, Lang::Yaml, Lang::Bash, Lang::Css, Lang::Html, Lang::C, Lang::Markdown, Lang::MarkdownInline,
];

impl Lang {
    fn for_path(path: &str) -> Option<Self> {
        let path = Path::new(path);
        let name = path.file_name()?.to_str()?;
        match name {
            "Cargo.lock" | "Pipfile" | "poetry.lock" => return Some(Lang::Toml),
            ".bashrc" | ".zshrc" | ".profile" | ".bash_profile" => return Some(Lang::Bash),
            _ => {}
        }
        Some(match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "rs" => Lang::Rust,
            "js" | "mjs" | "cjs" | "jsx" => Lang::JavaScript,
            "ts" | "mts" | "cts" => Lang::TypeScript,
            "tsx" => Lang::Tsx,
            "py" | "pyi" => Lang::Python,
            "go" => Lang::Go,
            "json" | "jsonc" | "json5" => Lang::Json,
            "toml" => Lang::Toml,
            "yaml" | "yml" => Lang::Yaml,
            "sh" | "bash" | "zsh" => Lang::Bash,
            "css" => Lang::Css,
            "html" | "htm" => Lang::Html,
            "c" | "h" => Lang::C,
            "md" | "markdown" | "mdx" => Lang::Markdown,
            _ => return None,
        })
    }

    /// A language by the name an injection uses (a fenced code block's info string, `rust`,
    /// `ts`…, or `markdown_inline`).
    fn for_name(name: &str) -> Option<Self> {
        Some(match name.trim().to_ascii_lowercase().as_str() {
            "rust" | "rs" => Lang::Rust,
            "javascript" | "js" | "jsx" | "mjs" | "cjs" | "node" => Lang::JavaScript,
            "typescript" | "ts" | "mts" | "cts" => Lang::TypeScript,
            "tsx" => Lang::Tsx,
            "python" | "py" | "python3" => Lang::Python,
            "go" | "golang" => Lang::Go,
            "json" | "jsonc" | "json5" => Lang::Json,
            "toml" => Lang::Toml,
            "yaml" | "yml" => Lang::Yaml,
            "bash" | "sh" | "shell" | "zsh" | "console" => Lang::Bash,
            "css" => Lang::Css,
            "html" | "htm" | "xml" => Lang::Html,
            "c" | "h" => Lang::C,
            "markdown" | "md" => Lang::Markdown,
            "markdown_inline" => Lang::MarkdownInline,
            _ => return None,
        })
    }

    fn index(self) -> usize {
        ALL.iter().position(|l| *l == self).unwrap()
    }

    fn build(self) -> Option<HighlightConfiguration> {
        let (language, highlights): (Language, String) = match self {
            Lang::Rust => (tree_sitter_rust::LANGUAGE.into(), tree_sitter_rust::HIGHLIGHTS_QUERY.into()),
            Lang::JavaScript => (
                tree_sitter_javascript::LANGUAGE.into(),
                format!("{}\n{}", tree_sitter_javascript::JSX_HIGHLIGHT_QUERY, tree_sitter_javascript::HIGHLIGHT_QUERY),
            ),
            // TypeScript's query only covers what it adds to JavaScript; earlier patterns win.
            Lang::TypeScript => (
                tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
                format!("{}\n{}", tree_sitter_typescript::HIGHLIGHTS_QUERY, tree_sitter_javascript::HIGHLIGHT_QUERY),
            ),
            Lang::Tsx => (
                tree_sitter_typescript::LANGUAGE_TSX.into(),
                format!(
                    "{}\n{}\n{}",
                    tree_sitter_typescript::HIGHLIGHTS_QUERY,
                    tree_sitter_javascript::JSX_HIGHLIGHT_QUERY,
                    tree_sitter_javascript::HIGHLIGHT_QUERY
                ),
            ),
            Lang::Python => (tree_sitter_python::LANGUAGE.into(), tree_sitter_python::HIGHLIGHTS_QUERY.into()),
            Lang::Go => (tree_sitter_go::LANGUAGE.into(), tree_sitter_go::HIGHLIGHTS_QUERY.into()),
            Lang::Json => (tree_sitter_json::LANGUAGE.into(), tree_sitter_json::HIGHLIGHTS_QUERY.into()),
            Lang::Toml => (tree_sitter_toml_ng::LANGUAGE.into(), tree_sitter_toml_ng::HIGHLIGHTS_QUERY.into()),
            Lang::Yaml => (tree_sitter_yaml::LANGUAGE.into(), tree_sitter_yaml::HIGHLIGHTS_QUERY.into()),
            Lang::Bash => (tree_sitter_bash::LANGUAGE.into(), tree_sitter_bash::HIGHLIGHT_QUERY.into()),
            Lang::Css => (tree_sitter_css::LANGUAGE.into(), tree_sitter_css::HIGHLIGHTS_QUERY.into()),
            Lang::Html => (tree_sitter_html::LANGUAGE.into(), tree_sitter_html::HIGHLIGHTS_QUERY.into()),
            Lang::C => (tree_sitter_c::LANGUAGE.into(), tree_sitter_c::HIGHLIGHT_QUERY.into()),
            // Heading marks styled as the heading (like VS Code), not as list markers. Both
            // captures of a node are emitted, nested, and the innermost (the later pattern) is
            // what `highlight` uses, so this goes last.
            Lang::Markdown => (
                tree_sitter_md::LANGUAGE.into(),
                format!(
                    "{}\n[(atx_h1_marker) (atx_h2_marker) (atx_h3_marker) (atx_h4_marker) (atx_h5_marker) (atx_h6_marker)] @text.title",
                    tree_sitter_md::HIGHLIGHT_QUERY_BLOCK
                ),
            ),
            Lang::MarkdownInline => (tree_sitter_md::INLINE_LANGUAGE.into(), tree_sitter_md::HIGHLIGHT_QUERY_INLINE.into()),
        };
        // Only Markdown's injections (its inline grammar, fenced code) for now; others' (e.g.
        // <script> in HTML) are left out.
        // tree-sitter-md's inline nodes have children (e.g. list continuations), and the inline
        // grammar must see the whole text: include them.
        let injections = if self == Lang::Markdown {
            tree_sitter_md::INJECTION_QUERY_BLOCK
                .replace(
                    r#"(#set! injection.language "markdown_inline")"#,
                    r#"(#set! injection.language "markdown_inline") (#set! injection.include-children)"#,
                )
                .replace(
                    "(code_fence_content) @injection.content)",
                    "(code_fence_content) @injection.content (#set! injection.include-children))",
                )
        } else {
            String::new()
        };
        let mut config = HighlightConfiguration::new(language, format!("{self:?}"), &highlights, &injections, "").ok()?;
        let names: Vec<&str> = CAPTURES.iter().map(|(name, _)| *name).collect();
        config.configure(&names);
        Some(config)
    }

    /// Built once per language, on first use.
    fn config(self) -> Option<&'static HighlightConfiguration> {
        static CONFIGS: [OnceLock<Option<HighlightConfiguration>>; 15] = [const { OnceLock::new() }; 15];
        CONFIGS[self.index()].get_or_init(|| self.build()).as_ref()
    }
}

/// Whether `path` has a grammar.
/// The language's common name for `path` (`"rust"`, `"typescript"`, `"tsx"`…), as the editor's
/// highlighter names it; `None` for files the bundled grammars don't cover.
pub fn language_name(path: &str) -> Option<&'static str> {
    Some(match Lang::for_path(path)? {
        Lang::Rust => "rust",
        Lang::JavaScript => "javascript",
        Lang::TypeScript => "typescript",
        Lang::Tsx => "tsx",
        Lang::Python => "python",
        Lang::Go => "go",
        Lang::Json => "json",
        Lang::Toml => "toml",
        Lang::Yaml => "yaml",
        Lang::Bash => "bash",
        Lang::Css => "css",
        Lang::Html => "html",
        Lang::C => "c",
        Lang::Markdown => "markdown",
        Lang::MarkdownInline => "markdown_inline",
    })
}

pub fn is_supported(path: &str) -> bool {
    Lang::for_path(path).is_some()
}

/// Highlights `text` as the language of `path`. `None` when the language isn't supported.
pub fn highlight(path: &str, text: &str) -> Option<LineSpans> {
    let config = Lang::for_path(path)?.config()?;
    let line_starts = line_starts(text);
    let mut lines: LineSpans = vec![Vec::new(); line_starts.len()];

    let mut highlighter = Highlighter::new();
    let events = highlighter.highlight(config, text.as_bytes(), None, |name| Lang::for_name(name).and_then(Lang::config)).ok()?;
    let mut stack: Vec<Token> = Vec::new();
    for event in events {
        match event.ok()? {
            HighlightEvent::HighlightStart(h) => stack.push(CAPTURES[h.0].1),
            HighlightEvent::HighlightEnd => {
                stack.pop();
            }
            HighlightEvent::Source { start, end } => {
                if let Some(&token) = stack.last() {
                    add_span(&mut lines, &line_starts, text, start..end, token);
                }
            }
        }
    }
    Some(lines)
}

/// Byte offset where each line starts, matching `str::lines()` (no extra line after a final `\n`).
fn line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0];
    starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    if starts.len() > 1 && *starts.last().unwrap() == text.len() {
        starts.pop();
    }
    starts
}

/// Splits a span across the lines it covers, clipped to each line's content (no `\r\n`).
fn add_span(lines: &mut LineSpans, starts: &[usize], text: &str, range: Range<usize>, token: Token) {
    let first = starts.partition_point(|&s| s <= range.start).saturating_sub(1);
    for line in first..starts.len() {
        let line_start = starts[line];
        if line_start >= range.end {
            break;
        }
        let mut line_end = starts.get(line + 1).map_or(text.len(), |&next| next - 1);
        if line_end > line_start && text.as_bytes()[line_end - 1] == b'\r' {
            line_end -= 1;
        }
        let start = range.start.max(line_start);
        let end = range.end.min(line_end);
        if start < end {
            lines[line].push((start - line_start..end - line_start, token));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tokens covering `needle` on `line`.
    fn token_at(spans: &LineSpans, line: usize, text_line: &str, needle: &str) -> Option<Token> {
        let at = text_line.find(needle)?;
        spans[line].iter().find(|(r, _)| r.start <= at && at < r.end).map(|(_, t)| *t)
    }

    #[test]
    fn highlights_rust() {
        let code = "fn main() {\n    let s = \"hi\"; // note\n    return;\n}\n";
        let spans = highlight("src/main.rs", code).unwrap();
        let lines: Vec<&str> = code.lines().collect();
        assert_eq!(spans.len(), lines.len());
        assert_eq!(token_at(&spans, 0, lines[0], "fn"), Some(Token::Keyword));
        assert_eq!(token_at(&spans, 0, lines[0], "main"), Some(Token::Function));
        assert_eq!(token_at(&spans, 1, lines[1], "\"hi\""), Some(Token::String));
        assert_eq!(token_at(&spans, 1, lines[1], "// note"), Some(Token::Comment));
    }

    #[test]
    fn multi_line_comments_are_split_per_line() {
        let code = "/* one\ntwo */ let x = 1;\n";
        let spans = highlight("a.rs", code).unwrap();
        assert_eq!(token_at(&spans, 0, "/* one", "one"), Some(Token::Comment));
        assert_eq!(token_at(&spans, 1, "two */ let x = 1;", "two"), Some(Token::Comment));
        assert_eq!(token_at(&spans, 1, "two */ let x = 1;", "let"), Some(Token::Keyword));
    }

    #[test]
    fn handles_crlf_and_no_final_newline() {
        let code = "let a = 1;\r\nlet b = 2;";
        let spans = highlight("a.rs", code).unwrap();
        assert_eq!(spans.len(), 2);
        // No span reaches past the line content into the "\r".
        assert!(spans[0].iter().all(|(r, _)| r.end <= "let a = 1;".len()));
    }

    #[test]
    fn typescript_and_tsx_use_the_javascript_rules_too() {
        let ts = "const x: number = 1;\n";
        let spans = highlight("a.ts", ts).unwrap();
        assert_eq!(token_at(&spans, 0, ts, "const"), Some(Token::Keyword));
        let tsx = "const el = <div className=\"a\">hi</div>;\n";
        assert!(highlight("App.tsx", tsx).is_some());
    }

    #[test]
    fn markdown_with_inline_syntax_and_fenced_code() {
        let md = "# Title\n\n- item with `code` and [link](https://x.y)\n\n```rust\nfn main() {}\n```\n";
        let spans = highlight("README.md", md).unwrap();
        let lines: Vec<&str> = md.lines().collect();
        assert_eq!(token_at(&spans, 0, lines[0], "Title"), Some(Token::Constant), "heading");
        assert_eq!(token_at(&spans, 0, lines[0], "#"), Some(Token::Constant), "heading mark like the heading");
        assert_eq!(token_at(&spans, 2, lines[2], "-"), Some(Token::Type), "list marker");
        assert_eq!(token_at(&spans, 2, lines[2], "code"), Some(Token::String), "code span (inline grammar)");
        assert_eq!(token_at(&spans, 5, lines[5], "fn"), Some(Token::Keyword), "fenced Rust");
        // The whole fence reaches the Rust parser (not just fragments): names and brackets too.
        assert_eq!(token_at(&spans, 5, lines[5], "main"), Some(Token::Function));
        assert_eq!(token_at(&spans, 5, lines[5], "{"), Some(Token::Punctuation));
        assert_eq!(language_name("docs/guide.markdown"), Some("markdown"));
    }

    #[test]
    fn every_bundled_grammar_builds() {
        for lang in ALL {
            assert!(lang.config().is_some(), "{lang:?} failed to build");
        }
    }

    #[test]
    fn language_names_for_the_editor() {
        assert_eq!(language_name("src/main.rs"), Some("rust"));
        assert_eq!(language_name("app/view.tsx"), Some("tsx"));
        assert_eq!(language_name("Cargo.lock"), Some("toml"));
        assert_eq!(language_name("notes.txt"), None);
    }

    #[test]
    fn unknown_languages_are_skipped() {
        assert!(highlight("notes.txt", "hello").is_none());
        assert!(highlight("Makefile", "all:").is_none());
        assert!(is_supported("x.py") && is_supported("Cargo.lock"));
    }
}
