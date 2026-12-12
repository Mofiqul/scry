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
        let name = path.file_name()?.to_owned();
        let handler = move |result: DebounceEventResult| {
            if let Ok(events) = result {
                let touched = events.iter().any(|e| e.event.paths.iter().any(|p| p.file_name() == Some(name.as_os_str())));
                if touched {
                    on_change();
                }
            }
        };
        let config = DebounceConfig::default().with_timeout(std::time::Duration::from_millis(150));
        let mut debouncer = new_debouncer_opt::<_, RecommendedWatcher, NoCache>(config, handler, NoCache).ok()?;
        debouncer.watch(&dir, RecursiveMode::NonRecursive).ok()?;
        Some(Self { _debouncer: debouncer })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn rejects_typos_and_wrong_types() {
        assert!(Config::parse("editr = \"code\"").is_err());
        assert!(Config::parse("vim_mode = \"yes\"").is_err());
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
