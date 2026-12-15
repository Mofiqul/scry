//! Scry's server (client-server.md): owns everything that touches a project's disk or runs a
//! process — repositories, file IO, watchers, terminals, language servers, agent threads — plus
//! the unsaved buffers and the workspace layout, so they outlive the window. A client talks to it with
//! `scry-proto` frames over any byte stream.
//!
//! Plain threads, no async runtime: one reader and one writer per connection, a thread per slow
//! request, and one per terminal (`terminal.rs`).

mod acp;
pub mod launch;
pub mod tailscale;
mod terminal;
mod threads;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufReader, BufWriter, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

use scry_core::lsp::{Locator, servers};
use scry_core::{RepoWatcher, Repository, file_ops, graph};
use scry_proto::{Buffer, ClientMessage, Event, Frame, Opened, PROTOCOL_VERSION, Request, ServerMessage, TerminalInfo, VERSION, Welcome};
use serde::Serialize;
use serde_json::Value;

use crate::terminal::TerminalHandle;
use crate::threads::Threads;

/// A server with no clients, terminals, unsaved buffers or working agents for this long exits
/// (5.2).
pub const IDLE_EXIT: Duration = Duration::from_secs(10 * 60);

/// This process's build: the size and modification time of its executable when first asked.
/// Any rebuild changes it, so an app can tell a daemon started from an older build of its own
/// executable. Call it at startup, before the file on disk can be replaced.
pub fn build_id() -> &'static str {
    static BUILD: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    BUILD.get_or_init(installed_build_id)
}

/// The build of the executable on disk now: differs from [`build_id`] once it's been replaced
/// by a newer build (this process then runs the old one).
pub fn installed_build_id() -> String {
    let meta = app_executable().and_then(std::fs::metadata);
    let modified = meta.as_ref().ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    match (meta, modified) {
        (Ok(meta), Some(modified)) => format!("{VERSION}-{:x}-{:x}", meta.len(), modified.as_nanos()),
        _ => VERSION.to_string(),
    }
}

/// The app's main executable. The daemon runs from a copy in a helper bundle inside the app's
/// (`Scry.app/Contents/Helpers/Scry Server.app`, client-server.md 5.1); its build is the main
/// executable's, so an app and the daemon it started agree.
pub fn app_executable() -> std::io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let main = outermost_bundle(&exe).map(|app| app.join("Contents/MacOS").join(exe.file_name().unwrap_or_default()));
    Ok(main.filter(|main| *main != exe && main.is_file()).unwrap_or(exe))
}

/// The executable to run as the local daemon: the helper bundle's copy if there is one (else
/// macOS takes the daemon, an AppKit app for its menu bar item, for Scry itself), else this one.
pub fn daemon_executable() -> std::io::Result<PathBuf> {
    let exe = app_executable()?;
    let helper = outermost_bundle(&exe).map(|app| app.join(DAEMON_HELPER).join(exe.file_name().unwrap_or_default()));
    Ok(helper.filter(|helper| helper.is_file()).unwrap_or(exe))
}

/// Where the daemon's helper bundle keeps its executable, inside the app bundle.
const DAEMON_HELPER: &str = "Contents/Helpers/Scry Server.app/Contents/MacOS";

/// The outermost `.app` bundle `path` is in.
pub fn outermost_bundle(path: &Path) -> Option<PathBuf> {
    path.ancestors().filter(|p| p.extension().is_some_and(|e| e == "app")).last().map(Path::to_path_buf)
}

/// What a server is doing, for the menu bar (and what stopping it would end).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// Shells running (agents' commands aren't counted: they belong to their threads).
    pub terminals: usize,
    /// Agents in the middle of a turn.
    pub working: usize,
    /// Apps connected (windows of Scry on this machine or others).
    pub clients: usize,
}

/// The daemon's socket: `server.sock` next to `config.toml` (`server-dev.sock` in debug builds).
/// A config path too long for a socket falls back to a short name in the temp folder.
pub fn socket_path() -> Option<PathBuf> {
    scry_core::Config::instance_file("server", "sock").map(scry_core::ipc::short_enough)
}

/// Where the layout snapshot is kept between server runs (4.3).
pub fn layout_path() -> Option<PathBuf> {
    scry_core::Config::instance_file("layout", "toml")
}

/// Where agent threads are kept between server runs (4.9): `threads/` next to `config.toml`
/// (`threads-dev/` in debug builds).
pub fn threads_path() -> Option<PathBuf> {
    let name = if scry_core::Config::IS_DEV_BUILD { "threads-dev" } else { "threads" };
    scry_core::Config::path().map(|p| p.with_file_name(name))
}

/// Frames queued for one connection's writer thread. Sending fails once the connection is gone.
/// Counts the terminal output waiting to be written, for flow control (6A.4).
#[derive(Clone)]
pub struct Outbox {
    tx: mpsc::Sender<Frame>,
    queued: Arc<std::sync::atomic::AtomicUsize>,
}

impl Outbox {
    pub fn send(&self, frame: Frame) -> bool {
        if let Frame::Terminal { data, .. } = &frame {
            self.queued.fetch_add(data.len(), Ordering::Relaxed);
        }
        self.tx.send(frame).is_ok()
    }

    /// Terminal output bytes not yet written to the connection.
    pub fn backlog(&self) -> usize {
        self.queued.load(Ordering::Relaxed)
    }

    pub(crate) fn event(&self, event: Event) -> bool {
        self.send(Frame::message(&ServerMessage::Event(event)))
    }
}

#[derive(Default)]
struct Lifecycle {
    connections: usize,
    shutdown: bool,
}

struct Shared {
    layout_path: Option<PathBuf>,
    layout: Mutex<Option<String>>,
    buffers: Mutex<BTreeMap<PathBuf, String>>,
    terminals: Mutex<HashMap<u64, Arc<TerminalHandle>>>,
    threads: Threads,
    /// Every connection's outbox, by connection id, for events to all clients.
    outboxes: Mutex<HashMap<u64, Outbox>>,
    next_id: AtomicU64,
    lifecycle: Mutex<Lifecycle>,
    changed: Condvar,
}

impl Shared {
    fn next_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    fn notify(&self) {
        self.changed.notify_all();
    }

    /// Sends an event to every client.
    fn broadcast(&self, event: Event) {
        self.outboxes.lock().unwrap().retain(|_, outbox| outbox.event(event.clone()));
    }

    fn welcome(&self) -> Welcome {
        let mut terminals: Vec<TerminalInfo> = self
            .terminals
            .lock()
            .unwrap()
            .values()
            .map(|t| TerminalInfo { id: t.id, root: t.root.clone(), thread: t.thread })
            .collect();
        terminals.sort_by_key(|t| t.id);
        Welcome {
            server_version: VERSION.into(),
            server_build: Some(build_id().to_string()),
            layout: self.layout.lock().unwrap().clone(),
            buffers: self.buffers.lock().unwrap().iter().map(|(path, text)| Buffer { path: path.clone(), text: text.clone() }).collect(),
            terminals,
            threads: self.threads.list(),
        }
    }
}

/// The server's state, shared by all its connections. Cheap to clone.
#[derive(Clone)]
pub struct Server {
    shared: Arc<Shared>,
}

impl Server {
    /// What it's doing now.
    pub fn summary(&self) -> Summary {
        let terminals = self.shared.terminals.lock().unwrap().values().filter(|t| t.thread.is_none() && t.running()).count();
        let working = self.shared.threads.list().iter().filter(|t| t.status.is_busy()).count();
        let clients = self.shared.lifecycle.lock().unwrap().connections;
        Summary { terminals, working, clients }
    }

    /// Asks it to stop, as a client's Shutdown does: [`Server::wait`] returns, and its
    /// terminals and agents end.
    pub fn request_shutdown(&self) {
        self.shared.lifecycle.lock().unwrap().shutdown = true;
        self.shared.notify();
    }

    /// A server keeping its layout in `layout_path`, with agent threads in memory only (none:
    /// the layout too; for tests).
    pub fn new(layout_path: Option<PathBuf>) -> Server {
        Server::keeping(layout_path, None)
    }

    /// A server keeping its layout in `layout_path` and its agent threads in `threads_dir`
    /// (none: in memory only).
    pub fn keeping(layout_path: Option<PathBuf>, threads_dir: Option<PathBuf>) -> Server {
        let layout = layout_path.as_ref().and_then(|p| std::fs::read_to_string(p).ok());
        let (threads, last_id) = Threads::load(threads_dir);
        let shared = Arc::new(Shared {
            layout_path,
            layout: Mutex::new(layout),
            buffers: Mutex::default(),
            terminals: Mutex::default(),
            threads,
            outboxes: Mutex::default(),
            next_id: AtomicU64::new(last_id + 1),
            lifecycle: Mutex::default(),
            changed: Condvar::new(),
        });
        Threads::start_keeper(&shared);
        Server { shared }
    }

    /// Serves one client until it disconnects. Blocks.
    pub fn serve(&self, reader: impl Read + Send + 'static, writer: impl Write + Send + 'static) {
        let (tx, frames) = mpsc::channel::<Frame>();
        let outbox = Outbox { tx, queued: Arc::default() };
        let queued = outbox.queued.clone();
        let writer_thread = std::thread::Builder::new().name("scry-server-writer".into()).spawn(move || {
            let mut writer = BufWriter::new(writer);
            for frame in frames {
                let terminal_bytes = match &frame {
                    Frame::Terminal { data, .. } => data.len(),
                    _ => 0,
                };
                let written = frame.write_to(&mut writer);
                queued.fetch_sub(terminal_bytes, Ordering::Relaxed);
                if written.is_err() {
                    break;
                }
            }
        });
        if writer_thread.is_err() {
            return;
        }
        let mut reader = BufReader::new(reader);

        match Frame::read_from(&mut reader) {
            Ok(Some(Frame::Message(body))) => match scry_proto::decode::<ClientMessage>(&body) {
                Ok(ClientMessage::Hello { protocol_version, client_version }) if protocol_version == PROTOCOL_VERSION => {
                    let _ = client_version;
                    outbox.send(Frame::message(&ServerMessage::Welcome(self.shared.welcome())));
                }
                Ok(ClientMessage::Hello { protocol_version, client_version }) => {
                    let reason = format!(
                        "Scry {client_version} (protocol {protocol_version}) can't use this server, Scry {VERSION} (protocol {PROTOCOL_VERSION}). Quit the server (scry --kill-server) to start a matching one."
                    );
                    outbox.send(Frame::message(&ServerMessage::Refused { reason }));
                    return;
                }
                _ => return,
            },
            _ => return,
        }

        self.shared.lifecycle.lock().unwrap().connections += 1;
        self.shared.notify();
        let connection = Arc::new(Connection {
            id: self.shared.next_id(),
            shared: self.shared.clone(),
            outbox,
            watchers: Mutex::default(),
            lsp: Mutex::default(),
            attached: Mutex::default(),
        });
        self.shared.outboxes.lock().unwrap().insert(connection.id, connection.outbox.clone());

        loop {
            match Frame::read_from(&mut reader) {
                Ok(Some(Frame::Message(body))) => match scry_proto::decode::<ClientMessage>(&body) {
                    Ok(ClientMessage::Request { id, request }) => connection.clone().request(id, request),
                    Ok(ClientMessage::Hello { .. }) => {}
                    Err(e) => eprintln!("scry-server: bad message: {e}"),
                },
                Ok(Some(Frame::Terminal { id, data })) => {
                    let terminal = self.shared.terminals.lock().unwrap().get(&id).cloned();
                    if let Some(terminal) = terminal {
                        terminal.write(&data);
                    }
                }
                Ok(Some(Frame::Lsp { id, data })) => {
                    if let Some(process) = connection.lsp.lock().unwrap().get_mut(&id) {
                        let _ = process.stdin.write_all(&data).and_then(|_| process.stdin.flush());
                    }
                }
                Ok(None) | Err(_) => break,
            }
        }

        connection.close();
        self.shared.outboxes.lock().unwrap().remove(&connection.id);
        self.shared.lifecycle.lock().unwrap().connections -= 1;
        self.shared.notify();
    }

    /// Whether a client asked the server to stop.
    pub fn is_shut_down(&self) -> bool {
        self.shared.lifecycle.lock().unwrap().shutdown
    }

    /// Waits until a client asks the server to stop, or it has been idle (no clients, terminals,
    /// unsaved buffers or working agents) for `idle`. Then kills the terminals and stops the
    /// agents, their threads kept.
    pub fn wait(&self, idle: Duration) {
        let mut idle_since: Option<Instant> = None;
        let mut lifecycle = self.shared.lifecycle.lock().unwrap();
        loop {
            if lifecycle.shutdown {
                break;
            }
            let is_idle = lifecycle.connections == 0
                // An agent's terminal that has ended is only kept for its thread to show.
                && self.shared.terminals.lock().unwrap().values().all(|t| !t.running())
                && self.shared.buffers.lock().unwrap().is_empty()
                && !self.shared.threads.busy();
            let now = Instant::now();
            idle_since = if is_idle { Some(idle_since.unwrap_or(now)) } else { None };
            if idle_since.is_some_and(|since| now.duration_since(since) >= idle) {
                break;
            }
            let wait = idle_since.map_or(Duration::from_secs(60), |since| idle.saturating_sub(now.duration_since(since)));
            lifecycle = self.shared.changed.wait_timeout(lifecycle, wait.max(Duration::from_millis(10))).unwrap().0;
        }
        drop(lifecycle);
        for terminal in self.shared.terminals.lock().unwrap().drain().map(|(_, t)| t) {
            terminal.kill();
        }
        self.shared.threads.shut_down();
    }
}

/// Runs the daemon on `socket` until it's told to stop or idles out (5.1, 5.2). Returns an error
/// if another daemon already answers there.
pub fn run_daemon(socket: &Path) -> std::io::Result<()> {
    let server = start_daemon(socket)?;
    server.wait(IDLE_EXIT);
    let _ = std::fs::remove_file(socket);
    Ok(())
}

/// Starts the daemon at `socket` and returns at once: connections are served on threads of
/// their own. The caller waits ([`Server::wait`] with [`IDLE_EXIT`]) and removes the socket
/// after, as [`run_daemon`] does, while its own thread does something else (the menu bar).
pub fn start_daemon(socket: &Path) -> std::io::Result<Server> {
    build_id(); // this build, before the executable can be replaced
    let listener = bind(socket)?;
    let server = Server::keeping(layout_path(), threads_path());
    let accepting = server.clone();
    std::thread::Builder::new().name("scry-server-accept".into()).spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let server = accepting.clone();
            let _ = std::thread::Builder::new().name("scry-server-connection".into()).spawn(move || {
                if let Ok(reader) = stream.try_clone() {
                    server.serve(reader, stream);
                }
            });
        }
    })?;
    Ok(server)
}

/// Connects to the daemon at `socket`, running `start` to launch it if nothing answers, then
/// retrying for a few seconds (client-server.md 5.1).
pub fn connect_or_start(socket: &Path, start: impl FnOnce() -> std::io::Result<()>) -> Result<UnixStream, String> {
    use std::io::ErrorKind;
    use std::os::unix::fs::MetadataExt as _;
    // A socket in a shared temp folder must be our own, not one another user put there.
    // SAFETY: geteuid has no preconditions.
    if let Ok(meta) = std::fs::symlink_metadata(socket)
        && meta.uid() != unsafe { libc::geteuid() }
    {
        return Err(format!("{} belongs to another user", socket.display()));
    }
    match UnixStream::connect(socket) {
        Ok(stream) => return Ok(stream),
        Err(e) if !matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {
            return Err(format!("Couldn't connect to the Scry server at {}: {e}", socket.display()));
        }
        Err(_) => {}
    }
    start().map_err(|e| format!("Couldn't start the Scry server: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match UnixStream::connect(socket) {
            Ok(stream) => return Ok(stream),
            Err(e) if Instant::now() >= deadline => return Err(format!("The Scry server didn't start: {e}")),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

/// Starts `program args` detached: its own process group, no terminal, in `/`, so it outlives
/// whoever started it.
pub fn start_detached(program: &Path, args: &[&std::ffi::OsStr]) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt as _;
    Command::new(program)
        .args(args)
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map(|_| ())
}

/// `scry-server --stdio` (client-server.md 6.2): connects to this machine's daemon (starting it),
/// writes the greeting, then copies bytes between stdin/stdout and the daemon until either side
/// closes.
pub fn run_stdio(socket: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let stream = connect_or_start(socket, || start_detached(&exe, &["--daemon".as_ref(), "--socket".as_ref(), socket.as_os_str()]))?;
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(scry_proto::STDIO_GREETING).and_then(|_| stdout.flush()).map_err(err)?;
    proxy(std::io::stdin(), stdout, stream).map_err(err)
}

/// Copies `input` to `stream` and `stream` to `output` until one side ends.
pub fn proxy(mut input: impl Read + Send + 'static, mut output: impl Write, stream: UnixStream) -> std::io::Result<()> {
    let mut to_daemon = stream.try_clone()?;
    std::thread::Builder::new().name("scry-stdio-in".into()).spawn(move || {
        let _ = std::io::copy(&mut input, &mut to_daemon);
        // The client went away: the daemon sees the connection close.
        let _ = to_daemon.shutdown(std::net::Shutdown::Both);
    })?;
    let mut from_daemon = stream;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = from_daemon.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        output.write_all(&buf[..n])?;
        output.flush()?;
    }
}

/// Binds the socket with only the user able to connect. A leftover socket nobody answers on is
/// replaced; one that answers means a daemon is already running.
fn bind(socket: &Path) -> std::io::Result<UnixListener> {
    use std::os::unix::fs::PermissionsExt as _;
    if let Some(dir) = socket.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if socket.exists() {
        if UnixStream::connect(socket).is_ok() {
            return Err(std::io::Error::new(std::io::ErrorKind::AddrInUse, "a Scry server is already running"));
        }
        std::fs::remove_file(socket)?;
    }
    // SAFETY: umask only changes this process's file-creation mask; bind creates the socket 0600.
    let old = unsafe { libc::umask(0o077) };
    let listener = UnixListener::bind(socket);
    unsafe { libc::umask(old) };
    let listener = listener?;
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// A language server started by a connection; killed when stopped or when the connection ends.
struct LspProcess {
    child: Child,
    stdin: ChildStdin,
}

impl Drop for LspProcess {
    fn drop(&mut self) {
        // With the tools it started (gopls's telemetry, `go list`, a build).
        scry_core::process_tree::kill_tree(self.child.id() as libc::pid_t);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Connection {
    id: u64,
    shared: Arc<Shared>,
    outbox: Outbox,
    watchers: Mutex<HashMap<u64, RepoWatcher>>,
    lsp: Mutex<HashMap<u64, LspProcess>>,
    /// Terminals this connection gets output from.
    attached: Mutex<HashSet<u64>>,
}

fn ok(value: impl Serialize) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|e| e.to_string())
}

fn err(e: impl ToString) -> String {
    e.to_string()
}

impl Connection {
    fn request(self: Arc<Self>, id: u64, request: Request) {
        if request.is_slow() {
            let _ = std::thread::Builder::new().name("scry-server-request".into()).spawn(move || self.answer(id, request));
        } else {
            self.answer(id, request);
        }
    }

    fn answer(&self, id: u64, request: Request) {
        if let Some(result) = self.handle(id, request) {
            self.outbox.send(Frame::message(&ServerMessage::Response { id, result }));
        }
    }

    /// The request's result, or `None` when the response is sent elsewhere (an attach's, after
    /// its snapshot).
    fn handle(&self, request_id: u64, request: Request) -> Option<Result<Value, String>> {
        let repo = |root: &PathBuf| Repository::new(root.clone());
        Some(match request {
            Request::Open { path } => scry_core::repository::open_folder(&expand_home(&path))
                .and_then(|folder| ok(Opened { root: folder.root, name: folder.name, git_root: folder.git_root })),
            Request::Discover { path } => ok(Repository::discover_root(&path)),
            Request::Walk { root, cap } => ok(scry_core::files::walk(&root, cap)),
            Request::Search { root, files, query, include, exclude, cap } => scry_core::search::search_files(&root, files, &query, &include, &exclude, cap).and_then(ok),
            Request::ReplaceInFile { path, query, ranges, replacement } => scry_core::search::replace_in_file(&path, &query, &ranges, &replacement).and_then(ok),
            Request::LayoutSet { toml } => {
                if let Some(path) = &self.shared.layout_path {
                    let _ = write_file(path, &toml);
                }
                *self.shared.layout.lock().unwrap() = Some(toml);
                ok(())
            }
            Request::Ping => ok(()),
            Request::ListFolders { path } => list_folders(&path).and_then(ok),
            Request::Shutdown => {
                self.shared.lifecycle.lock().unwrap().shutdown = true;
                self.shared.notify();
                ok(())
            }

            Request::Head { root } => repo(&root).head().map_err(err).and_then(ok),
            Request::Status { root } => repo(&root).status().map_err(err).and_then(ok),
            Request::Contents { root, change } => ok(repo(&root).contents(&change)),
            Request::CommitContents { root, commit, change } => ok(scry_core::content::load_commit(&root, &commit, &change)),
            Request::IndexText { root, path } => ok(scry_core::content::index_text(&root, &path)),
            Request::Files { root } => repo(&root).files().map_err(err).and_then(ok),
            Request::ListDir { root, path, ignored } => ok(repo(&root).list_dir(&path, ignored)),
            Request::Log { root } => graph::log(&root).map_err(err).and_then(ok),
            Request::CommitFiles { root, id } => graph::commit_files(&root, &id).map_err(err).and_then(ok),
            Request::Stage { root, changes } => repo(&root).stage(&changes).map_err(err).and_then(ok),
            Request::Unstage { root, changes } => repo(&root).unstage(&changes).map_err(err).and_then(ok),
            Request::Discard { root, changes } => repo(&root).discard(&changes, file_ops::move_to_trash).map_err(err).and_then(ok),
            Request::Commit { root, message, options } => repo(&root).commit(&message, options).map_err(|e| e.0).and_then(ok),
            Request::Push { root } => repo(&root).push().map_err(err).and_then(ok),
            Request::GenerateCommitMessage { root, setting } => generate_commit_message(&root, setting).and_then(ok),

            Request::ReadText { path } => ok(file_ops::read_text(&path)),
            Request::WriteAtomic { path, text } => file_ops::write_atomic(&path, &text).map_err(err).and_then(ok),
            Request::Exists { path } => ok(path.exists()),
            Request::ReadDisk { path } => ok(path.exists().then(|| file_ops::read_text(&path))),
            Request::NewestFile { dir, ext, since_ms } => ok(file_ops::newest_file(&dir, &ext, since_ms)),
            Request::IsFile { path } => ok(path.is_file()),
            Request::Create { root, parent, name, folder } => {
                if folder { file_ops::create_folder(&root, &parent, &name) } else { file_ops::create_file(&root, &parent, &name) }.and_then(ok)
            }
            Request::Rename { root, path, name } => file_ops::rename_path(&root, &path, &name).and_then(ok),
            Request::MovePath { root, from, into } => file_ops::move_path(&root, &from, &into).and_then(ok),
            Request::CopyPath { root, from, into } => file_ops::copy_path(&root, &from, &into).and_then(|path| {
                let is_dir = root.join(&path).is_dir();
                ok((path, is_dir))
            }),
            Request::CopyExternal { root, sources, into } => ok(sources
                .iter()
                .map(|source| file_ops::copy_external(&root, source, &into).map(|path| (path, source.is_dir())))
                .collect::<Vec<_>>()),
            Request::Trash { root, path } => file_ops::move_to_trash(&root.join(&path)).map_err(err).and_then(ok),
            Request::Upload { root, into, items } => ok(items
                .iter()
                .map(|item| {
                    let is_dir = item.entries.first().is_some_and(|(path, data)| path.is_empty() && data.is_none());
                    file_ops::write_upload(&root, &into, &item.name, &item.entries).map(|path| (path, is_dir))
                })
                .collect::<Vec<_>>()),

            Request::Watch { root } => {
                let id = self.shared.next_id();
                let outbox = self.outbox.clone();
                RepoWatcher::start(&repo(&root), move |event| {
                    outbox.event(Event::Watch { id, event });
                })
                .map_err(err)
                .and_then(|watcher| {
                    self.watchers.lock().unwrap().insert(id, watcher);
                    ok(id)
                })
            }
            Request::Unwatch { id } => {
                self.watchers.lock().unwrap().remove(&id);
                ok(())
            }

            Request::BufferUpdate { path, text } => {
                self.shared.buffers.lock().unwrap().insert(path, text);
                self.shared.notify();
                ok(())
            }
            Request::BufferClean { path } => {
                self.shared.buffers.lock().unwrap().remove(&path);
                self.shared.notify();
                ok(())
            }

            Request::TerminalSpawn { root, cwd, size, agent } => {
                let id = self.shared.next_id();
                let shared = Arc::downgrade(&self.shared);
                let on_exit = move || {
                    if let Some(shared) = shared.upgrade() {
                        shared.terminals.lock().unwrap().remove(&id);
                        shared.notify();
                    }
                };
                TerminalHandle::spawn(id, &root, cwd.as_deref().unwrap_or(&root), size, agent.as_deref(), on_exit).and_then(|terminal| {
                    self.shared.terminals.lock().unwrap().insert(id, Arc::new(terminal));
                    self.shared.notify();
                    ok(id)
                })
            }
            Request::TerminalAttach { id } => {
                let terminal = self.shared.terminals.lock().unwrap().get(&id).cloned();
                match terminal {
                    Some(terminal) => match terminal.attach(self.id, self.outbox.clone(), request_id) {
                        Ok(()) => {
                            self.attached.lock().unwrap().insert(id);
                            return None;
                        }
                        Err(e) => Err(e),
                    },
                    None => Err(format!("no terminal {id}")),
                }
            }
            Request::TerminalResize { id, size: (cols, rows) } => {
                if let Some(terminal) = self.shared.terminals.lock().unwrap().get(&id) {
                    terminal.resize(cols, rows);
                }
                ok(())
            }
            Request::TerminalKill { id } => {
                // An agent's terminal stays, ended, for its thread to show (4.9).
                let mut terminals = self.shared.terminals.lock().unwrap();
                let terminal = match terminals.get(&id) {
                    Some(t) if t.thread.is_some() => Some(t.clone()),
                    _ => terminals.remove(&id),
                };
                drop(terminals);
                if let Some(terminal) = terminal {
                    terminal.kill();
                }
                self.shared.notify();
                ok(())
            }

            Request::ResolveLanguageServer { language, config } => ok(servers::resolve(&language, &config, &Locator::system())),
            Request::LspStart { root, spec } => self.start_language_server(&root, &spec.command, &spec.args).and_then(ok),
            Request::ResolveAgents { config } => {
                let agents = scry_core::agents::resolve_here(&config);
                self.shared.threads.remember_agents(&agents);
                ok(agents)
            }
            Request::LspStop { id } => {
                self.lsp.lock().unwrap().remove(&id);
                ok(())
            }

            Request::ThreadNew { root, cwd, agent } => threads::new_thread(&self.shared, root, cwd, agent).and_then(ok),
            Request::ThreadAttach { id } => match threads::attach(&self.shared, self.id, &self.outbox, request_id, id) {
                Ok(()) => return None,
                Err(e) => Err(e),
            },
            Request::ThreadPrompt { id, text, files, after_turn } => threads::prompt(&self.shared, id, text, files, after_turn).and_then(ok),
            Request::ThreadStart { id } => threads::start(&self.shared, id).and_then(ok),
            Request::ThreadCancel { id } => threads::cancel(&self.shared, id).and_then(ok),
            Request::ThreadSetMode { id, mode } => threads::set_mode(&self.shared, id, mode).and_then(ok),
            Request::ThreadAnswer { id, request, option } => threads::answer(&self.shared, id, request, option).and_then(ok),
            Request::ThreadStop { id } => threads::stop(&self.shared, id).and_then(ok),
            Request::ThreadClose { id } => threads::close(&self.shared, id).and_then(ok),
            Request::ThreadImport { root, threads } => ok(threads::import(&self.shared, root, threads)),
        })
    }

    /// Starts a language server (4.8) whose stdout becomes the channel's Lsp frames.
    fn start_language_server(&self, root: &Path, command: &Path, args: &[String]) -> Result<u64, String> {
        let mut child = Command::new(command)
            .args(args)
            .current_dir(root)
            .env("PATH", scry_core::lsp::Locator::system().server_path(command))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("couldn't start {}: {e}", command.display()))?;
        let stdin = child.stdin.take().expect("piped stdin");
        let mut stdout = child.stdout.take().expect("piped stdout");
        let id = self.shared.next_id();
        let outbox = self.outbox.clone();
        std::thread::Builder::new()
            .name(format!("scry-server-lsp-{id}"))
            .spawn(move || {
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    match stdout.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if !outbox.send(Frame::Lsp { id, data: buf[..n].to_vec() }) {
                                return;
                            }
                        }
                    }
                }
                outbox.event(Event::LspExited { id });
            })
            .map_err(err)?;
        self.lsp.lock().unwrap().insert(id, LspProcess { child, stdin });
        Ok(id)
    }

    /// The client went away: its watchers and language servers stop; terminals and agent threads
    /// keep running.
    fn close(&self) {
        self.watchers.lock().unwrap().clear();
        self.lsp.lock().unwrap().clear();
        self.shared.threads.detach(self.id);
        let terminals = self.shared.terminals.lock().unwrap();
        for id in self.attached.lock().unwrap().drain() {
            if let Some(terminal) = terminals.get(&id) {
                terminal.detach(self.id);
            }
        }
    }
}

/// Generate Commit Message (scry.md 6.5): the command (`setting`, else `claude -p` on this
/// machine's PATH) run on the changes.
fn generate_commit_message(root: &Path, setting: Option<String>) -> Result<String, String> {
    use scry_core::commit_message as cm;
    let changes = cm::changes(root).ok_or("No changes to describe")?;
    let path = std::env::var("PATH").ok();
    let (program, args) = cm::command(setting.as_deref(), path.as_deref())
        .ok_or("No commit message command: set commit_message_command in config.toml (or install Claude Code)")?;
    cm::generate(root, &program, &args, &changes)
}

/// A folder's subfolders for the remote folder picker (6.6).
fn list_folders(path: &Path) -> Result<scry_proto::Folder, String> {
    let path = if path.as_os_str().is_empty() { PathBuf::from("~") } else { path.to_path_buf() };
    let path = expand_home(&path);
    let read = std::fs::read_dir(&path).map_err(|e| format!("Couldn't open {}: {e}", path.display()))?;
    let mut entries: Vec<scry_proto::FolderEntry> = read
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_string();
            (!name.starts_with('.')).then(|| scry_proto::FolderEntry { is_repo: entry.path().join(".git").exists(), name })
        })
        .collect();
    entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(scry_proto::Folder { parent: path.parent().map(Path::to_path_buf), path, entries })
}

/// `~` and `~/…` as the user's home (remote paths given as `ssh://host/~/repo`).
fn expand_home(path: &Path) -> PathBuf {
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    match path.strip_prefix("~") {
        Ok(rest) => home().map(|h| h.join(rest)).unwrap_or_else(|| path.to_path_buf()),
        Err(_) => path.to_path_buf(),
    }
}

/// Writes atomically (temp file + rename).
fn write_file(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}
