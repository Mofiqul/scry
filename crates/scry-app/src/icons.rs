//! VS Code's Codicons (CC-BY-4.0, see `assets/icons/CODICON-LICENSE.txt`), bundled as SVGs from
//! `@vscode/codicons` and drawn by GPUI. (The Codicons *font* can't be used: GPUI skips fonts that
//! have no `m` glyph.)

use std::borrow::Cow;

use gpui::{AssetSource, SharedString, Styled, Svg, px, svg};

macro_rules! icons {
    ($($name:ident => $file:literal),* $(,)?) => {
        $(pub const $name: &str = $file;)*

        /// Embedded icon files, served to GPUI as `icons/<name>.svg`. GPUI takes one asset
        /// source, so anything else (GPUI Kit's own icons, used by its editor) falls through to
        /// the kit's bundled assets.
        pub struct Assets;

        impl AssetSource for Assets {
            fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
                let bytes: Option<&'static [u8]> = match path {
                    $(concat!("icons/", $file, ".svg") =>
                        Some(include_bytes!(concat!("../assets/icons/", $file, ".svg"))),)*
                    _ => None,
                };
                match bytes {
                    Some(bytes) => Ok(Some(Cow::Borrowed(bytes))),
                    None => gpui_kit::assets::Assets.load(path),
                }
            }

            fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
                let mut paths: Vec<SharedString> = [$(concat!("icons/", $file, ".svg")),*]
                    .into_iter()
                    .filter(|p| p.starts_with(path))
                    .map(SharedString::from)
                    .collect();
                paths.extend(gpui_kit::assets::Assets.list(path)?);
                Ok(paths)
            }
        }
    };
}

icons! {
    ADD => "add",
    SYMBOL_CLASS => "symbol-class",
    SYMBOL_CONSTANT => "symbol-constant",
    SYMBOL_ENUM => "symbol-enum",
    SYMBOL_ENUM_MEMBER => "symbol-enum-member",
    SYMBOL_EVENT => "symbol-event",
    SYMBOL_FIELD => "symbol-field",
    SYMBOL_FILE => "symbol-file",
    SYMBOL_INTERFACE => "symbol-interface",
    SYMBOL_KEYWORD => "symbol-keyword",
    SYMBOL_METHOD => "symbol-method",
    SYMBOL_MISC => "symbol-misc",
    SYMBOL_NAMESPACE => "symbol-namespace",
    SYMBOL_OPERATOR => "symbol-operator",
    SYMBOL_PARAMETER => "symbol-parameter",
    SYMBOL_PROPERTY => "symbol-property",
    SYMBOL_SNIPPET => "symbol-snippet",
    SYMBOL_STRING => "symbol-string",
    SYMBOL_STRUCTURE => "symbol-structure",
    SYMBOL_VARIABLE => "symbol-variable",
    CHECK => "check",
    DISCARD => "discard",
    REMOVE => "remove",
    BOOK => "book",
    DATABASE => "database",
    FILE_BINARY => "file-binary",
    FILE_CODE => "file-code",
    FILE_MEDIA => "file-media",
    FILE_PDF => "file-pdf",
    FILE_ZIP => "file-zip",
    FILES => "files",
    FOLDER => "folder",
    FOLDER_OPENED => "folder-opened",
    LIST_FLAT => "list-flat",
    LIST_TREE => "list-tree",
    JSON => "json",
    LOCK => "lock",
    MARKDOWN => "markdown",
    PACKAGE => "package",
    RUBY => "ruby",
    SETTINGS_GEAR => "settings-gear",
    SYMBOL_COLOR => "symbol-color",
    TERMINAL_BASH => "terminal-bash",
    CHEVRON_DOWN => "chevron-down",
    CHEVRON_LEFT => "chevron-left",
    CHEVRON_RIGHT => "chevron-right",
    CIRCLE_FILLED => "circle-filled",
    CLEAR_ALL => "clear-all",
    CLOSE => "close",
    DIFF_SINGLE => "diff-single",
    ELLIPSIS => "ellipsis",
    FILE => "file",
    GIT_BRANCH => "git-branch",
    GO_TO_FILE => "go-to-file",
    GIT_COMMIT => "git-commit",
    LAYOUT_SIDEBAR_LEFT => "layout-sidebar-left",
    LAYOUT_SIDEBAR_LEFT_OFF => "layout-sidebar-left-off",
    LAYOUT_SIDEBAR_RIGHT => "layout-sidebar-right",
    LAYOUT_SIDEBAR_RIGHT_OFF => "layout-sidebar-right-off",
    REFRESH => "refresh",
    OPEN_PREVIEW => "open-preview",
    PREVIEW => "preview",
    SEARCH => "search",
    SOURCE_CONTROL => "source-control",
    SPLIT_HORIZONTAL => "split-horizontal",
    TERMINAL => "terminal",
}

/// A Codicon at `size` px. Set its color with `.text_color(...)` (GPUI tints SVGs with the
/// element's own text color; it isn't inherited from the parent).
pub fn icon(name: &'static str, size: f32) -> Svg {
    svg().path(format!("icons/{name}.svg")).flex_none().size(px(size))
}

/// An icon and color for a file, by name and extension (like VS Code's file icon theme, simplified
/// to Codicons). `None` color means the default description color.
pub fn for_file(path: &str) -> (&'static str, Option<u32>) {
    let name = path.rsplit('/').next().unwrap_or(path);
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "cargo.lock" | "package-lock.json" | "yarn.lock" | "pnpm-lock.yaml" | "poetry.lock" | "gemfile.lock" | "go.sum" => {
            return (LOCK, Some(0x8a8a8a));
        }
        "package.json" | "cargo.toml" | "go.mod" | "pyproject.toml" | "gemfile" => return (PACKAGE, Some(0xcb8742)),
        "dockerfile" | "makefile" | ".gitignore" | ".gitattributes" | ".editorconfig" | ".env" => {
            return (SETTINGS_GEAR, Some(0x8a8a8a));
        }
        _ => {}
    }
    if lower.starts_with("readme") || lower.starts_with("license") || lower.starts_with("changelog") {
        return (BOOK, Some(0x519aba));
    }
    let ext = lower.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    match ext {
        "rs" => (FILE_CODE, Some(0xdea584)),
        "ts" | "tsx" | "mts" | "cts" => (FILE_CODE, Some(0x3178c6)),
        "js" | "jsx" | "mjs" | "cjs" => (FILE_CODE, Some(0xcbcb41)),
        "py" | "pyi" => (FILE_CODE, Some(0x3572a5)),
        "go" => (FILE_CODE, Some(0x00add8)),
        "rb" => (RUBY, Some(0xcc342d)),
        "swift" => (FILE_CODE, Some(0xf05138)),
        "kt" | "kts" | "java" => (FILE_CODE, Some(0xb07219)),
        "c" | "h" | "cc" | "cpp" | "hpp" | "m" | "mm" => (FILE_CODE, Some(0x6295cb)),
        "cs" => (FILE_CODE, Some(0x8a63d2)),
        "php" => (FILE_CODE, Some(0x8892bf)),
        "lua" | "zig" | "ex" | "exs" | "erl" | "hs" | "ml" | "scala" | "dart" | "vue" | "svelte" => (FILE_CODE, Some(0x519aba)),
        "html" | "htm" | "xml" | "svg" => (FILE_CODE, Some(0xe37933)),
        "css" | "scss" | "sass" | "less" => (SYMBOL_COLOR, Some(0x519aba)),
        "json" | "jsonc" | "json5" => (JSON, Some(0xcbcb41)),
        "md" | "mdx" | "markdown" => (MARKDOWN, Some(0x519aba)),
        "toml" | "yaml" | "yml" | "ini" | "cfg" | "conf" | "plist" => (SETTINGS_GEAR, Some(0x8a8a8a)),
        "sh" | "bash" | "zsh" | "fish" => (TERMINAL_BASH, Some(0x89e051)),
        "sql" | "db" | "sqlite" => (DATABASE, Some(0xe38c00)),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "ico" | "icns" | "bmp" | "tiff" | "mp4" | "mov" | "mp3" | "wav" => {
            (FILE_MEDIA, Some(0xa074c4))
        }
        "pdf" => (FILE_PDF, Some(0xcc3e44)),
        "zip" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "7z" | "rar" | "jar" => (FILE_ZIP, Some(0xcb8742)),
        "exe" | "dll" | "so" | "dylib" | "a" | "o" | "wasm" | "bin" => (FILE_BINARY, Some(0x8a8a8a)),
        _ => (FILE, None),
    }
}
