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
                // File icons (VS Code's Modern theme), process marks (spec 12.2), then GPUI Kit's own.
                let bytes = bytes.or_else(|| {
                    let name = path.strip_prefix("icons/")?.strip_suffix(".svg")?;
                    crate::file_icons_table::SVGS.iter().find(|(n, _)| *n == name).map(|(_, b)| *b)
                });
                let bytes = bytes.or_else(|| {
                    let name = path.strip_prefix("process-icons/")?.strip_suffix(".svg")?;
                    crate::process_icons_table::SVGS.iter().find(|(n, _)| *n == name).map(|(_, b)| *b)
                });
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
                paths.extend(
                    crate::file_icons_table::SVGS
                        .iter()
                        .map(|(name, _)| SharedString::from(format!("icons/{name}.svg")))
                        .filter(|p| p.starts_with(path)),
                );
                paths.extend(gpui_kit::assets::Assets.list(path)?);
                Ok(paths)
            }
        }
    };
}

icons! {
    ADD => "add",
    ERROR => "error",
    WARNING => "warning",
    INFO => "info",
    LIGHTBULB => "lightbulb",
    FILTER => "filter",
    CASE_SENSITIVE => "case-sensitive",
    WHOLE_WORD => "whole-word",
    REGEX => "regex",
    ARROW_DOWN => "arrow-down",
    REPLACE => "replace",
    REPLACE_ALL => "replace-all",
    CLEAR_ALL => "clear-all",
    COLLAPSE_ALL => "collapse-all",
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
    FILES => "files",
    LIST_FLAT => "list-flat",
    LIST_TREE => "list-tree",
    SYMBOL_COLOR => "symbol-color",
    CHEVRON_DOWN => "chevron-down",
    CHEVRON_LEFT => "chevron-left",
    CHEVRON_RIGHT => "chevron-right",
    CIRCLE_FILLED => "circle-filled",
    CLOSE => "close",
    DIFF_SINGLE => "diff-single",
    ELLIPSIS => "ellipsis",
    GIT_BRANCH => "git-branch",
    GO_TO_FILE => "go-to-file",
    GIT_COMMIT => "git-commit",
    LAYOUT_SIDEBAR_RIGHT => "layout-sidebar-right",
    LAYOUT_SIDEBAR_RIGHT_OFF => "layout-sidebar-right-off",
    REFRESH => "refresh",
    SPARKLE => "sparkle",
    LOADING => "loading",
    CLOUD => "cloud",
    TAG => "tag",
    OPEN_PREVIEW => "open-preview",
    PREVIEW => "preview",
    SEARCH => "search",
    SERVER => "server",
    LAYERS => "layers",
    // The agent panel (spec 14.2).
    TOOLS => "tools",
    STOP => "debug-stop",
    PASS => "pass-filled",
    BOOK => "book",
    COPY => "copy",
    ARROW_RIGHT => "arrow-right",
    CIRCLE => "circle-large",
    PI => "pi",
    LINK_EXTERNAL => "link-external",
    ARROW_UP => "arrow-up",
    SOURCE_CONTROL => "source-control",
    SPLIT_HORIZONTAL => "split-horizontal",
    SPLIT_VERTICAL => "split-vertical",
    MULTIPLE_WINDOWS => "multiple-windows",
    SCREEN_FULL => "screen-full",
    SCREEN_NORMAL => "screen-normal",
    TERMINAL => "terminal",
    OPENAI => "openai",
    NEOVIM => "neovim",
    TMUX => "tmux",
    HOMEBREW => "homebrew",
    PULSE => "pulse",
}

/// A Codicon at `size` px. Set its color with `.text_color(...)` (GPUI tints SVGs with the
/// element's own text color; it isn't inherited from the parent).
pub fn icon(name: &'static str, size: f32) -> Svg {
    svg().path(format!("icons/{name}.svg")).flex_none().size(px(size))
}

/// A file's icon from VS Code's Modern file icon theme (monochrome: drawn in the label's color),
/// looked up as VS Code does: the file name, then its extensions longest first (`spec.ts` before
/// `ts`, `.gitignore` as `gitignore`), else the plain file icon.
pub fn for_file(path: &str) -> &'static str {
    use crate::file_icons_table::{EXTENSIONS, FILE, FILE_NAMES};
    use std::collections::HashMap;
    use std::sync::OnceLock;
    static NAMES: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    static EXTS: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    let names = NAMES.get_or_init(|| FILE_NAMES.iter().copied().collect());
    let exts = EXTS.get_or_init(|| EXTENSIONS.iter().copied().collect());
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    if let Some(icon) = names.get(name.as_str()) {
        return icon;
    }
    name.match_indices('.').find_map(|(i, _)| exts.get(&name[i + 1..]).copied()).unwrap_or(FILE)
}

/// Folder icons from the same theme.
pub fn for_folder(open: bool) -> &'static str {
    if open { crate::file_icons_table::FOLDER_OPEN } else { crate::file_icons_table::FOLDER }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_icons_follow_vs_code() {
        assert_eq!(for_file("crates/scry-app/src/main.rs"), "file-icons/rust");
        assert_eq!(for_file("scripts/bundle.sh"), "file-icons/shell");
        assert_eq!(for_file("scripts/make-icon.swift"), "file-icons/swift");
        assert_eq!(for_file("specs/scry.md"), "file-icons/markdown");
        assert_eq!(for_file(".gitignore"), "file-icons/gitignore");
        assert_eq!(for_file("README.md"), "file-icons/info", "file names before extensions");
        assert_eq!(for_file("Cargo.toml"), crate::file_icons_table::FILE, "no TOML icon in the theme");
        assert_eq!(for_file("Cargo.lock"), crate::file_icons_table::FILE);
        assert_eq!(for_file("types.d.ts"), for_file("x.d.ts"), "compound extensions");
        assert!(crate::file_icons_table::SVGS.iter().any(|(n, _)| *n == for_folder(true)));
    }
}
