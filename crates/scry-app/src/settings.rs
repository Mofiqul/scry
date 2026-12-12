//! The loaded `config.toml`, kept as a GPUI global (spec 3.5).

use gpui::{App, Global, SharedString};
use scry_core::Config;

pub struct Settings {
    pub config: Config,
    /// Why the config file couldn't be used (the defaults are in effect).
    pub error: Option<String>,
    /// The fonts to draw with, resolved from the config.
    pub fonts: Fonts,
    /// Fonts named in the config that aren't installed (the defaults are used for those).
    pub font_warning: Option<String>,
}

impl Global for Settings {}

impl Settings {
    pub fn load(cx: &App) -> Self {
        let (config, error) = Config::load();
        Self::new(config, error, cx)
    }

    pub fn new(config: Config, error: Option<String>, cx: &App) -> Self {
        let installed = cx.text_system().all_font_names();
        let (fonts, font_warning) = Fonts::resolve(&config, &installed);
        Self { config, error, fonts, font_warning }
    }

    /// Defaults without touching the font system (tests).
    #[cfg(test)]
    pub fn defaults() -> Self {
        Self { config: Config::default(), error: None, fonts: Fonts::default(), font_warning: None }
    }
}

/// Font families and sizes (spec 3.5 → fonts).
#[derive(Clone, Debug, PartialEq)]
pub struct Fonts {
    /// Sidebar, tabs, status bar.
    pub ui: SharedString,
    /// Diff text, terminal, vim command line.
    pub code: SharedString,
    pub code_size: f32,
    pub terminal_size: f32,
    /// The terminal's row height as a multiple of the font's (spec 12.4).
    pub terminal_spacing: f32,
    /// Installed Nerd Fonts the code font falls back to for icon glyphs (spec 4.2).
    pub symbol_fallbacks: Vec<String>,
}

pub const DEFAULT_UI_FONT: &str = ".SystemUIFont";
pub const DEFAULT_CODE_FONT: &str = "Menlo";
const DEFAULT_SIZE: f32 = 12.0;

impl Default for Fonts {
    fn default() -> Self {
        Self {
            ui: DEFAULT_UI_FONT.into(),
            code: DEFAULT_CODE_FONT.into(),
            code_size: DEFAULT_SIZE,
            terminal_size: DEFAULT_SIZE,
            terminal_spacing: 1.0,
            symbol_fallbacks: Vec::new(),
        }
    }
}

impl Fonts {
    pub fn get(cx: &App) -> &Self {
        &cx.global::<Settings>().fonts
    }

    /// The code font, falling back to a Nerd Font for icon glyphs it lacks (spec 4.2).
    pub fn code_font(&self) -> gpui::Font {
        let mut font = gpui::font(self.code.clone());
        if !self.symbol_fallbacks.is_empty() {
            font.fallbacks = Some(gpui::FontFallbacks::from_fonts(self.symbol_fallbacks.clone()));
        }
        font
    }

    /// The terminal's font: the code font with contextual alternates and ligatures on, like
    /// Ghostty (spec 12.4).
    pub fn terminal_font(&self) -> gpui::Font {
        let mut font = self.code_font();
        font.features = gpui::FontFeatures(std::sync::Arc::new(vec![("calt".into(), 1), ("liga".into(), 1), ("dlig".into(), 1)]));
        font
    }

    /// Height of a diff row: the 12 px default gets 19 px rows (VS Code's ratio).
    pub fn diff_row_height(&self) -> f32 {
        (self.code_size * 19.0 / 12.0).round()
    }

    /// Height of a terminal line: 16 px for the 12 px default.
    pub fn terminal_line_height(&self) -> f32 {
        (self.terminal_size * 4.0 / 3.0).round()
    }

    /// Picks the configured families when installed (matched without regard to case), else the
    /// defaults, plus a message naming the missing ones.
    fn resolve(config: &Config, installed: &[String]) -> (Self, Option<String>) {
        let mut missing = Vec::new();
        let mut pick = |wanted: &Option<String>, default: &str| -> SharedString {
            let Some(wanted) = wanted.as_deref().map(str::trim).filter(|w| !w.is_empty()) else {
                return default.to_string().into();
            };
            // Names starting with "." are system aliases GPUI understands but doesn't list.
            if wanted.starts_with('.') {
                return wanted.to_string().into();
            }
            match installed.iter().find(|name| name.eq_ignore_ascii_case(wanted)) {
                Some(name) => name.clone().into(),
                None => {
                    missing.push(format!("\"{wanted}\""));
                    default.to_string().into()
                }
            }
        };
        let ui = pick(&config.ui_font, DEFAULT_UI_FONT);
        let code = pick(&config.code_font, DEFAULT_CODE_FONT);
        // `symbol_font` when it's installed, else a Nerd Font chosen automatically (spec 4.2).
        let symbol_fallbacks = match config.symbol_font.as_deref().map(str::trim).filter(|w| !w.is_empty()) {
            Some(wanted) => match installed.iter().find(|name| name.eq_ignore_ascii_case(wanted)) {
                Some(name) => vec![name.clone()],
                None => {
                    missing.push(format!("\"{wanted}\""));
                    symbol_fallbacks(installed)
                }
            },
            None => symbol_fallbacks(installed),
        };
        let fonts = Self {
            ui,
            code,
            code_size: config.code_font_size.unwrap_or(DEFAULT_SIZE),
            terminal_size: config.terminal_font_size.unwrap_or(DEFAULT_SIZE),
            terminal_spacing: config.terminal_line_spacing.unwrap_or(1.0),
            symbol_fallbacks,
        };
        let warning = (!missing.is_empty()).then(|| format!("font not installed: {} (using the default)", missing.join(", ")));
        (fonts, warning)
    }
}

/// The bundled icon font (spec 4.2).
pub const SYMBOLS_NERD_FONT: &str = "Symbols Nerd Font";

/// Nerd Fonts for icon glyphs: the bundled Symbols Nerd Font when it loaded, as Ghostty and Rex
/// use; else a plain "… Nerd Font" family (without "NL" first), then "… Propo", then "… Mono"
/// (icons shrunk to one cell); at most two.
fn symbol_fallbacks(installed: &[String]) -> Vec<String> {
    let rank = |name: &String| {
        let kind = if name == SYMBOLS_NERD_FONT {
            0
        } else if name.ends_with("Nerd Font") {
            1
        } else if name.ends_with("Nerd Font Propo") {
            2
        } else {
            3
        };
        (kind, name.contains("NL"))
    };
    let mut nerd: Vec<&String> = installed.iter().filter(|n| n.contains("Nerd Font")).collect();
    nerd.sort_by_key(|n| rank(n));
    nerd.into_iter().take(2).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bundled_icon_font_can_be_loaded() {
        // GPUI skips a font without an `m` glyph and silently uses another (whose icons are
        // wrong or "?" boxes), so the bundled copy maps `m` (spec 4.2).
        let face = ttf_parser::Face::parse(include_bytes!("../assets/fonts/SymbolsNerdFont-Regular.ttf"), 0).unwrap();
        assert!(face.glyph_index('m').is_some(), "Symbols Nerd Font needs an `m` for GPUI to load it");
        for icon in ['\u{f105}', '\u{e68b}', '\u{f48a}', '\u{e6b2}', '\u{e60d}', '\u{f15b}'] {
            assert!(face.glyph_index(icon).is_some(), "{:X}", icon as u32);
        }
    }

    #[test]
    fn installed_fonts_are_used_and_missing_ones_fall_back() {
        let installed = vec!["Menlo".to_string(), "JetBrains Mono".to_string(), "Helvetica Neue".to_string()];
        let config = Config {
            ui_font: Some("helvetica neue".into()),
            code_font: Some("JetBrains Mono".into()),
            code_font_size: Some(15.0),
            ..Config::default()
        };
        let (fonts, warning) = Fonts::resolve(&config, &installed);
        assert_eq!(fonts.ui.as_ref(), "Helvetica Neue", "matched without case, canonical name kept");
        assert_eq!(fonts.code.as_ref(), "JetBrains Mono");
        assert_eq!((fonts.code_size, fonts.terminal_size), (15.0, 12.0));
        assert_eq!(fonts.diff_row_height(), 24.0);
        assert_eq!(warning, None);

        let config = Config { code_font: Some("No Such Font".into()), ..Config::default() };
        let (fonts, warning) = Fonts::resolve(&config, &installed);
        assert_eq!(fonts.code.as_ref(), DEFAULT_CODE_FONT);
        assert!(warning.unwrap().contains("\"No Such Font\""));

        assert_eq!(Fonts::resolve(&Config::default(), &installed), (Fonts::default(), None));

        // Icon glyphs fall back to a full-size Nerd Font: a plain family (without "NL" first).
        let nerdy: Vec<String> = ["Menlo", "JetBrainsMono Nerd Font Mono", "JetBrainsMonoNL Nerd Font", "JetBrainsMono Nerd Font", "JetBrainsMono Nerd Font Propo"].map(String::from).to_vec();
        assert_eq!(Fonts::resolve(&Config::default(), &nerdy).0.symbol_fallbacks, ["JetBrainsMono Nerd Font", "JetBrainsMonoNL Nerd Font"]);
        // The bundled Symbols Nerd Font comes first once loaded.
        let mut bundled = nerdy.clone();
        bundled.push(SYMBOLS_NERD_FONT.into());
        assert_eq!(Fonts::resolve(&Config::default(), &bundled).0.symbol_fallbacks[0], SYMBOLS_NERD_FONT);
        // `symbol_font` picks one (matched without case); a missing one warns and falls back.
        let config = Config { symbol_font: Some("jetbrainsmono nerd font propo".into()), ..Config::default() };
        assert_eq!(Fonts::resolve(&config, &nerdy).0.symbol_fallbacks, ["JetBrainsMono Nerd Font Propo"]);
        let config = Config { symbol_font: Some("Nope Nerd Font".into()), ..Config::default() };
        let (fonts, warning) = Fonts::resolve(&config, &nerdy);
        assert_eq!(fonts.symbol_fallbacks[0], "JetBrainsMono Nerd Font");
        assert!(warning.unwrap().contains("Nope Nerd Font"));
        assert_eq!((Fonts::default().diff_row_height(), Fonts::default().terminal_line_height()), (19.0, 16.0));
    }
}
