//! The client's side of a connection to a Scry server (client-server.md 4, 5.1): sends requests
//! and matches their responses, and routes the server's pushes (watch events, terminal output,
//! language-server bytes, agent threads' changes) to whoever asked for them. A reader thread does the routing, so
//! everything here is usable from any thread.

use std::collections::HashMap;
use std::io::{self, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Child;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Instant;

use futures::channel::{mpsc as async_mpsc, oneshot};
use scry_core::WatchEvent;
use scry_core::transcript::{Change, ThreadStatus};
use scry_proto::{ClientMessage, Event, Frame, PROTOCOL_VERSION, Request, ServerMessage, VERSION, Welcome};
use serde_json::Value;

type Reply = oneshot::Sender<Result<Value, String>>;

/// What a terminal's subscriber receives.
pub enum TerminalUpdate {
    Output(Vec<u8>),
    /// The foreground process's name and working directory.
    Process(Option<String>, Option<std::path::PathBuf>),
    Exited,
}

/// What an attached agent thread's subscriber receives (client-server.md 4.9).
pub enum ThreadUpdate {
    Changed(Box<Change>),
    /// Its status, and whether its agent can load its session.
    Status(ThreadStatus, bool),
}

/// What the server tells every client about agent threads (4.9).
#[derive(Debug, Clone)]
pub enum ThreadNotice {
    Opened(scry_proto::ThreadInfo),
    Closed(u64),
    /// An agent wrote a file; its unsaved text is gone.
    FileWritten(std::path::PathBuf),
}

#[derive(Default)]
struct Routes {
    pending: HashMap<u64, Reply>,
    watches: HashMap<u64, async_mpsc::UnboundedSender<WatchEvent>>,
    terminals: HashMap<u64, async_mpsc::UnboundedSender<TerminalUpdate>>,
    lsp: HashMap<u64, mpsc::Sender<Vec<u8>>>,
    threads: HashMap<u64, async_mpsc::UnboundedSender<ThreadUpdate>>,
    notices: Vec<async_mpsc::UnboundedSender<ThreadNotice>>,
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
    /// When the last frame arrived (the heartbeat's measure of a link gone quiet, 6A.2).
    last_frame: Mutex<Instant>,
    /// Closes the stream on purpose (a silent link): the reader then sees it end.
    closer: Box<dyn Fn() + Send + Sync>,
    /// Told why, once, when the connection ends (its link reconnects).
    on_closed: Mutex<Option<Box<dyn FnOnce(String) + Send>>>,
}

pub const CLOSED: &str = "Not connected to the Scry server";

impl Connection {
    /// Connects to the daemon at `socket`, starting it (`scry --server-daemon`) if nothing
    /// answers (5.1).
    pub fn connect_or_start(socket: &Path) -> Result<Arc<Connection>, String> {
        let stream = scry_server::connect_or_start(socket, || {
            let exe = scry_server::daemon_executable()?;
            scry_server::start_detached(&exe, &["--server-daemon".as_ref(), socket.as_os_str()])
        })?;
        Self::handshake(stream)
    }

    /// Connects to a server running inside this process, over a socket pair.
    pub fn in_process(server: &scry_server::Server) -> Result<Arc<Connection>, String> {
        let (ours, theirs) = UnixStream::pair().map_err(|e| e.to_string())?;
        let reader = theirs.try_clone().map_err(|e| e.to_string())?;
        let server = server.clone();
        std::thread::Builder::new().name("scry-in-process-server".into()).spawn(move || server.serve(reader, theirs)).map_err(|e| e.to_string())?;
        Self::handshake(ours)
    }

    /// Connects to a daemon that's already running; `None` if none answers.
    pub fn connect_existing(socket: &Path) -> Option<Result<Arc<Connection>, String>> {
        UnixStream::connect(socket).ok().map(Self::handshake)
    }

    /// Says hello on a fresh socket and starts the reader thread.
    pub fn handshake(stream: UnixStream) -> Result<Arc<Connection>, String> {
        let error = |e: io::Error| format!("Couldn't talk to the Scry server: {e}");
        let writer = stream.try_clone().map_err(error)?;
        let closing = stream.try_clone().map_err(error)?;
        let closer = Box::new(move || {
            let _ = closing.shutdown(std::net::Shutdown::Both);
        });
        Self::handshake_io(Box::new(stream), Box::new(writer), None, closer)
    }

    /// Says hello over any byte streams (`ssh`'s stdout and stdin, with its process, or a TCP
    /// stream) and starts the reader thread. `closer` ends the stream on purpose; an `ssh`
    /// process is killed instead.
    pub fn handshake_io(
        reader: Box<dyn Read + Send>,
        mut writer: Box<dyn Write + Send>,
        process: Option<Child>,
        closer: Box<dyn Fn() + Send + Sync>,
    ) -> Result<Arc<Connection>, String> {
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
        let connection = Arc::new(Connection {
            writer: Mutex::new(writer),
            process: Mutex::new(process),
            next_id: AtomicU64::new(1),
            routes: Mutex::default(),
            welcome,
            last_frame: Mutex::new(Instant::now()),
            closer,
            on_closed: Mutex::new(None),
        });
        let routing = connection.clone();
        std::thread::Builder::new()
            .name("scry-connection-reader".into())
            .spawn(move || routing.read_loop(reader))
            .map_err(|e| e.to_string())?;
        Ok(connection)
    }

    fn read_loop(&self, mut reader: BufReader<Box<dyn Read + Send>>) {
        let error = loop {
            let frame = match Frame::read_from(&mut reader) {
                Ok(Some(frame)) => frame,
                Ok(None) => break CLOSED.to_string(),
                Err(e) => break format!("The connection to the Scry server failed: {e}"),
            };
            *self.last_frame.lock().unwrap() = Instant::now();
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
                        Event::TerminalProcess { id, name, cwd } => {
                            if let Some(tx) = routes.terminals.get(&id) {
                                let _ = tx.unbounded_send(TerminalUpdate::Process(name, cwd));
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
                        Event::ThreadChanged { id, change } => {
                            if let Some(tx) = routes.threads.get(&id) {
                                let _ = tx.unbounded_send(ThreadUpdate::Changed(change));
                            }
                        }
                        Event::ThreadStatus { id, status, load_session } => {
                            if let Some(tx) = routes.threads.get(&id) {
                                let _ = tx.unbounded_send(ThreadUpdate::Status(status, load_session));
                            }
                        }
                        Event::ThreadOpened { thread } => routes.notices.retain(|tx| tx.unbounded_send(ThreadNotice::Opened(thread.clone())).is_ok()),
                        Event::ThreadClosed { id } => {
                            routes.threads.remove(&id);
                            routes.notices.retain(|tx| tx.unbounded_send(ThreadNotice::Closed(id)).is_ok());
                        }
                        Event::FileWritten { path } => routes.notices.retain(|tx| tx.unbounded_send(ThreadNotice::FileWritten(path.clone())).is_ok()),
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
        };
        // Dropping every route fails the pending requests and ends every stream.
        let mut routes = self.routes.lock().unwrap();
        *routes = Routes { closed: true, ..Routes::default() };
        drop(routes);
        if let Some(mut process) = self.process.lock().unwrap().take() {
            let _ = process.kill();
            let _ = process.wait();
        }
        if let Some(on_closed) = self.on_closed.lock().unwrap().take() {
            on_closed(error);
        }
    }

    /// Runs `f` with the reason once the connection has ended (at once if it already has).
    pub fn on_closed(&self, f: impl FnOnce(String) + Send + 'static) {
        let mut slot = self.on_closed.lock().unwrap();
        if self.is_closed() {
            drop(slot);
            f(CLOSED.into());
        } else {
            *slot = Some(Box::new(f));
        }
    }

    /// How long since the server last sent anything.
    pub fn silent_for(&self) -> std::time::Duration {
        self.last_frame.lock().unwrap().elapsed()
    }

    /// Ends the connection on purpose (it went quiet): the reader sees it end, and the link
    /// reconnects.
    pub fn close(&self) {
        (self.closer)();
        if let Some(process) = self.process.lock().unwrap().as_mut() {
            let _ = process.kill();
        }
    }

    /// Whether the server has gone (a new request would fail at once).
    pub fn is_closed(&self) -> bool {
        self.routes.lock().unwrap().closed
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

    pub fn route_thread(&self, id: u64, tx: async_mpsc::UnboundedSender<ThreadUpdate>) {
        self.routes.lock().unwrap().threads.insert(id, tx);
    }

    pub fn unroute_thread(&self, id: u64) {
        self.routes.lock().unwrap().threads.remove(&id);
    }

    /// Hears what the server tells every client about agent threads, until the connection ends.
    pub fn thread_notices(&self) -> async_mpsc::UnboundedReceiver<ThreadNotice> {
        let (tx, rx) = async_mpsc::unbounded();
        let mut routes = self.routes.lock().unwrap();
        if !routes.closed {
            routes.notices.push(tx);
        }
        rx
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
