//! VS Code's default "Dark Modern" / "Light Modern" colors (spec: Look and feel), chosen from the
//! OS appearance and kept as a GPUI global.

use gpui::{App, Global, Rgba, WindowAppearance, rgb, rgba};

#[derive(Clone, Debug)]
#[allow(dead_code)] // some colors are used by later milestones (conflicts, live state)
pub struct Theme {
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
    pub tab_hover_bg: Rgba,

    pub side_bar: Rgba,
    pub side_bar_title: Rgba,
    pub editor: Rgba,
    pub panel: Rgba,

    pub input_bg: Rgba,
    pub input_border: Rgba,
    pub input_placeholder: Rgba,

    pub badge_bg: Rgba,
    pub badge_fg: Rgba,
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

    pub mode_normal: Rgba,
    pub mode_visual: Rgba,
    pub mode_search: Rgba,
    pub mode_command: Rgba,
    /// Vim block cursor, visual selection and current line in the diff.
    pub cursor: Rgba,
    pub selection_bg: Rgba,
    pub cursor_line_bg: Rgba,
    pub live: Rgba,
}

impl Global for Theme {}

impl Theme {
    pub fn for_appearance(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::dark_modern(),
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self::light_modern(),
        }
    }

    pub fn get(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    pub fn dark_modern() -> Self {
        Self {
            is_dark: true,
            foreground: rgb(0xcccccc),
            description: rgb(0x9d9d9d),
            disabled: rgb(0x6e6e6e),
            border: rgb(0x2b2b2b),
            focus_border: rgb(0x0078d4),

            title_bar: rgb(0x2a2a2a),
            tab_active_bg: rgb(0x1f1f1f),
            tab_inactive_bg: rgb(0x181818),
            tab_active_fg: rgb(0xffffff),
            tab_inactive_fg: rgb(0x9d9d9d),
            tab_active_border_top: rgb(0x0078d4),
            tab_hover_bg: rgb(0x1f1f1f),

            side_bar: rgb(0x181818),
            side_bar_title: rgb(0xcccccc),
            editor: rgb(0x1f1f1f),
            panel: rgb(0x181818),

            input_bg: rgb(0x313131),
            input_border: rgb(0x3c3c3c),
            input_placeholder: rgb(0x989898),

            badge_bg: rgb(0x616161),
            badge_fg: rgb(0xf8f8f8),
            button_hover_bg: rgba(0x5a5d5e50),

            status_bar: rgb(0x181818),
            status_bar_fg: rgb(0xcccccc),

            diff_inserted_line: rgba(0x9bb95524),
            diff_removed_line: rgba(0xff00001f),
            diff_inserted_text: rgba(0x9ccc2c4d),
            diff_removed_text: rgba(0xff000052),
            diff_filler: rgba(0x8080800d),
            diff_fold_bg: rgba(0x8080801a),
            line_number: rgb(0x6e7681),
            code_fg: rgb(0xcccccc),

            list_hover_bg: rgb(0x2a2d2e),
            list_active_bg: rgb(0x04395e),
            list_inactive_bg: rgb(0x37373d),
            list_focus_outline: rgb(0x0078d4),

            window_bg: rgb(0x1f1f1f),
            card_bg: rgb(0x181818),
            card_border: rgb(0x2b2b2b),

            git_modified: rgb(0xe2c08d),
            git_added: rgb(0x73c991),
            git_deleted: rgb(0xc74e39),
            git_conflict: rgb(0xe4676b),

            mode_normal: rgb(0x0078d4),
            mode_visual: rgb(0xc27d1a),
            mode_search: rgb(0x388a34),
            mode_command: rgb(0x8e5bd6),
            cursor: rgb(0xaeafad),
            selection_bg: rgba(0x264f78cc),
            cursor_line_bg: rgba(0xffffff0a),
            live: rgb(0x73c991),
        }
    }

    pub fn light_modern() -> Self {
        Self {
            is_dark: false,
            foreground: rgb(0x3b3b3b),
            description: rgb(0x717171),
            disabled: rgb(0xa0a0a0),
            border: rgb(0xe5e5e5),
            focus_border: rgb(0x005fb8),

            title_bar: rgb(0xdedede),
            tab_active_bg: rgb(0xffffff),
            tab_inactive_bg: rgb(0xf8f8f8),
            tab_active_fg: rgb(0x3b3b3b),
            tab_inactive_fg: rgb(0x868686),
            tab_active_border_top: rgb(0x005fb8),
            tab_hover_bg: rgb(0xffffff),

            side_bar: rgb(0xf8f8f8),
            side_bar_title: rgb(0x3b3b3b),
            editor: rgb(0xffffff),
            panel: rgb(0xf8f8f8),

            input_bg: rgb(0xffffff),
            input_border: rgb(0xcecece),
            input_placeholder: rgb(0x767676),

            badge_bg: rgb(0xcccccc),
            badge_fg: rgb(0x3b3b3b),
            button_hover_bg: rgba(0xb8b8b850),

            status_bar: rgb(0xf8f8f8),
            status_bar_fg: rgb(0x3b3b3b),

            diff_inserted_line: rgba(0x9bb95533),
            diff_removed_line: rgba(0xff000026),
            diff_inserted_text: rgba(0x9ccc2c66),
            diff_removed_text: rgba(0xff00004d),
            diff_filler: rgba(0x8080800f),
            diff_fold_bg: rgba(0x8080801f),
            line_number: rgb(0x6e7681),
            code_fg: rgb(0x3b3b3b),

            list_hover_bg: rgb(0xf2f2f2),
            list_active_bg: rgb(0xe4e6f1),
            list_inactive_bg: rgb(0xe4e6f1),
            list_focus_outline: rgb(0x005fb8),

            window_bg: rgb(0xeeeeee),
            card_bg: rgb(0xffffff),
            card_border: rgb(0xdcdcdc),

            git_modified: rgb(0x895503),
            git_added: rgb(0x587c0c),
            git_deleted: rgb(0xad0707),
            git_conflict: rgb(0xad0707),

            mode_normal: rgb(0x005fb8),
            mode_visual: rgb(0xb36b00),
            mode_search: rgb(0x2e7d32),
            mode_command: rgb(0x7b4fc2),
            cursor: rgb(0x000000),
            selection_bg: rgba(0xadd6ffcc),
            cursor_line_bg: rgba(0x0000000a),
            live: rgb(0x388a34),
        }
    }
}

impl Theme {
    /// VS Code's integrated-terminal ANSI colors (black, red, green, yellow, blue, magenta, cyan,
    /// white, then the bright variants).
    pub fn terminal_ansi(&self) -> [u32; 16] {
        if self.is_dark {
            [
                0x000000, 0xcd3131, 0x0dbc79, 0xe5e510, 0x2472c8, 0xbc3fbc, 0x11a8cd, 0xe5e5e5,
                0x666666, 0xf14c4c, 0x23d18b, 0xf5f543, 0x3b8eea, 0xd670d6, 0x29b8db, 0xe5e5e5,
            ]
        } else {
            [
                0x000000, 0xcd3131, 0x00bc00, 0x949800, 0x0451a5, 0xbc05bc, 0x0598bc, 0x555555,
                0x666666, 0xcd3131, 0x14ce14, 0xb5ba00, 0x0451a5, 0xbc05bc, 0x0598bc, 0xa5a5a5,
            ]
        }
    }

    /// VS Code's Dark+ / Light+ token colors.
    pub fn token_color(&self, token: scry_core::Token) -> Rgba {
        use scry_core::Token::*;
        let hex = if self.is_dark {
            match token {
                Keyword | VariableBuiltin | Tag => 0x569cd6,
                Control => 0xc586c0,
                String => 0xce9178,
                Escape => 0xd7ba7d,
                Comment => 0x6a9955,
                Function => 0xdcdcaa,
                Type => 0x4ec9b0,
                Number => 0xb5cea8,
                Constant => 0x4fc1ff,
                Variable | Property | Attribute => 0x9cdcfe,
                Operator | Punctuation => 0xcccccc,
                Label => 0xc8c8c8,
            }
        } else {
            match token {
                Keyword | VariableBuiltin => 0x0000ff,
                Control => 0xaf00db,
                String => 0xa31515,
                Escape => 0xee0000,
                Comment => 0x008000,
                Function => 0x795e26,
                Type => 0x267f99,
                Number => 0x098658,
                Constant => 0x0070c1,
                Variable | Property => 0x001080,
                Attribute => 0xe50000,
                Tag => 0x800000,
                Operator | Punctuation => 0x3b3b3b,
                Label => 0x000000,
            }
        };
        rgb(hex)
    }
}

/// UI and code fonts (spec: system font for UI, monospace for code).
pub const UI_FONT: &str = ".SystemUIFont";
pub const MONO_FONT: &str = "Menlo";
