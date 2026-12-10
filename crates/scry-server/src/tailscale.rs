//! The native Tailscale listener (client-server.md 6.4): listens on this machine's Tailscale
//! addresses only, lets in the machine's own Tailscale user (or a login on the allowlist), and
//! relays each connection to the local daemon, as `--stdio` does for SSH.

use std::io::{BufReader, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use scry_proto::{Frame, ServerMessage};
use serde_json::Value;

/// The listener's default port.
pub const DEFAULT_PORT: u16 = 7319;

/// This machine on the tailnet.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub ips: Vec<IpAddr>,
    /// The owner's login name; `None` for a tagged machine (owned by tags, not a person).
    pub owner: Option<String>,
}

/// Who is connecting.
#[derive(Debug, Clone, PartialEq)]
pub struct Peer {
    pub login: String,
    /// A tagged device: no person behind it.
    pub tagged: bool,
}

/// The `tailscale` CLI.
pub struct Tailscale {
    program: PathBuf,
}

impl Tailscale {
    /// `$SCRY_TAILSCALE`, `tailscale` on PATH, or the macOS app's CLI.
    pub fn find() -> Result<Tailscale, String> {
        if let Some(program) = std::env::var_os("SCRY_TAILSCALE") {
            return Ok(Tailscale { program: program.into() });
        }
        let on_path = std::env::var_os("PATH")
            .into_iter()
            .flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
            .map(|dir| dir.join("tailscale"))
            .find(|p| p.is_file());
        let app = PathBuf::from("/Applications/Tailscale.app/Contents/MacOS/Tailscale");
        on_path
            .or_else(|| app.is_file().then_some(app))
            .map(|program| Tailscale { program })
            .ok_or_else(|| "Couldn't find the tailscale command (install Tailscale, or set SCRY_TAILSCALE)".into())
    }

    fn json(&self, args: &[&str]) -> Result<Value, String> {
        let output = Command::new(&self.program).args(args).output().map_err(|e| format!("Couldn't run {}: {e}", self.program.display()))?;
        if !output.status.success() {
            return Err(format!("tailscale {}: {}", args.join(" "), String::from_utf8_lossy(&output.stderr).trim()));
        }
        serde_json::from_slice(&output.stdout).map_err(|e| format!("tailscale {}: unexpected output: {e}", args.join(" ")))
    }

    pub fn node(&self) -> Result<Node, String> {
        parse_status(&self.json(&["status", "--json"])?)
    }

    pub fn whois(&self, ip: IpAddr) -> Result<Peer, String> {
        parse_whois(&self.json(&["whois", "--json", &ip.to_string()])?)
    }
}

/// `tailscale status --json`: this machine's addresses and owner.
pub fn parse_status(status: &Value) -> Result<Node, String> {
    if let Some(state) = status["BackendState"].as_str()
        && state != "Running"
    {
        return Err(format!("Tailscale isn't connected ({state})"));
    }
    let me = &status["Self"];
    let ips: Vec<IpAddr> = me["TailscaleIPs"].as_array().into_iter().flatten().filter_map(|ip| ip.as_str()?.parse().ok()).collect();
    if ips.is_empty() {
        return Err("Tailscale gave this machine no addresses".into());
    }
    let tagged = me["Tags"].as_array().is_some_and(|tags| !tags.is_empty());
    let owner = (!tagged)
        .then(|| {
            let id = me["UserID"].as_u64()?;
            status["User"][id.to_string()]["LoginName"].as_str().map(str::to_string)
        })
        .flatten();
    Ok(Node { ips, owner })
}

/// `tailscale whois --json <ip>`: who's behind an address.
pub fn parse_whois(whois: &Value) -> Result<Peer, String> {
    let login = whois["UserProfile"]["LoginName"].as_str().ok_or("tailscale whois gave no login")?.to_string();
    let tagged = login == "tagged-devices" || whois["Node"]["Tags"].as_array().is_some_and(|tags| !tags.is_empty());
    Ok(Peer { login, tagged })
}

/// Whether `peer` may connect: this machine's owner, or a login on the allowlist; never a tagged
/// device.
pub fn decide(node: &Node, allow: &[String], peer: &Peer) -> Result<(), String> {
    if peer.tagged {
        return Err(format!("Tagged devices can't connect to this Scry server ({})", peer.login));
    }
    if node.owner.as_deref() == Some(peer.login.as_str()) || allow.iter().any(|a| a.eq_ignore_ascii_case(&peer.login)) {
        return Ok(());
    }
    Err(format!("{} isn't allowed on this Scry server (add it to [tailscale] allow in that machine's config.toml)", peer.login))
}

/// Runs the listener until it fails: one listening socket per Tailscale address, each accepted
/// connection checked and relayed to the daemon at `socket`.
pub fn run_listener(port: u16, socket: &Path) -> Result<(), String> {
    let tailscale = Tailscale::find()?;
    let node = tailscale.node()?;
    let mut listeners = Vec::new();
    for ip in &node.ips {
        let listener = TcpListener::bind(SocketAddr::new(*ip, port)).map_err(|e| format!("Couldn't listen on {ip} port {port}: {e}"))?;
        listeners.push(listener);
    }
    eprintln!(
        "scry-server: listening on {} port {port} for {}",
        node.ips.iter().map(IpAddr::to_string).collect::<Vec<_>>().join(", "),
        node.owner.as_deref().unwrap_or("the allowlist only (tagged machine)")
    );
    let tailscale = std::sync::Arc::new(tailscale);
    let mut threads = Vec::new();
    for listener in listeners {
        let (tailscale, node, socket) = (tailscale.clone(), node.clone(), socket.to_path_buf());
        threads.push(std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (tailscale, node, socket) = (tailscale.clone(), node.clone(), socket.clone());
                std::thread::spawn(move || {
                    if let Err(e) = serve(stream, &tailscale, &node, &socket) {
                        eprintln!("scry-server: {e}");
                    }
                });
            }
        }));
    }
    for thread in threads {
        let _ = thread.join();
    }
    Err("the listener stopped".into())
}

/// One connection: check who it is, then relay it to the daemon or refuse it.
fn serve(stream: TcpStream, tailscale: &Tailscale, node: &Node, socket: &Path) -> Result<(), String> {
    let peer_ip = stream.peer_addr().map_err(|e| e.to_string())?.ip();
    let allow = scry_core::Config::load().0.tailscale.allow;
    let verdict = tailscale.whois(peer_ip).and_then(|peer| decide(node, &allow, &peer).map(|()| peer));
    match verdict {
        Ok(peer) => {
            eprintln!("scry-server: {} connected from {peer_ip}", peer.login);
            let daemon = crate::connect_or_start(socket, || start_daemon(socket))?;
            let input = stream.try_clone().map_err(|e| e.to_string())?;
            crate::proxy(input, stream, daemon).map_err(|e| e.to_string())
        }
        Err(reason) => {
            eprintln!("scry-server: refused {peer_ip}: {reason}");
            refuse(stream, &reason);
            Ok(())
        }
    }
}

/// Answers the client's hello with `Refused`, then closes. Reading the hello first means the
/// close doesn't reset the connection before the client has read the reason.
fn refuse(mut stream: TcpStream, reason: &str) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = Frame::read_from(&mut BufReader::new(&stream));
    let _ = Frame::message(&ServerMessage::Refused { reason: reason.into() }).write_to(&mut stream);
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

/// Starts the daemon in a login shell, so it has the user's PATH (language servers, `claude`)
/// even when the listener runs as a service with a bare environment.
fn start_daemon(socket: &Path) -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let script = format!("exec {} --daemon --socket {}", quote(&exe.to_string_lossy()), quote(&socket.to_string_lossy()));
    let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/sh".into());
    crate::start_detached(Path::new(&shell), &["-lc".as_ref(), script.as_ref()])
}

// MARK: The login service

/// `scry-server install-service`: runs the listener at login and restarts it if it stops.
/// Returns what was done, for the user.
pub fn install_service(port: u16) -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let home = std::env::var_os("HOME").map(PathBuf::from).ok_or("HOME isn't set")?;
    let args = ["--listen".to_string(), "tailscale".into(), "--port".into(), port.to_string()];
    if cfg!(target_os = "macos") {
        let path = home.join("Library/LaunchAgents/dev.scry.server.plist");
        let log = home.join("Library/Logs/scry-server.log");
        write(&path, &launchd_plist(&exe, &args, &log))?;
        let domain = format!("gui/{}", unsafe { libc::getuid() });
        let _ = Command::new("launchctl").args(["bootout", &domain]).arg(&path).output();
        run(Command::new("launchctl").args(["bootstrap", &domain]).arg(&path))?;
        Ok(format!("Installed and started {} (log: {}).", path.display(), log.display()))
    } else {
        let path = home.join(".config/systemd/user/scry-server.service");
        write(&path, &systemd_unit(&exe, &args))?;
        run(Command::new("systemctl").args(["--user", "daemon-reload"]))?;
        run(Command::new("systemctl").args(["--user", "enable", "--now", "scry-server.service"]))?;
        Ok(format!(
            "Installed and started {} (log: journalctl --user -u scry-server).\nTo keep it running after you log out: loginctl enable-linger",
            path.display()
        ))
    }
}

/// `scry-server uninstall-service`.
pub fn uninstall_service() -> Result<String, String> {
    let home = std::env::var_os("HOME").map(PathBuf::from).ok_or("HOME isn't set")?;
    if cfg!(target_os = "macos") {
        let path = home.join("Library/LaunchAgents/dev.scry.server.plist");
        let domain = format!("gui/{}", unsafe { libc::getuid() });
        let _ = Command::new("launchctl").args(["bootout", &domain]).arg(&path).output();
        let _ = std::fs::remove_file(&path);
        Ok(format!("Removed {}.", path.display()))
    } else {
        let path = home.join(".config/systemd/user/scry-server.service");
        let _ = Command::new("systemctl").args(["--user", "disable", "--now", "scry-server.service"]).output();
        let _ = std::fs::remove_file(&path);
        let _ = Command::new("systemctl").args(["--user", "daemon-reload"]).output();
        Ok(format!("Removed {}.", path.display()))
    }
}

fn launchd_plist(exe: &Path, args: &[String], log: &Path) -> String {
    let escape = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let arguments: String = std::iter::once(exe.to_string_lossy().into_owned())
        .chain(args.iter().cloned())
        .map(|a| format!("        <string>{}</string>\n", escape(&a)))
        .collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>dev.scry.server</string>
    <key>ProgramArguments</key>
    <array>
{arguments}    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>ThrottleInterval</key>
    <integer>10</integer>
    <key>StandardErrorPath</key>
    <string>{log}</string>
</dict>
</plist>
"#,
        log = escape(&log.to_string_lossy())
    )
}

fn systemd_unit(exe: &Path, args: &[String]) -> String {
    let quote = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    let command: Vec<String> = std::iter::once(exe.to_string_lossy().into_owned()).chain(args.iter().cloned()).map(|a| quote(&a)).collect();
    format!(
        "[Unit]\nDescription=Scry server (Tailscale listener)\nAfter=network-online.target\n\n[Service]\nExecStart={}\nRestart=always\nRestartSec=10\n\n[Install]\nWantedBy=default.target\n",
        command.join(" ")
    )
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

fn run(command: &mut Command) -> Result<(), String> {
    let output = command.output().map_err(|e| format!("{command:?}: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!("{command:?}: {}", String::from_utf8_lossy(&output.stderr).trim()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(owner: Option<&str>) -> Node {
        Node { ips: vec!["100.64.0.1".parse().unwrap()], owner: owner.map(str::to_string) }
    }

    fn peer(login: &str, tagged: bool) -> Peer {
        Peer { login: login.into(), tagged }
    }

    #[test]
    fn reads_this_machine_from_status() {
        let status = json!({
            "BackendState": "Running",
            "Self": { "UserID": 42, "TailscaleIPs": ["100.64.0.1", "fd7a:115c:a1e0::1"] },
            "User": { "42": { "LoginName": "me@example.com" } }
        });
        let node = parse_status(&status).unwrap();
        assert_eq!(node.ips.len(), 2);
        assert_eq!(node.owner.as_deref(), Some("me@example.com"));

        let tagged = json!({ "BackendState": "Running", "Self": { "UserID": 42, "Tags": ["tag:server"], "TailscaleIPs": ["100.64.0.1"] }, "User": { "42": { "LoginName": "me@example.com" } } });
        assert_eq!(parse_status(&tagged).unwrap().owner, None, "a tagged machine has no owner");
        assert!(parse_status(&json!({ "BackendState": "Stopped" })).is_err());
        assert!(parse_status(&json!({ "BackendState": "Running", "Self": {} })).is_err());
    }

    #[test]
    fn reads_the_peer_from_whois() {
        let whois = json!({ "Node": { "Name": "laptop." }, "UserProfile": { "LoginName": "me@example.com" } });
        assert_eq!(parse_whois(&whois).unwrap(), peer("me@example.com", false));
        let tagged = json!({ "Node": { "Tags": ["tag:ci"] }, "UserProfile": { "LoginName": "tagged-devices" } });
        assert!(parse_whois(&tagged).unwrap().tagged);
        assert!(parse_whois(&json!({})).is_err());
    }

    #[test]
    fn lets_in_the_owner_and_the_allowlist_only() {
        let allow = vec!["Friend@Example.com".to_string()];
        assert!(decide(&node(Some("me@example.com")), &[], &peer("me@example.com", false)).is_ok());
        assert!(decide(&node(Some("me@example.com")), &[], &peer("other@example.com", false)).is_err());
        assert!(decide(&node(Some("me@example.com")), &allow, &peer("friend@example.com", false)).is_ok());
        assert!(decide(&node(Some("me@example.com")), &[], &peer("me@example.com", true)).is_err(), "never a tagged device");
        assert!(decide(&node(None), &[], &peer("me@example.com", false)).is_err(), "a tagged machine: allowlist only");
        assert!(decide(&node(None), &allow, &peer("friend@example.com", false)).is_ok());
    }

    #[test]
    fn service_files_name_the_listener() {
        let args = ["--listen".to_string(), "tailscale".into(), "--port".into(), "7319".into()];
        let plist = launchd_plist(Path::new("/Users/me/.scry/bin/scry-server-1"), &args, Path::new("/tmp/log"));
        assert!(plist.contains("<string>/Users/me/.scry/bin/scry-server-1</string>") && plist.contains("<string>tailscale</string>"));
        let unit = systemd_unit(Path::new("/home/me/.scry/bin/scry server"), &args);
        assert!(unit.contains("ExecStart=\"/home/me/.scry/bin/scry server\" \"--listen\" \"tailscale\" \"--port\" \"7319\""), "{unit}");
    }
}
