//! The test client shared by the server's tests: a connection over an in-memory socket pair.
#![allow(dead_code)]

use std::io::BufReader;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use scry_proto::{ClientMessage, Event, Frame, PROTOCOL_VERSION, Request, ServerMessage, VERSION, Welcome};
use scry_server::Server;
use serde::de::DeserializeOwned;

pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new() -> TempDir {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("scry-server-test-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir.canonicalize().unwrap())
    }

    pub fn repo() -> TempDir {
        let dir = TempDir::new();
        git(&dir.0, &["init", "--quiet", "--initial-branch=main"]);
        git(&dir.0, &["config", "user.email", "test@example.com"]);
        git(&dir.0, &["config", "user.name", "Test"]);
        git(&dir.0, &["config", "commit.gpgsign", "false"]);
        std::fs::write(dir.0.join("a.txt"), "one\n").unwrap();
        git(&dir.0, &["add", "."]);
        git(&dir.0, &["commit", "--quiet", "-m", "first"]);
        dir
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn git(dir: &Path, args: &[&str]) {
    assert!(Command::new("git").args(args).current_dir(dir).status().unwrap().success());
}

/// A connected test client.
pub struct Client {
    pub reader: BufReader<UnixStream>,
    pub writer: UnixStream,
    pub next_id: u64,
    /// Frames that arrived while waiting for something else.
    pub backlog: Vec<Frame>,
    pub welcome: Welcome,
}

impl Client {
    pub fn connect(server: &Server) -> Client {
        Self::try_connect(server, PROTOCOL_VERSION).unwrap()
    }

    pub fn try_connect(server: &Server, protocol_version: u32) -> Result<Client, String> {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let server = server.clone();
        std::thread::spawn(move || {
            let reader = theirs.try_clone().unwrap();
            server.serve(reader, theirs);
        });
        let mut writer = ours.try_clone().unwrap();
        ours.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let mut reader = BufReader::new(ours);
        Frame::message(&ClientMessage::Hello { protocol_version, client_version: VERSION.into() }).write_to(&mut writer).unwrap();
        let Some(Frame::Message(body)) = Frame::read_from(&mut reader).unwrap() else { panic!("no handshake reply") };
        match scry_proto::decode::<ServerMessage>(&body).unwrap() {
            ServerMessage::Welcome(welcome) => Ok(Client { reader, writer, next_id: 1, backlog: Vec::new(), welcome }),
            ServerMessage::Refused { reason } => Err(reason),
            other => panic!("unexpected {other:?}"),
        }
    }

    pub fn send(&mut self, request: Request) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        Frame::message(&ClientMessage::Request { id, request }).write_to(&mut self.writer).unwrap();
        id
    }

    pub fn read(&mut self) -> Frame {
        Frame::read_from(&mut self.reader).unwrap().expect("the server closed the connection")
    }

    /// Sends a request and waits for its response, keeping other frames for later.
    pub fn call<T: DeserializeOwned>(&mut self, request: Request) -> Result<T, String> {
        let id = self.send(request);
        loop {
            let frame = self.read();
            if let Frame::Message(body) = &frame
                && let ServerMessage::Response { id: got, result } = scry_proto::decode(body).unwrap()
                && got == id
            {
                return result.map(|value| serde_json::from_value(value).unwrap());
            }
            self.backlog.push(frame);
        }
    }

    /// The next event matching `want`, from the backlog first.
    pub fn event(&mut self, want: impl Fn(&Event) -> bool) -> Event {
        let is_match = |frame: &Frame| match frame {
            Frame::Message(body) => match scry_proto::decode::<ServerMessage>(body).unwrap() {
                ServerMessage::Event(event) if want(&event) => Some(event),
                _ => None,
            },
            _ => None,
        };
        if let Some(i) = self.backlog.iter().position(|f| is_match(f).is_some()) {
            return is_match(&self.backlog.remove(i)).unwrap();
        }
        loop {
            let frame = self.read();
            if let Some(event) = is_match(&frame) {
                return event;
            }
            self.backlog.push(frame);
        }
    }

    /// Terminal output for `id` until it contains `needle`.
    pub fn terminal_output_until(&mut self, id: u64, needle: &str) -> String {
        let mut seen = Vec::new();
        for frame in std::mem::take(&mut self.backlog) {
            match frame {
                Frame::Terminal { id: got, data } if got == id => seen.extend(data),
                other => self.backlog.push(other),
            }
        }
        let deadline = Instant::now() + Duration::from_secs(20);
        while !String::from_utf8_lossy(&seen).contains(needle) {
            assert!(Instant::now() < deadline, "no {needle:?} in {:?}", String::from_utf8_lossy(&seen));
            match self.read() {
                Frame::Terminal { id: got, data } if got == id => seen.extend(data),
                other => self.backlog.push(other),
            }
        }
        String::from_utf8_lossy(&seen).into_owned()
    }
}
