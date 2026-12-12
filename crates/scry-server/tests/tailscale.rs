//! The Tailscale listener (client-server.md 6.4, 9): the real binary listening on loopback, with a
//! fake `tailscale` CLI whose `whois` answer the test changes between connections.

use std::io::Write as _;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use scry_proto::{ClientMessage, Frame, PROTOCOL_VERSION, Request, ServerMessage, VERSION};

struct Setup {
    dir: PathBuf,
    listener: Child,
    port: u16,
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = self.listener.kill();
        let _ = self.listener.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn fake_tailscale(dir: &Path) -> PathBuf {
    let script = dir.join("tailscale");
    let peer = dir.join("peer.json");
    std::fs::write(
        &script,
        format!(
            r#"#!/bin/sh
case "$1" in
  status) echo '{{"BackendState":"Running","Self":{{"UserID":7,"TailscaleIPs":["127.0.0.1"]}},"User":{{"7":{{"LoginName":"me@example.com"}}}}}}' ;;
  whois) cat '{}' ;;
  *) exit 1 ;;
esac
"#,
            peer.display()
        ),
    )
    .unwrap();
    Command::new("chmod").arg("+x").arg(&script).status().unwrap();
    script
}

fn set_peer(dir: &Path, login: &str, tags: &str) {
    std::fs::write(dir.join("peer.json"), format!(r#"{{"Node":{{"Tags":[{tags}]}},"UserProfile":{{"LoginName":"{login}"}}}}"#)).unwrap();
}

fn start() -> Setup {
    let dir = std::env::temp_dir().join(format!("scry-ts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("config/scry")).unwrap();
    let dir = dir.canonicalize().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    set_peer(&dir, "me@example.com", "");
    let listener = Command::new(env!("CARGO_BIN_EXE_scry-server"))
        .args(["--listen", "tailscale", "--port", &port.to_string(), "--socket"])
        .arg(dir.join("d.sock"))
        .env("SCRY_TAILSCALE", fake_tailscale(&dir))
        .env("HOME", &dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("SHELL", "/bin/sh")
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < deadline, "the listener didn't start");
        std::thread::sleep(Duration::from_millis(20));
    }
    Setup { dir, listener, port }
}

/// Connects and says hello: the welcome, or the refusal's reason.
fn connect(setup: &Setup) -> Result<(TcpStream, scry_proto::Welcome), String> {
    let mut stream = TcpStream::connect(("127.0.0.1", setup.port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    Frame::message(&ClientMessage::Hello { protocol_version: PROTOCOL_VERSION, client_version: VERSION.into() }).write_to(&mut stream).unwrap();
    let Some(Frame::Message(body)) = Frame::read_from(&mut stream).unwrap() else { panic!("no answer") };
    match scry_proto::decode::<ServerMessage>(&body).unwrap() {
        ServerMessage::Welcome(welcome) => Ok((stream, welcome)),
        ServerMessage::Refused { reason } => Err(reason),
        other => panic!("{other:?}"),
    }
}

fn call(stream: &mut TcpStream, id: u64, request: Request) {
    Frame::message(&ClientMessage::Request { id, request }).write_to(stream).unwrap();
    loop {
        if let Some(Frame::Message(body)) = Frame::read_from(stream).unwrap()
            && let ServerMessage::Response { id: got, result } = scry_proto::decode(&body).unwrap()
            && got == id
        {
            result.unwrap();
            return;
        }
    }
}

#[test]
fn lets_in_the_owner_and_refuses_everyone_else() {
    let setup = start();

    // The machine's own Tailscale user reaches the daemon, which keeps state between connections.
    let (mut stream, _) = connect(&setup).unwrap();
    call(&mut stream, 1, Request::BufferUpdate { path: "/x".into(), text: "kept".into() });
    drop(stream);
    let (stream, welcome) = connect(&setup).unwrap();
    assert_eq!(welcome.buffers[0].text, "kept");
    drop(stream);

    // A different Tailscale user is refused, and told why.
    set_peer(&setup.dir, "other@example.com", "");
    let reason = connect(&setup).unwrap_err();
    assert!(reason.contains("other@example.com") && reason.contains("[tailscale] allow"), "{reason}");

    // Until the allowlist names them (read for each connection).
    let mut config = std::fs::File::create(setup.dir.join("config/scry/config.toml")).unwrap();
    writeln!(config, "[tailscale]\nallow = [\"other@example.com\"]").unwrap();
    drop(config);
    assert!(connect(&setup).is_ok());

    // Tagged devices never get in.
    set_peer(&setup.dir, "tagged-devices", "\"tag:ci\"");
    assert!(connect(&setup).unwrap_err().contains("Tagged"));

    set_peer(&setup.dir, "me@example.com", "");
    let (mut stream, _) = connect(&setup).unwrap();
    call(&mut stream, 1, Request::Shutdown);
}
