//! `~/.config/scry/config.toml` (spec 3.5). Every key is optional:
//!
//! ```toml
//! vim_mode = true
//! agent_command = "claude"   # run in the agent terminal when a project opens
//! ui_font = "SF Pro"         # sidebar, tabs, status bar (default: the system font)
//! code_font = "JetBrains Mono"   # diff and terminal (default: Menlo)
//! symbol_font = "JetBrainsMono Nerd Font"   # icon glyphs the code font lacks (default: a Nerd Font)
//! code_font_size = 13        # diff text, 8–32 (default 12)
//! terminal_font_size = 13    # agent terminal, 8–32 (default 12)
//! terminal_line_spacing = 1.24   # terminal row height × this, 1–2 (default 1)
//! font_thicken = false       # macOS stroke thickening (font smoothing); restart to apply
//! animations = true          # panes and tabs move rather than jump (default true)
//! theme = "Scry Dark"        # one colour theme always (spec 4.2), or:
//! # [theme]                  # a dark and a light one, following the OS appearance
//! # dark = "Scry Dark"
//! # light = "Scry Light"
//!
//! [lsp.rust]                 # language servers, per language (spec 11.1)
//! command = "rust-analyzer"  # a name on PATH, a path, or a command line
//! args = []
//! enabled = true
//!
//! [[agents]]                 # ACP agents for the agent panel (spec 14.1), besides the built-ins
//! name = "Gemini"
//! command = "gemini"
//! args = ["--experimental-acp"]
//! env = { GEMINI_MODEL = "gemini-2.5-pro" }
//!
//! [tailscale]                # who may connect to `scry-server --listen tailscale` here
//! allow = ["alice@example.com"]  # besides this machine's own Tailscale user
//!
//! [extensions]               # extensions on or off (spec 13.7); all are on by default
//! vim = false                # the same as `vim_mode = false`
//! # [extensions.vim]         # or a table: `enabled`, plus the extension's own settings
//! # enabled = true
//! ```

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// The old external-editor setting: still accepted so existing configs load, but ignored
    /// (files open in Scry's own editor, spec 3.5).
    #[serde(rename = "editor")]
    pub ignored_editor: Option<toml::Value>,
    pub vim_mode: bool,
    /// File tabs wrap long lines at the editor's width.
    pub soft_wrap: bool,
    pub agent_command: Option<String>,
    /// Generate Commit Message: the AI command (default `claude -p` when on PATH).
    pub commit_message_command: Option<String>,
    pub ui_font: Option<String>,
    pub code_font: Option<String>,
    /// The font for icon glyphs the code font lacks (scry.md 4.2).
    pub symbol_font: Option<String>,
    pub code_font_size: Option<f32>,
    pub terminal_font_size: Option<f32>,
    /// The terminal's row height as a multiple of the font's (scry.md 12.4).
    pub terminal_line_spacing: Option<f32>,
    /// Let macOS thicken text strokes (font smoothing); off draws text as Ghostty does.
    pub font_thicken: bool,
    /// Panes and tabs move rather than jump (scry.md 4.9).
    pub animations: bool,
    /// Language server overrides by language name (`rust`, `typescript`, `python`…).
    pub lsp: HashMap<String, LspServerConfig>,
    /// ACP agents (spec 14.1); one named like a built-in replaces it.
    pub agents: Vec<AgentConfig>,
    /// The Tailscale listener (client-server.md 6.4).
    pub tailscale: TailscaleConfig,
    /// The colour theme (spec 4.2).
    pub theme: ThemeChoice,
    /// Extensions on or off, and their settings, by id (spec 13.7).
    pub extensions: HashMap<String, ExtensionConfig>,
}

/// `[extensions]`: `id = false`, or a table with `enabled` and the extension's own settings.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum ExtensionConfig {
    Enabled(bool),
    Table(toml::Table),
}

/// `theme = "Name"`, or `[theme]` with `dark` and `light` (spec 4.2).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum ThemeChoice {
    /// One theme, whatever the OS appearance.
    Fixed(String),
    /// A theme for each appearance; a missing one is the built-in.
    ByAppearance {
        #[serde(default)]
        dark: Option<String>,
        #[serde(default)]
        light: Option<String>,
    },
}

impl Default for ThemeChoice {
    fn default() -> Self {
        ThemeChoice::ByAppearance { dark: None, light: None }
    }
}

impl ThemeChoice {
    /// The theme's name for the OS appearance.
    pub fn name(&self, dark: bool) -> &str {
        match self {
            ThemeChoice::Fixed(name) => name,
            ThemeChoice::ByAppearance { dark: d, light: l } => match (dark, d, l) {
                (true, Some(name), _) | (false, _, Some(name)) => name,
                (true, None, _) => crate::theme::SCRY_DARK_NAME,
                (false, _, None) => crate::theme::SCRY_LIGHT_NAME,
            },
        }
    }
}

/// `[tailscale]`
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TailscaleConfig {
    /// Tailscale login names allowed besides this machine's owner.
    pub allow: Vec<String>,
}

/// `[[agents]]`
#[derive(Debug, Clone, PartialEq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentConfig {
    pub name: String,
    /// A program name (searched on PATH) or a path.
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
}

/// `[lsp.<language>]`
#[derive(Debug, Clone, PartialEq, Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LspServerConfig {
    /// A program name (searched on PATH), a path, or a whole command line.
    pub command: Option<String>,
    pub args: Vec<String>,
    pub enabled: bool,
}

impl Default for LspServerConfig {
    fn default() -> Self {
        Self { command: None, args: Vec::new(), enabled: true }
    }
}

/// Font sizes outside this range are rejected (they'd make the panes unusable).
pub const FONT_SIZES: std::ops::RangeInclusive<f32> = 8.0..=32.0;

impl Default for Config {
    fn default() -> Self {
        Self {
            ignored_editor: None,
            vim_mode: true,
            soft_wrap: true,
            agent_command: None,
            commit_message_command: None,
            ui_font: None,
            code_font: None,
            symbol_font: None,
            code_font_size: None,
            terminal_font_size: None,
            terminal_line_spacing: None,
            font_thicken: false,
            animations: true,
            lsp: HashMap::new(),
            agents: Vec::new(),
            tailscale: TailscaleConfig::default(),
            theme: ThemeChoice::default(),
            extensions: HashMap::new(),
        }
    }
}

impl Config {
    /// `$XDG_CONFIG_HOME/scry/config.toml`, else `~/.config/scry/config.toml`.
    /// Debug builds (`cargo run`) run beside the installed app: their own socket and session
    /// (see [`Self::instance_file`]), the same config.
    pub const IS_DEV_BUILD: bool = cfg!(debug_assertions);

    /// A per-instance file next to `config.toml`: `scry.sock` → `scry-dev.sock` in debug builds.
    pub fn instance_file(stem: &str, extension: &str) -> Option<PathBuf> {
        let suffix = if Self::IS_DEV_BUILD { "-dev" } else { "" };
        Self::path().map(|p| p.with_file_name(format!("{stem}{suffix}.{extension}")))
    }

    /// Whether an extension is on (spec 13.7): unless turned off, every one is. `vim_mode = false`
    /// turns off `vim`.
    pub fn extension_enabled(&self, id: &str) -> bool {
        if id == "vim" && !self.vim_mode {
            return false;
        }
        match self.extensions.get(id) {
            Some(ExtensionConfig::Enabled(on)) => *on,
            Some(ExtensionConfig::Table(table)) => table.get("enabled").and_then(toml::Value::as_bool).unwrap_or(true),
            None => true,
        }
    }

    /// An extension's own settings (its table without `enabled`) as JSON, for the extension API.
    pub fn extension_settings(&self, id: &str) -> String {
        let mut table = match self.extensions.get(id) {
            Some(ExtensionConfig::Table(table)) => table.clone(),
            _ => toml::Table::new(),
        };
        table.remove("enabled");
        serde_json::to_string(&table).unwrap_or_else(|_| "{}".into())
    }

    /// User extensions (spec 13.1): `extensions/` next to `config.toml`.
    pub fn extensions_dir() -> Option<PathBuf> {
        Self::path().map(|p| p.with_file_name("extensions"))
    }

    /// User themes (spec 4.2): `themes/` next to `config.toml`.
    pub fn themes_dir() -> Option<PathBuf> {
        Self::path().map(|p| p.with_file_name("themes"))
    }

    pub fn path() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
        Some(base.join("scry").join("config.toml"))
    }

    /// Loads the config file. A missing file gives the defaults; a broken one gives the defaults
    /// plus an error message to show the user.
    pub fn load() -> (Self, Option<String>) {
        match Self::path() {
            Some(path) => Self::load_from(&path),
            None => (Self::default(), None),
        }
    }

    pub fn load_from(path: &Path) -> (Self, Option<String>) {
        match std::fs::read_to_string(path) {
            Ok(text) => match Self::parse(&text) {
                Ok(config) => (config, None),
                Err(error) => (Self::default(), Some(format!("{}: {error}", path.display()))),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Self::default(), None),
            Err(error) => (Self::default(), Some(format!("{}: {error}", path.display()))),
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let config: Self = toml::from_str(text).map_err(|e| e.message().to_string())?;
        for (key, size) in [("code_font_size", config.code_font_size), ("terminal_font_size", config.terminal_font_size)] {
            if let Some(size) = size
                && !FONT_SIZES.contains(&size)
            {
                return Err(format!("{key} = {size} is out of range ({}–{})", FONT_SIZES.start(), FONT_SIZES.end()));
            }
        }
        if let Some(spacing) = config.terminal_line_spacing
            && !(1.0..=2.0).contains(&spacing)
        {
            return Err(format!("terminal_line_spacing = {spacing} is out of range (1–2)"));
        }
        Ok(config)
    }

    /// Saves the theme picked in the theme picker to `config.toml` (spec 4.2); see
    /// [`with_theme`].
    pub fn save_theme(name: &str, theme_is_dark: bool, os_is_dark: bool) -> Result<(), String> {
        let path = Self::path().ok_or("no config folder")?;
        Self::save_theme_at(&path, name, theme_is_dark, os_is_dark)
    }

    pub fn save_theme_at(path: &Path, name: &str, theme_is_dark: bool, os_is_dark: bool) -> Result<(), String> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        let text = with_theme(&text, name, theme_is_dark, os_is_dark)?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
    }
}

/// `config.toml`'s text with the theme `name` chosen, comments and layout kept (spec 4.2).
/// While themes follow the OS appearance (`[theme]`, or no `theme` key), a theme of the OS's
/// current appearance becomes that appearance's (`theme.dark` or `theme.light`); otherwise the
/// choice becomes `theme = "name"`, so the picked theme is the one shown.
pub fn with_theme(text: &str, name: &str, theme_is_dark: bool, os_is_dark: bool) -> Result<String, String> {
    use toml_edit::{DocumentMut, Item, Table, value};
    let mut doc: DocumentMut = text.parse().map_err(|e: toml_edit::TomlError| e.message().to_string())?;
    let by_appearance = match doc.get("theme") {
        None => true,
        Some(item) => item.is_table_like(),
    };
    if by_appearance && theme_is_dark == os_is_dark {
        let key = if theme_is_dark { "dark" } else { "light" };
        if doc.get("theme").is_none() {
            doc.insert("theme", Item::Table(Table::new()));
        }
        let table = doc["theme"].as_table_like_mut().ok_or("theme isn't a table")?;
        table.insert(key, value(name));
    } else {
        doc.insert("theme", value(name));
    }
    Ok(doc.to_string())
}

/// Watches `config.toml` and calls back when it changes, so settings apply without a restart.
/// Watches the folder rather than the file: editors usually save by replacing the file.
pub struct ConfigWatcher {
    _debouncer: notify_debouncer_full::Debouncer<
        notify_debouncer_full::notify::RecommendedWatcher,
        notify_debouncer_full::NoCache,
    >,
}

impl ConfigWatcher {
    /// Watches the default config file (see [`Config::path`]).
    pub fn start(on_change: impl Fn() + Send + 'static) -> Option<Self> {
        Self::start_at(&Config::path()?, on_change)
    }

    pub fn start_at(path: &Path, on_change: impl Fn() + Send + 'static) -> Option<Self> {
        use notify_debouncer_full::notify::{RecommendedWatcher, RecursiveMode};
        use notify_debouncer_full::{Config as DebounceConfig, DebounceEventResult, NoCache, new_debouncer_opt};

        let dir = path.parent()?.to_path_buf();
        std::fs::create_dir_all(&dir).ok()?;
        // Themes are watched too: saving one applies it (spec 4.2).
        let themes = dir.join("themes");
        let _ = std::fs::create_dir_all(&themes);
        let name = path.file_name()?.to_owned();
        // (Compared by name: the paths events carry may have symlinks resolved, `/private/var`.)
        let in_themes = |p: &Path| p.parent().and_then(Path::file_name).is_some_and(|d| d == "themes");
        let handler = move |result: DebounceEventResult| {
            if let Ok(events) = result {
                let touched = events.iter().any(|e| e.event.paths.iter().any(|p| p.file_name() == Some(name.as_os_str()) || in_themes(p)));
                if touched {
                    on_change();
                }
            }
        };
        let config = DebounceConfig::default().with_timeout(std::time::Duration::from_millis(150));
        let mut debouncer = new_debouncer_opt::<_, RecommendedWatcher, NoCache>(config, handler, NoCache).ok()?;
        debouncer.watch(&dir, RecursiveMode::NonRecursive).ok()?;
        let _ = debouncer.watch(&themes, RecursiveMode::NonRecursive);
        Some(Self { _debouncer: debouncer })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_are_on_unless_turned_off() {
        let config = Config::default();
        assert!(config.extension_enabled("vim") && config.extension_enabled("other"));
        assert_eq!(config.extension_settings("vim"), "{}");
        assert!(!Config::parse("vim_mode = false").unwrap().extension_enabled("vim"), "the old key still works");
        let config = Config::parse("[extensions]\nvim = false\n\n[extensions.lint]\nenabled = true\nlevel = 2\n").unwrap();
        assert!(!config.extension_enabled("vim"));
        assert!(config.extension_enabled("lint"));
        assert_eq!(config.extension_settings("lint"), r#"{"level":2}"#);
        let off = Config::parse("[extensions.lint]\nenabled = false\n").unwrap();
        assert!(!off.extension_enabled("lint"));
    }

    #[test]
    fn debug_builds_have_their_own_socket_and_session() {
        // Tests are debug builds.
        assert!(Config::IS_DEV_BUILD);
        let socket = Config::instance_file("scry", "sock").unwrap();
        assert_eq!(socket.file_name().unwrap(), "scry-dev.sock");
        assert_eq!(socket.parent(), Config::path().unwrap().parent(), "next to config.toml");
        assert_eq!(crate::session::Session::path().unwrap().file_name().unwrap(), "session-dev.toml");
    }

    #[test]
    fn empty_file_gives_defaults() {
        assert_eq!(Config::parse("").unwrap(), Config::default());
        assert!(Config::default().vim_mode);
        assert!(Config::default().soft_wrap, "wrapping is on by default");
        assert!(!Config::parse("soft_wrap = false\n").unwrap().soft_wrap);
    }

    #[test]
    fn reads_all_keys() {
        // An old `editor` key still loads (and is ignored).
        let config = Config::parse("editor = \"zed\"\nvim_mode = false\nagent_command = \"claude\"\n").unwrap();
        assert!(config.ignored_editor.is_some());
        assert!(!config.vim_mode);
        assert_eq!(config.agent_command.as_deref(), Some("claude"));
    }

    #[test]
    fn reads_font_settings_with_integer_or_float_sizes() {
        let config = Config::parse("ui_font = \"SF Pro\"\ncode_font = \"SF Mono\"\ncode_font_size = 15\nterminal_font_size = 13.5\n").unwrap();
        assert_eq!(config.ui_font.as_deref(), Some("SF Pro"));
        assert_eq!(config.code_font.as_deref(), Some("SF Mono"));
        assert_eq!(config.code_font_size, Some(15.0));
        assert_eq!(config.terminal_font_size, Some(13.5));
        assert!(Config::parse("code_font_size = 2").unwrap_err().contains("out of range"));
        assert!(Config::parse("terminal_font_size = 99").is_err());
    }

    #[test]
    fn reads_language_server_settings() {
        let config = Config::parse("[lsp.rust]\ncommand = \"/opt/ra\"\nargs = [\"-v\"]\n[lsp.python]\nenabled = false\n").unwrap();
        assert_eq!(config.lsp["rust"], LspServerConfig { command: Some("/opt/ra".into()), args: vec!["-v".into()], enabled: true });
        assert!(!config.lsp["python"].enabled);
        assert!(Config::parse("[lsp.rust]\ncomand = \"x\"").is_err(), "typos are reported");
    }

    #[test]
    fn reads_a_theme_or_one_per_appearance() {
        assert_eq!(Config::parse("").unwrap().theme.name(true), "Scry Dark");
        assert_eq!(Config::parse("").unwrap().theme.name(false), "Scry Light");
        let fixed = Config::parse("theme = \"Solar\"").unwrap().theme;
        assert_eq!((fixed.name(true), fixed.name(false)), ("Solar", "Solar"));
        let both = Config::parse("[theme]\nlight = \"Paper\"").unwrap().theme;
        assert_eq!((both.name(true), both.name(false)), ("Scry Dark", "Paper"));
        assert!(Config::parse("theme = 3").is_err());
    }

    #[test]
    fn writes_the_picked_theme_keeping_the_rest() {
        let choice = |text: &str| Config::parse(text).unwrap().theme;
        // No theme key, OS dark: a dark theme becomes the dark one; the comment stays.
        let text = with_theme("# mine\nvim_mode = true\n\n[[agents]]\nname = \"a\"\ncommand = \"a\"\n", "Night", true, true).unwrap();
        assert!(text.starts_with("# mine\nvim_mode = true\n"), "{text}");
        assert_eq!(choice(&text), ThemeChoice::ByAppearance { dark: Some("Night".into()), light: None });
        // Then a light theme while the OS is light: the light one, the dark one kept.
        let text = with_theme(&text, "Paper", false, false).unwrap();
        assert_eq!(choice(&text), ThemeChoice::ByAppearance { dark: Some("Night".into()), light: Some("Paper".into()) });
        // A light theme while the OS is dark: it's shown always.
        let text = with_theme(&text, "Paper", false, true).unwrap();
        assert_eq!(choice(&text), ThemeChoice::Fixed("Paper".into()));
        assert!(text.contains("[[agents]]"), "{text}");
        // Fixed stays fixed.
        let text = with_theme(&text, "Night", true, true).unwrap();
        assert_eq!(choice(&text), ThemeChoice::Fixed("Night".into()));
        // An inline table is kept inline.
        let text = with_theme("theme = { light = \"Paper\" }\n", "Night", true, true).unwrap();
        assert_eq!(choice(&text), ThemeChoice::ByAppearance { dark: Some("Night".into()), light: Some("Paper".into()) });
        assert!(with_theme("theme = [", "Night", true, true).is_err());
    }

    #[test]
    fn rejects_typos_and_wrong_types() {
        assert!(Config::parse("editr = \"code\"").is_err());
        assert!(Config::parse("vim_mode = \"yes\"").is_err());
        assert!(Config::parse("[extensions]\nvim = \"no\"").is_err());
    }

    #[test]
    fn watcher_reports_saves_including_atomic_replace() {
        let dir = std::env::temp_dir().join(format!("scry-config-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.toml");
        let (tx, rx) = std::sync::mpsc::channel();
        let _watcher = ConfigWatcher::start_at(&file, move || {
            let _ = tx.send(());
        })
        .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(400));
        while rx.try_recv().is_ok() {}

        // Save like an editor does: write a temp file, then rename it over the config.
        let tmp = dir.join(".config.toml.swp");
        std::fs::write(&tmp, "vim_mode = false\n").unwrap();
        std::fs::rename(&tmp, &file).unwrap();
        assert!(rx.recv_timeout(std::time::Duration::from_secs(5)).is_ok(), "the save was noticed");

        // Other files in the folder don't count.
        while rx.try_recv().is_ok() {}
        std::fs::write(dir.join("session.toml"), "active = 0\n").unwrap();
        assert!(rx.recv_timeout(std::time::Duration::from_millis(800)).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_is_not_an_error_but_a_broken_one_is() {
        let (config, error) = Config::load_from(Path::new("/nonexistent/scry/config.toml"));
        assert_eq!((config, error), (Config::default(), None));

        let dir = std::env::temp_dir().join(format!("scry-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.toml");
        std::fs::write(&file, "vim_mode = maybe").unwrap();
        let (config, error) = Config::load_from(&file);
        assert_eq!(config, Config::default());
        assert!(error.unwrap().contains("config.toml"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
