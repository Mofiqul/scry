//! Colour themes as data (spec 4.2): a theme is a TOML file of named colours (tokens), grouped
//! in tables. Nothing here knows about the UI toolkit, so every client (the desktop app, and the
//! planned phone apps) reads the same files.
//!
//! A [`ThemeSource`] is a theme as written: some tokens, maybe `extends = "Other"`. Resolving it
//! against its base gives a [`ColorTheme`] with every token set. The built-in themes are full;
//! a user's theme can be a few lines.

use std::fmt;
use std::path::{Path, PathBuf};

use crate::config::ThemeChoice;

pub mod vscode;

pub const SCRY_DARK_NAME: &str = "Scry Dark";
pub const SCRY_LIGHT_NAME: &str = "Scry Light";

/// An sRGB colour with alpha.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const fn rgb(hex: u32) -> Color {
        Color { r: (hex >> 16) as u8, g: (hex >> 8) as u8, b: hex as u8, a: 0xff }
    }

    /// `#rgb`, `#rgba`, `#rrggbb` or `#rrggbbaa` (the forms VS Code themes use too).
    pub fn parse(text: &str) -> Option<Color> {
        let hex = text.trim().strip_prefix('#')?;
        if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let digits: Vec<u8> = match hex.len() {
            3 | 4 => hex.chars().map(|c| c.to_digit(16).unwrap() as u8 * 17).collect(),
            6 | 8 => (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect(),
            _ => return None,
        };
        Some(Color { r: digits[0], g: digits[1], b: digits[2], a: digits.get(3).copied().unwrap_or(0xff) })
    }

    /// The colour as `0xrrggbb`, alpha dropped.
    pub fn rgb_u32(self) -> u32 {
        (self.r as u32) << 16 | (self.g as u32) << 8 | self.b as u32
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02x}{:02x}{:02x}", self.r, self.g, self.b)?;
        if self.a != 0xff {
            write!(f, "{:02x}", self.a)?;
        }
        Ok(())
    }
}

/// A table of tokens: a struct with a colour per key, and the list of its keys.
macro_rules! tokens {
    ($(#[$meta:meta])* $name:ident { $($(#[$field_meta:meta])* $field:ident),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq, Default)]
        pub struct $name {
            $($(#[$field_meta])* pub $field: Color,)*
        }

        impl $name {
            pub const KEYS: &'static [&'static str] = &[$(stringify!($field)),*];

            /// Sets a token by key; false for a key this table doesn't have.
            pub fn set(&mut self, key: &str, color: Color) -> bool {
                match key {
                    $(stringify!($field) => self.$field = color,)*
                    _ => return false,
                }
                true
            }

            pub fn get(&self, key: &str) -> Option<Color> {
                match key {
                    $(stringify!($field) => Some(self.$field),)*
                    _ => None,
                }
            }
        }
    };
}

tokens!(
    /// Surfaces, text, borders and controls.
    Ui {
        foreground, description, disabled, border, focus_border,
        title_bar, tab_active_bg, tab_inactive_bg, tab_active_fg, tab_inactive_fg, tab_active_border_top,
        tab_hover_bg, tab_bar_bg, tab_track_bg, tab_pill_bg, tab_separator,
        side_bar, side_bar_title, editor, panel, window_bg, card_bg, card_border,
        input_bg, input_border, input_placeholder,
        badge_bg, badge_fg, button_bg, button_hover, button_fg, button_hover_bg,
        status_bar, status_bar_fg,
        list_hover_bg, list_active_bg, list_drop_bg, list_inactive_bg, list_focus_outline,
        line_number, code_fg, cursor, selection_bg, cursor_line_bg, live,
        /// Links in hovers and replies.
        link,
        /// Matched letters in Quick Open (VS Code's `list.highlightForeground`).
        match_highlight,
        /// Find matches in a file and in Search results (spec 6.8, 9.9): every match, and the
        /// current one (VS Code's `editor.findMatchHighlightBackground` / `findMatchBackground`).
        find_match_bg, find_match_current_bg,
        /// Symbol and completion kind icons: methods and functions, variables and fields,
        /// classes and the like.
        symbol_method, symbol_variable, symbol_class,
        /// Text on an accent-coloured badge or button.
        on_accent,
        /// Inline code in the agent's replies.
        inline_code,
        /// The agent panel's accent: the running card's text and progress (spec 14.2).
        agent_accent, agent_running_bg, agent_running_border,
    }
);

tokens!(
    /// Token kinds of code (spec 2.6), for the editor, diff view and markdown.
    Syntax {
        keyword, control, string, escape, comment, function, r#type, number, constant, variable,
        variable_builtin, property, operator, punctuation, tag, attribute, label,
    }
);

tokens!(
    /// The terminal's palette (Article 12).
    TerminalColors {
        black, red, green, yellow, blue, magenta, cyan, white,
        bright_black, bright_red, bright_green, bright_yellow, bright_blue, bright_magenta, bright_cyan, bright_white,
        background, foreground, cursor, selection,
    }
);

tokens!(
    /// The diff view and the editor's change gutter.
    Diff {
        inserted_line, removed_line, inserted_text, removed_text, filler, fold_bg, gutter_added, gutter_modified, gutter_deleted,
        /// The `+n` / `−n` badges on edits (spec 14.2).
        badge_added_fg, badge_added_bg, badge_removed_fg, badge_removed_bg,
    }
);

tokens!(
    /// Git decorations.
    Git { modified, added, deleted, conflict }
);

tokens!(
    /// Language server diagnostics: squiggles, counts and Problems (spec 11.3).
    Diagnostics { error, warning, info, hint }
);

tokens!(
    /// Vim mode colours.
    Vim { normal, visual, search, command }
);

impl TerminalColors {
    /// The 16 ANSI colours in order (black … bright white).
    pub fn ansi(&self) -> [Color; 16] {
        [
            self.black, self.red, self.green, self.yellow, self.blue, self.magenta, self.cyan, self.white,
            self.bright_black, self.bright_red, self.bright_green, self.bright_yellow, self.bright_blue, self.bright_magenta, self.bright_cyan,
            self.bright_white,
        ]
    }
}

impl Syntax {
    pub fn color(&self, token: crate::Token) -> Color {
        use crate::Token::*;
        match token {
            Keyword => self.keyword,
            Control => self.control,
            String => self.string,
            Escape => self.escape,
            Comment => self.comment,
            Function => self.function,
            Type => self.r#type,
            Number => self.number,
            Constant => self.constant,
            Variable => self.variable,
            VariableBuiltin => self.variable_builtin,
            Property => self.property,
            Operator => self.operator,
            Punctuation => self.punctuation,
            Tag => self.tag,
            Attribute => self.attribute,
            Label => self.label,
        }
    }
}

/// A theme with every token set.
#[derive(Clone, Debug, PartialEq)]
pub struct ColorTheme {
    pub name: String,
    pub dark: bool,
    pub ui: Ui,
    pub syntax: Syntax,
    pub terminal: TerminalColors,
    pub diff: Diff,
    pub git: Git,
    pub diagnostics: Diagnostics,
    pub vim: Vim,
}

/// The table names, in file order.
pub const TABLES: &[&str] = &["ui", "syntax", "terminal", "diff", "git", "diagnostics", "vim"];

impl ColorTheme {
    fn blank(name: &str, dark: bool) -> ColorTheme {
        ColorTheme {
            name: name.into(),
            dark,
            ui: Ui::default(),
            syntax: Syntax::default(),
            terminal: TerminalColors::default(),
            diff: Diff::default(),
            git: Git::default(),
            diagnostics: Diagnostics::default(),
            vim: Vim::default(),
        }
    }

    /// Sets `table.key`; false for a token no table has.
    pub fn set(&mut self, table: &str, key: &str, color: Color) -> bool {
        // `type` is a keyword in Rust: its field is `r#type`, its key `type`.
        let key = if key == "type" { "r#type" } else { key };
        match table {
            "ui" => self.ui.set(key, color),
            "syntax" => self.syntax.set(key, color),
            "terminal" => self.terminal.set(key, color),
            "diff" => self.diff.set(key, color),
            "git" => self.git.set(key, color),
            "diagnostics" => self.diagnostics.set(key, color),
            "vim" => self.vim.set(key, color),
            _ => false,
        }
    }

    /// Every token's key in a table (`type` for the syntax table's `r#type`).
    pub fn keys(table: &str) -> Vec<&'static str> {
        let keys = match table {
            "ui" => Ui::KEYS,
            "syntax" => Syntax::KEYS,
            "terminal" => TerminalColors::KEYS,
            "diff" => Diff::KEYS,
            "git" => Git::KEYS,
            "diagnostics" => Diagnostics::KEYS,
            "vim" => Vim::KEYS,
            _ => &[],
        };
        keys.iter().map(|k| if *k == "r#type" { "type" } else { k }).collect()
    }

    /// Scry Dark (VS Code's 2026 Dark).
    pub fn scry_dark() -> ColorTheme {
        builtin(SCRY_DARK)
    }

    /// Scry Light (VS Code's 2026 Light).
    pub fn scry_light() -> ColorTheme {
        builtin(SCRY_LIGHT)
    }

    /// The built-in theme of an appearance: what a theme leaves out comes from it.
    pub fn base(dark: bool) -> ColorTheme {
        if dark { Self::scry_dark() } else { Self::scry_light() }
    }

    /// The built-in themes.
    pub fn builtins() -> Vec<ColorTheme> {
        vec![Self::scry_dark(), Self::scry_light()]
    }
}

const SCRY_DARK: &str = include_str!("../themes/scry-dark.toml");
const SCRY_LIGHT: &str = include_str!("../themes/scry-light.toml");

fn builtin(text: &str) -> ColorTheme {
    let source = ThemeSource::parse(text).expect("built-in themes parse");
    let (theme, problems) = source.resolve_complete();
    debug_assert!(problems.is_empty(), "built-in theme {}: {problems:?}", source.name);
    theme
}

/// A theme as written: its name, appearance, what it extends, and the tokens it sets.
#[derive(Clone, Debug, PartialEq)]
pub struct ThemeSource {
    pub name: String,
    pub dark: bool,
    pub extends: Option<String>,
    /// `(table, key, value)` as written, value not yet parsed.
    pub tokens: Vec<(String, String, String)>,
    /// What was wrong with the file's shape (not its tokens, which resolving checks).
    pub problems: Vec<String>,
}

impl ThemeSource {
    /// Reads a TOML theme file. Fails only when it isn't TOML or has no name.
    pub fn parse(text: &str) -> Result<ThemeSource, String> {
        let table: toml::Table = text.parse().map_err(|e: toml::de::Error| e.message().to_string())?;
        let mut problems = Vec::new();
        let name = match table.get("name") {
            Some(toml::Value::String(name)) if !name.trim().is_empty() => name.trim().to_string(),
            _ => return Err("a theme needs a `name`".into()),
        };
        let dark = match table.get("appearance") {
            Some(toml::Value::String(a)) if a == "dark" => true,
            Some(toml::Value::String(a)) if a == "light" => false,
            None => true,
            Some(other) => {
                problems.push(format!("`appearance` is \"dark\" or \"light\", not {other}"));
                true
            }
        };
        let extends = match table.get("extends") {
            Some(toml::Value::String(base)) => Some(base.trim().to_string()),
            None => None,
            Some(other) => {
                problems.push(format!("`extends` names a theme, not {other}"));
                None
            }
        };
        let mut tokens = Vec::new();
        for (key, value) in &table {
            match (key.as_str(), value) {
                ("name" | "appearance" | "extends", _) => {}
                (t, toml::Value::Table(entries)) if TABLES.contains(&t) => {
                    for (token, value) in entries {
                        match value {
                            toml::Value::String(color) => tokens.push((t.to_string(), token.clone(), color.clone())),
                            other => problems.push(format!("{t}.{token}: a colour is a \"#rrggbb\" string, not {other}")),
                        }
                    }
                }
                (other, _) => problems.push(format!("unknown key `{other}`")),
            }
        }
        Ok(ThemeSource { name, dark, extends, tokens, problems })
    }

    /// The full theme: its tokens over `base` (else over the built-in of its appearance), and
    /// what was wrong (unknown tokens, colours that don't parse).
    pub fn resolve_over(&self, base: Option<&ColorTheme>) -> (ColorTheme, Vec<String>) {
        let base = base.cloned().unwrap_or_else(|| ColorTheme::base(self.dark));
        self.apply(base)
    }

    /// A theme with nothing beneath it (the built-ins): it must set every token.
    fn resolve_complete(&self) -> (ColorTheme, Vec<String>) {
        let (theme, mut problems) = self.apply(ColorTheme::blank(&self.name, self.dark));
        for table in TABLES {
            for key in ColorTheme::keys(table) {
                if !self.tokens.iter().any(|(t, k, _)| t == table && k == key) {
                    problems.push(format!("{table}.{key} isn't set"));
                }
            }
        }
        (theme, problems)
    }

    fn apply(&self, mut theme: ColorTheme) -> (ColorTheme, Vec<String>) {
        theme.name = self.name.clone();
        theme.dark = self.dark;
        let mut problems = self.problems.clone();
        for (table, key, value) in &self.tokens {
            match Color::parse(value) {
                Some(color) if theme.set(table, key, color) => {}
                Some(_) => problems.push(format!("unknown token {table}.{key}")),
                None => problems.push(format!("{table}.{key}: \"{value}\" isn't a colour")),
            }
        }
        (theme, problems)
    }
}

/// Every theme Scry can use (spec 4.2): the built-ins, then the files of each folder in order;
/// a later theme of the same name wins. Extensions will add their folders here.
#[derive(Clone, Debug)]
pub struct ThemeSet {
    /// Each theme as written, and the file it came from (none for a built-in).
    sources: Vec<(ThemeSource, Option<PathBuf>)>,
    /// Files that couldn't be read as themes at all.
    pub problems: Vec<String>,
}

impl ThemeSet {
    pub fn builtin() -> ThemeSet {
        let sources = [SCRY_DARK, SCRY_LIGHT].iter().map(|text| (ThemeSource::parse(text).expect("built-in themes parse"), None)).collect();
        ThemeSet { sources, problems: Vec::new() }
    }

    /// The built-ins and every theme file in `dirs` (missing folders are fine).
    pub fn load(dirs: &[PathBuf]) -> ThemeSet {
        let mut set = ThemeSet::builtin();
        for dir in dirs {
            let Ok(entries) = std::fs::read_dir(dir) else { continue };
            let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "toml" || e == "json")).collect();
            paths.sort();
            for path in paths {
                set.add_file(&path);
            }
        }
        set
    }

    /// Adds one theme file: Scry's TOML, or a VS Code theme (`.json`).
    pub fn add_file(&mut self, path: &Path) {
        let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let stem = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let is_json = path.extension().is_some_and(|e| e == "json");
        let source = std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|text| {
            if is_json { vscode::parse(&text, &stem) } else { ThemeSource::parse(&text) }
        });
        match source {
            Ok(source) => self.sources.push((source, Some(path.to_path_buf()))),
            Err(error) => self.problems.push(format!("{file}: {error}")),
        }
    }

    /// Every theme's name and whether it's dark, by name (one entry per name).
    pub fn names(&self) -> Vec<(String, bool)> {
        let mut names: Vec<(String, bool)> = Vec::new();
        for (source, _) in self.sources.iter().rev() {
            if !names.iter().any(|(n, _)| *n == source.name) {
                names.push((source.name.clone(), source.dark));
            }
        }
        names.sort_by_key(|(name, _)| name.to_lowercase());
        names
    }

    /// The theme named `name`, resolved through what it extends, and what was wrong with it
    /// (each problem names the file). None when there's no such theme.
    pub fn resolve(&self, name: &str) -> Option<(ColorTheme, Vec<String>)> {
        self.resolve_within(name, 0)
    }

    fn resolve_within(&self, name: &str, depth: usize) -> Option<(ColorTheme, Vec<String>)> {
        let (source, path) = self.sources.iter().rev().find(|(s, _)| s.name == name)?;
        let label = path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| name.to_string());
        let (theme, problems) = match (path, &source.extends) {
            (None, _) => source.resolve_complete(),
            (Some(_), None) => source.resolve_over(None),
            (Some(_), Some(base)) => {
                // A loop of `extends` stops here and falls back to the built-in.
                let resolved = if depth < 8 && base != name { self.resolve_within(base, depth + 1) } else { None };
                match resolved {
                    Some((base_theme, _)) => source.resolve_over(Some(&base_theme)),
                    None => {
                        let (theme, mut problems) = source.resolve_over(None);
                        problems.push(format!("extends \"{base}\", which isn't a theme here"));
                        (theme, problems)
                    }
                }
            }
        };
        Some((theme, problems.into_iter().map(|p| format!("{label}: {p}")).collect()))
    }

    /// The theme `choice` names for the OS appearance; an unknown name gives the built-in of
    /// that appearance, and says so.
    pub fn pick(&self, choice: &ThemeChoice, dark: bool) -> (ColorTheme, Vec<String>) {
        let name = choice.name(dark);
        let (theme, mut problems) = self.resolve(name).unwrap_or_else(|| (ColorTheme::base(dark), vec![format!("there's no theme named \"{name}\"")]));
        problems.splice(0..0, self.problems.iter().cloned());
        (theme, problems)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_parse_in_every_form_vs_code_uses() {
        assert_eq!(Color::parse("#121314"), Some(Color::rgb(0x121314)));
        assert_eq!(Color::parse("#ffffff14"), Some(Color { r: 255, g: 255, b: 255, a: 0x14 }));
        assert_eq!(Color::parse("#fff"), Some(Color::rgb(0xffffff)));
        assert_eq!(Color::parse("#0008"), Some(Color { r: 0, g: 0, b: 0, a: 0x88 }));
        assert_eq!(Color::parse("red"), None);
        assert_eq!(Color::parse("#12345"), None);
        assert_eq!(Color::parse("#12345g"), None);
        assert_eq!(Color { r: 255, g: 255, b: 255, a: 0x14 }.to_string(), "#ffffff14");
    }

    #[test]
    fn the_builtin_themes_set_every_token() {
        for text in [SCRY_DARK, SCRY_LIGHT] {
            let source = ThemeSource::parse(text).unwrap();
            let (_, problems) = source.resolve_complete();
            assert!(problems.is_empty(), "{}: {problems:?}", source.name);
        }
        let dark = ColorTheme::scry_dark();
        assert!(dark.dark && !ColorTheme::scry_light().dark);
        assert_eq!(dark.ui.editor, Color::rgb(0x121314));
        assert_eq!(dark.syntax.color(crate::Token::Type), Color::rgb(0xffa657));
        assert_eq!(dark.terminal.ansi()[15], Color::rgb(0xededed));
    }

    #[test]
    fn a_theme_sets_a_few_tokens_and_the_rest_come_from_its_base() {
        let source = ThemeSource::parse(
            r##"
            name = "Mine"
            appearance = "light"
            extends = "Scry Light"
            [ui]
            editor = "#fdf6e3"
            nonsense = "#000000"
            [syntax]
            type = "#b58900"
            comment = "grey"
            [colours]
            x = 1
            "##,
        )
        .unwrap();
        assert_eq!(source.extends.as_deref(), Some("Scry Light"));
        let base = ColorTheme::scry_light();
        let (theme, problems) = source.resolve_over(Some(&base));
        assert_eq!((theme.name.as_str(), theme.dark), ("Mine", false));
        assert_eq!(theme.ui.editor, Color::rgb(0xfdf6e3));
        assert_eq!(theme.syntax.r#type, Color::rgb(0xb58900));
        // Untouched and bad tokens keep the base's colour.
        assert_eq!(theme.ui.foreground, base.ui.foreground);
        assert_eq!(theme.syntax.comment, base.syntax.comment);
        assert_eq!(problems.len(), 3, "{problems:?}");
        assert!(problems.iter().any(|p| p.contains("ui.nonsense")));
        assert!(problems.iter().any(|p| p.contains("syntax.comment")));
        assert!(problems.iter().any(|p| p.contains("colours")));
    }

    #[test]
    fn a_theme_without_a_base_fills_from_the_builtin_of_its_appearance() {
        let source = ThemeSource::parse("name = \"Dim\"\n[ui]\neditor = \"#000000\"\n").unwrap();
        let (theme, problems) = source.resolve_over(None);
        assert!(problems.is_empty() && theme.dark);
        assert_eq!(theme.ui.editor, Color::rgb(0x000000));
        assert_eq!(theme.ui.foreground, ColorTheme::scry_dark().ui.foreground);
        assert!(ThemeSource::parse("[ui]\n").is_err(), "a theme needs a name");
    }

    #[test]
    fn themes_load_from_folders_extend_each_other_and_are_picked_by_appearance() {
        let dir = std::env::temp_dir().join(format!("scry-themes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.toml"), "name = \"Warm\"\nappearance = \"light\"\n[ui]\neditor = \"#fdf6e3\"\n").unwrap();
        std::fs::write(dir.join("b.toml"), "name = \"Warmer\"\nappearance = \"light\"\nextends = \"Warm\"\n[ui]\nforeground = \"#586e75\"\n").unwrap();
        std::fs::write(dir.join("c.toml"), "name = \"Loop\"\nextends = \"Loop\"\n").unwrap();
        std::fs::write(dir.join("d.toml"), "not a theme").unwrap();
        // A user theme may take a built-in's name: it wins, filled from the real built-in.
        std::fs::write(dir.join("e.toml"), "name = \"Scry Dark\"\n[ui]\neditor = \"#000000\"\n").unwrap();
        std::fs::write(dir.join("notes.txt"), "ignored").unwrap();

        let set = ThemeSet::load(&[dir.clone(), dir.join("missing")]);
        assert_eq!(set.problems.len(), 1, "{:?}", set.problems);
        let names: Vec<String> = set.names().into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["Loop", "Scry Dark", "Scry Light", "Warm", "Warmer"]);

        let (warmer, problems) = set.resolve("Warmer").unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!((warmer.ui.editor, warmer.ui.foreground), (Color::rgb(0xfdf6e3), Color::rgb(0x586e75)));
        assert_eq!(warmer.ui.border, ColorTheme::scry_light().ui.border);
        let (_, problems) = set.resolve("Loop").unwrap();
        assert!(problems.iter().any(|p| p.contains("extends")), "{problems:?}");
        let (dark, problems) = set.resolve("Scry Dark").unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!((dark.ui.editor, dark.ui.foreground), (Color::rgb(0x000000), ColorTheme::scry_dark().ui.foreground));

        let both = ThemeChoice::ByAppearance { dark: None, light: Some("Warm".into()) };
        assert_eq!(set.pick(&both, false).0.name, "Warm");
        assert_eq!(set.pick(&both, true).0.name, "Scry Dark");
        let fixed = ThemeChoice::Fixed("Warmer".into());
        assert_eq!(set.pick(&fixed, true).0.name, "Warmer", "one theme whatever the OS says");
        let (fallback, problems) = set.pick(&ThemeChoice::Fixed("Nope".into()), true);
        assert_eq!(fallback.name, "Scry Dark");
        assert!(problems.iter().any(|p| p.contains("Nope")) && problems.iter().any(|p| p.contains("d.toml")), "{problems:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
