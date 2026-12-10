//! The client's side of a connection to a Scry server (client-server.md 4, 5.1): sends requests
//! and matches their responses, and routes the server's pushes (watch events, terminal output,
//! language-server bytes) to whoever asked for them. A reader thread does the routing, so
//! everything here is usable from any thread.

use std::collections::HashMap;
use std::io::{self, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Child;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use futures::channel::{mpsc as async_mpsc, oneshot};
use scry_core::WatchEvent;
use scry_proto::{ClientMessage, Event, Frame, PROTOCOL_VERSION, Request, ServerMessage, VERSION, Welcome};
use serde_json::Value;

type Reply = oneshot::Sender<Result<Value, String>>;

/// What a terminal's subscriber receives.
pub enum TerminalUpdate {
    Output(Vec<u8>),
    Process(Option<String>),
    Exited,
}

#[derive(Default)]
struct Routes {
    pending: HashMap<u64, Reply>,
    watches: HashMap<u64, async_mpsc::UnboundedSender<WatchEvent>>,
    terminals: HashMap<u64, async_mpsc::UnboundedSender<TerminalUpdate>>,
    lsp: HashMap<u64, mpsc::Sender<Vec<u8>>>,
    /// Set once the connection has dropped: new requests fail at once.
    closed: bool,
}

pub struct Connection {
    writer: Mutex<Box<dyn Write + Send>>,
    /// `ssh` for a remote host; killed with the connection.
    process: Mutex<Option<Child>>,
    next_id: AtomicU64,
    routes: Mutex<Routes>,
    /// What the server had when this client attached.
    pub welcome: Welcome,
    /// The welcome's unsaved buffers not yet taken by a file tab.
    restored_buffers: Mutex<HashMap<std::path::PathBuf, String>>,
    /// The welcome's terminals not yet adopted by a project tab.
    restored_terminals: Mutex<Vec<scry_proto::TerminalInfo>>,
}

pub const CLOSED: &str = "The Scry server closed the connection";

impl Connection {
    /// Connects to the daemon at `socket`, starting it (`scry --server-daemon`) if nothing
    /// answers (5.1).
    pub fn connect_or_start(socket: &Path) -> Result<Arc<Connection>, String> {
        let stream = scry_server::connect_or_start(socket, || {
            let exe = std::env::current_exe()?;
            scry_server::start_detached(&exe, &["--server-daemon".as_ref(), socket.as_os_str()])
        })?;
        Self::handshake(stream)
    }

    /// Connects to a daemon that's already running; `None` if none answers.
    pub fn connect_existing(socket: &Path) -> Option<Result<Arc<Connection>, String>> {
        UnixStream::connect(socket).ok().map(Self::handshake)
    }

    /// Says hello on a fresh socket and starts the reader thread.
    pub fn handshake(stream: UnixStream) -> Result<Arc<Connection>, String> {
        let writer = stream.try_clone().map_err(|e| format!("Couldn't talk to the Scry server: {e}"))?;
        Self::handshake_io(Box::new(stream), Box::new(writer), None)
    }

    /// Says hello over any byte streams (`ssh`'s stdout and stdin, with its process) and starts
    /// the reader thread.
    pub fn handshake_io(reader: Box<dyn Read + Send>, mut writer: Box<dyn Write + Send>, process: Option<Child>) -> Result<Arc<Connection>, String> {
        let io_error = |e: io::Error| format!("Couldn't talk to the Scry server: {e}");
        Frame::message(&ClientMessage::Hello { protocol_version: PROTOCOL_VERSION, client_version: VERSION.into() })
            .write_to(&mut writer)
            .map_err(io_error)?;
        let mut reader = BufReader::new(reader);
        let welcome = match Frame::read_from(&mut reader).map_err(io_error)? {
            Some(Frame::Message(body)) => match scry_proto::decode::<ServerMessage>(&body).map_err(io_error)? {
                ServerMessage::Welcome(welcome) => welcome,
                ServerMessage::Refused { reason } => return Err(reason),
                _ => return Err("The Scry server answered with something unexpected".into()),
            },
            _ => return Err(CLOSED.into()),
        };
        let restored_buffers = Mutex::new(welcome.buffers.iter().map(|b| (b.path.clone(), b.text.clone())).collect());
        let restored_terminals = Mutex::new(welcome.terminals.clone());
        let connection = Arc::new(Connection {
            writer: Mutex::new(writer),
            process: Mutex::new(process),
            next_id: AtomicU64::new(1),
            routes: Mutex::default(),
            welcome,
            restored_buffers,
            restored_terminals,
        });
        let routing = connection.clone();
        std::thread::Builder::new()
            .name("scry-connection-reader".into())
            .spawn(move || routing.read_loop(reader))
            .map_err(|e| e.to_string())?;
        Ok(connection)
    }

    fn read_loop(&self, mut reader: BufReader<Box<dyn Read + Send>>) {
        while let Ok(Some(frame)) = Frame::read_from(&mut reader) {
            let mut routes = self.routes.lock().unwrap();
            match frame {
                Frame::Message(body) => match scry_proto::decode::<ServerMessage>(&body) {
                    Ok(ServerMessage::Response { id, result }) => {
                        if let Some(reply) = routes.pending.remove(&id) {
                            let _ = reply.send(result);
                        }
                    }
                    Ok(ServerMessage::Event(event)) => match event {
                        Event::Watch { id, event } => {
                            if let Some(tx) = routes.watches.get(&id) {
                                let _ = tx.unbounded_send(event);
                            }
                        }
                        Event::TerminalProcess { id, name } => {
                            if let Some(tx) = routes.terminals.get(&id) {
                                let _ = tx.unbounded_send(TerminalUpdate::Process(name));
                            }
                        }
                        Event::TerminalExited { id } => {
                            if let Some(tx) = routes.terminals.remove(&id) {
                                let _ = tx.unbounded_send(TerminalUpdate::Exited);
                            }
                        }
                        Event::LspExited { id } => {
                            routes.lsp.remove(&id);
                        }
                    },
                    Ok(_) => {}
                    Err(e) => eprintln!("scry: bad message from the server: {e}"),
                },
                Frame::Terminal { id, data } => {
                    if let Some(tx) = routes.terminals.get(&id) {
                        let _ = tx.unbounded_send(TerminalUpdate::Output(data));
                    }
                }
                Frame::Lsp { id, data } => {
                    if let Some(tx) = routes.lsp.get(&id) {
                        let _ = tx.send(data);
                    }
                }
            }
        }
        // Dropping every route fails the pending requests and ends every stream.
        let mut routes = self.routes.lock().unwrap();
        *routes = Routes { closed: true, ..Routes::default() };
        drop(routes);
        if let Some(mut process) = self.process.lock().unwrap().take() {
            let _ = process.kill();
            let _ = process.wait();
        }
    }

    /// Whether the server has gone (a new request would fail at once).
    pub fn is_closed(&self) -> bool {
        self.routes.lock().unwrap().closed
    }

    /// The unsaved text the server kept for `path`, once (4.6).
    pub fn take_buffer(&self, path: &Path) -> Option<String> {
        self.restored_buffers.lock().unwrap().remove(path)
    }

    /// A project tab detached (5.2): its terminals and unsaved text wait here for the folder to be
    /// reopened, as if they had been in the welcome.
    pub fn keep_for_later(&self, root: &Path, terminals: Vec<u64>, buffers: Vec<(std::path::PathBuf, String)>) {
        self.restored_terminals.lock().unwrap().extend(terminals.into_iter().map(|id| scry_proto::TerminalInfo { id, root: root.to_path_buf() }));
        self.restored_buffers.lock().unwrap().extend(buffers);
    }

    /// The terminals that were running in `root` when this client attached, once (4.7).
    pub fn take_terminals(&self, root: &Path) -> Vec<u64> {
        let mut terminals = self.restored_terminals.lock().unwrap();
        let (taken, kept) = terminals.drain(..).partition::<Vec<_>, _>(|t| t.root == root);
        *terminals = kept;
        taken.into_iter().map(|t| t.id).collect()
    }

    /// Sends a request; the receiver gets its result (or is cancelled if the connection drops).
    pub fn request(&self, request: Request) -> oneshot::Receiver<Result<Value, String>> {
        let (tx, rx) = oneshot::channel();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        {
            let mut routes = self.routes.lock().unwrap();
            if routes.closed {
                let _ = tx.send(Err(CLOSED.into()));
                return rx;
            }
            routes.pending.insert(id, tx);
        }
        self.send(Frame::message(&ClientMessage::Request { id, request }));
        rx
    }

    /// Sends a request and blocks until its answer (only for the few synchronous `Backend`
    /// methods; fine over a local socket, client-server.md 3).
    pub fn request_blocking(&self, request: Request) -> Result<Value, String> {
        futures::executor::block_on(self.request(request)).unwrap_or_else(|_| Err(CLOSED.into()))
    }

    /// Sends a request whose answer nobody waits for.
    pub fn notify(&self, request: Request) {
        drop(self.request(request));
    }

    pub fn send(&self, frame: Frame) {
        let _ = frame.write_to(&mut *self.writer.lock().unwrap());
    }

    pub fn route_watch(&self, id: u64, tx: async_mpsc::UnboundedSender<WatchEvent>) {
        self.routes.lock().unwrap().watches.insert(id, tx);
    }

    pub fn unroute_watch(&self, id: u64) {
        self.routes.lock().unwrap().watches.remove(&id);
    }

    pub fn route_terminal(&self, id: u64, tx: async_mpsc::UnboundedSender<TerminalUpdate>) {
        self.routes.lock().unwrap().terminals.insert(id, tx);
    }

    pub fn unroute_terminal(&self, id: u64) {
        self.routes.lock().unwrap().terminals.remove(&id);
    }

    pub fn route_lsp(&self, id: u64, tx: mpsc::Sender<Vec<u8>>) {
        self.routes.lock().unwrap().lsp.insert(id, tx);
    }

    pub fn unroute_lsp(&self, id: u64) {
        self.routes.lock().unwrap().lsp.remove(&id);
    }
}

/// A language server's output, read from the tunnel (client-server.md 4.8).
pub struct LspReader {
    rx: mpsc::Receiver<Vec<u8>>,
    buffer: Vec<u8>,
    position: usize,
}

impl LspReader {
    pub fn new(rx: mpsc::Receiver<Vec<u8>>) -> Self {
        Self { rx, buffer: Vec::new(), position: 0 }
    }
}

impl io::Read for LspReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.position == self.buffer.len() {
            match self.rx.recv() {
                Ok(chunk) => {
                    self.buffer = chunk;
                    self.position = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let n = out.len().min(self.buffer.len() - self.position);
        out[..n].copy_from_slice(&self.buffer[self.position..self.position + n]);
        self.position += n;
        Ok(n)
    }
}

/// Input to a language server, sent through the tunnel.
pub struct LspWriter {
    pub connection: Arc<Connection>,
    pub id: u64,
}

impl io::Write for LspWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.connection.send(Frame::Lsp { id: self.id, data: bytes.to_vec() });
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
