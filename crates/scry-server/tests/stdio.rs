//! `scry-server --stdio` through the launcher (client-server.md 6.2), with a local shell standing
//! in for `ssh` and a temporary home: the first launch uploads the server, later ones find it,
//! and a login banner before the greeting is skipped.

use std::path::PathBuf;
use std::process::Command;

use scry_proto::{ClientMessage, Frame, Opened, PROTOCOL_VERSION, Request, ServerMessage, VERSION};
use scry_server::launch::{self, Launched, Transport};

struct Home(PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The launcher's reader is already buffered, so frames are read from it directly.
fn call(launched: &mut Launched, id: u64, request: Request) -> Result<serde_json::Value, String> {
    Frame::message(&ClientMessage::Request { id, request }).write_to(&mut launched.writer).unwrap();
    loop {
        if let Some(Frame::Message(body)) = Frame::read_from(&mut launched.reader).unwrap()
            && let ServerMessage::Response { id: got, result } = scry_proto::decode(&body).unwrap()
            && got == id
        {
            return result;
        }
    }
}

fn hello(launched: &mut Launched) -> ServerMessage {
    Frame::message(&ClientMessage::Hello { protocol_version: PROTOCOL_VERSION, client_version: VERSION.into() }).write_to(&mut launched.writer).unwrap();
    let Some(Frame::Message(body)) = Frame::read_from(&mut launched.reader).unwrap() else { panic!("no welcome") };
    scry_proto::decode(&body).unwrap()
}

#[test]
fn launches_uploads_once_and_relays_the_protocol() {
    let home = Home(std::env::temp_dir().join(format!("scry-stdio-home-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&home.0);
    std::fs::create_dir_all(&home.0).unwrap();
    let home_path = home.0.canonicalize().unwrap();
    // A login shell that greets: the client must skip it.
    std::fs::write(home_path.join(".profile"), "echo 'Welcome to the test host'\n").unwrap();
    let transport = Transport::Shell {
        env: vec![
            ("HOME".into(), home_path.display().to_string()),
            ("XDG_CONFIG_HOME".into(), home_path.join("config").display().to_string()),
            ("SHELL".into(), "/bin/sh".into()),
        ],
    };
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_scry-server"));
    let uploads = std::cell::Cell::new(0);
    let find = |target: &str| {
        assert_eq!(Some(target), launch::own_target());
        uploads.set(uploads.get() + 1);
        Some(binary.clone())
    };

    let mut launched = launch::launch(&transport, find, |_| {}).unwrap();
    assert_eq!(uploads.get(), 1);
    assert!(home_path.join(".scry/bin").join(launch::binary_name()).is_file());
    assert!(matches!(hello(&mut launched), ServerMessage::Welcome(_)));

    let repo = home_path.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    assert!(Command::new("git").args(["init", "--quiet"]).current_dir(&repo).status().unwrap().success());
    let opened: Opened = serde_json::from_value(call(&mut launched, 1, Request::Open { path: repo.clone() }).unwrap()).unwrap();
    assert_eq!(opened.root, repo);
    let () = serde_json::from_value(call(&mut launched, 2, Request::BufferUpdate { path: repo.join("a"), text: "kept".into() }).unwrap()).unwrap();
    let _ = launched.child.kill();
    let _ = launched.child.wait();

    // The daemon outlived that connection; the next launch finds the server and the buffer.
    let mut launched = launch::launch(&transport, find, |_| {}).unwrap();
    assert_eq!(uploads.get(), 1, "already installed");
    match hello(&mut launched) {
        ServerMessage::Welcome(welcome) => assert_eq!(welcome.buffers[0].text, "kept"),
        other => panic!("{other:?}"),
    }
    let _ = call(&mut launched, 1, Request::Shutdown);
}
