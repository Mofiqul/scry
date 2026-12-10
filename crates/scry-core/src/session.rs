//! Open tabs are restored on relaunch (spec 3.4). Stored as `~/.config/scry/session.toml`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub tabs: Vec<TabState>,
    /// Index of the active tab.
    pub active: usize,
    pub window: Option<WindowState>,
}

impl Default for Session {
    fn default() -> Self {
        Self { tabs: Vec::new(), active: 0, window: None }
    }
}

/// One project tab and its layout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TabState {
    /// The SSH host the project is on (client-server.md 6.1); `None` for this machine.
    pub host: Option<String>,
    /// The project's folder, on its host.
    pub path: PathBuf,
    /// `true` for inline, `false` for side by side.
    pub inline: bool,
    pub show_files: bool,
    pub show_agent: bool,
    pub files_width: f32,
    pub agent_width: f32,
    /// File list shown as a folder tree rather than a flat list.
    pub tree: bool,
    /// The left pane shows the Explorer rather than Source Control.
    pub explorer: bool,
    /// Open file tabs (repo-relative paths) and which one is active.
    pub files: Vec<String>,
    pub active_file: Option<usize>,
    /// Quick Open's recently opened files, most recent first.
    pub recent: Vec<String>,
}

impl Default for TabState {
    fn default() -> Self {
        Self { host: None, path: PathBuf::new(), inline: false, show_files: true, show_agent: true, files_width: 280.0, agent_width: 400.0, tree: false, explorer: false, files: Vec::new(), active_file: None, recent: Vec::new() }
    }
}

/// Window position and size in screen points.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowState {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub maximized: bool,
}

impl Session {
    /// Next to `config.toml` (`session-dev.toml` for debug builds).
    pub fn path() -> Option<PathBuf> {
        crate::config::Config::instance_file("session", "toml")
    }

    /// The saved session, or an empty one when there's none or it can't be read.
    pub fn load() -> Self {
        Self::path().map(|p| Self::load_from(&p)).unwrap_or_default()
    }

    pub fn load_from(path: &Path) -> Self {
        std::fs::read_to_string(path).map(|text| Self::from_toml(&text)).unwrap_or_default()
    }

    /// Parses a session (the server's layout snapshot); broken text gives an empty one.
    pub fn from_toml(text: &str) -> Self {
        toml::from_str(text).unwrap_or_default()
    }

    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }

    /// Writes atomically (temp file + rename), so a crash never leaves half a file.
    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension(format!("toml.{}.tmp", std::process::id()));
        std::fs::write(&tmp, self.to_toml())?;
        std::fs::rename(&tmp, path)
    }

    /// Tabs whose folders still exist, with `active` adjusted to match.
    pub fn existing_tabs(&self) -> (Vec<TabState>, usize) {
        let mut active = 0;
        let mut tabs = Vec::new();
        for (i, tab) in self.tabs.iter().enumerate() {
            // A remote folder can't be checked from here; its server says if it's gone.
            if tab.host.is_some() || tab.path.is_dir() {
                if i == self.active {
                    active = tabs.len();
                }
                tabs.push(tab.clone());
            }
        }
        (tabs, active)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::tests::TempDir;

    fn sample(dir: &Path) -> Session {
        Session {
            tabs: vec![
                TabState { path: dir.join("a"), ..Default::default() },
                TabState { path: dir.join("b"), inline: true, show_agent: false, files_width: 320.0, ..Default::default() },
            ],
            active: 1,
            window: Some(WindowState { x: 10.0, y: 20.0, width: 1200.0, height: 800.0, maximized: false }),
        }
    }

    #[test]
    fn round_trips_through_toml() {
        let dir = TempDir::new("scry-session");
        let path = dir.0.join("nested/session.toml");
        let session = sample(&dir.0);
        session.save_to(&path).unwrap();
        assert_eq!(Session::load_from(&path), session);
    }

    #[test]
    fn missing_or_broken_files_give_an_empty_session() {
        let dir = TempDir::new("scry-session");
        assert_eq!(Session::load_from(&dir.0.join("none.toml")), Session::default());
        let broken = dir.0.join("broken.toml");
        std::fs::write(&broken, "tabs = 7").unwrap();
        assert_eq!(Session::load_from(&broken), Session::default());
    }

    #[test]
    fn older_files_with_missing_keys_still_load() {
        let session: Session = toml::from_str("active = 0\n[[tabs]]\npath = \"/tmp\"\n").unwrap();
        assert_eq!(session.tabs[0].files_width, 280.0);
        assert!(session.tabs[0].show_files);
    }

    #[test]
    fn skips_folders_that_are_gone_and_keeps_the_active_tab() {
        let dir = TempDir::new("scry-session");
        std::fs::create_dir_all(dir.0.join("b")).unwrap(); // "a" doesn't exist
        let (tabs, active) = sample(&dir.0).existing_tabs();
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].path, dir.0.join("b"));
        assert_eq!(active, 0);
    }
}
