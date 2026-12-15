//! Scry's client-server protocol (client-server.md 4): the messages a client (the window) and a
//! server (the work) exchange, and the framing that carries them over any byte stream.
//!
//! Every path is a path on the server's machine.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::path::PathBuf;

use scry_core::lsp::ServerSpec;
use scry_core::session::AgentThreadState;
use scry_core::transcript::{self, ThreadStatus, Transcript};
use scry_core::search::Query;
use scry_core::{Change, CommitOptions, LspServerConfig, WatchEvent};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// Bumped whenever a message changes shape; client and server must agree (4.2).
pub const PROTOCOL_VERSION: u32 = 9;

/// The build's version, sent in the handshake and shown when versions don't match.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// What `scry-server --stdio` writes before the protocol starts (client-server.md 6.2): the client
/// skips anything before it, such as a login shell's banner.
pub const STDIO_GREETING: &[u8] = b"SCRY-STDIO 1\n";

// MARK: Framing (4.1)

/// Frames larger than this are refused: a corrupt length shouldn't allocate gigabytes.
pub const MAX_FRAME: usize = 64 * 1024 * 1024;

/// The most a Finder drop may upload at once (base64 makes it a third larger on the wire, which
/// must stay under `MAX_FRAME`; client-server.md 6A.4).
pub const MAX_UPLOAD: usize = 32 * 1024 * 1024;

const KIND_MESSAGE: u8 = 0;
const KIND_TERMINAL: u8 = 1;
const KIND_LSP: u8 = 2;

/// One unit on the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    /// A JSON `ClientMessage` or `ServerMessage`.
    Message(Vec<u8>),
    /// Terminal input (to the server) or output (to the client).
    Terminal { id: u64, data: Vec<u8> },
    /// Language-server JSON-RPC bytes, either way.
    Lsp { id: u64, data: Vec<u8> },
}

impl Frame {
    pub fn message(message: &impl Serialize) -> Frame {
        Frame::Message(serde_json::to_vec(message).expect("protocol messages always serialize"))
    }

    /// Writes the frame (unbuffered writers get it in one `write_all`).
    pub fn write_to(&self, writer: &mut impl Write) -> io::Result<()> {
        let (kind, id, body) = match self {
            Frame::Message(body) => (KIND_MESSAGE, None, body),
            Frame::Terminal { id, data } => (KIND_TERMINAL, Some(*id), data),
            Frame::Lsp { id, data } => (KIND_LSP, Some(*id), data),
        };
        let len = 1 + id.map_or(0, |_| 8) + body.len();
        if len > MAX_FRAME {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("frame too large ({len} bytes)")));
        }
        let mut bytes = Vec::with_capacity(4 + len);
        bytes.extend_from_slice(&(len as u32).to_be_bytes());
        bytes.push(kind);
        if let Some(id) = id {
            bytes.extend_from_slice(&id.to_be_bytes());
        }
        bytes.extend_from_slice(body);
        writer.write_all(&bytes)?;
        writer.flush()
    }

    /// Reads the next frame; `None` when the stream ends cleanly between frames.
    pub fn read_from(reader: &mut impl Read) -> io::Result<Option<Frame>> {
        let mut len = [0u8; 4];
        match reader.read_exact(&mut len) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(e) => return Err(e),
        }
        let len = u32::from_be_bytes(len) as usize;
        if len == 0 || len > MAX_FRAME {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("bad frame length {len}")));
        }
        let mut body = vec![0u8; len];
        reader.read_exact(&mut body)?;
        let kind = body[0];
        let channel = |body: &[u8]| -> io::Result<(u64, Vec<u8>)> {
            let id = body.get(1..9).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "frame without a channel id"))?;
            Ok((u64::from_be_bytes(id.try_into().unwrap()), body[9..].to_vec()))
        };
        match kind {
            KIND_MESSAGE => {
                body.remove(0);
                Ok(Some(Frame::Message(body)))
            }
            KIND_TERMINAL => channel(&body).map(|(id, data)| Some(Frame::Terminal { id, data })),
            KIND_LSP => channel(&body).map(|(id, data)| Some(Frame::Lsp { id, data })),
            other => Err(io::Error::new(io::ErrorKind::InvalidData, format!("unknown frame kind {other}"))),
        }
    }
}

/// Decodes a message frame's JSON.
pub fn decode<T: DeserializeOwned>(body: &[u8]) -> io::Result<T> {
    serde_json::from_slice(body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

// MARK: Messages (4.2)

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "message", rename_all = "snake_case")]
pub enum ClientMessage {
    /// The first message on a connection.
    Hello { protocol_version: u32, client_version: String },
    Request { id: u64, request: Request },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "message", rename_all = "snake_case")]
pub enum ServerMessage {
    Welcome(Welcome),
    /// The handshake failed (versions differ); the server closes the connection.
    Refused { reason: String },
    /// A request's one answer: its JSON result, or an error message.
    Response { id: u64, result: Result<serde_json::Value, String> },
    Event(Event),
}

/// What a client needs to pick up where the last one left off.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Welcome {
    pub server_version: String,
    /// Which build of the executable the server runs (see `scry_server::build_id`). Builds of
    /// one version share `server_version`; servers older than this field don't send it.
    #[serde(default)]
    pub server_build: Option<String>,
    /// The layout snapshot (4.3), if a client ever set one.
    pub layout: Option<String>,
    pub buffers: Vec<Buffer>,
    pub terminals: Vec<TerminalInfo>,
    /// Agent threads (4.9).
    #[serde(default)]
    pub threads: Vec<ThreadInfo>,
}

/// An agent thread, as listed (4.9).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThreadInfo {
    pub id: u64,
    /// The project it belongs to.
    pub root: PathBuf,
    /// Its agent, by name.
    pub agent: String,
    pub title: String,
    pub status: ThreadStatus,
}

/// `thread_attach`'s answer: all of a thread; its events follow (4.9).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThreadSnapshot {
    pub info: ThreadInfo,
    /// The folder its session works in.
    pub cwd: PathBuf,
    /// Whether the agent can load its session again (Continue, scry.md 14.1).
    pub load_session: bool,
    pub transcript: Transcript,
}

/// An unsaved buffer (4.6).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Buffer {
    pub path: PathBuf,
    pub text: String,
}

/// A running terminal (4.7).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalInfo {
    pub id: u64,
    pub root: PathBuf,
    /// The agent thread whose command it runs (4.9): shown in that thread, not as a tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<u64>,
}

/// A file or folder dropped from Finder, read on the client (4.5): its entries as paths inside it
/// (`""` is the item itself), with bytes for files and `None` for folders.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UploadItem {
    pub name: String,
    /// File bytes travel as base64 strings, not JSON arrays of numbers.
    #[serde(with = "base64_entries")]
    pub entries: Vec<(String, Option<Vec<u8>>)>,
}

/// Base64 (standard alphabet, padded) for upload bytes.
pub mod base64 {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    pub fn encode(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
        for chunk in bytes.chunks(3) {
            let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
            let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
            for i in 0..4 {
                if i <= chunk.len() {
                    out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    pub fn decode(text: &str) -> Result<Vec<u8>, String> {
        let text = text.trim_end_matches('=');
        let mut out = Vec::with_capacity(text.len() * 3 / 4);
        let (mut acc, mut bits) = (0u32, 0);
        for c in text.bytes() {
            let value = ALPHABET.iter().position(|&a| a == c).ok_or_else(|| format!("bad base64 character {:?}", c as char))?;
            acc = acc << 6 | value as u32;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((acc >> bits) as u8);
            }
        }
        Ok(out)
    }
}

mod base64_entries {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(entries: &[(String, Option<Vec<u8>>)], serializer: S) -> Result<S::Ok, S::Error> {
        let encoded: Vec<(&str, Option<String>)> = entries.iter().map(|(path, data)| (path.as_str(), data.as_deref().map(super::base64::encode))).collect();
        encoded.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<(String, Option<Vec<u8>>)>, D::Error> {
        let encoded = Vec::<(String, Option<String>)>::deserialize(deserializer)?;
        encoded
            .into_iter()
            .map(|(path, data)| Ok((path, data.map(|d| super::base64::decode(&d)).transpose().map_err(serde::de::Error::custom)?)))
            .collect()
    }
}

/// `list_folders`'s answer (6.6): a folder on the server and its subfolders.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Folder {
    pub path: PathBuf,
    pub parent: Option<PathBuf>,
    pub entries: Vec<FolderEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FolderEntry {
    pub name: String,
    /// It has a `.git`: it opens as a project.
    pub is_repo: bool,
}

/// `open`'s answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Opened {
    pub root: PathBuf,
    pub name: String,
    /// The repository containing the folder, if any (a project can be any folder, scry.md 3.1).
    #[serde(default)]
    pub git_root: Option<PathBuf>,
}

/// Events the server pushes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// From the watcher started by `Request::Watch` with this id.
    Watch { id: u64, event: WatchEvent },
    /// A terminal's foreground process or its working directory changed (its tab title, and
    /// where the Explorer goes: scry.md 12.2, 12.6).
    TerminalProcess {
        id: u64,
        name: Option<String>,
        #[serde(default)]
        cwd: Option<PathBuf>,
    },
    /// A terminal's shell exited; the server has forgotten it.
    TerminalExited { id: u64 },
    /// A language server's process ended.
    LspExited { id: u64 },
    /// A change to an attached thread's transcript (4.9).
    ThreadChanged { id: u64, change: Box<transcript::Change> },
    ThreadStatus { id: u64, status: ThreadStatus, load_session: bool },
    /// A thread was made (to every client).
    ThreadOpened { thread: ThreadInfo },
    ThreadClosed { id: u64 },
    /// An agent wrote a file; its unsaved buffer is gone (to every client).
    FileWritten { path: PathBuf },
}

/// A request and, in its doc, what its `Ok` JSON decodes to (`()` when not said).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    // Workspace (4.3)
    /// → `Opened`: any existing folder
    Open { path: PathBuf },
    /// → `Option<PathBuf>`: the top of the repository containing `path`
    Discover { path: PathBuf },
    /// → `Folder`: subfolders only, sorted, no dot-folders; `""` and `~…` are the home folder
    /// (the remote folder picker, 6.6)
    ListFolders { path: PathBuf },
    LayoutSet { toml: String },
    Shutdown,
    /// The heartbeat (6A.2): answered at once.
    Ping,

    // Repo (4.4); `root` is an opened project's root.
    /// → `Head`
    Head { root: PathBuf },
    /// → `Status`
    Status { root: PathBuf },
    /// → `Contents`
    Contents { root: PathBuf, change: Change },
    /// → `Contents`
    CommitContents { root: PathBuf, commit: String, change: Change },
    /// → `Option<String>`
    IndexText { root: PathBuf, path: String },
    /// → `Vec<FileEntry>`
    Files { root: PathBuf },
    /// → `Vec<FileEntry>`
    ListDir { root: PathBuf, path: String, ignored: bool },
    /// → `Vec<String>`: files under a folder outside git, for Quick Open (scry.md 9.4)
    Walk { root: PathBuf, cap: usize },
    /// → `SearchResult`: the query across the root's files (scry.md 6.8); `files` limits it to
    /// those (relative paths), else they're listed as Quick Open lists them
    Search { root: PathBuf, files: Option<Vec<String>>, query: Query, include: String, exclude: String, cap: usize },
    /// → `usize`: replaces the matches at `ranges` in a file (an absolute path) that still match
    ReplaceInFile { path: PathBuf, query: Query, ranges: Vec<std::ops::Range<usize>>, replacement: String },
    /// → `Vec<Commit>`
    Log { root: PathBuf },
    /// → `Vec<Change>`
    CommitFiles { root: PathBuf, id: String },
    Stage { root: PathBuf, changes: Vec<Change> },
    Unstage { root: PathBuf, changes: Vec<Change> },
    Discard { root: PathBuf, changes: Vec<Change> },
    /// → `String` (the short id)
    Commit { root: PathBuf, message: String, options: CommitOptions },
    /// → `String` (where it pushed)
    Push { root: PathBuf },
    /// → `String`
    GenerateCommitMessage { root: PathBuf, setting: Option<String> },

    // Files (4.5)
    /// → `Result<String, ReadError>`
    ReadText { path: PathBuf },
    WriteAtomic { path: PathBuf, text: String },
    /// → `bool`
    Exists { path: PathBuf },
    /// → `Option<Result<String, ReadError>>`: `None` when the file doesn't exist (the editor's
    /// disk check, one round trip)
    ReadDisk { path: PathBuf },
    /// → `bool`
    IsFile { path: PathBuf },
    /// → `Option<(PathBuf, u64)>`: the newest file in `dir` (`~` allowed) with extension `ext`
    /// changed at or after `since_ms`, and when (an agent's plan file, scry.md 12.7; protocol 8)
    NewestFile { dir: PathBuf, ext: String, since_ms: u64 },
    /// → `String`
    Create { root: PathBuf, parent: String, name: String, folder: bool },
    /// → `String`
    Rename { root: PathBuf, path: String, name: String },
    /// → `String`
    MovePath { root: PathBuf, from: String, into: String },
    /// → `(String, bool)`
    CopyPath { root: PathBuf, from: String, into: String },
    /// → `Vec<Result<(String, bool), String>>`
    CopyExternal { root: PathBuf, sources: Vec<PathBuf>, into: String },
    Trash { root: PathBuf, path: String },
    /// → `Vec<Result<(String, bool), String>>`, one per item: its relative path and whether it's
    /// a folder
    Upload { root: PathBuf, into: String, items: Vec<UploadItem> },

    // Watching
    /// → `u64`, the id its `Event::Watch`es carry
    Watch { root: PathBuf },
    Unwatch { id: u64 },

    // Buffers (4.6)
    BufferUpdate { path: PathBuf, text: String },
    BufferClean { path: PathBuf },

    // Terminals (4.7)
    /// → `u64`
    /// `root` is the project (for adoption); `cwd` is where the shell starts (`root` when absent)
    TerminalSpawn {
        root: PathBuf,
        #[serde(default)]
        cwd: Option<PathBuf>,
        size: (u16, u16),
        agent: Option<String>,
    },
    /// → `Option<(u16, u16)>`: the grid (columns, rows) the snapshot is laid out for; the
    /// screen and scrollback as VT sequences come first, then live output follows
    TerminalAttach { id: u64 },
    TerminalResize { id: u64, size: (u16, u16) },
    TerminalKill { id: u64 },

    // Language servers (4.8)
    /// → `Resolution`
    ResolveLanguageServer { language: String, config: HashMap<String, LspServerConfig> },
    /// → `u64`, the channel id of its Lsp frames
    LspStart { root: PathBuf, spec: ServerSpec },
    LspStop { id: u64 },

    // Agents (4.9)
    /// → `Vec<AgentSpec>`
    ResolveAgents { config: Vec<scry_core::AgentConfig> },

    // Agent threads on the server (4.9)
    /// → `u64`: a thread with the agent of that name (among those `ResolveAgents` found), started
    ThreadNew { root: PathBuf, cwd: PathBuf, agent: String },
    /// → `ThreadSnapshot`; its events follow
    ThreadAttach { id: u64 },
    ThreadPrompt { id: u64, text: String, files: Vec<PathBuf>, after_turn: bool },
    /// Continue: starts a saved or ended thread's agent again
    ThreadStart { id: u64 },
    ThreadCancel { id: u64 },
    ThreadSetMode { id: u64, mode: String },
    ThreadAnswer { id: u64, request: u64, option: usize },
    /// Ends its agent; the thread is kept, saved
    ThreadStop { id: u64 },
    /// Ends its agent and forgets the thread
    ThreadClose { id: u64 },
    /// → `Vec<u64>`: threads kept by a client from before Phase 6
    ThreadImport { root: PathBuf, threads: Vec<AgentThreadState> },
}

impl Request {
    /// Requests that run git or touch the disk: the server answers them on their own thread.
    pub fn is_slow(&self) -> bool {
        !matches!(
            self,
            Request::Open { .. }
                | Request::Ping
                | Request::LayoutSet { .. }
                | Request::Shutdown
                | Request::Watch { .. }
                | Request::Unwatch { .. }
                | Request::BufferUpdate { .. }
                | Request::BufferClean { .. }
                | Request::TerminalSpawn { .. }
                | Request::TerminalAttach { .. }
                | Request::TerminalResize { .. }
                | Request::TerminalKill { .. }
                | Request::LspStart { .. }
                | Request::LspStop { .. }
                | Request::ThreadNew { .. }
                | Request::ThreadAttach { .. }
                | Request::ThreadPrompt { .. }
                | Request::ThreadStart { .. }
                | Request::ThreadCancel { .. }
                | Request::ThreadSetMode { .. }
                | Request::ThreadAnswer { .. }
                | Request::ThreadStop { .. }
                | Request::ThreadClose { .. }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scry_core::{FileStatus, Group};

    fn round_trip(frame: Frame) {
        let mut bytes = Vec::new();
        frame.write_to(&mut bytes).unwrap();
        let mut reader = &bytes[..];
        assert_eq!(Frame::read_from(&mut reader).unwrap(), Some(frame));
        assert_eq!(Frame::read_from(&mut reader).unwrap(), None, "clean end after the frame");
    }

    #[test]
    fn frames_round_trip() {
        round_trip(Frame::Message(b"{}".to_vec()));
        round_trip(Frame::Terminal { id: 7, data: b"\x1b[31mred\r\n".to_vec() });
        round_trip(Frame::Terminal { id: u64::MAX, data: Vec::new() });
        round_trip(Frame::Lsp { id: 3, data: b"Content-Length: 2\r\n\r\n{}".to_vec() });
    }

    #[test]
    fn frames_follow_one_another_and_a_cut_frame_is_an_error() {
        let mut bytes = Vec::new();
        Frame::Terminal { id: 1, data: b"a".to_vec() }.write_to(&mut bytes).unwrap();
        Frame::Message(b"[]".to_vec()).write_to(&mut bytes).unwrap();
        let mut reader = &bytes[..];
        assert!(matches!(Frame::read_from(&mut reader).unwrap(), Some(Frame::Terminal { id: 1, .. })));
        assert!(matches!(Frame::read_from(&mut reader).unwrap(), Some(Frame::Message(_))));

        let cut = &bytes[..bytes.len() - 1];
        let mut reader = &cut[5 + 8 + 1..];
        assert!(Frame::read_from(&mut reader).is_err());
    }

    #[test]
    fn bad_lengths_and_kinds_are_refused() {
        let mut reader: &[u8] = &[0, 0, 0, 0];
        assert!(Frame::read_from(&mut reader).is_err());
        let mut reader: &[u8] = &[0xff, 0xff, 0xff, 0xff];
        assert!(Frame::read_from(&mut reader).is_err());
        let mut reader: &[u8] = &[0, 0, 0, 1, 9];
        assert!(Frame::read_from(&mut reader).is_err());
        let mut reader: &[u8] = &[0, 0, 0, 3, KIND_TERMINAL, 0, 0];
        assert!(Frame::read_from(&mut reader).is_err(), "a channel frame needs its id");
    }

    fn message_round_trip<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(message: T) {
        let Frame::Message(body) = Frame::message(&message) else { unreachable!() };
        assert_eq!(decode::<T>(&body).unwrap(), message);
    }

    #[test]
    fn every_message_round_trips() {
        let root = PathBuf::from("/work/scry");
        let change = Change { path: "src/main.rs".into(), orig_path: Some("src/old.rs".into()), status: FileStatus::Renamed, group: Group::Staged };
        let spec = ServerSpec { name: "rust-analyzer".into(), command: "/usr/bin/rust-analyzer".into(), args: vec!["--x".into()] };
        let requests = vec![
            Request::Open { path: root.clone() },
            Request::ListFolders { path: "~/src".into() },
            Request::LayoutSet { toml: "active = 0\n".into() },
            Request::Shutdown,
            Request::Ping,
            Request::Head { root: root.clone() },
            Request::Status { root: root.clone() },
            Request::Contents { root: root.clone(), change: change.clone() },
            Request::CommitContents { root: root.clone(), commit: "abc".into(), change: change.clone() },
            Request::IndexText { root: root.clone(), path: "a".into() },
            Request::Files { root: root.clone() },
            Request::ListDir { root: root.clone(), path: "src".into(), ignored: true },
            Request::Log { root: root.clone() },
            Request::CommitFiles { root: root.clone(), id: "abc".into() },
            Request::Stage { root: root.clone(), changes: vec![change.clone()] },
            Request::Unstage { root: root.clone(), changes: vec![change.clone()] },
            Request::Discard { root: root.clone(), changes: vec![change.clone()] },
            Request::Commit { root: root.clone(), message: "Fix\n\nBody".into(), options: CommitOptions { amend: true, stage_all: false } },
            Request::Push { root: root.clone() },
            Request::GenerateCommitMessage { root: root.clone(), setting: Some("claude -p".into()) },
            Request::ReadText { path: root.join("a") },
            Request::WriteAtomic { path: root.join("a"), text: "é\n".into() },
            Request::Exists { path: root.join("a") },
            Request::ReadDisk { path: root.join("a") },
            Request::Upload { root: root.clone(), into: "src".into(), items: vec![UploadItem { name: "d".into(), entries: vec![("".into(), None), ("x".into(), Some(vec![0, 255]))] }] },
            Request::IsFile { path: "a".into() },
            Request::Create { root: root.clone(), parent: "".into(), name: "b".into(), folder: true },
            Request::Rename { root: root.clone(), path: "a".into(), name: "c".into() },
            Request::MovePath { root: root.clone(), from: "a".into(), into: "src".into() },
            Request::CopyPath { root: root.clone(), from: "a".into(), into: "src".into() },
            Request::CopyExternal { root: root.clone(), sources: vec!["/tmp/x".into()], into: "".into() },
            Request::Trash { root: root.clone(), path: "a".into() },
            Request::Watch { root: root.clone() },
            Request::Unwatch { id: 4 },
            Request::BufferUpdate { path: root.join("a"), text: "unsaved".into() },
            Request::BufferClean { path: root.join("a") },
            Request::TerminalSpawn { root: root.clone(), cwd: Some(root.join("src")), size: (80, 24), agent: Some("claude".into()) },
            Request::Discover { path: root.clone() },
            Request::Walk { root: root.clone(), cap: 20_000 },
            Request::Search { root: root.clone(), files: None, query: Query { text: "x".into(), regex: true, ..Default::default() }, include: "*.rs".into(), exclude: String::new(), cap: 100 },
            Request::ReplaceInFile { path: root.join("a"), query: Query::default(), ranges: vec![0..1], replacement: "y".into() },
            Request::TerminalAttach { id: 1 },
            Request::TerminalResize { id: 1, size: (100, 30) },
            Request::TerminalKill { id: 1 },
            Request::ResolveLanguageServer { language: "rust".into(), config: HashMap::from([("rust".into(), LspServerConfig::default())]) },
            Request::LspStart { root: root.clone(), spec },
            Request::LspStop { id: 2 },
            Request::ResolveAgents { config: Vec::new() },
            Request::ThreadNew { root: root.clone(), cwd: root.join("src"), agent: "Claude".into() },
            Request::ThreadAttach { id: 5 },
            Request::ThreadPrompt { id: 5, text: "fix @a".into(), files: vec![root.join("a")], after_turn: true },
            Request::ThreadStart { id: 5 },
            Request::ThreadCancel { id: 5 },
            Request::ThreadSetMode { id: 5, mode: "plan".into() },
            Request::ThreadAnswer { id: 5, request: 2, option: 0 },
            Request::ThreadStop { id: 5 },
            Request::ThreadClose { id: 5 },
            Request::ThreadImport { root: root.clone(), threads: vec![AgentThreadState { agent: "Claude".into(), title: "t".into(), ..Default::default() }] },
        ];
        for (id, request) in requests.into_iter().enumerate() {
            message_round_trip(ClientMessage::Request { id: id as u64, request });
        }
        message_round_trip(ClientMessage::Hello { protocol_version: PROTOCOL_VERSION, client_version: VERSION.into() });
        message_round_trip(ServerMessage::Welcome(Welcome {
            server_version: VERSION.into(),
            server_build: Some("1a2b-3c4d".into()),
            layout: Some("active = 1\n".into()),
            buffers: vec![Buffer { path: root.join("a"), text: "x".into() }],
            terminals: vec![TerminalInfo { id: 9, root: root.clone(), thread: None }, TerminalInfo { id: 10, root: root.clone(), thread: Some(3) }],
            threads: vec![ThreadInfo { id: 5, root: root.clone(), agent: "Claude".into(), title: "t".into(), status: ThreadStatus::Ended("gone".into()) }],
        }));
        let snapshot = ThreadSnapshot {
            info: ThreadInfo { id: 5, root: root.clone(), agent: "Claude".into(), title: "t".into(), status: ThreadStatus::Idle },
            cwd: root.clone(),
            load_session: true,
            transcript: Transcript { title: "t".into(), ..Default::default() },
        };
        assert_eq!(serde_json::from_value::<ThreadSnapshot>(serde_json::to_value(&snapshot).unwrap()).unwrap(), snapshot);
        message_round_trip(ServerMessage::Refused { reason: "versions differ".into() });
        let folder = Folder { path: root.clone(), parent: Some("/work".into()), entries: vec![FolderEntry { name: "scry".into(), is_repo: true }] };
        assert_eq!(serde_json::from_value::<Folder>(serde_json::to_value(&folder).unwrap()).unwrap(), folder);
        message_round_trip(ServerMessage::Response { id: 1, result: Ok(serde_json::json!({"a": [1, 2]})) });
        message_round_trip(ServerMessage::Response { id: 2, result: Err("no such file".into()) });
        for event in [
            Event::Watch { id: 1, event: WatchEvent::Changed(vec!["a".into()]) },
            Event::Watch { id: 1, event: WatchEvent::Error("x".into()) },
            Event::TerminalProcess { id: 2, name: Some("claude".into()), cwd: Some("/tmp".into()) },
            Event::TerminalProcess { id: 2, name: None, cwd: None },
            Event::TerminalExited { id: 2 },
            Event::LspExited { id: 3 },
            Event::ThreadChanged { id: 5, change: Box::new(transcript::Change::Prompt { text: "hi".into(), at: None }) },
            Event::ThreadStatus { id: 5, status: ThreadStatus::Working, load_session: false },
            Event::ThreadOpened { thread: ThreadInfo { id: 5, root: root.clone(), agent: "Claude".into(), title: "t".into(), status: ThreadStatus::Saved } },
            Event::ThreadClosed { id: 5 },
            Event::FileWritten { path: root.join("a") },
        ] {
            message_round_trip(ServerMessage::Event(event));
        }
    }

    #[test]
    fn base64_round_trips_and_is_what_uploads_send() {
        for len in 0..300 {
            let bytes: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
            assert_eq!(base64::decode(&base64::encode(&bytes)).unwrap(), bytes);
        }
        assert_eq!(base64::encode(b"Man"), "TWFu");
        assert_eq!(base64::encode(b"Ma"), "TWE=");
        assert_eq!(base64::encode(b"M"), "TQ==");
        assert!(base64::decode("T!==").is_err());
        let item = UploadItem { name: "x".into(), entries: vec![("".into(), Some(b"Man".to_vec()))] };
        assert!(serde_json::to_string(&item).unwrap().contains("\"TWFu\""));
    }

    #[test]
    fn core_results_round_trip_as_json() {
        use scry_core::content::{Contents, Side};
        use scry_core::file_ops::ReadError;
        let contents = Contents { old: Side::Missing, new: Side::Text("hi".into()) };
        let value = serde_json::to_value(&contents).unwrap();
        assert_eq!(serde_json::from_value::<Contents>(value).unwrap(), contents);
        let read: Result<String, ReadError> = Err(ReadError::TooLarge(5));
        let value = serde_json::to_value(&read).unwrap();
        assert_eq!(serde_json::from_value::<Result<String, ReadError>>(value).unwrap(), read);
    }
}
