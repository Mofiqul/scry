//! Syntax highlighting for code shown outside the editor: the agent's replies' code blocks and
//! the lines of its edits (spec 14.2), and code in hovers. Both use the editor's tree-sitter
//! grammars (2.6) in the theme's syntax colours.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use scry_core::LineSpans;

/// A file name the highlighter recognizes for a code block's language (its info string: a
/// language name or alias, or a file name such as `main.rs`).
pub fn path_for(language: &str) -> String {
    let language = language.trim().to_ascii_lowercase();
    let ext = match language.as_str() {
        "rust" | "rs" => "rs",
        "go" | "golang" => "go",
        "typescript" | "ts" => "ts",
        "tsx" | "typescriptreact" => "tsx",
        "javascript" | "js" | "jsx" | "javascriptreact" | "mjs" | "cjs" | "node" => "js",
        "python" | "py" | "python3" => "py",
        "c" | "h" | "cpp" | "c++" | "cc" | "hpp" | "objc" => "c",
        "json" | "jsonc" | "json5" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "bash" | "sh" | "shell" | "zsh" | "console" | "shellscript" | "shell-session" => "sh",
        "css" | "scss" => "css",
        "html" | "xml" | "svg" | "vue" => "html",
        "markdown" | "md" => "md",
        // `main.rs`, `src/lib.rs`: the file's own name.
        other if other.contains('.') => return other.to_string(),
        _ => "txt",
    };
    format!("x.{ext}")
}

/// The grammar GPUI Kit highlights a code block with, for its info string: the editor's name
/// for the language (`rust`, `bash`…), so aliases and file names find it too; else the info
/// string's first word as written.
pub fn code_block_language(info: &str) -> String {
    let word = info.split_whitespace().next().unwrap_or_default();
    match scry_core::highlight::language_name(&path_for(word)) {
        Some(name) => name.to_string(),
        None => word.to_string(),
    }
}

/// Edit snippets highlighted by line, each once: the panel draws them every frame while the
/// agent streams.
#[derive(Default)]
pub struct SnippetCache {
    /// By file and the text's hash.
    snippets: RefCell<HashMap<(String, u64), Highlighted>>,
}

/// A snippet's highlights by line; `None` without a grammar.
type Highlighted = Rc<Option<LineSpans>>;

/// Past this many snippets, the cache starts over.
const SNIPPET_CACHE_MAX: usize = 512;

impl SnippetCache {
    /// `text` highlighted as the file `path`, by line; `None` without a grammar.
    pub fn get(&self, path: &str, text: &str) -> Highlighted {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut hasher);
        let key = (path.to_string(), hasher.finish());
        let mut snippets = self.snippets.borrow_mut();
        if let Some(spans) = snippets.get(&key) {
            return spans.clone();
        }
        if snippets.len() >= SNIPPET_CACHE_MAX {
            snippets.clear();
        }
        let spans = Rc::new(scry_core::highlight::highlight(path, text));
        snippets.insert(key, spans.clone());
        spans
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_blocks_find_the_editors_grammar() {
        assert_eq!(code_block_language("rs"), "rust");
        assert_eq!(code_block_language("zsh"), "bash");
        assert_eq!(code_block_language("jsx"), "javascript");
        assert_eq!(code_block_language("src/main.rs"), "rust");
        assert_eq!(code_block_language("rust title=x"), "rust");
        assert_eq!(code_block_language("text"), "text");
        assert_eq!(code_block_language(""), "");
    }

    #[test]
    fn snippets_are_highlighted_once() {
        let cache = SnippetCache::default();
        let a = cache.get("a.rs", "fn main() {}");
        let b = cache.get("a.rs", "fn main() {}");
        assert!(Rc::ptr_eq(&a, &b));
        assert!(a.as_ref().as_ref().is_some_and(|lines| !lines[0].is_empty()));
        assert!(cache.get("a.unknown", "x").is_none());
    }
}
