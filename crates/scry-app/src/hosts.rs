//! The app's servers, one per host (client-server.md 6.1): the local daemon, and a connection to
//! each SSH host opened so far. A project is a host and a path on it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gpui::Global;
use scry_server::launch::{self, Transport};

use crate::connection::Connection;
use crate::link::Link;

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
    /// config alias; `/~/…` is the remote home), `tailscale://machine[:port]/path` (6.4), else a
    /// local path. A Tailscale host is kept as `tailscale://machine:port`.
    pub fn parse(arg: &Path) -> Self {
        let text = arg.to_string_lossy();
        let (host, path) = if let Some(rest) = text.strip_prefix("ssh://") {
            let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
            (host.to_string(), path)
        } else if let Some(rest) = text.strip_prefix("tailscale://") {
            let (machine, path) = rest.split_once('/').unwrap_or((rest, ""));
            let machine = if machine.contains(':') { machine.to_string() } else { format!("{machine}:{}", scry_server::tailscale::DEFAULT_PORT) };
            (format!("tailscale://{machine}"), path)
        } else {
            return Self::local(arg);
        };
        let path = match path {
            "" | "~" => "~".to_string(),
            p if p.starts_with("~/") => p.to_string(),
            p => format!("/{p}"),
        };
        Self { host: Some(host), path: PathBuf::from(path) }
    }

    /// A host as a tab shows it: the SSH destination, or the Tailscale machine's name.
    pub fn host_label(host: &str) -> &str {
        match host.strip_prefix("tailscale://") {
            Some(machine) => machine.strip_suffix(&format!(":{}", scry_server::tailscale::DEFAULT_PORT)).unwrap_or(machine),
            None => host,
        }
    }

    /// Whether a command-line argument names a remote project (kept as given, not resolved).
    pub fn is_remote_arg(arg: &std::ffi::OsStr) -> bool {
        let arg = arg.to_string_lossy();
        arg.starts_with("ssh://") || arg.starts_with("tailscale://")
    }

    /// The form `parse` reads back.
    #[cfg(test)]
    pub fn url(&self) -> String {
        match &self.host {
            None => self.path.display().to_string(),
            Some(host) => {
                let path = self.path.display().to_string();
                let host = if host.starts_with("tailscale://") { host.clone() } else { format!("ssh://{host}") };
                format!("{host}/{}", path.strip_prefix('/').unwrap_or(&path))
            }
        }
    }
}

/// The app's links: the local daemon (if it started) and the remote hosts connected so far. A
/// link reconnects by itself when its connection drops (6A).
pub struct Hosts {
    pub local: Option<Arc<Link>>,
    remote: Mutex<HashMap<String, Arc<Link>>>,
}

impl Global for Hosts {}

impl Hosts {
    pub fn new(local: Option<Arc<Link>>) -> Self {
        Self { local, remote: Mutex::default() }
    }

    /// The link to `host` (`None`: this machine), once it has connected.
    pub fn link(&self, host: Option<&str>) -> Option<Arc<Link>> {
        match host {
            None => self.local.clone(),
            Some(host) => self.remote.lock().unwrap().get(host).cloned(),
        }
    }

    pub fn add(&self, host: String, link: Arc<Link>) {
        self.remote.lock().unwrap().insert(host, link);
    }

    /// Forgets a remote host's link (Disconnect, Stop Server; 6.6).
    pub fn remove(&self, host: &str) -> Option<Arc<Link>> {
        self.remote.lock().unwrap().remove(host)
    }
}

/// The link to the local daemon at `socket`, starting it if needed (5.1).
pub fn connect_local(socket: PathBuf) -> Result<Arc<Link>, String> {
    let connection = Connection::connect_or_start(&socket)?;
    Ok(Link::new(connection, move || Connection::connect_or_start(&socket)))
}

/// Connects to a remote host and keeps it connected. Blocks: run it off the UI thread.
pub fn connect(host: &str) -> Result<Arc<Link>, String> {
    let connection = connect_once(host)?;
    let again = host.to_string();
    Ok(Link::new(connection, move || connect_once(&again)))
}

/// One connection to a remote host: a Tailscale listener (6.4) or SSH (6.2).
fn connect_once(host: &str) -> Result<Arc<Connection>, String> {
    match host.strip_prefix("tailscale://") {
        Some(address) => connect_tailscale(address),
        None => connect_ssh(host),
    }
}

/// Connects to `scry-server --listen tailscale` at `machine:port` (MagicDNS resolves the name).
fn connect_tailscale(address: &str) -> Result<Arc<Connection>, String> {
    use std::net::{TcpStream, ToSocketAddrs};
    let hint = "Is Tailscale up here, and `scry-server install-service` set up there?";
    let addresses = address.to_socket_addrs().map_err(|e| format!("Couldn't find {address} on the tailnet: {e}. {hint}"))?;
    let mut last = None;
    for addr in addresses {
        match TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(10)) {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                keep_alive(&stream);
                let reader = stream.try_clone().map_err(|e| e.to_string())?;
                let closing = stream.try_clone().map_err(|e| e.to_string())?;
                let closer = Box::new(move || {
                    let _ = closing.shutdown(std::net::Shutdown::Both);
                });
                return Connection::handshake_io(Box::new(reader), Box::new(stream), None, closer);
            }
            Err(e) => last = Some(e),
        }
    }
    Err(format!("Couldn't connect to {address}: {}. {hint}", last.map_or("no address".into(), |e| e.to_string())))
}

/// Connects to `host` over SSH, installing the server there first if needed (6.2). Blocks for as
/// long as `ssh` takes: run it off the UI thread.
pub fn connect_ssh(host: &str) -> Result<Arc<Connection>, String> {
    let transport = Transport::Ssh { destination: host.to_string(), options: Vec::new() };
    let launched = launch::launch(&transport, find_server_binary, |_| {})?;
    Connection::handshake_io(launched.reader, launched.writer, Some(launched.child), Box::new(|| {})).map_err(|e| format!("{host}: {e}"))
}

/// TCP keepalive after 15 seconds idle (6A.2), so a vanished peer is noticed by the kernel too.
fn keep_alive(stream: &std::net::TcpStream) {
    use std::os::fd::AsRawFd as _;
    let fd = stream.as_raw_fd();
    let on: libc::c_int = 1;
    let idle: libc::c_int = 15;
    let size = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    #[cfg(target_os = "macos")]
    let idle_option = libc::TCP_KEEPALIVE;
    #[cfg(not(target_os = "macos"))]
    let idle_option = libc::TCP_KEEPIDLE;
    // SAFETY: setsockopt reads `size` bytes from the given ints on a socket we own.
    unsafe {
        libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_KEEPALIVE, (&on as *const libc::c_int).cast(), size);
        libc::setsockopt(fd, libc::IPPROTO_TCP, idle_option, (&idle as *const libc::c_int).cast(), size);
    }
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
    fn connects_over_tailscale_and_reports_a_refusal() {
        use scry_proto::{Frame, ServerMessage};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = scry_server::Server::new(None);
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            server.serve(stream.try_clone().unwrap(), stream);
        });
        let link = connect(&format!("tailscale://127.0.0.1:{port}")).unwrap();
        assert!(link.connection().request_blocking(scry_proto::Request::BufferClean { path: "/x".into() }).is_ok());

        // A listener that turns the user away: its reason is the error.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = Frame::read_from(&mut stream);
            Frame::message(&ServerMessage::Refused { reason: "other@example.com isn't allowed".into() }).write_to(&mut stream).unwrap();
        });
        let error = connect(&format!("tailscale://127.0.0.1:{port}")).err().unwrap();
        assert!(error.contains("isn't allowed"), "{error}");

        // Nothing listening: a hint about what to set up.
        let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert!(connect(&format!("tailscale://127.0.0.1:{free}")).err().unwrap().contains("install-service"));
    }

    /// Disconnect (6.6): the link stops and is forgotten; it doesn't reconnect.
    #[test]
    fn a_removed_host_stops_and_stays_disconnected() {
        let server = scry_server::Server::new(None);
        let hosts = Hosts::new(None);
        hosts.add("me@box".into(), crate::backend::test_link(&server));
        let link = hosts.remove("me@box").unwrap();
        assert!(hosts.link(Some("me@box")).is_none());
        link.stop();
        link.connection().close();
        std::thread::sleep(std::time::Duration::from_millis(1500));
        assert_eq!(link.state(), crate::link::LinkState::Stopped);
        assert_eq!(link.generation(), 1, "no reconnect");
    }

    #[test]
    fn parses_ssh_locations() {
        let parse = |s: &str| Location::parse(Path::new(s));
        assert_eq!(parse("/Users/me/repo"), Location::local("/Users/me/repo"));
        assert_eq!(parse("ssh://me@box/srv/repo"), Location { host: Some("me@box".into()), path: "/srv/repo".into() });
        assert_eq!(parse("ssh://box/~/repo"), Location { host: Some("box".into()), path: "~/repo".into() });
        assert_eq!(parse("ssh://box"), Location { host: Some("box".into()), path: "~".into() });
        assert_eq!(parse("tailscale://box/srv/repo"), Location { host: Some("tailscale://box:7319".into()), path: "/srv/repo".into() });
        assert_eq!(parse("tailscale://box:9000/~/r").host.as_deref(), Some("tailscale://box:9000"));
        assert_eq!(Location::host_label("tailscale://box:7319"), "box");
        assert_eq!(Location::host_label("tailscale://box:9000"), "box:9000");
        assert_eq!(Location::host_label("me@box"), "me@box");
        for url in ["ssh://me@box/srv/repo", "ssh://box/~/repo", "/local/path", "tailscale://box:7319/srv/repo"] {
            assert_eq!(parse(url).url(), url);
        }
    }
}
