//! VS Code's Codicons (CC-BY-4.0, see `assets/icons/CODICON-LICENSE.txt`), bundled as SVGs from
//! `@vscode/codicons` and drawn by GPUI. (The Codicons *font* can't be used: GPUI skips fonts that
//! have no `m` glyph.)

use std::borrow::Cow;

use gpui::{AssetSource, SharedString, Styled, Svg, px, svg};

macro_rules! icons {
    ($($name:ident => $file:literal),* $(,)?) => {
        $(pub const $name: &str = $file;)*

        /// Embedded icon files, served to GPUI as `icons/<name>.svg`.
        pub struct Assets;

        impl AssetSource for Assets {
            fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
                let bytes: Option<&'static [u8]> = match path {
                    $(concat!("icons/", $file, ".svg") =>
                        Some(include_bytes!(concat!("../assets/icons/", $file, ".svg"))),)*
                    _ => None,
                };
                Ok(bytes.map(Cow::Borrowed))
            }

            fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
                Ok([$(concat!("icons/", $file, ".svg")),*]
                    .into_iter()
                    .filter(|p| p.starts_with(path))
                    .map(SharedString::from)
                    .collect())
            }
        }
    };
}

icons! {
    ADD => "add",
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
