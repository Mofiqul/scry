//! The servers the app knows (client-server.md 6.6), kept in `servers.toml` next to
//! `config.toml`: each server's address and its recently opened folders.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Recent folders kept per server.
pub const MAX_RECENT: usize = 10;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Servers {
    pub servers: Vec<SavedServer>,
    /// Folders opened on this machine, most recent first.
    pub local: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedServer {
    /// The host as a project keeps it: `me@box`, an SSH config alias, `tailscale://box:7319`.
    pub address: String,
    /// Shown instead of the address, if set.
    pub name: Option<String>,
    /// Folders opened on it, most recent first.
    pub recent: Vec<String>,
}

impl Servers {
    /// `servers.toml` (`servers-dev.toml` for debug builds).
    pub fn path() -> Option<PathBuf> {
        crate::config::Config::instance_file("servers", "toml")
    }

    /// The saved list, or an empty one when there's none or it can't be read.
    pub fn load() -> Self {
        Self::path().map(|p| Self::load_from(&p)).unwrap_or_default()
    }

    pub fn load_from(path: &Path) -> Self {
        std::fs::read_to_string(path).ok().and_then(|text| toml::from_str(&text).ok()).unwrap_or_default()
    }

    /// Writes atomically (temp file + rename).
    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension(format!("toml.{}.tmp", std::process::id()));
        std::fs::write(&tmp, toml::to_string_pretty(self).unwrap_or_default())?;
        std::fs::rename(&tmp, path)
    }

    /// Saves to the usual place; errors are ignored (the list is a convenience).
    pub fn save(&self) {
        if let Some(path) = Self::path() {
            let _ = self.save_to(&path);
        }
    }

    pub fn get(&self, address: &str) -> Option<&SavedServer> {
        self.servers.iter().find(|s| s.address == address)
    }

    /// Adds a server (once).
    pub fn add(&mut self, address: &str) -> &mut SavedServer {
        let index = match self.servers.iter().position(|s| s.address == address) {
            Some(index) => index,
            None => {
                self.servers.push(SavedServer { address: address.to_string(), ..Default::default() });
                self.servers.len() - 1
            }
        };
        &mut self.servers[index]
    }

    pub fn remove(&mut self, address: &str) {
        self.servers.retain(|s| s.address != address);
    }

    /// A folder was opened on a server: the server is saved and the folder goes first in its
    /// recent list.
    pub fn note_opened(&mut self, address: &str, folder: &str) {
        note(&mut self.add(address).recent, folder);
    }

    /// A folder was opened on this machine: it goes first in the local recent list.
    pub fn note_opened_local(&mut self, folder: &str) {
        note(&mut self.local, folder);
    }
}

fn note(recent: &mut Vec<String>, folder: &str) {
    recent.retain(|f| f != folder);
    recent.insert(0, folder.to_string());
    recent.truncate(MAX_RECENT);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::tests::TempDir;

    #[test]
    fn keeps_this_macs_recent_folders() {
        let mut servers = Servers::default();
        servers.note_opened_local("/a");
        servers.note_opened_local("/b");
        servers.note_opened_local("/a");
        assert_eq!(servers.local, ["/a", "/b"]);
        assert!(servers.servers.is_empty());
    }

    #[test]
    fn round_trips_and_keeps_recent_folders_in_order() {
        let mut servers = Servers::default();
        servers.add("me@box");
        servers.add("me@box");
        assert_eq!(servers.servers.len(), 1, "added once");
        for i in 0..12 {
            servers.note_opened("tailscale://pi:7319", &format!("/srv/{i}"));
        }
        servers.note_opened("tailscale://pi:7319", "/srv/5");
        let pi = servers.get("tailscale://pi:7319").unwrap();
        assert_eq!(pi.recent.len(), MAX_RECENT);
        assert_eq!(pi.recent[0], "/srv/5");
        assert_eq!(pi.recent.iter().filter(|f| *f == "/srv/5").count(), 1);

        let dir = TempDir::new("scry-servers");
        let path = dir.0.join("servers.toml");
        servers.save_to(&path).unwrap();
        assert_eq!(Servers::load_from(&path), servers);
        servers.remove("me@box");
        assert!(servers.get("me@box").is_none());
        assert_eq!(Servers::load_from(&dir.0.join("missing.toml")), Servers::default());
    }
}
