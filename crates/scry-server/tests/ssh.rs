//! The launcher over real `ssh` (client-server.md 9, manual remote). Opt-in: set
//! `SCRY_TEST_SSH` to a destination (`ssh://root@127.0.0.1:2222`), `SCRY_TEST_SSH_OPTIONS` to extra
//! `ssh` arguments (space-separated: a key, known-hosts handling), `SCRY_TEST_SERVER` to the
//! `scry-server` built for that host, and `SCRY_TEST_REPO` to a git repository on it.

use std::path::PathBuf;

use scry_core::Status;
use scry_proto::{ClientMessage, Event, Frame, Opened, PROTOCOL_VERSION, Request, ServerMessage, VERSION};
use scry_server::launch::{self, Launched, Transport};

fn send(launched: &mut Launched, id: u64, request: Request) {
    Frame::message(&ClientMessage::Request { id, request }).write_to(&mut launched.writer).unwrap();
}

/// Frames until the response to `id`; terminal output and events seen on the way are returned.
fn call(launched: &mut Launched, id: u64, request: Request) -> (Result<serde_json::Value, String>, Vec<u8>, Vec<Event>) {
    send(launched, id, request);
    let (mut output, mut events) = (Vec::new(), Vec::new());
    loop {
        match Frame::read_from(&mut launched.reader).unwrap().expect("connection closed") {
            Frame::Message(body) => match scry_proto::decode::<ServerMessage>(&body).unwrap() {
                ServerMessage::Response { id: got, result } if got == id => return (result, output, events),
                ServerMessage::Event(event) => events.push(event),
                _ => {}
            },
            Frame::Terminal { data, .. } => output.extend(data),
            Frame::Lsp { .. } => {}
        }
    }
}

fn welcome(launched: &mut Launched) -> scry_proto::Welcome {
    Frame::message(&ClientMessage::Hello { protocol_version: PROTOCOL_VERSION, client_version: VERSION.into() }).write_to(&mut launched.writer).unwrap();
    let Some(Frame::Message(body)) = Frame::read_from(&mut launched.reader).unwrap() else { panic!("no welcome") };
    match scry_proto::decode(&body).unwrap() {
        ServerMessage::Welcome(welcome) => welcome,
        other => panic!("{other:?}"),
    }
}

#[test]
#[ignore = "needs an SSH host: see the module docs"]
fn works_over_real_ssh_and_survives_a_disconnect() {
    let env = |key: &str| std::env::var(key).unwrap_or_else(|_| panic!("set {key}"));
    let transport = Transport::Ssh {
        destination: env("SCRY_TEST_SSH"),
        options: std::env::var("SCRY_TEST_SSH_OPTIONS").unwrap_or_default().split_whitespace().map(str::to_string).collect(),
    };
    let server = PathBuf::from(env("SCRY_TEST_SERVER"));
    let repo = PathBuf::from(env("SCRY_TEST_REPO"));
    let steps = std::cell::RefCell::new(Vec::new());
    let mut launched = launch::launch(&transport, |_| Some(server.clone()), |step| steps.borrow_mut().push(step.to_string())).unwrap();
    eprintln!("{:?}", steps.borrow());
    let first = welcome(&mut launched);

    let (opened, ..) = call(&mut launched, 1, Request::Open { path: repo.clone() });
    let root = serde_json::from_value::<Opened>(opened.unwrap()).unwrap().root;
    let (status, ..) = call(&mut launched, 2, Request::Status { root: root.clone() });
    let status: Status = serde_json::from_value(status.unwrap()).unwrap();
    eprintln!("branch {:?}, {} changes", status.branch, status.changes.len());
    let (written, ..) = call(&mut launched, 3, Request::WriteAtomic { path: root.join("a.txt"), text: "over ssh\n".into() });
    written.unwrap();
    let (status, ..) = call(&mut launched, 4, Request::Status { root: root.clone() });
    let status: Status = serde_json::from_value(status.unwrap()).unwrap();
    assert!(status.changes.iter().any(|c| c.path == "a.txt"), "{status:?}");
    call(&mut launched, 5, Request::BufferUpdate { path: root.join("a.txt"), text: "unsaved over ssh".into() }).0.unwrap();

    let (id, ..) = call(&mut launched, 6, Request::TerminalSpawn { root: root.clone(), cwd: None, size: (80, 24), agent: Some("echo remote_$((40+2)); sleep 600".into()) });
    let id: u64 = serde_json::from_value(id.unwrap()).unwrap();
    let mut seen = Vec::new();
    let mut n = 7;
    while !String::from_utf8_lossy(&seen).contains("remote_42") {
        assert!(n < 200, "no terminal output: {}", String::from_utf8_lossy(&seen));
        let (_, output, _) = call(&mut launched, n, Request::TerminalAttach { id });
        seen.extend(output);
        n += 1;
        std::thread::sleep(std::time::Duration::from_millis(100));
    }

    // Detach: ssh ends; the host's daemon keeps the terminal and the buffer.
    let _ = launched.child.kill();
    let _ = launched.child.wait();
    let mut launched = launch::launch(&transport, |_| panic!("already installed"), |_| {}).unwrap();
    let second = welcome(&mut launched);
    assert!(second.terminals.iter().any(|t| t.id == id), "{:?}", second.terminals);
    assert!(second.buffers.iter().any(|b| b.text == "unsaved over ssh"));
    let (attached, snapshot, _) = call(&mut launched, 1, Request::TerminalAttach { id });
    attached.unwrap();
    assert!(String::from_utf8_lossy(&snapshot).contains("remote_42"));
    let _ = first;
    call(&mut launched, 2, Request::Shutdown).0.unwrap();
}
