//! The colour theme as GPUI colours (spec 4.2), kept as a GPUI global. Themes are data
//! (`scry_core::theme`, TOML files); this is one resolved for drawing, plus the mapping onto
//! GPUI Kit's theme.

use gpui::{App, Global, Rgba, WindowAppearance};
use scry_core::theme::{Color, ColorTheme, Syntax, TerminalColors, ThemeSet};

/// Every theme found (spec 4.2: the built-ins and `themes/` next to `config.toml`), and what
/// was wrong with the one in use.
pub struct Themes {
    pub set: ThemeSet,
    pub problems: Vec<String>,
}

impl Global for Themes {}

impl Themes {
    /// Reads the theme folders again.
    pub fn load() -> Self {
        let dirs: Vec<_> = scry_core::config::Config::themes_dir().into_iter().collect();
        Self { set: ThemeSet::load(&dirs), problems: Vec::new() }
    }

    /// What's wrong with the theme in use, in a line for the status bar.
    pub fn summary(cx: &App) -> Option<String> {
        let problems = &cx.try_global::<Themes>()?.problems;
        let first = problems.first()?;
        Some(match problems.len() {
            1 => format!("theme: {first}"),
            n => format!("theme: {first} (and {} more)", n - 1),
        })
    }
}

/// Installs the theme `config.toml` chooses for the window's appearance (spec 4.2).
pub fn install_chosen(appearance: WindowAppearance, cx: &mut App) {
    if !cx.has_global::<Themes>() {
        cx.set_global(Themes::load());
    }
    let dark = matches!(appearance, WindowAppearance::Dark | WindowAppearance::VibrantDark);
    let choice = cx.try_global::<crate::settings::Settings>().map(|s| s.config.theme.clone()).unwrap_or_default();
    let (colors, problems) = cx.global::<Themes>().set.pick(&choice, dark);
    for problem in &problems {
        eprintln!("scry: theme: {problem}");
    }
    cx.global_mut::<Themes>().problems = problems;
    Theme::from_colors(&colors).install(cx);
}

/// Installs the theme called `name` (the theme picker's preview), if there is one.
pub fn install_named(name: &str, cx: &mut App) -> bool {
    if !cx.has_global::<Themes>() {
        cx.set_global(Themes::load());
    }
    let Some((colors, _)) = cx.global::<Themes>().set.resolve(name) else { return false };
    Theme::from_colors(&colors).install(cx);
    true
}

#[derive(Clone, Debug)]
#[allow(dead_code)] // some colors are used by later milestones (conflicts, live state)
pub struct Theme {
    /// The theme's name: what the terminal's palette and the like are kept for.
    pub name: String,
    pub is_dark: bool,

    pub foreground: Rgba,
    pub description: Rgba,
    pub disabled: Rgba,
    pub border: Rgba,
    pub focus_border: Rgba,

    pub title_bar: Rgba,
    pub tab_active_bg: Rgba,
    pub tab_inactive_bg: Rgba,
    pub tab_active_fg: Rgba,
    pub tab_inactive_fg: Rgba,
    pub tab_active_border_top: Rgba,
    /// An inactive tab under the pointer (spec 4.6).
    pub tab_hover_bg: Rgba,
    /// Background of the terminal panel's tab bar (a shade darker than the panel).
    pub tab_bar_bg: Rgba,
    /// The rounded track behind the title bar's pill tabs (spec 4.6).
    pub tab_track_bg: Rgba,
    /// The active pill tab.
    pub tab_pill_bg: Rgba,

    pub side_bar: Rgba,
    pub side_bar_title: Rgba,
    pub editor: Rgba,
    pub panel: Rgba,

    pub input_bg: Rgba,
    pub input_border: Rgba,
    pub input_placeholder: Rgba,

    pub badge_bg: Rgba,
    pub badge_fg: Rgba,
    /// Primary button (the Commit button).
    pub button_bg: Rgba,
    pub button_hover: Rgba,
    pub button_fg: Rgba,
    pub button_hover_bg: Rgba,

    pub status_bar: Rgba,
    pub status_bar_fg: Rgba,

    /// Diff editor (VS Code diffEditor.* colors): line backgrounds, stronger word highlights.
    pub diff_inserted_line: Rgba,
    pub diff_removed_line: Rgba,
    pub diff_inserted_text: Rgba,
    pub diff_removed_text: Rgba,
    pub diff_filler: Rgba,
    pub diff_fold_bg: Rgba,
    pub line_number: Rgba,
    pub code_fg: Rgba,

    /// Lists (VS Code list.* colors).
    pub list_hover_bg: Rgba,
    pub list_active_bg: Rgba,
    /// Rows a dragged file would land in (VS Code's `list.dropBackground`).
    pub list_drop_bg: Rgba,
    /// The 16 px line between two inactive card tabs (spec 4.6).
    pub tab_separator: Rgba,
    pub list_inactive_bg: Rgba,
    pub list_focus_outline: Rgba,

    /// Floating-panel layout: window background behind the pane cards.
    pub window_bg: Rgba,
    pub card_bg: Rgba,
    pub card_border: Rgba,

    pub git_modified: Rgba,
    pub git_added: Rgba,
    pub git_deleted: Rgba,
    pub git_conflict: Rgba,

    /// Diagnostics (spec 11.3): squiggles, the status bar's counts, Problems.
    pub diagnostic_error: Rgba,
    pub diagnostic_warning: Rgba,
    pub diagnostic_info: Rgba,
    pub diagnostic_hint: Rgba,

    pub mode_normal: Rgba,
    pub mode_visual: Rgba,
    pub mode_search: Rgba,
    pub mode_command: Rgba,
    /// Vim block cursor, visual selection and current line in the diff.
    pub cursor: Rgba,
    pub selection_bg: Rgba,
    pub cursor_line_bg: Rgba,
    pub live: Rgba,

    /// Links in hovers and replies.
    pub link: Rgba,
    /// Matched letters in Quick Open.
    pub match_highlight: Rgba,
    /// Find matches (spec 6.8, 9.9): every match, and the current one.
    pub find_match_bg: Rgba,
    pub find_match_current_bg: Rgba,
    /// Symbol and completion kind icons.
    pub symbol_method: Rgba,
    pub symbol_variable: Rgba,
    pub symbol_class: Rgba,
    /// Text on an accent-coloured badge or button.
    pub on_accent: Rgba,
    /// The editor's change gutter.
    pub gutter_added: Rgba,
    pub gutter_modified: Rgba,
    pub gutter_deleted: Rgba,
    /// The agent panel (spec 14.2).
    pub inline_code: Rgba,
    pub agent_accent: Rgba,
    pub agent_running_bg: Rgba,
    pub agent_running_border: Rgba,
    pub badge_added_fg: Rgba,
    pub badge_added_bg: Rgba,
    pub badge_removed_fg: Rgba,
    pub badge_removed_bg: Rgba,

    pub syntax: Syntax,
    pub terminal: TerminalColors,
}

impl Global for Theme {}

/// A theme colour as a GPUI one.
pub fn rgba(color: Color) -> Rgba {
    Rgba { r: color.r as f32 / 255.0, g: color.g as f32 / 255.0, b: color.b as f32 / 255.0, a: color.a as f32 / 255.0 }
}

impl Theme {
    pub fn get(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    /// Scry Dark (VS Code's 2026 Dark).
    pub fn dark_2026() -> Self {
        Self::from_colors(&ColorTheme::scry_dark())
    }

    /// Scry Light (VS Code's 2026 Light).
    #[cfg(test)]
    pub fn light_2026() -> Self {
        Self::from_colors(&ColorTheme::scry_light())
    }

    /// A resolved theme, for drawing.
    pub fn from_colors(t: &ColorTheme) -> Self {
        let (ui, diff, git, vim, diagnostics) = (&t.ui, &t.diff, &t.git, &t.vim, &t.diagnostics);
        Self {
            name: t.name.clone(),
            is_dark: t.dark,
            foreground: rgba(ui.foreground),
            description: rgba(ui.description),
            disabled: rgba(ui.disabled),
            border: rgba(ui.border),
            focus_border: rgba(ui.focus_border),
            title_bar: rgba(ui.title_bar),
            tab_active_bg: rgba(ui.tab_active_bg),
            tab_inactive_bg: rgba(ui.tab_inactive_bg),
            tab_active_fg: rgba(ui.tab_active_fg),
            tab_inactive_fg: rgba(ui.tab_inactive_fg),
            tab_active_border_top: rgba(ui.tab_active_border_top),
            tab_hover_bg: rgba(ui.tab_hover_bg),
            tab_bar_bg: rgba(ui.tab_bar_bg),
            tab_track_bg: rgba(ui.tab_track_bg),
            tab_pill_bg: rgba(ui.tab_pill_bg),
            side_bar: rgba(ui.side_bar),
            side_bar_title: rgba(ui.side_bar_title),
            editor: rgba(ui.editor),
            panel: rgba(ui.panel),
            input_bg: rgba(ui.input_bg),
            input_border: rgba(ui.input_border),
            input_placeholder: rgba(ui.input_placeholder),
            badge_bg: rgba(ui.badge_bg),
            badge_fg: rgba(ui.badge_fg),
            button_bg: rgba(ui.button_bg),
            button_hover: rgba(ui.button_hover),
            button_fg: rgba(ui.button_fg),
            button_hover_bg: rgba(ui.button_hover_bg),
            status_bar: rgba(ui.status_bar),
            status_bar_fg: rgba(ui.status_bar_fg),
            diff_inserted_line: rgba(diff.inserted_line),
            diff_removed_line: rgba(diff.removed_line),
            diff_inserted_text: rgba(diff.inserted_text),
            diff_removed_text: rgba(diff.removed_text),
            diff_filler: rgba(diff.filler),
            diff_fold_bg: rgba(diff.fold_bg),
            line_number: rgba(ui.line_number),
            code_fg: rgba(ui.code_fg),
            list_hover_bg: rgba(ui.list_hover_bg),
            list_active_bg: rgba(ui.list_active_bg),
            list_drop_bg: rgba(ui.list_drop_bg),
            tab_separator: rgba(ui.tab_separator),
            list_inactive_bg: rgba(ui.list_inactive_bg),
            list_focus_outline: rgba(ui.list_focus_outline),
            window_bg: rgba(ui.window_bg),
            card_bg: rgba(ui.card_bg),
            card_border: rgba(ui.card_border),
            git_modified: rgba(git.modified),
            git_added: rgba(git.added),
            git_deleted: rgba(git.deleted),
            git_conflict: rgba(git.conflict),
            diagnostic_error: rgba(diagnostics.error),
            diagnostic_warning: rgba(diagnostics.warning),
            diagnostic_info: rgba(diagnostics.info),
            diagnostic_hint: rgba(diagnostics.hint),
            mode_normal: rgba(vim.normal),
            mode_visual: rgba(vim.visual),
            mode_search: rgba(vim.search),
            mode_command: rgba(vim.command),
            cursor: rgba(ui.cursor),
            selection_bg: rgba(ui.selection_bg),
            cursor_line_bg: rgba(ui.cursor_line_bg),
            live: rgba(ui.live),
            link: rgba(ui.link),
            match_highlight: rgba(ui.match_highlight),
            find_match_bg: rgba(ui.find_match_bg),
            find_match_current_bg: rgba(ui.find_match_current_bg),
            symbol_method: rgba(ui.symbol_method),
            symbol_variable: rgba(ui.symbol_variable),
            symbol_class: rgba(ui.symbol_class),
            on_accent: rgba(ui.on_accent),
            gutter_added: rgba(diff.gutter_added),
            gutter_modified: rgba(diff.gutter_modified),
            gutter_deleted: rgba(diff.gutter_deleted),
            inline_code: rgba(ui.inline_code),
            agent_accent: rgba(ui.agent_accent),
            agent_running_bg: rgba(ui.agent_running_bg),
            agent_running_border: rgba(ui.agent_running_border),
            badge_added_fg: rgba(diff.badge_added_fg),
            badge_added_bg: rgba(diff.badge_added_bg),
            badge_removed_fg: rgba(diff.badge_removed_fg),
            badge_removed_bg: rgba(diff.badge_removed_bg),
            syntax: t.syntax.clone(),
            terminal: t.terminal.clone(),
        }
    }
}

/// The colours as they were written in Rust before themes became data, kept to check the
/// built-in theme files against.
#[cfg(test)]
mod before_themes_were_data {
    use gpui::{rgb, rgba};
    pub use super::*;

    impl Theme {
    /// VS Code's "2026 Dark" (extensions/theme-defaults/themes/2026-dark.json).
    pub fn literal_dark() -> Self {
        Self {
            is_dark: true,
            foreground: rgb(0xbfbfbf),
            description: rgb(0x8c8c8c),
            disabled: rgb(0x555555),
            border: rgb(0x2a2b2c),
            focus_border: rgb(0x3994bc),

            // The editor tab bar's tone, so the active project tab (the body colour) stands out.
            title_bar: rgb(0x202122),
            tab_active_bg: rgb(0x121314),
            tab_inactive_bg: rgb(0x202122),
            tab_active_fg: rgb(0xbfbfbf),
            tab_inactive_fg: rgb(0x8c8c8c),
            tab_active_border_top: rgb(0x3994bc),
            tab_hover_bg: rgb(0x282929),
            // VS Code's dark tab bar (sampled), so the active tab (the editor colour) stands out.
            tab_bar_bg: rgb(0x202122),
            tab_track_bg: rgb(0x18191a),
            tab_pill_bg: rgb(0x313233),

            side_bar: rgb(0x191a1b),
            side_bar_title: rgb(0xbfbfbf),
            editor: rgb(0x121314),
            panel: rgb(0x191a1b),

            input_bg: rgb(0x191a1b),
            input_border: rgb(0x333536),
            input_placeholder: rgb(0x6b6b6b),

            badge_bg: rgb(0x307e9f),
            badge_fg: rgb(0xffffff),
            button_bg: rgb(0x297aa0),
            button_hover: rgb(0x2b7da3),
            button_fg: rgb(0xffffff),
            button_hover_bg: rgba(0xffffff14),

            status_bar: rgb(0x191a1b),
            status_bar_fg: rgb(0x8c8c8c),

            diff_inserted_line: rgba(0x347d3926),
            diff_removed_line: rgba(0xc93c3726),
            diff_inserted_text: rgba(0x57ab5a4d),
            diff_removed_text: rgba(0xf470674d),
            diff_filler: rgba(0x8080800d),
            diff_fold_bg: rgba(0x8080801a),
            line_number: rgb(0x858889),
            code_fg: rgb(0xbbbebf),

            list_hover_bg: rgba(0xffffff14),
            list_active_bg: rgba(0xffffff22),
            list_drop_bg: rgba(0x383b3dff),
            tab_separator: rgb(0x3a3b3c),
            list_inactive_bg: rgb(0x2c2d2e),
            list_focus_outline: rgba(0x3994bcb3),

            // The body behind the cards and the active tab share the editor colour.
            window_bg: rgb(0x121314),
            card_bg: rgb(0x191a1b),
            card_border: rgb(0x2a2b2c),

            git_modified: rgb(0xe5ba7d),
            git_added: rgb(0x73c991),
            git_deleted: rgb(0xf48771),
            git_conflict: rgb(0xf48771),

            diagnostic_error: rgb(0xf14c4c),
            diagnostic_warning: rgb(0xcca700),
            diagnostic_info: rgb(0x3794ff),
            diagnostic_hint: rgba(0xeeeeeeb3),

            mode_normal: rgb(0x297aa0),
            mode_visual: rgb(0xb5772a),
            mode_search: rgb(0x3f8f4f),
            mode_command: rgb(0x8a63d2),
            cursor: rgb(0xbbbebf),
            selection_bg: rgba(0x276782dd),
            cursor_line_bg: rgb(0x242526),
            live: rgb(0x73c991),
            ..Theme::dark_2026()
        }
    }

    /// VS Code's "2026 Light" (extensions/theme-defaults/themes/2026-light.json).
    pub fn literal_light() -> Self {
        Self {
            is_dark: false,
            foreground: rgb(0x202020),
            description: rgb(0x606060),
            disabled: rgb(0xbbbbbb),
            border: rgb(0xe2e2e5),
            focus_border: rgb(0x0069cc),

            // The editor tab bar's tone, so the active project tab (white, the body) stands out.
            title_bar: rgb(0xf0f0f3),
            tab_active_bg: rgb(0xffffff),
            tab_inactive_bg: rgb(0xfafafd),
            tab_active_fg: rgb(0x202020),
            tab_inactive_fg: rgb(0x606060),
            tab_active_border_top: rgb(0x000000),
            tab_hover_bg: rgb(0xe8e8eb),
            tab_bar_bg: rgb(0xf0f0f3),
            tab_track_bg: rgb(0xe4e4e8),
            tab_pill_bg: rgb(0xffffff),

            side_bar: rgb(0xfafafd),
            side_bar_title: rgb(0x202020),
            editor: rgb(0xffffff),
            panel: rgb(0xfafafd),

            input_bg: rgb(0xffffff),
            input_border: rgba(0xd8d8d8cc),
            input_placeholder: rgb(0x999999),

            badge_bg: rgb(0x0069cc),
            badge_fg: rgb(0xffffff),
            button_bg: rgb(0x0069cc),
            button_hover: rgb(0x0063c1),
            button_fg: rgb(0xffffff),
            button_hover_bg: rgba(0x0000001f),

            status_bar: rgb(0xfafafd),
            status_bar_fg: rgb(0x606060),

            diff_inserted_line: rgba(0x9bb95533),
            diff_removed_line: rgba(0xff000026),
            diff_inserted_text: rgba(0x587c0c40),
            diff_removed_text: rgba(0xad070740),
            diff_filler: rgba(0x8080800f),
            diff_fold_bg: rgba(0x8080801f),
            line_number: rgb(0x606060),
            code_fg: rgb(0x202020),

            list_hover_bg: rgba(0x00000014),
            list_active_bg: rgba(0x00000025),
            list_drop_bg: rgba(0xd6ebffff),
            tab_separator: rgb(0xcecece),
            list_inactive_bg: rgba(0xdadada99),
            list_focus_outline: rgb(0x0069cc),

            window_bg: rgb(0xffffff),
            card_bg: rgb(0xfafafd),
            card_border: rgb(0xe5e5e6),

            git_modified: rgb(0x667309),
            git_added: rgb(0x587c0c),
            git_deleted: rgb(0xad0707),
            git_conflict: rgb(0xad0707),

            diagnostic_error: rgb(0xe51400),
            diagnostic_warning: rgb(0xbf8803),
            diagnostic_info: rgb(0x1a85ff),
            diagnostic_hint: rgb(0x6c6c6c),

            mode_normal: rgb(0x0069cc),
            mode_visual: rgb(0xb36b00),
            mode_search: rgb(0x2e7d32),
            mode_command: rgb(0x7b4fc2),
            cursor: rgb(0x202020),
            selection_bg: rgba(0x0069cc40),
            cursor_line_bg: rgba(0xeaeaea66),
            live: rgb(0x388a34),
            ..Theme::light_2026()
        }
    }
}

impl Theme {
    /// VS Code's integrated-terminal ANSI colors (black, red, green, yellow, blue, magenta, cyan,
    /// white, then the bright variants).
    pub fn literal_terminal_ansi(&self) -> [u32; 16] {
        if self.is_dark {
            // The 2026 palette (as in the matching Ghostty / iTerm2 themes, spec 12.4).
            [
                0x121314, 0xf48771, 0x73c991, 0xe5ba7d, 0x569cd6, 0xd2a8ff, 0x4ec9b0, 0xbbbebf,
                0x8b949e, 0xf48771, 0x73c991, 0xe5ba7d, 0x569cd6, 0xd2a8ff, 0x4ec9b0, 0xededed,
            ]
        } else {
            [
                0x202020, 0xad0707, 0x587c0c, 0x667309, 0x0550ae, 0x8250df, 0x267f99, 0x606060,
                0x6e7781, 0xad0707, 0x587c0c, 0x667309, 0x0550ae, 0x8250df, 0x267f99, 0x202020,
            ]
        }
    }

    /// The 2026 themes' syntax colours (GitHub-style palette).
    pub fn literal_token_color(&self, token: scry_core::Token) -> Rgba {
        use scry_core::Token::*;
        let hex = if self.is_dark {
            match token {
                Keyword | Control => 0xff7b72,
                String => 0xa5d6ff,
                Escape => 0x7ee787,
                Comment => 0x8b949e,
                Function => 0xd2a8ff,
                Type => 0xffa657,
                Number | Constant | VariableBuiltin | Property | Attribute | Label => 0x79c0ff,
                Tag => 0x7ee787,
                Variable | Operator | Punctuation => 0xc9d1d9,
            }
        } else {
            match token {
                Keyword | Control => 0xcf222e,
                String => 0x0a3069,
                Escape => 0x116329,
                Comment => 0x6e7781,
                Function => 0x8250df,
                Type => 0x953800,
                Number | Constant | VariableBuiltin | Property | Attribute | Label => 0x0550ae,
                Tag => 0x116329,
                Variable | Operator | Punctuation => 0x1f2328,
            }
        };
        rgb(hex)
    }
}

}

impl Theme {
    /// The terminal's 16 ANSI colours (black … bright white), as `0xrrggbb`.
    pub fn terminal_ansi(&self) -> [u32; 16] {
        self.terminal.ansi().map(Color::rgb_u32)
    }

    /// A token kind's colour in code.
    pub fn token_color(&self, token: scry_core::Token) -> Rgba {
        rgba(self.syntax.color(token))
    }
}

/// `#rrggbb` / `#rrggbbaa` for an [`Rgba`], for gpui-kit's JSON theme format.
fn hex(color: Rgba) -> String {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}{:02x}", byte(color.r), byte(color.g), byte(color.b), byte(color.a))
}

impl Theme {
    /// Editor colors and syntax in the Zed-compatible format GPUI Kit reads.
    pub(crate) fn kit_highlight(&self) -> serde_json::Value {
        let token = |t: scry_core::Token| serde_json::json!({ "color": hex(self.token_color(t)) });
        use scry_core::Token::*;
        let mut theme = serde_json::json!({
            "name": "Scry",
            "appearance": if self.is_dark { "dark" } else { "light" },
            "style": {
                "editor.background": hex(self.editor),
                "editor.foreground": hex(self.code_fg),
                "editor.active_line.background": hex(self.cursor_line_bg),
                "editor.line_number": hex(self.line_number),
                "editor.active_line_number": hex(self.foreground),
                "editor.gutter.background": hex(self.editor),
                "syntax": {
                    "keyword": token(Keyword), "string": token(String), "string.escape": token(Escape),
                    "comment": token(Comment), "comment_doc": token(Comment), "function": token(Function),
                    "type": token(Type), "number": token(Number), "boolean": token(Constant),
                    "constant": token(Constant), "variable.special": token(VariableBuiltin),
                    "property": token(Property), "attribute": token(Attribute), "tag": token(Tag),
                    "label": token(Label), "variable": token(Variable), "operator": token(Operator),
                    "punctuation": token(Punctuation), "punctuation.bracket": token(Punctuation),
                    "punctuation.delimiter": token(Punctuation),
                    // Markdown (tree-sitter-md through the kit).
                    "title": { "color": hex(self.token_color(Constant)), "font_weight": 700 },
                    "text.literal": token(String), "text.code.span": token(String),
                    "link_text": token(Function), "link_uri": token(String),
                    // Heading `#` marks (and `>`) styled like the heading, as VS Code does.
                    "punctuation.special": { "color": hex(self.token_color(Constant)), "font_weight": 700 },
                    "punctuation.list_marker": token(Type),
                    "emphasis": { "font_style": "italic" }, "emphasis.strong": { "font_weight": 700 }
                }
            }
        });
        // Squiggles (spec 11.3).
        let style = &mut theme["style"];
        for (key, color) in [("error", self.diagnostic_error), ("warning", self.diagnostic_warning), ("info", self.diagnostic_info), ("hint", self.diagnostic_hint)] {
            style[key] = hex(color).into();
        }
        theme
    }

    /// Sets this theme as the global and makes GPUI Kit's components (the code editor) follow
    /// it: light/dark mode, the configured fonts, Scry's colors and token colors.
    pub fn install(self, cx: &mut App) {
        use gpui_kit::component::{Theme as KitTheme, ThemeMode};
        use gpui_kit::component::highlighter::HighlightTheme;

        let fonts = cx.try_global::<crate::settings::Settings>().map(|s| s.fonts.clone()).unwrap_or_default();
        KitTheme::change(if self.is_dark { ThemeMode::Dark } else { ThemeMode::Light }, None, cx);

        let highlight: Option<HighlightTheme> = serde_json::from_value(self.kit_highlight()).ok();

        let kit = KitTheme::global_mut(cx);
        kit.font_family = fonts.ui.clone();
        kit.mono_font_family = fonts.code.clone();
        kit.mono_font_size = gpui::px(fonts.code_size);
        // The kit's caret blinks forever by default, even in a background window, and every blink
        // redraws the window. Stop after a while idle so an untouched Scry uses no CPU.
        kit.cursor_blink = gpui_kit::component::input::CursorBlink::blinking(std::time::Duration::from_millis(500))
            .with_idle_timeout(std::time::Duration::from_secs(10));
        if let Some(highlight) = highlight {
            kit.highlight_theme = std::sync::Arc::new(highlight);
        }
        let c = &mut kit.colors;
        let h = |color: Rgba| gpui::Hsla::from(color);
        c.background = h(self.editor);
        c.foreground = h(self.code_fg);
        c.border = h(self.card_border);
        c.caret = h(self.cursor);
        c.selection = h(self.selection_bg);
        c.input = h(self.input_border);
        c.ring = h(self.focus_border);
        c.popover = h(self.side_bar);
        c.popover_foreground = h(self.foreground);
        c.muted = h(self.list_hover_bg);
        c.muted_foreground = h(self.description);
        c.accent = h(self.list_hover_bg);
        c.accent_foreground = h(self.foreground);
        c.list_active = h(self.list_active_bg);
        c.list_hover = h(self.list_hover_bg);
        c.primary = h(self.button_bg);
        c.primary_hover = h(self.button_hover);
        c.primary_foreground = h(self.button_fg);
        cx.set_global(self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The built-in theme files hold exactly the colours that were written in Rust before
    /// themes became data (spec 4.2).
    #[test]
    fn the_builtin_theme_files_match_the_colours_they_replaced() {
        for (theme, literal) in [(Theme::dark_2026(), Theme::literal_dark()), (Theme::light_2026(), Theme::literal_light())] {
            assert_eq!(format!("{theme:?}"), format!("{literal:?}"));
            assert_eq!(theme.terminal_ansi(), literal.literal_terminal_ansi());
            use scry_core::Token::*;
            for token in [Keyword, Control, String, Escape, Comment, Function, Type, Number, Constant, Variable, VariableBuiltin, Property, Operator, Punctuation, Tag, Attribute, Label] {
                assert_eq!(theme.token_color(token), literal.literal_token_color(token), "{token:?}");
            }
        }
    }

    /// `theme` in config.toml picks what's installed, per appearance or always (spec 4.2).
    #[gpui::test]
    fn the_theme_config_toml_chooses_is_installed_for_the_appearance(cx: &mut gpui::TestAppContext) {
        use scry_core::config::ThemeChoice;
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(crate::settings::Settings::defaults());
            cx.set_global(Themes { set: ThemeSet::builtin(), problems: Vec::new() });
            install_chosen(WindowAppearance::Light, cx);
            assert_eq!(Theme::get(cx).name, "Scry Light");
            install_chosen(WindowAppearance::VibrantDark, cx);
            assert_eq!(Theme::get(cx).name, "Scry Dark");
            assert_eq!(Themes::summary(cx), None);

            cx.global_mut::<crate::settings::Settings>().config.theme = ThemeChoice::Fixed("Scry Light".into());
            install_chosen(WindowAppearance::Dark, cx);
            assert_eq!(Theme::get(cx).name, "Scry Light", "one theme whatever the OS says");

            cx.global_mut::<crate::settings::Settings>().config.theme = ThemeChoice::Fixed("Nope".into());
            install_chosen(WindowAppearance::Dark, cx);
            assert_eq!(Theme::get(cx).name, "Scry Dark", "an unknown name falls back");
            assert!(Themes::summary(cx).is_some_and(|s| s.contains("Nope")));
        });
    }

    /// The picker's preview installs a theme by name; Esc installs the chosen one again.
    #[gpui::test]
    fn a_previewed_theme_is_put_back_by_the_chosen_one(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(crate::settings::Settings::defaults());
            cx.set_global(Themes { set: ThemeSet::builtin(), problems: Vec::new() });
            install_chosen(WindowAppearance::Dark, cx);
            assert!(install_named("Scry Light", cx));
            assert_eq!(Theme::get(cx).name, "Scry Light");
            assert!(!install_named("Nope", cx), "an unknown name changes nothing");
            assert_eq!(Theme::get(cx).name, "Scry Light");
            install_chosen(WindowAppearance::Dark, cx);
            assert_eq!(Theme::get(cx).name, "Scry Dark");
        });
    }

    /// The kit drops a theme it can't read (and with it every syntax color), so check both.
    #[test]
    fn kit_highlight_themes_parse() {
        for theme in [Theme::dark_2026(), Theme::light_2026()] {
            let parsed: Result<gpui_kit::component::highlighter::HighlightTheme, _> = serde_json::from_value(theme.kit_highlight());
            assert!(parsed.is_ok(), "{:?}", parsed.err());
        }
    }
}
