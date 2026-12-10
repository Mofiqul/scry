//! The app's servers, one per host (client-server.md 6.1): the local daemon, and a connection to
//! each SSH host opened so far. A project is a host and a path on it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gpui::Global;
use scry_server::launch::{self, Transport};

use crate::connection::Connection;

/// Where a project lives: a path on this machine (`host` is `None`) or on an SSH host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub host: Option<String>,
    pub path: PathBuf,
}

impl Location {
    pub fn local(path: impl Into<PathBuf>) -> Self {
        Self { host: None, path: path.into() }
    }

    /// `ssh://destination/path` (the destination as `ssh` takes it: `host`, `user@host`, an SSH
    /// config alias; `/~/…` is the remote home), else a local path.
    pub fn parse(arg: &Path) -> Self {
        let text = arg.to_string_lossy();
        let Some(rest) = text.strip_prefix("ssh://") else { return Self::local(arg) };
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        let path = match path {
            "" | "~" => "~".to_string(),
            p if p.starts_with("~/") => p.to_string(),
            p => format!("/{p}"),
        };
        Self { host: Some(host.to_string()), path: PathBuf::from(path) }
    }

    /// Whether a command-line argument names a remote project (kept as given, not resolved).
    pub fn is_remote_arg(arg: &std::ffi::OsStr) -> bool {
        arg.to_string_lossy().starts_with("ssh://")
    }

    /// The form `parse` reads back.
    #[cfg(test)]
    pub fn url(&self) -> String {
        match &self.host {
            None => self.path.display().to_string(),
            Some(host) => {
                let path = self.path.display().to_string();
                format!("ssh://{host}/{}", path.strip_prefix('/').unwrap_or(&path))
            }
        }
    }
}

/// The app's connections: the local daemon (if it started) and the SSH hosts connected so far.
pub struct Hosts {
    pub local: Option<Arc<Connection>>,
    remote: Mutex<HashMap<String, Arc<Connection>>>,
}

impl Global for Hosts {}

impl Hosts {
    pub fn new(local: Option<Arc<Connection>>) -> Self {
        Self { local, remote: Mutex::default() }
    }

    /// The connection serving `host` (`None`: this machine), if it's up.
    pub fn connection(&self, host: Option<&str>) -> Option<Arc<Connection>> {
        match host {
            None => self.local.clone(),
            Some(host) => self.remote.lock().unwrap().get(host).filter(|c| !c.is_closed()).cloned(),
        }
    }

    pub fn add(&self, host: String, connection: Arc<Connection>) {
        self.remote.lock().unwrap().insert(host, connection);
    }
}

/// Connects to `host` over SSH, installing the server there first if needed (6.2). Blocks for as
/// long as `ssh` takes: run it off the UI thread.
pub fn connect_ssh(host: &str) -> Result<Arc<Connection>, String> {
    let transport = Transport::Ssh { destination: host.to_string(), options: Vec::new() };
    let launched = launch::launch(&transport, find_server_binary, |_| {})?;
    Connection::handshake_io(launched.reader, launched.writer, Some(launched.child)).map_err(|e| format!("{host}: {e}"))
}

/// The `scry-server` to upload for a target: `$SCRY_SERVER_BINARIES/<target>/scry-server`, the app
/// bundle's `Contents/Resources/servers/<target>/scry-server`, or, in development,
/// `target/<target>/release/scry-server` or the `scry-server` built beside the app (6.2).
pub fn find_server_binary(target: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let mut candidates = Vec::new();
    if let Some(root) = std::env::var_os("SCRY_SERVER_BINARIES") {
        candidates.push(PathBuf::from(root).join(target).join("scry-server"));
    }
    candidates.push(dir.join("../Resources/servers").join(target).join("scry-server"));
    candidates.push(dir.join("..").join(target).join("release/scry-server"));
    if launch::own_target() == Some(target) {
        candidates.push(dir.join("scry-server"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ssh_locations() {
        let parse = |s: &str| Location::parse(Path::new(s));
        assert_eq!(parse("/Users/me/repo"), Location::local("/Users/me/repo"));
        assert_eq!(parse("ssh://me@box/srv/repo"), Location { host: Some("me@box".into()), path: "/srv/repo".into() });
        assert_eq!(parse("ssh://box/~/repo"), Location { host: Some("box".into()), path: "~/repo".into() });
        assert_eq!(parse("ssh://box"), Location { host: Some("box".into()), path: "~".into() });
        for url in ["ssh://me@box/srv/repo", "ssh://box/~/repo", "/local/path"] {
            assert_eq!(parse(url).url(), url);
        }
    }
}
