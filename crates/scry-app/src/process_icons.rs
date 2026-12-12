//! Icons for what panes show (spec 12.2). A terminal's process gets a small app-style tile: its
//! mark in white on a tile of its colour, or its full-colour logo on a white tile; other items
//! keep their plain icons.

use gpui::{AnyElement, Hsla, IntoElement, ParentElement, Styled, div, img, px, rgb};

use crate::icons::{self, icon};

/// A pane's icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemIcon {
    /// A plain monochrome icon (`icons/<name>.svg`) in the text colour: files, diffs.
    Mono(&'static str),
    /// A monochrome mark in white on a tile of the given colour.
    Tile(&'static str, u32),
    /// A full-colour logo (`process-icons/<name>.svg`) on a white tile.
    Brand(&'static str),
}

/// Shells and anything unknown: a terminal on a dark tile.
const TERMINAL: ItemIcon = ItemIcon::Tile(icons::TERMINAL, 0x2b2d31);

/// An ACP agent's logo by its name (spec 14.2): the built-ins' marks, a sparkle for others.
pub fn for_agent(name: &str) -> ItemIcon {
    let name = name.to_ascii_lowercase();
    match () {
        _ if name.contains("claude") => ItemIcon::Brand("claude"),
        _ if name.contains("codex") || name.contains("openai") => ItemIcon::Tile(icons::OPENAI, 0x000000),
        _ if name.contains("opencode") => ItemIcon::Brand("opencode"),
        _ if name.contains("copilot") => ItemIcon::Brand("copilot"),
        _ if name.contains("gemini") => ItemIcon::Brand("gemini-ai"),
        _ if name.contains("cursor") => ItemIcon::Brand("cursor"),
        _ if name == "pi" || name.starts_with("pi ") || name.starts_with("pi-") => ItemIcon::Tile(icons::PI, 0x2f3136),
        _ => ItemIcon::Tile(icons::SPARKLE, 0x5b5fc7),
    }
}

/// The icon for a process name (as `scry_core::pty::name_of` gives it).
pub fn for_process(process: &str) -> ItemIcon {
    use ItemIcon::{Brand, Tile};
    let name = process.rsplit('/').next().unwrap_or(process).trim_start_matches('-').to_ascii_lowercase();
    if name.starts_with("python") {
        return Brand("python");
    }
    match name.as_str() {
        "nvim" | "neovim" => Tile(icons::NEOVIM, 0x1f6fd1),
        "vim" | "vi" | "gvim" => Brand("vim"),
        "claude" => Brand("claude"),
        "codex" => Tile(icons::OPENAI, 0x000000),
        "gemini" | "gemini-cli" => Brand("gemini-ai"),
        "copilot" | "gh-copilot" => Brand("copilot"),
        "cursor" | "cursor-agent" => Brand("cursor"),
        "opencode" => Brand("opencode"),
        "node" | "nodejs" | "npx" => Brand("nodejs"),
        "npm" => Brand("npm"),
        "pnpm" | "pnpx" => Brand("pnpm"),
        "yarn" => Brand("yarn"),
        "bun" | "bunx" => Brand("bun"),
        "deno" => Brand("deno"),
        "ipython" | "pip" | "pip3" => Brand("python"),
        "uv" | "uvx" => Brand("uv"),
        "cargo" | "rustc" | "rustup" | "rust-analyzer" => Brand("rust"),
        "go" | "gopls" => Brand("go"),
        "ruby" | "irb" | "bundle" | "rails" => Brand("ruby"),
        "java" | "javac" | "gradle" | "mvn" => Brand("java"),
        "lua" | "luajit" => Brand("lua"),
        "zig" => Brand("zig"),
        "git" | "lazygit" | "tig" | "gitui" => Brand("git"),
        "docker" | "docker-compose" | "lazydocker" => Brand("docker"),
        "kubectl" | "k9s" | "helm" => Brand("kubernetes"),
        "make" | "gmake" => Brand("makefile"),
        "just" => Brand("just"),
        "brew" => Tile(icons::HOMEBREW, 0xd9952b),
        "tmux" => Tile(icons::TMUX, 0x1a9f1d),
        "pwsh" | "powershell" => Brand("powershell"),
        "ssh" | "mosh" | "et" => Tile(icons::SERVER, 0x4a4d55),
        "htop" | "btop" | "top" | "btm" => Tile(icons::PULSE, 0x3a3d44),
        _ => TERMINAL,
    }
}

/// Draws an icon: a plain one `size` px in `color`; a tile `size + 2` px square.
pub fn render(item_icon: ItemIcon, size: f32, color: impl Into<Hsla>) -> AnyElement {
    let tile = |bg: gpui::Rgba| div().flex().flex_none().items_center().justify_center().size(px(size + 2.)).rounded(px(4.)).bg(bg);
    match item_icon {
        ItemIcon::Mono(name) => icon(name, size).text_color(color.into()).into_any_element(),
        ItemIcon::Tile(name, bg) => tile(rgb(bg)).child(icon(name, (size * 0.72).round()).text_color(gpui::white())).into_any_element(),
        ItemIcon::Brand(name) => tile(rgb(0xffffff))
            .border_1()
            .border_color(gpui::black().opacity(0.12))
            .child(img(format!("process-icons/{name}.svg")).flex_none().size(px((size * 0.78).round())))
            .into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_get_their_logos() {
        assert_eq!(for_agent("Claude"), ItemIcon::Brand("claude"));
        assert_eq!(for_agent("Codex"), ItemIcon::Tile(icons::OPENAI, 0x000000));
        assert_eq!(for_agent("OpenCode"), ItemIcon::Brand("opencode"));
        assert_eq!(for_agent("Copilot"), ItemIcon::Brand("copilot"));
        assert_eq!(for_agent("pi"), ItemIcon::Tile(icons::PI, 0x2f3136));
        assert_eq!(for_agent("Pinecone"), ItemIcon::Tile(icons::SPARKLE, 0x5b5fc7), "not pi");
    }

    #[test]
    fn processes_get_their_tiles() {
        assert_eq!(for_process("nvim"), ItemIcon::Tile(icons::NEOVIM, 0x1f6fd1));
        assert_eq!(for_process("claude"), ItemIcon::Brand("claude"));
        assert_eq!(for_process("codex"), ItemIcon::Tile(icons::OPENAI, 0x000000));
        assert_eq!(for_process("gemini-cli"), ItemIcon::Brand("gemini-ai"));
        assert_eq!(for_process("python3.12"), ItemIcon::Brand("python"));
        assert_eq!(for_process("-zsh"), TERMINAL);
        assert_eq!(for_process("bash"), TERMINAL);
        assert_eq!(for_process("whatever"), TERMINAL);
        // Every logo named here is bundled.
        for name in ["vim", "claude", "gemini", "copilot", "cursor", "opencode", "node", "npm", "pnpm", "yarn", "bun", "deno", "pip", "uv", "cargo", "go", "ruby", "java", "lua", "zig", "git", "docker", "kubectl", "make", "just", "pwsh"] {
            if let ItemIcon::Brand(mark) = for_process(name) {
                assert!(crate::process_icons_table::SVGS.iter().any(|(n, _)| *n == mark), "{mark} isn't bundled");
            }
        }
    }
}
