//! The loaded `config.toml`, kept as a GPUI global (spec: Config).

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

/// Font families and sizes (spec: Config → fonts).
#[derive(Clone, Debug, PartialEq)]
pub struct Fonts {
    /// Sidebar, tabs, status bar.
    pub ui: SharedString,
    /// Diff text, terminal, vim command line.
    pub code: SharedString,
    pub code_size: f32,
    pub terminal_size: f32,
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
        }
    }
}

impl Fonts {
    pub fn get(cx: &App) -> &Self {
        &cx.global::<Settings>().fonts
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
        let fonts = Self {
            ui,
            code,
            code_size: config.code_font_size.unwrap_or(DEFAULT_SIZE),
            terminal_size: config.terminal_font_size.unwrap_or(DEFAULT_SIZE),
        };
        let warning = (!missing.is_empty()).then(|| format!("font not installed: {} (using the default)", missing.join(", ")));
        (fonts, warning)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!((Fonts::default().diff_row_height(), Fonts::default().terminal_line_height()), (19.0, 16.0));
    }
}
