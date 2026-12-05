//! `~/.config/scry/config.toml` (spec: Config). Every key is optional:
//!
//! ```toml
//! editor = "code"            # a preset (code, cursor, zed, subl, idea, nvim, vim, hx, nano, open)
//! # editor = "code -g {file}:{line}:{column}"   # or a command template
//! vim_mode = true
//! agent_command = "claude"   # run in the agent terminal when a project opens
//! ```

use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Editor preset name or command template; `None` means auto-detect.
    pub editor: Option<String>,
    pub vim_mode: bool,
    pub agent_command: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self { editor: None, vim_mode: true, agent_command: None }
    }
}

impl Config {
    /// `$XDG_CONFIG_HOME/scry/config.toml`, else `~/.config/scry/config.toml`.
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
        toml::from_str(text).map_err(|e| e.message().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_file_gives_defaults() {
        assert_eq!(Config::parse("").unwrap(), Config::default());
        assert!(Config::default().vim_mode);
    }

    #[test]
    fn reads_all_keys() {
        let config = Config::parse("editor = \"zed\"\nvim_mode = false\nagent_command = \"claude\"\n").unwrap();
        assert_eq!(config.editor.as_deref(), Some("zed"));
        assert!(!config.vim_mode);
        assert_eq!(config.agent_command.as_deref(), Some("claude"));
    }

    #[test]
    fn rejects_typos_and_wrong_types() {
        assert!(Config::parse("editr = \"code\"").is_err());
        assert!(Config::parse("vim_mode = \"yes\"").is_err());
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
