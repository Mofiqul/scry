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

/// The link to the local daemon at `socket`, starting it if needed (5.1). A daemon from
/// another build of Scry (it outlives the app) is replaced when nothing runs on it; else it's
/// kept, and what runs there comes back so the app can ask.
pub fn connect_local(socket: PathBuf) -> Result<(Arc<Link>, Option<OutdatedServer>), String> {
    let mut connection = Connection::connect_or_start(&socket)?;
    let mut outdated = OutdatedServer::of(&connection.welcome, scry_server::build_id());
    if outdated.as_ref().is_some_and(OutdatedServer::is_idle) {
        let _ = connection.request_blocking(scry_proto::Request::Shutdown);
        drop(connection);
        wait_until_gone(&socket);
        connection = Connection::connect_or_start(&socket)?;
        outdated = OutdatedServer::of(&connection.welcome, scry_server::build_id());
    }
    Ok((Link::new(connection, move || Connection::connect_or_start(&socket)), outdated))
}

/// Waits (a few seconds at most) for a daemon told to shut down to stop answering at `socket`.
fn wait_until_gone(socket: &Path) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::os::unix::net::UnixStream::connect(socket).is_ok() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// A local daemon from another build of Scry than this app, and what runs on it (what
/// restarting it would end).
#[derive(Debug, Clone, PartialEq)]
pub struct OutdatedServer {
    pub terminals: usize,
    pub buffers: usize,
    /// Agents in the middle of a turn.
    pub working: usize,
}

impl OutdatedServer {
    /// `None` when the server runs `build` (servers older than the build check don't say,
    /// so they count as outdated).
    pub fn of(welcome: &scry_proto::Welcome, build: &str) -> Option<Self> {
        if welcome.server_build.as_deref() == Some(build) {
            return None;
        }
        Some(Self {
            // Agents' terminals belong to their threads (counted below when working).
            terminals: welcome.terminals.iter().filter(|t| t.thread.is_none()).count(),
            buffers: welcome.buffers.len(),
            working: welcome.threads.iter().filter(|t| t.status.is_busy()).count(),
        })
    }

    /// Nothing would be lost by restarting it (saved agent threads come back by themselves).
    pub fn is_idle(&self) -> bool {
        self.terminals == 0 && self.buffers == 0 && self.working == 0
    }

    /// What restarting it ends, for the prompt.
    pub fn consequences(&self) -> String {
        let count = |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        let mut parts = Vec::new();
        if self.terminals > 0 {
            parts.push(format!("{} {}", count(self.terminals, "terminal", "terminals"), if self.terminals == 1 { "stops" } else { "stop" }));
        }
        if self.working > 0 {
            parts.push(format!("{} working now {}", count(self.working, "agent", "agents"), if self.working == 1 { "stops" } else { "stop" }));
        }
        if self.buffers > 0 {
            parts.push(format!("unsaved changes in {} are lost", count(self.buffers, "file", "files")));
        }
        let mut text = match parts.len() {
            0 => String::new(),
            1 => parts.remove(0),
            _ => {
                let last = parts.pop().unwrap();
                format!("{}, and {last}", parts.join(", "))
            }
        };
        if let Some(first) = text.get(..1) {
            text = format!("{}{}.", first.to_uppercase(), &text[1..]);
        }
        text
    }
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
    let exe = scry_server::app_executable().ok()?;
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
    fn a_server_from_another_build_is_outdated_with_what_runs_on_it() {
        use scry_core::transcript::ThreadStatus;
        use scry_proto::{Buffer, TerminalInfo, ThreadInfo, Welcome};
        let root = PathBuf::from("/tmp/p");
        let thread = |id, status| ThreadInfo { id, root: root.clone(), agent: "Claude".into(), title: "t".into(), status };
        let mut welcome = Welcome {
            server_version: scry_proto::VERSION.into(),
            server_build: Some("this".into()),
            layout: None,
            buffers: Vec::new(),
            terminals: Vec::new(),
            threads: vec![thread(1, ThreadStatus::Saved)],
        };
        assert_eq!(OutdatedServer::of(&welcome, "this"), None, "the same build");

        // Older daemons don't say their build: outdated. Saved threads come back by themselves.
        welcome.server_build = None;
        let idle = OutdatedServer::of(&welcome, "this").unwrap();
        assert!(idle.is_idle());

        welcome.terminals = vec![
            TerminalInfo { id: 1, root: root.clone(), thread: None },
            TerminalInfo { id: 2, root: root.clone(), thread: None },
            TerminalInfo { id: 3, root: root.clone(), thread: Some(5) }, // an agent's command
        ];
        welcome.buffers = vec![Buffer { path: root.join("a"), text: "x".into() }];
        welcome.threads.push(thread(5, ThreadStatus::Working));
        let busy = OutdatedServer::of(&welcome, "this").unwrap();
        assert_eq!(busy, OutdatedServer { terminals: 2, buffers: 1, working: 1 });
        assert!(!busy.is_idle());
        assert_eq!(busy.consequences(), "2 terminals stop, 1 agent working now stops, and unsaved changes in 1 file are lost.");
        assert_eq!(OutdatedServer { terminals: 1, buffers: 0, working: 0 }.consequences(), "1 terminal stops.");
    }

    #[test]
    fn a_server_says_its_build() {
        let server = scry_server::Server::new(None);
        let welcome = &crate::backend::test_connection(&server).welcome;
        assert_eq!(welcome.server_build.as_deref(), Some(scry_server::build_id()));
        assert_eq!(OutdatedServer::of(welcome, scry_server::build_id()), None);
    }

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
